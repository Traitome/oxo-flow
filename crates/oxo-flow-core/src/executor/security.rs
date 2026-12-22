use crate::error::{OxoFlowError, Result};
use regex::Regex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Logs the `OXO_FLOW_UNSAFE_WILDCARDS` relaxation exactly once per process
/// instead of once per rule execution.
static UNSAFE_WILDCARDS_WARNED: AtomicBool = AtomicBool::new(false);

/// Validate that an interpreter path is safe to use.
///
/// Prevents use of interpreters from untrusted locations. Only allows:
/// - Simple names (no path component): e.g., "python", "Rscript"
/// - Absolute paths under standard system directories: /usr/bin, /usr/local/bin, /bin
/// - Absolute paths under user directories: /home, /Users, /opt
///
/// The check is anchored on directory boundaries (component-wise), so
/// `/home_evil/evil_python` or `/opt_bad/bin` do NOT satisfy the `/home`
/// or `/opt` prefixes. Relative paths containing a separator (`./evil`,
/// `bin/evil`) are rejected outright: a rule's working directory is
/// attacker-influenced data. Windows drive-letter and backslash paths are
/// rejected as non-portable.
///
/// Returns Ok(()) if safe, Err if potentially dangerous.
#[must_use = "interpreter path validation returns a Result that must be checked"]
pub fn validate_interpreter_path(interpreter: &str) -> Result<()> {
    // Simple names without path separators are always allowed
    if !interpreter.contains('/') && !interpreter.contains('\\') {
        return Ok(());
    }

    // Check for path traversal
    if interpreter.contains("..") {
        return Err(OxoFlowError::Validation {
            message: format!("Interpreter path '{}' contains path traversal", interpreter),
            rule: None,
            suggestion: Some("Avoid '..' in interpreter paths".to_string()),
        });
    }

    // Windows drive-letter paths (C:\..., C:/...) are not portable across
    // the supported POSIX targets; reject rather than pretend to vet them.
    // Checked before the absolute-path test so the common `C:\...` shape
    // gets the Windows-specific message instead of "is relative".
    let looks_windows = interpreter.as_bytes().get(1) == Some(&b':') || interpreter.contains('\\');
    if looks_windows {
        return Err(OxoFlowError::Validation {
            message: format!(
                "Interpreter path '{}' looks like a Windows path; use a POSIX absolute path",
                interpreter
            ),
            rule: None,
            suggestion: Some(
                "Use a POSIX absolute path (/usr/bin/python3) or a bare name (python)".to_string(),
            ),
        });
    }

    // Absolute paths only — a relative path with a separator resolves
    // against the rule's workdir, which is not a trusted location.
    if !interpreter.starts_with('/') {
        return Err(OxoFlowError::Validation {
            message: format!(
                "Interpreter path '{}' is relative; only absolute paths or bare command names are allowed",
                interpreter
            ),
            rule: None,
            suggestion: Some(
                "Use an absolute path (/usr/bin/python3) or a bare name resolved via PATH (python)"
                    .to_string(),
            ),
        });
    }

    // Verify the path lives under a safe directory, matching whole
    // path components (a prefix string check would admit `/home_evil/…`).
    let safe_dirs = [
        "/usr/bin",
        "/usr/local/bin",
        "/bin",
        "/opt",
        "/home",
        "/Users",
    ];
    let path = Path::new(interpreter);
    let under_safe_dir = safe_dirs.iter().any(|dir| path.starts_with(dir));
    if !under_safe_dir {
        return Err(OxoFlowError::Validation {
            message: format!("Interpreter path '{}' not in safe directories", interpreter),
            rule: None,
            suggestion: Some(
                "Use interpreters from standard paths (/usr/bin, /usr/local/bin, /bin, /opt, /home, /Users)"
                    .to_string(),
            ),
        });
    }

    Ok(())
}

/// A category of dangerous shell patterns with associated regex patterns.
struct DangerCategory {
    /// Short identifier for the category (e.g., "RECURSIVE_DELETION").
    name: &'static str,
    /// Regex patterns that match commands in this category.
    patterns: &'static [&'static str],
    /// Human-readable description of the danger.
    description: &'static str,
}

/// All defined danger categories and their regex patterns.
static DANGER_CATEGORIES: &[DangerCategory] = &[
    DangerCategory {
        name: "RECURSIVE_DELETION",
        // Flag letters in ANY order (-rf/-fr/-r/-R/-rfv) plus the long
        // --recursive form: `rm -fr /` deletes recursively just the same,
        // so the category must fire for every spelling (issue #428 review).
        patterns: &[
            r"rm\s+-[a-zA-Z]*[rR][a-zA-Z]*\s+(?:--\S+\s+)*/",
            r"rm\s+-[a-zA-Z]*[rR][a-zA-Z]*\s+(?:--\S+\s+)*~",
            r"rm\s+--recursive(?:=\S*)?\s+(?:--\S+\s+)*/",
            r"rm\s+--recursive(?:=\S*)?\s+(?:--\S+\s+)*~",
        ],
        description: "dangerous recursive deletion",
    },
    DangerCategory {
        name: "FILESYSTEM_DESTRUCTION",
        patterns: &[r"mkfs\.?\w*", r"mkswap", r"dd\s+if=.*of=/dev/sd"],
        description: "filesystem destruction",
    },
    DangerCategory {
        name: "PERMISSION_ESCALATION",
        patterns: &[r"chmod\s+.*777\s+/", r"chmod\s+-R\s+777"],
        description: "overly permissive permission change",
    },
    DangerCategory {
        name: "BLOCK_DEVICE_WRITE",
        patterns: &[r">\s*/dev/sd[a-z]", r">>\s*/dev/sd[a-z]"],
        description: "direct block device write",
    },
    DangerCategory {
        name: "REMOTE_EXECUTION",
        patterns: &[
            r"(?:wget|curl).*\|\s*(?:sh|bash|dash)",
            r"(?:wget|curl).*\|\s*sudo",
        ],
        description: "remote code execution",
    },
    DangerCategory {
        name: "FORK_BOMB",
        patterns: &[r"\(\)\s*\{.*:.*\|.*&.*\}", r":\(\)\s*\{"],
        description: "fork bomb",
    },
    DangerCategory {
        name: "DATA_DESTRUCTION",
        patterns: &[r"dd\s+if=/dev/(?:zero|random|urandom)"],
        description: "data destruction via dd",
    },
];

/// Compiled regex patterns for blocking dangerous commands, paired with their
/// category name and human-readable description. Compiled once via [`LazyLock`]
/// for efficiency.
static COMPILED_BLOCK_PATTERNS: LazyLock<Vec<(Regex, &'static str, &'static str)>> =
    LazyLock::new(|| {
        let mut patterns = Vec::new();
        for category in DANGER_CATEGORIES {
            for pattern_str in category.patterns {
                if let Ok(re) = Regex::new(pattern_str) {
                    patterns.push((re, category.name, category.description));
                }
            }
        }
        patterns
    });

/// Compiled regex patterns for warning-level checks (non-blocking).
/// These detect suspicious behavior that may be legitimate in some contexts
/// (e.g., `$(command)` substitution in shell templates).
static WARNING_PATTERNS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    let mut patterns = Vec::new();
    let warning_patterns: &[(&str, &str)] = &[
        (r"\$\([^)]*\)", "Command substitution detected"),
        (r"`[^`]*`", "Backtick command substitution detected"),
        (r">/dev/", "Redirect to /dev/ detected"),
        (r"rm\s+-rf\s+/", "Dangerous recursive deletion detected"),
        (r"chmod\s+777\b", "Overly permissive chmod detected"),
        (r"\beval\s+", "eval usage detected"),
        (
            r"(?:wget|curl).*?(?:\|\s*(?:sh|bash|dash|sudo)|&&\s*(?:bash|sh))",
            "Remote pipe to shell detected",
        ),
    ];
    for (pattern_str, desc) in warning_patterns {
        if let Ok(re) = Regex::new(pattern_str) {
            patterns.push((re, *desc));
        }
    }
    patterns
});

/// Check a shell command for potentially dangerous patterns.
///
/// Returns a list of warnings for suspicious patterns that could indicate
/// shell injection or destructive operations.  Common bioinformatics idioms
/// such as pipes (`|`), command chaining (`&&`), and semicolons (`;`) are
/// intentionally **not** flagged because they appear in virtually every
/// genomics shell template.
///
/// This function checks the *literal* command string after wildcard expansion.
/// Call it on the expanded shell command (post `render_shell_command`) to catch
/// any dangerous content injected via wildcard values.
///
/// This is a best-effort heuristic, not a security guarantee.
#[must_use]
/// Scan a rendered command for shell idioms that are allowed but flagged.
/// Returns one human-readable warning per matched pattern (may be empty).
///
/// Thin wrapper over [`sanitize_shell_command_detailed`] — new callers that
/// need a stable dedupe/categorization key should use that function
/// directly, since this string embeds the (instance-specific) command.
pub fn sanitize_shell_command(cmd: &str) -> Vec<String> {
    sanitize_shell_command_detailed(cmd)
        .into_iter()
        .map(|(_, warning)| warning)
        .collect()
}

/// Like [`sanitize_shell_command`], but each element carries the matched
/// pattern's short `description` alongside the rendered warning. The
/// description is stable across wildcard instances of the same rule, which
/// makes it the right key for per-rule warning dedupe in
/// `executor::process::emit_once_per_rule`.
pub fn sanitize_shell_command_detailed(cmd: &str) -> Vec<(String, String)> {
    let mut warnings = Vec::new();
    for (re, description) in WARNING_PATTERNS.iter() {
        if re.is_match(cmd) {
            // Self-explanatory phrasing (issue #433): state what the pattern
            // means, that the run proceeds, and where the explanation lives —
            // a bare "Shell command warning" left operators guessing whether
            // the rule would even run.
            warnings.push((
                description.to_string(),
                format!(
                    "{} in '{}': this shell idiom is allowed and the rule will run; \
                     it is flagged because such content can also ride in on rendered \
                     wildcard values — verify it is intentional",
                    description, cmd
                ),
            ));
        }
    }
    warnings
}

/// Block dangerous shell patterns that could lead to command injection.
/// Returns Ok(()) if safe, Err if dangerous patterns are detected.
///
/// Uses category-based regex matching against compiled patterns defined in
/// `DANGER_CATEGORIES` to detect destructive commands such as:
/// - Recursive deletion of root or home (`rm -rf /`, `rm -rf ~`)
/// - Filesystem destruction (`mkfs`, `mkswap`, `dd` to block devices)
/// - Permission escalation (`chmod 777 /`, `chmod -R 777`)
/// - Block device writes (`> /dev/sd*`, `>> /dev/sd*`)
/// - Remote code execution (pipe wget/curl to shell)
/// - Fork bombs
/// - Data destruction via `dd` from `/dev/zero`, `/dev/random`, `/dev/urandom`
///
/// Common bioinformatics shell idioms such as `$(command)`, backtick
/// substitution, pipes (`|`), and `&&` are intentionally **not** blocked
/// here because they appear in virtually every genomics shell template.
///
/// Shell templates in `.oxoflow` files are written by the pipeline author
/// and are trusted. To catch injection through wildcard values coming from
/// external sources (e.g., sample sheets), use
/// [`validate_wildcard_injection`] instead.
///
/// Note: &&, ||, and | are NOT blocked as they are common in
/// bioinformatics pipelines for error handling and streaming.
#[must_use = "shell safety validation returns a Result that must be checked"]
pub fn validate_shell_safety(cmd: &str) -> Result<()> {
    validate_shell_safety_categories(cmd, true)
}

/// Category scan shared by [`validate_shell_safety`] and the workdir-aware
/// variant. `include_recursive_deletion = false` skips ONLY the
/// `RECURSIVE_DELETION` category: the workdir variant replaces that single
/// category with its per-target analysis, while every other danger category
/// still applies to the whole command.
fn validate_shell_safety_categories(cmd: &str, include_recursive_deletion: bool) -> Result<()> {
    for (re, name, description) in COMPILED_BLOCK_PATTERNS.iter() {
        if !include_recursive_deletion && *name == "RECURSIVE_DELETION" {
            continue;
        }
        if re.is_match(cmd) {
            return Err(OxoFlowError::Validation {
                message: format!(
                    "Shell command blocked: {} pattern detected in '{}'",
                    description, cmd
                ),
                rule: None,
                suggestion: Some(
                    "Remove dangerous shell constructs or use a script file instead".to_string(),
                ),
            });
        }
    }
    Ok(())
}

/// A single `rm -r[f]` deletion target parsed out of a rendered command.
struct DeletionTarget {
    /// The path operand as written (post-rendering).
    target: String,
}

/// Extract the path operands of `rm -r`/`rm -rf` invocations in `cmd`.
///
/// Mirrors the RECURSIVE_DELETION regexes' flexibility (extra spaces,
/// interleaved `--flags`, flag letters in any order) so a target the
/// pattern let through is analyzed here rather than silently skipped.
///
/// EVERY operand of an invocation is captured and validated — checking
/// only the first would let `rm -rf <workdir>/x /etc` sail through while
/// the real `rm` deletes both (issue #428 review finding).
///
/// Returns `Err` when a recursive-deletion invocation cannot be parsed
/// reliably (unbalanced quotes or command substitution inside the operand
/// segment): the caller must treat that as BLOCKED, never as "nothing to
/// check". An empty `Ok` means no recursive `rm` invocation is present.
fn recursive_deletion_targets(cmd: &str) -> Result<Vec<DeletionTarget>> {
    // Flags group + operand segment. The segment stops at shell control
    // operators (&&, ||, ;, |, redirects, newline) AND at `)` — a closing
    // paren that ends an ENCLOSING subshell, not part of any operand
    // (`( ... && rm -rf "$tmpdir") 2> log`, the standard tmpdir-cleanup
    // idiom in oxo-flow-varlociraptor's get_known_variants; the shell
    // tokenizes `)` as a reserved word that terminates the command, so an
    // operand can never contain it). Without the `)` boundary the segment
    // swallows the closing paren plus the redirect target and then fails
    // closed, false-blocking the idiom.
    static FLAGS_FIRST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"rm\s+(-\S+(?:\s+-\S+)*)\s+([^;&|<>\n)]+)").expect("static regex")
    });
    let mut targets = Vec::new();
    for caps in FLAGS_FIRST.captures_iter(cmd) {
        let flags: &str = caps.get(1).map_or("", |m| m.as_str());
        if !flags.split_whitespace().any(flag_token_is_recursive) {
            continue;
        }
        let segment = caps.get(2).map_or("", |m| m.as_str());
        targets.extend(parse_deletion_operands(segment, cmd)?);
    }
    // Operands-first spelling (GNU-permuted options): `rm <targets> -rf`.
    // Both FLAGS_FIRST and the base RECURSIVE_DELETION category regexes
    // require the flags to follow `rm` immediately, so this spelling used
    // to fail open — silently unparsed (audit #641). Segments starting
    // with a flag are the flags-first shape, already handled above. Same
    // `)` boundary as FLAGS_FIRST: without it, an operands-first `rm`
    // inside a subshell swallows `)` plus the redirect target and the
    // invocation is missed entirely (#675).
    static SEGMENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"rm\s+([^;&|<>\n)]+)").expect("static regex"));
    for caps in SEGMENT.captures_iter(cmd) {
        let segment = caps.get(1).map_or("", |m| m.as_str());
        let first = segment.split_whitespace().next().unwrap_or("");
        // A real flags-first invocation (segment starts with `-flag`) is
        // FLAGS_FIRST's job. A leading `--` is the end-of-flags marker, not
        // a flag — the operands-first analysis still applies to what
        // follows (`rm -- /etc -rf`).
        if first.starts_with('-') && first != "--" {
            continue;
        }
        let tokens: Vec<&str> = segment.split_whitespace().collect();
        // GNU rm permutes options, so a recursive flag is recognized in ANY
        // position (`rm <in> -rf <out>` is a real out-of-workdir deletion —
        // a trailing-cluster-only scan missed it). Only a DASH-MARKED token
        // counts: a bare all-alpha operand like `results` is never a flag,
        // and a file literally named `-r` must be spelled `./-r` or
        // `rm -- -r`, where the end-of-flags marker keeps the operand parse
        // honest.
        if !tokens
            .iter()
            .any(|t| t.starts_with('-') && flag_token_is_recursive(t))
        {
            continue;
        }
        targets.extend(parse_deletion_operands(segment, cmd)?);
    }
    Ok(targets)
}

/// Whether a single `rm` argument token is a recursive-deletion flag:
/// `--recursive` (after one dash strip) or a short-flag cluster whose
/// letter set contains r/R in ANY position: -rf, -fr, -r, -R, -rfv.
fn flag_token_is_recursive(flag: &str) -> bool {
    let body = flag.strip_prefix('-').unwrap_or(flag);
    body == "-recursive"
        || (body.chars().all(|c| c.is_ascii_alphabetic()) && body.contains(['r', 'R']))
}

/// Parse the operand segment of a recursive `rm` invocation into its
/// deletion targets, failing closed on shapes that cannot be tokenized
/// reliably (shared by the flags-first and operands-first passes).
fn parse_deletion_operands(segment: &str, cmd: &str) -> Result<Vec<DeletionTarget>> {
    // Command substitution ($(...) and backticks) can smuggle arbitrary
    // text into the operand list — fail closed. Bare variable
    // expansions (`$prefix`, `${prefix}`) stay allowed: they were
    // tokenized-as-is before this extractor existed and expand to a
    // single path word in the cleanup idioms pipelines actually use.
    // Balanced *surrounding* double quotes are likewise the standard
    // defensive spelling of a single path (`rm -rf "$prefix"` in a
    // for-loop) and carry no substitution content of their own: they
    // are stripped below and the plain operand analyzed (issue #513:
    // mag's prokka cleanup `rm -rf $prefix "$prefix.fa"` tripped the
    // old blanket reject).
    if segment.contains("$(") || segment.contains('`') {
        return Err(OxoFlowError::Validation {
            message: format!(
                "Shell command blocked: unparseable recursive deletion in '{}'",
                cmd
            ),
            rule: None,
            suggestion: Some(
                "Recursive deletions must be plainly spelled out; remove substitution from \
                     rm operands, or use a script file instead"
                    .to_string(),
            ),
        });
    }
    let mut quote_count = segment.matches('"').count();
    let mut apostrophes = segment.matches('\'').count();
    // #637: the `trap 'rm -rf "$dir"' EXIT` cleanup idiom leaves the trap
    // string's closing apostrophe at the END of the last captured operand
    // — the segment regex stops at whitespace, not at the outer quote
    // boundary, so the stray quote reads as unbalanced even though the
    // rm operands themselves are fine. When exactly one token ends with
    // `'` and dropping that trailing apostrophe restores even parity, it
    // is that artifact: strip it and parse the remaining operands
    // normally. Issue #1603 adds the symmetric double-quoted trap artifact
    // (`trap "rm -rf $SCRATCH" EXIT`, below). Any other unbalanced shape
    // (quote mid-token, several tokens ending in the same quote, both
    // quote kinds odd) still fails closed below.
    let mut segment = segment.to_string();
    if !apostrophes.is_multiple_of(2) && quote_count.is_multiple_of(2) {
        let tokens: Vec<&str> = segment.split_whitespace().collect();
        // `len() > 1`: a lone quote token is not a trap artifact — erasing
        // it would leave an empty operand list and silently pass.
        let stray: Vec<usize> = tokens
            .iter()
            .enumerate()
            .filter(|(_, tok)| tok.len() > 1 && tok.ends_with('\''))
            .map(|(idx, _)| idx)
            .collect();
        if let [idx] = stray[..] {
            let repaired = tokens
                .iter()
                .enumerate()
                .map(|(i, tok)| if i == idx { &tok[..tok.len() - 1] } else { tok })
                .collect::<Vec<_>>()
                .join(" ");
            segment = repaired;
            apostrophes -= 1;
        }
    }
    // Issue #1603 / symmetric of #637: `trap "rm -rf $SCRATCH" EXIT` leaves
    // the double-quoted trap string's closing quote at the END of the last
    // captured operand. When exactly one token ends with `"` and dropping
    // that trailing quote restores even parity (apostrophes already even),
    // strip it and parse the remaining operands normally. Everything else
    // stays fail-closed.
    if !quote_count.is_multiple_of(2) && apostrophes.is_multiple_of(2) {
        let tokens: Vec<&str> = segment.split_whitespace().collect();
        // `len() > 1`: never erase a lone quote token into an empty operand
        // list (fail closed instead).
        let stray: Vec<usize> = tokens
            .iter()
            .enumerate()
            .filter(|(_, tok)| tok.len() > 1 && tok.ends_with('"'))
            .map(|(idx, _)| idx)
            .collect();
        if let [idx] = stray[..] {
            let repaired = tokens
                .iter()
                .enumerate()
                .map(|(i, tok)| if i == idx { &tok[..tok.len() - 1] } else { tok })
                .collect::<Vec<_>>()
                .join(" ");
            segment = repaired;
            quote_count -= 1;
        }
    }
    if !quote_count.is_multiple_of(2) || !apostrophes.is_multiple_of(2) {
        return Err(OxoFlowError::Validation {
            message: format!(
                "Shell command blocked: unparseable recursive deletion in '{}'",
                cmd
            ),
            rule: None,
            suggestion: Some(
                "Recursive deletions must be plainly spelled out: quote each rm operand \
                     individually and keep quote pairs balanced — a stray apostrophe or stray \
                     double quote (e.g. from a trap 'rm ...' or trap \"rm ...\" SIGNAL string) \
                     leaves the operands unparseable; or use a script file instead"
                    .to_string(),
            ),
        });
    }
    // A segment whose quote pairs enclose MULTIPLE operands
    // (`rm -rf "a b" c`) still defeats whitespace tokenization: the
    // shell sees 2 operands, a naive split sees 3. Only the form where
    // every operand is individually fully quoted (or bare) is safe to
    // split: `rm -rf $prefix "$prefix.fa"` → [$prefix, $prefix.fa].
    // Any quote that survives wrapper-stripping (interior quotes,
    // multi-operand groups) fails closed below.
    let unquoted = strip_surrounding_quote_pairs(&segment);
    if unquoted.contains('"') || unquoted.contains('\'') {
        return Err(OxoFlowError::Validation {
            message: format!(
                "Shell command blocked: unparseable recursive deletion in '{}'",
                cmd
            ),
            rule: None,
            suggestion: Some(
                "Quote each rm operand individually (\"$dir/file a\" spans one operand); \
                     or use a script file instead"
                    .to_string(),
            ),
        });
    }
    let mut operands = Vec::new();
    for operand in unquoted.split_whitespace() {
        if operand.starts_with('-') {
            continue; // flags among the operands (either spelling)
        }
        operands.push(DeletionTarget {
            target: operand.to_string(),
        });
    }
    Ok(operands)
}

/// Remove quote characters that PAIR UP as full operand wrappers.
///
/// Iteratively strips balanced quote pairs around whitespace-separated
/// operands: `"$prefix" "$prefix.fa"` → `$prefix $prefix.fa`. An interior
/// quote that isn't a full-operand wrapper (e.g. `a"b c"d`) survives —
/// the caller detects the resulting whitespace-shape change and fails
/// closed on it.
fn strip_surrounding_quote_pairs(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for tok in segment.split_whitespace() {
        let mut t = tok;
        loop {
            let wrapped = (t.starts_with('"') && t.ends_with('"') && t.len() >= 2)
                || (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2);
            if wrapped {
                t = &t[1..t.len() - 1];
            } else {
                break;
            }
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(t);
    }
    out
}

/// Resolve symlinks for the longest existing prefix of `path` and append the
/// not-yet-created tail lexically. Lets an absolute in-workdir cleanup target
/// spelled through a symlinked ancestor (`/var/...` vs `/private/var/...`)
/// compare equal to the workdir without failing closed on a nonexistent tail.
fn canonical_with_missing_tail(path: &Path) -> std::path::PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let mut existing = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return path.to_path_buf();
        };
        tail.push(name.to_os_string());
        existing.pop();
    }
    let mut resolved = std::fs::canonicalize(&existing).unwrap_or(existing);
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    resolved
}

/// A `$HOME`/`${HOME}` reference inside a deletion operand. The `regex`
/// crate has no lookahead, so the reference is matched by CONSUMING the
/// boundary — the trailing capture (group 1) is the optional closing brace
/// plus one non-identifier character (or end of text) — and the
/// substitution re-emits it after the resolved home value. `$HOMEDIR` does
/// not match: `D` is an identifier character, so no boundary is available
/// and the whole match fails.
static HOME_REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$[{]?HOME[}]?([^A-Za-z0-9_]|$)").expect("static regex"));

/// An in-command variable binding usable to resolve a deletion operand: the
/// start of the command, a separator (`;`, `&`, `|`, `(`), or an
/// `export`/`env` prefix, then `NAME=` and its (quoted or bare) value.
static VAR_BINDING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?:^|[;&|(]\s*|\bexport\s+|\benv\s+)([A-Za-z_][A-Za-z0-9_]*)=(?:"([^"]*)"|'([^']*)'|([^\s;&|)]*))"#,
    )
    .expect("static regex")
});

/// Resolve one operand variable reference to a provable literal value,
/// following shell precedence: a command-scoped binding (`HOME=... rm ...`,
/// or an earlier `name=...` assignment — the LAST binding wins, as in a
/// shell env-prefix list) beats the validation process's environment, which
/// mirrors what rule shells inherit (`HOME` is always injected; other names
/// only via declared `envvars`). Returns `None` — unprovable, callers fail
/// closed or warn — when the name is neither bound in the command nor
/// present in the environment, or when the bound value itself expands
/// (`$`, backtick, tilde) so no literal path can be derived here.
fn provable_operand_value(cmd: &str, name: &str) -> Option<String> {
    let mut bound: Option<String> = None;
    for caps in VAR_BINDING.captures_iter(cmd) {
        if caps.get(1).map(|m| m.as_str()) != Some(name) {
            continue;
        }
        bound = Some(
            caps.get(2)
                .or_else(|| caps.get(3))
                .map_or_else(|| caps.get(4).map_or("", |m| m.as_str()), |m| m.as_str())
                .to_string(),
        );
    }
    let value = bound.or_else(|| std::env::var(name).ok())?;
    if value.contains('$') || value.contains('`') || value.starts_with('~') {
        return None;
    }
    Some(value)
}

/// Operand variables referenced but not provably resolvable for this
/// command (deduplicated, first-occurrence order): the issue #1682 residual
/// — envvars-sourced or typoed names the heuristic allows but cannot verify.
fn unprovable_operand_variables(cmd: &str, targets: &[DeletionTarget]) -> Vec<String> {
    static VAR_NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\$[{]?([A-Za-z_][A-Za-z0-9_]*)").expect("static regex"));
    let mut seen = std::collections::HashSet::new();
    let mut unprovable = Vec::new();
    for target in targets {
        if HOME_REFERENCE.is_match(&target.target) {
            continue; // resolved (or blocked) by the classifier
        }
        for caps in VAR_NAME.captures_iter(&target.target) {
            let name = &caps[1];
            if provable_operand_value(cmd, name).is_none() && seen.insert(name.to_string()) {
                unprovable.push(name.to_string());
            }
        }
    }
    unprovable
}

/// Resolve a deletion operand to its effective path string: tilde
/// expansion and `$HOME`/`${HOME}` resolution (issue #1682 — a command-
/// scoped binding wins over the execution environment, mirroring shell
/// precedence). Returns `None` when the operand cannot be resolved to a
/// provable literal path (`~user` forms, unset `HOME`, a binding whose
/// value itself expands) — callers fail CLOSED on `None`.
fn resolve_operand_path(target: &str, cmd: &str) -> Option<String> {
    // `~`/`~/...` expand to home; `~user` needs a passwd lookup we never
    // do here — fail closed rather than treating it as a relative path.
    if target.starts_with('~') && !(target == "~" || target.starts_with("~/")) {
        return None;
    }
    // Tilde paths expand to home — never inside the run workdir unless the
    // workdir itself lives under home AND the target descends into it; the
    // path-form classification below decides that. `~` alone is home itself.
    let mut expanded = if target == "~" || target.starts_with("~/") {
        match std::env::var("HOME") {
            Ok(home) => target.replacen('~', &home, 1),
            Err(_) => return None,
        }
    } else {
        target.to_string()
    };

    // Issue #1682: a `$HOME`/`${HOME}` reference expands AT EXECUTION to an
    // absolute path that is almost never the run workdir — the literal
    // string is not relative to the shell cwd and must not classify as one.
    if HOME_REFERENCE.is_match(&expanded) {
        let home = provable_operand_value(cmd, "HOME")?;
        expanded = HOME_REFERENCE
            .replace_all(&expanded, |caps: &regex::Captures| {
                format!("{}{}", home, caps.get(1).map_or("", |m| m.as_str()))
            })
            .into_owned();
    }
    Some(expanded)
}

/// Lexical + canonical containment of an ABSOLUTE resolved operand under
/// `root`. Covers paths that don't exist yet (fresh root) and
/// symlinked-ancestor spellings (/var vs /private/var) by resolving the
/// longest existing prefix on BOTH sides. Relative paths are the caller's
/// frame, not the root's — always `false` here.
fn operand_under_root(expanded: &str, root: &Path) -> bool {
    let path = Path::new(expanded);
    if !path.is_absolute() {
        return false;
    }
    let canonical_root = canonical_with_missing_tail(root);
    let canonical_target = canonical_with_missing_tail(path);
    if path.starts_with(&canonical_root)
        || path.starts_with(root)
        || canonical_target.starts_with(&canonical_root)
    {
        // Reject a trailing `..` escape like `<root>/../elsewhere`.
        if expanded.contains("/../") || expanded.ends_with("/..") {
            return false;
        }
        // A root-internal lexical path may TRAVERSE an existing symlink
        // whose target sits outside the root (`ln -s / $ROOT/l` then
        // `rm -rf $ROOT/l/etc`): canonical_target resolves that outside
        // and fails closed. A nonexistent tail under a symlinked root
        // ancestor resolves back inside and is allowed.
        return canonical_target.starts_with(&canonical_root);
    }
    false
}

/// Classify an absolute deletion target against the run workdir.
///
/// Returns `true` when the target resolves INSIDE `workdir` (deletion of
/// the rule's own outputs is a legitimate cleanup idiom), `false` when it
/// points anywhere else. Unresolvable targets fail CLOSED (blocked).
fn deletion_target_in_workdir(target: &str, cmd: &str, workdir: &Path) -> bool {
    let Some(expanded) = resolve_operand_path(target, cmd) else {
        return false;
    };
    let path = Path::new(&expanded);
    if !path.is_absolute() {
        // Relative targets resolve against the shell cwd (the workdir or a
        // scratch dir inside it), so they are inside by construction — and
        // the category regexes never matched them anyway.
        return true;
    }
    operand_under_root(&expanded, workdir)
}

/// Workdir-aware variant of [`validate_shell_safety`] (issue #428).
///
/// Identical to the base check EXCEPT for recursive deletions
/// (`rm -rf` / `rm -r`): a target that resolves INSIDE the run `workdir`
/// is allowed, because pipelines legitimately clean up their own outputs —
/// e.g. `rm -rf {config.out_dir}/{config.aligner}/stringtie/{sample}.ballgown`
/// with an absolute `config.out_dir` pointing under the workdir previously
/// rendered to `rm -rf /abs/...` and hard-failed mid-pipeline. Deletions
/// targeting root, home, or any path outside the workdir remain hard
/// errors, as does every other danger category.
///
/// The command must already be RENDERED (post wildcard/config expansion) —
/// callers pass the output of `render_shell_command`, so `{config.*}`
/// placeholders have become concrete paths.
#[must_use = "shell safety validation returns a Result that must be checked"]
pub fn validate_shell_safety_in_workdir(cmd: &str, workdir: &Path) -> Result<()> {
    validate_shell_safety_in_workdir_with_declared(cmd, workdir, &[])
}

/// The declared-output-root form of [`validate_shell_safety_in_workdir`]
/// (issue #1675 part 2): a deletion target outside the run workdir but
/// inside one of `declared_output_roots` is the pipeline cleaning its own
/// DECLARED output tree (an absolute, user-configured `out_dir` outside the
/// workdir) — allowed, with a warning naming the target. Every other
/// outside-workdir target stays a hard error, and unresolvable operands
/// never gain the allowance (fail closed). Callers without a declared
/// output root pass `&[]` — the strict behavior.
#[must_use = "shell safety validation returns a Result that must be checked"]
pub fn validate_shell_safety_in_workdir_with_declared(
    cmd: &str,
    workdir: &Path,
    declared_output_roots: &[std::path::PathBuf],
) -> Result<()> {
    // The extractor is authoritative: it finds EVERY rm invocation with
    // recursive flags (any spelling) and either validates all of its
    // operands against the workdir or fails closed on unparseable forms
    // (quotes, substitution). Commands with no recursive rm invocation
    // fall through to the base category checks unchanged.
    match recursive_deletion_targets(cmd) {
        Ok(targets) if targets.is_empty() => validate_shell_safety(cmd),
        Ok(targets) => {
            // The per-target verdicts below replace ONLY the
            // RECURSIVE_DELETION category — every other danger category
            // still applies to the whole command (audit #640: an in-workdir
            // `rm` used to short-circuit the remaining checks, letting
            // `rm -rf ./tmp && curl ... | sh` through).
            validate_shell_safety_categories(cmd, false)?;
            // Issue #1682 residual: an operand variable that provable
            // resolution cannot pin down (not bound in the command, or bound
            // to an expanding value) expands at execution to whatever the
            // declared `envvars`/passthrough supply — or to nothing, for a
            // typo. The heuristic allows it but flags it loudly so the
            // operator knows the target was never verified in-workdir.
            let unprovable = unprovable_operand_variables(cmd, &targets);
            if !unprovable.is_empty() {
                tracing::warn!(
                    "recursive deletion operand variables could not be resolved to a proven \
                     path ({}): not bound in the command (envvars/passthrough or typo) or \
                     bound to an expanding value — allowed, but their expansion target may \
                     lie outside the run workdir; bind them in-command or spell a literal \
                     workdir path",
                    unprovable.join(", ")
                );
            }
            for target in targets {
                if deletion_target_in_workdir(&target.target, cmd, workdir) {
                    continue;
                }
                // Issue #1675 part 2: the declared-output allowance. The
                // operand must resolve to an absolute path under one of the
                // declared roots; an unresolvable operand never qualifies.
                let allowed = declared_output_roots.iter().any(|root| {
                    resolve_operand_path(&target.target, cmd)
                        .is_some_and(|resolved| operand_under_root(&resolved, root))
                });
                if allowed {
                    tracing::warn!(
                        target = %target.target,
                        "recursive deletion outside the run workdir allowed under the \
                         declared output root (issue #1675)"
                    );
                    continue;
                }
                return Err(OxoFlowError::Validation {
                    message: format!(
                        "Shell command blocked: dangerous recursive deletion pattern detected in '{}'",
                        cmd
                    ),
                    rule: None,
                    suggestion: Some(
                        "Recursive deletions must target paths inside the run workdir or \
                             under the declared out_dir; remove dangerous shell constructs \
                             or use a script file instead"
                            .to_string(),
                    ),
                });
            }
            Ok(())
        }
        // Extraction doubles as a fail-closed gate: an rm invocation was
        // found but its operands cannot be parsed reliably — block.
        Err(e) => Err(e),
    }
}

/// The workflow's declared output root, resolved for the shell-safety
/// cleanup allowance (issue #1675 part 2): the `[config] out_dir` value,
/// `{config.*}`-expanded like every rendered path. `None` — no allowance —
/// when the value is missing, relative (it lives under the run workdir, the
/// plain gate already allows it), or resolves to the filesystem root or the
/// user's home directory (never blessed: those would widen the deletion
/// allowance to everything, defeating the #1682 guarantee).
#[must_use]
pub fn declared_output_root(config: &crate::config::WorkflowConfig) -> Option<std::path::PathBuf> {
    let raw = config.config.get("out_dir")?;
    let text = raw.as_str()?;
    let expanded = crate::config::expand_config_vars_in_path(text, &config.config);
    if expanded.is_empty() {
        return None;
    }
    let path = std::path::PathBuf::from(expanded);
    if !path.is_absolute() {
        return None;
    }
    let canonical = canonical_with_missing_tail(&path);
    if canonical == std::path::Path::new("/") {
        return None;
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
        && canonical == std::path::Path::new(&home)
    {
        return None;
    }
    Some(canonical)
}

/// Character class accepted for wildcard values when the workflow declares
/// no explicit `wildcard_constraints` entry (issue #203): letters, digits,
/// dot, underscore, dash, and path separator — the superset observed across
/// every shipped example. Anything else needs an explicit constraint.
pub const DEFAULT_WILDCARD_PATTERN: &str = r"^[A-Za-z0-9._/-]+$";

static DEFAULT_WILDCARD_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(DEFAULT_WILDCARD_PATTERN).expect("static regex"));

/// Validate wildcard VALUES before they are substituted into shell commands.
///
/// Two independent layers, per key:
///
/// 1. **Default charset (issue #203)** — values for wildcards WITHOUT an
///    explicit `wildcard_constraints` entry must match
///    [`DEFAULT_WILDCARD_PATTERN`], except that the empty string is always
///    accepted (issue #374: an empty value is a legitimate feature-off
///    sentinel such as `umi2_pattern = ""`). Pipelines that legitimately
///    need other characters declare a constraint for that wildcard (the
///    pre-existing mechanism), or set `OXO_FLOW_UNSAFE_WILDCARDS=1` to
///    relax the charset layer for the process — a one-time warning is
///    logged.
/// 2. **Substitution floor (always enforced, after the charset skip)** — no
///    `$(`, no backticks, for EVERY non-`config.*` value, including
///    constrained wildcards and unsafe-mode runs. The floor sits after the
///    constraint/unsafe-mode `continue` so a per-wildcard constraint can
///    widen the character set without re-enabling command substitution
///    (issue #276: the floor previously sat before the skip, so a
///    `sample = "^.+$"` constraint silently disabled it).
///
/// `config.*` keys that reach this function are workflow-authored defaults
/// from the trusted .oxoflow file and skip both layers, as before. CLI and
/// API config overrides cross an untrusted boundary and are rejected by
/// `apply_config_overrides` before rendering, so they never rely on this
/// skip. Per-instance wildcard values (sample names, `[[values]]` fan-out,
/// group metadata — anything a collaborator-supplied samplesheet or
/// auto-discovered filename can carry) MUST reach this function; the caller
/// merges them alongside the `config.*` map.
#[must_use = "wildcard injection validation returns a Result that must be checked"]
pub fn validate_wildcard_injection(
    wildcard_values: &HashMap<String, String>,
    declared_constraints: &HashMap<String, String>,
) -> Result<()> {
    let unsafe_mode = std::env::var("OXO_FLOW_UNSAFE_WILDCARDS").as_deref() == Ok("1");
    if unsafe_mode && !UNSAFE_WILDCARDS_WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            "OXO_FLOW_UNSAFE_WILDCARDS=1: wildcard value charset checks are relaxed \
             for this process; command-substitution values are still rejected"
        );
    }
    validate_wildcard_injection_inner(wildcard_values, declared_constraints, unsafe_mode)
}

fn validate_wildcard_injection_inner(
    wildcard_values: &HashMap<String, String>,
    declared_constraints: &HashMap<String, String>,
    unsafe_mode: bool,
) -> Result<()> {
    let injection_patterns = [
        ("$(", "command substitution"),
        ("`", "backtick substitution"),
    ];
    for (key, value) in wildcard_values {
        if key.starts_with("config.") {
            continue;
        }
        // Charset layer only applies to unconstrained wildcards.
        if declared_constraints.contains_key(key) || unsafe_mode {
            // The substitution floor is UNCONDITIONAL for non-config values
            // (docs: "rejected unconditionally — including for constrained
            // wildcards"). It must run even when the charset layer is
            // skipped — hence after this `continue`, not before it.
            for (pattern, desc) in &injection_patterns {
                if value.contains(pattern) {
                    return Err(OxoFlowError::Validation {
                        message: format!(
                            "Wildcard injection detected: {} pattern in value '{}' for key '{}'",
                            desc, value, key
                        ),
                        rule: None,
                        suggestion: Some(
                            "Sample names and other wildcard values must not contain \
                             shell command substitution; rename the value or file."
                                .to_string(),
                        ),
                    });
                }
            }
            continue;
        }
        for (pattern, desc) in &injection_patterns {
            if value.contains(pattern) {
                return Err(OxoFlowError::Validation {
                    message: format!(
                        "Wildcard injection detected: {} pattern in value '{}' for key '{}'",
                        desc, value, key
                    ),
                    rule: None,
                    suggestion: Some(
                        "Ensure sample names and file paths do not contain shell metacharacters."
                            .to_string(),
                    ),
                });
            }
        }
        // An empty value carries no metacharacters and is a legitimate
        // "disable this feature" sentinel (issue #374: e.g.
        // `umi2_pattern = ""` meaning "no second barcode pattern"). The
        // charset regex below is `+`-quantified and would reject it, so
        // accept empty explicitly — the substitution floor is trivially
        // satisfied (an empty string contains no `$(` or backtick).
        if value.is_empty() {
            continue;
        }
        if !DEFAULT_WILDCARD_RE.is_match(value) {
            return Err(OxoFlowError::Validation {
                message: format!(
                    "Wildcard '{key}' has value '{}' outside the safe default \
                     character set ({DEFAULT_WILDCARD_PATTERN})",
                    value
                ),
                rule: None,
                suggestion: Some(format!(
                    "Declare a constraint for this wildcard in `wildcard_constraints` \
                     (e.g. {key} = '^.+$' to allow anything), or set \
                     OXO_FLOW_UNSAFE_WILDCARDS=1 to accept any characters with a logged warning."
                )),
            });
        }
    }
    Ok(())
}

/// Validate that a file path does not escape the working directory
/// (path traversal prevention).
///
/// Returns `Ok(())` if the path is safe, or an error if traversal is detected.
#[must_use = "path safety validation returns a Result that must be checked"]
pub fn validate_path_safety(workdir: &Path, path: &str) -> Result<()> {
    // Canonicalize the workdir once so the containment checks below compare
    // like-for-like: on macOS `/tmp` is a symlink to `/private/tmp`, and
    // comparing a canonicalized candidate against the RAW workdir falsely
    // rejects legitimate `..` paths (audit #656). Falls back to the raw
    // path when the workdir does not exist yet.
    let canonical_workdir = workdir
        .canonicalize()
        .unwrap_or_else(|_| workdir.to_path_buf());
    // Block absolute paths outside workdir
    if path.starts_with('/') {
        let abs_path = Path::new(path);
        if !abs_path.starts_with(workdir) && !abs_path.starts_with(&canonical_workdir) {
            return Err(OxoFlowError::Validation {
                message: format!("Absolute path '{}' outside working directory", path),
                rule: None,
                suggestion: Some("Use relative paths within the workflow directory".to_string()),
            });
        }
    }

    // Block path traversal via ".."
    let resolved = workdir.join(path);
    if path.contains("..") {
        // Attempt canonicalization to see if it escapes
        if let Ok(canonical) = resolved.canonicalize() {
            if !canonical.starts_with(&canonical_workdir) {
                return Err(OxoFlowError::Validation {
                    message: format!("Path '{}' escapes the working directory", path),
                    rule: None,
                    suggestion: Some(
                        "Use relative paths within the workflow directory".to_string(),
                    ),
                });
            }
        } else {
            // Path doesn't exist yet, but contains ".." which is suspicious
            return Err(OxoFlowError::Validation {
                message: format!(
                    "Path '{}' contains '..' which may escape the working directory",
                    path
                ),
                rule: None,
                suggestion: Some("Avoid using '..' in output paths".to_string()),
            });
        }
    }
    Ok(())
}
#[cfg(test)]
mod wildcard_default_tests {
    use super::*;

    fn v(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, val)| (k.to_string(), val.to_string()))
            .collect()
    }

    #[test]
    fn default_charset_accepts_realistic_samples() {
        let vals = v(&[
            ("sample", "SRR1039508"),
            ("chr", "chr21"),
            ("path", "data/subdir/genome.fa"),
        ]);
        assert!(validate_wildcard_injection_inner(&vals, &HashMap::new(), false).is_ok());
    }

    #[test]
    fn empty_string_is_accepted_by_default_charset() {
        // Issue #374: an empty value is a legitimate feature-off sentinel
        // (e.g. `umi2_pattern = ""` = "no second barcode pattern"). It must
        // pass the default charset layer without a declared constraint.
        let vals = v(&[("umi2_pattern", ""), ("sample", "S1")]);
        assert!(validate_wildcard_injection_inner(&vals, &HashMap::new(), false).is_ok());
        // Empty stays accepted under a constraint and in unsafe mode too.
        let mut constraints = HashMap::new();
        constraints.insert("umi2_pattern".to_string(), "^.+$".to_string());
        assert!(validate_wildcard_injection_inner(&vals, &constraints, false).is_ok());
        assert!(validate_wildcard_injection_inner(&vals, &HashMap::new(), true).is_ok());
    }

    #[test]
    fn default_charset_rejects_metacharacters_and_spaces() {
        for bad in ["a; b", "x&&y", "a|b", "$(id)", "`id`", "two words", "a>b"] {
            let vals = v(&[("sample", bad)]);
            let err = validate_wildcard_injection_inner(&vals, &HashMap::new(), false)
                .err()
                .unwrap_or_else(|| panic!("'{bad}' must be rejected"));
            let msg = err.to_string();
            if bad.contains("$(") || bad.contains('`') {
                assert!(msg.contains("injection"), "{msg}");
            } else {
                assert!(msg.contains("safe default"), "{msg}");
            }
        }
    }

    #[test]
    fn explicit_constraint_overrides_default_charset() {
        let vals = v(&[("sample", "tumor / normal")]);
        let mut constraints = HashMap::new();
        constraints.insert("sample".to_string(), "^.+$".to_string());
        assert!(
            validate_wildcard_injection_inner(&vals, &constraints, false).is_ok(),
            "declared constraint governs"
        );
    }

    #[test]
    fn unsafe_mode_relaxes_charset_but_not_substitution_floor() {
        let relaxed = v(&[("sample", "two words")]);
        assert!(validate_wildcard_injection_inner(&relaxed, &HashMap::new(), true).is_ok());
        let hostile = v(&[("sample", "$(id)")]);
        assert!(validate_wildcard_injection_inner(&hostile, &HashMap::new(), true).is_err());
    }

    #[test]
    fn constrained_wildcard_still_hits_the_substitution_floor() {
        // Issue #276 Repro A: the doc promises "rejected unconditionally —
        // including for constrained wildcards", but the floor used to sit
        // BEFORE the constraint skip, so a declared `sample = "^.+$"`
        // constraint silently disabled it.
        let mut constraints = HashMap::new();
        constraints.insert("sample".to_string(), "^.+$".to_string());
        for hostile in ["x$(touch pwned.txt)", "a`touch pwned`b"] {
            let vals = v(&[("sample", hostile)]);
            let err = validate_wildcard_injection_inner(&vals, &constraints, false)
                .err()
                .unwrap_or_else(|| panic!("'{hostile}' must be rejected under a constraint"));
            assert!(err.to_string().contains("injection"), "{err}");
        }
    }

    #[test]
    fn substitution_floor_holds_in_unsafe_mode() {
        // Issue #276: OXO_FLOW_UNSAFE_WILDCARDS=1 relaxes the CHARSET layer
        // only — the floor must still reject command substitution.
        for hostile in ["x$(touch pwned.txt)", "`touch pwned`"] {
            let vals = v(&[("sample", hostile)]);
            let err = validate_wildcard_injection_inner(&vals, &HashMap::new(), true)
                .err()
                .unwrap_or_else(|| panic!("'{hostile}' must be rejected in unsafe mode"));
            assert!(err.to_string().contains("injection"), "{err}");
        }
    }
}
