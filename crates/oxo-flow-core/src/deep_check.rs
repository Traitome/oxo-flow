//! Deep pipeline health checks for `oxo-flow test --deep` (issue #64).
//!
//! `compute_deep_check` walks a raw workflow config and answers the
//! "has this pipeline rotted?" questions that validate/lint/dry-run do not:
//!
//! - **D001 (error)** — script files referenced by rules exist on disk
//!   (`script =` first token, interpreter invocations in `shell`, and
//!   explicit-path first commands). A missing file fails deterministically
//!   at run time, so it is an error.
//! - **D002 (warning)** — environment definition files exist (conda/mamba
//!   YAML, venv dirs, requirements files, `pixi.toml`).
//! - **D003 (warning)** — binaries referenced by system-backend rules are in
//!   PATH. PATH is machine-specific (HPC module systems, containers), so a
//!   missing binary is a warning, not an error.
//! - **D004 (warning)** — reference data exists: path-like `[config]` values
//!   used in commands, `reference_dir`-derived tool indexes, and
//!   `[[references]]` outputs. Data can arrive later (issue #63), so a
//!   missing path is a warning.
//! - **D005 (warning)** — biological source files are introspected against
//!   their `[types]` declarations (`crate::types`), so a header that will
//!   fail the engine's BioTypes contract (format, sort order, read-group
//!   tags, compression) is named before the run starts.
//! - **D006 (warning)** — a `[[reference_db]]` entry's declared `checksum`
//!   is verified against the reference file on disk (issue #1338). The
//!   reference is hashed with the algorithm named by the checksum's
//!   `"algo:"` prefix (`sha256:` / `md5:`), defaulting to sha256 for a bare
//!   digest; a mismatch is the silent-reproducibility failure the declared
//!   field exists to prevent. Only a local `source` path is hashed — a URL
//!   source is never fetched. An entry with no `checksum`, no `source`, a
//!   URL source, or an unexpanded placeholder reports nothing.
//!
//! All relative paths resolve against `base_dir` — the directory the
//! executor runs rules from (the workflow file's directory, or `--workdir`).
//! Checks run on the **raw** (unexpanded) config, so `{sample}` placeholders
//! remain: any path still containing `{` or `*` is skipped, mirroring
//! [`crate::readiness::compute_readiness`]. Shell parsing is deliberately
//! conservative: only the first command of each line is probed for binaries,
//! and only plain interpreter invocations (`Rscript scripts/x.R`) are scanned
//! for script paths — paths embedded in R/Python expressions are not parsed.

use crate::config::WorkflowConfig;
use crate::format::Severity;
use crate::rule::Rule;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// A single deep-check finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepFinding {
    /// Severity of the issue (D001 errors, the rest warnings).
    pub severity: Severity,
    /// Diagnostic code for programmatic handling ("D001".."D006").
    pub code: String,
    /// Human-readable message.
    pub message: String,
    /// Rule the finding relates to, when there is one.
    pub rule: Option<String>,
    /// Optional suggestion for how to fix the issue.
    pub suggestion: Option<String>,
    /// The path that was checked.
    pub path: String,
}

/// Deep-check report for a workflow.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeepCheckReport {
    /// Findings, in workflow order, deduplicated by `(code, path)`.
    pub findings: Vec<DeepFinding>,
    /// Number of error-severity findings (D001).
    pub error_count: usize,
    /// Number of warning-severity findings (D002/D003/D004/D005/D006).
    pub warning_count: usize,
    /// Whether the workflow passed (no errors).
    pub passed: bool,
    /// Script-file candidates evaluated (existing or missing).
    pub scripts_checked: usize,
    /// Environment definition candidates evaluated.
    pub envs_checked: usize,
    /// System-backend commands probed in PATH.
    pub commands_probed: usize,
    /// Reference paths evaluated.
    pub references_checked: usize,
    /// Biological input headers evaluated against BioTypeSpec contracts.
    pub biological_headers_checked: usize,
    /// Reference-database checksums actually compared against a hashed file
    /// (a declared checksum whose local file was present and hashed).
    pub reference_checksums_checked: usize,
}

/// Interpreters that announce a script path as their next plain argument.
const INTERPRETERS: &[&str] = &[
    "python",
    "python3",
    "Rscript",
    "R",
    "quarto",
    "jupyter",
    "snakemake",
    "perl",
    "ruby",
    "bash",
    "sh",
    "zsh",
    "julia",
    "nextflow",
    "miniwdl",
];

/// Interpreter flags whose following argument is inline code, not a path.
const CODE_FLAGS: &[&str] = &["-e", "-c", "--eval", "--execute", "--expression"];

/// Subcommands that sit between an interpreter and its script path.
const SUBCOMMANDS: &[&str] = &["render", "nbconvert", "run"];

/// Script file extensions recognised by the executor's interpreter map.
const SCRIPT_EXTENSIONS: &[&str] = &[
    ".py",
    ".py3",
    ".R",
    ".r",
    ".Rmd",
    ".rmd",
    ".qmd",
    ".sh",
    ".bash",
    ".pl",
    ".rb",
    ".jl",
    ".ipynb",
    ".smk",
    ".nextflow",
    ".wdl",
];

/// Characters that disqualify a token from being a plain script path
/// (quotes, parens, substitutions — the token is an expression, not a path).
const GUARD_CHARS: &[char] = &['(', ')', '\'', '"', '=', '$', '?', ';', '`'];

/// Shell builtins and coreutils that are never worth probing in PATH.
const SHELL_BUILTINS: &[&str] = &[
    "echo", "cd", "mkdir", "ls", "cat", "rm", "mv", "cp", "grep", "sed", "awk", "sort", "wc",
    "head", "tail", "cut", "paste", "find", "xargs", "chmod", "ln", "touch", "sleep", "date",
    "true", "false", "test", "export", "unset", "source", "env", "basename", "dirname", "tr",
    "uniq", "printf", "tee", "which", "pwd", "umask", "nohup", "time", "command",
];

/// Tool token → derived reference key under `reference_dir`.
const TOOL_INDEX_KEYS: &[(&str, &str)] = &[
    ("bwa-mem2", "bwamem2_index"),
    ("bwamem2", "bwamem2_index"),
    ("bwa", "bwa_index"),
    ("bowtie2", "bowtie2_index"),
    ("star", "star_index"),
    ("STAR", "star_index"),
    ("hisat2", "hisat2_index"),
    ("minimap2", "minimap2_index"),
    ("gatk", "gatk_dict"),
];

/// The one script file a rule's `script` declaration executes.
///
/// Issue #1486 (A1): the declaration is a command form, not always a bare
/// path — `python scripts/gen.py`, `bash scripts/x.sh`, and
/// `/usr/bin/env python scripts/x.py` all execute the script file after the
/// interpreter. The rule fingerprint, the workflow lock, and the plan-time
/// existence check must agree on WHICH file that is, so all three call this
/// resolver. `interpreter_script_candidates` (the D001 model) supplies the
/// script argument for interpreter-led forms; a bare first token is the
/// file itself. The executor's command builder uses [`script_invocation`]
/// (the same vocabulary with shell-aware byte spans) to anchor that token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScriptTarget {
    /// The interpreter token for an interpreter-led declaration (`python`,
    /// `bash`, `Rscript`, …); `None` for a bare script path.
    pub interpreter: Option<String>,
    /// The script-file token as declared (no interpreter, no arguments).
    pub path: String,
}

impl ScriptTarget {
    /// Whether the script file can be resolved without shell expansion: no
    /// engine placeholder/wildcard, no `$`/backtick/quote/`~` expansion, and
    /// no shell operator. A dynamic token is left alone by every consumer
    /// (no content digest, no lock pin, no existence error) — the shell
    /// resolves it at execution, so a static probe would be guessing.
    #[must_use]
    pub fn is_static(&self) -> bool {
        is_static_script_token(&self.path)
    }
}

/// Resolve the script file a `script =` declaration runs (issue #1486).
///
/// - `scripts/gen.py --arg` → `scripts/gen.py`
/// - `python scripts/gen.py` / `bash scripts/x.sh` → the argument after the
///   interpreter and its flags
/// - `/usr/bin/python3 scripts/gen.py` / `python3.11 scripts/x.py` → the
///   same, for a path-qualified or version-suffixed interpreter name
/// - `/usr/bin/env python scripts/x.py` → the same, through the `env` wrapper
/// - a form with no identifiable script argument (`python -m module`,
///   `bash -c 'inline'`) → `None` (unsupported; never hard-failed)
///
/// `/usr/bin/tool input` is NOT interpreter-led (the basename is not a known
/// interpreter): the tool path itself is the script file.
#[must_use]
pub(crate) fn script_target(declared: &str) -> Option<ScriptTarget> {
    let tokens = script_tokens(declared, false);
    let first = tokens.first()?;
    let first_word = first.raw(declared);
    if first_word.is_empty() {
        return None;
    }
    if is_interpreter_token(first_word) || is_env_wrapper(first_word) {
        let candidate = interpreter_script_candidates_with_spans(&tokens, declared, false)
            .into_iter()
            .next()?;
        let interpreter = if is_env_wrapper(first_word) {
            declared
                .split_whitespace()
                .skip(1)
                .find(|token| is_interpreter_token(token))
                .map(str::to_string)
        } else {
            Some(first_word.to_string())
        };
        return Some(ScriptTarget {
            interpreter,
            path: candidate.path,
        });
    }
    Some(ScriptTarget {
        interpreter: None,
        path: first_word.to_string(),
    })
}

/// True when `token` names a known interpreter: an exact `INTERPRETERS` name,
/// a path-qualified one (`/usr/bin/python3`, `/opt/tools/bash`), or a
/// version-suffixed known name (`python3.11`, `julia1.10`, `bash5.2`).
///
/// The suffix rule is conservative on purpose: only names the executor
/// already models are accepted, so `node20` is not guessed at (`node` is not
/// in `INTERPRETERS`) and is treated as a bare script path.
fn is_interpreter_token(token: &str) -> bool {
    let basename = token.rsplit('/').next().unwrap_or(token);
    if INTERPRETERS.contains(&basename) {
        return true;
    }
    // Strip a trailing version run (`python3.11` → `python`, `julia1.10` →
    // `julia`) and accept only a prefix the model already knows. `python3`
    // itself is matched exactly above.
    let Some(digit) = basename.find(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    let prefix = &basename[..digit];
    !prefix.is_empty() && INTERPRETERS.contains(&prefix)
}

/// `env` as a command word (bare or path-qualified, e.g. `/usr/bin/env`): an
/// interpreter wrapper, not the script itself.
fn is_env_wrapper(token: &str) -> bool {
    token.rsplit('/').next().unwrap_or(token) == "env"
}

/// A token that names a concrete file without shell expansion (issue
/// #1486): no engine placeholder, glob, `$VAR`/backtick/quote/`~` expansion,
/// or shell operator. Anything else is dynamic — resolved by the shell at
/// execution, so the engine must not statically check, fingerprint, or pin
/// it (a working `$PWD/…` workflow must not be blocked or fail closed).
fn is_static_script_token(token: &str) -> bool {
    !token.is_empty()
        && !token.chars().any(|c| {
            matches!(
                c,
                '{' | '}'
                    | '*'
                    | '?'
                    | '['
                    | ']'
                    | '$'
                    | '`'
                    | '\''
                    | '"'
                    | '~'
                    | '\\'
                    | ';'
                    | '&'
                    | '|'
                    | '<'
                    | '>'
                    | '('
                    | ')'
                    | '='
            )
        })
}

/// One word of a `script =` declaration with its byte span.
struct ScriptToken {
    span: Range<usize>,
    /// Unquoted word value (equal to the raw slice outside shell-quote mode).
    value: String,
    quoted: bool,
}

impl ScriptToken {
    fn raw<'a>(&self, text: &'a str) -> &'a str {
        text.get(self.span.clone()).unwrap_or("")
    }
}

/// Split a declaration into words.
///
/// `shell_quotes = false` keeps the historical whitespace model used by the
/// static consumers (quotes stay part of the token, so a quoted path is
/// correctly treated as dynamic). `shell_quotes = true` follows the shell's
/// word splitting: whitespace inside `'…'` / `"…"` stays in one word, the
/// quote characters are stripped, and basic backslash escapes are resolved —
/// the executor needs the shell's view to anchor the right token.
fn script_tokens(text: &str, shell_quotes: bool) -> Vec<ScriptToken> {
    if !shell_quotes {
        let mut tokens = Vec::new();
        let mut cursor = 0;
        for word in text.split_whitespace() {
            let start = text[cursor..].find(word).map_or(cursor, |o| cursor + o);
            let end = start + word.len();
            cursor = end;
            tokens.push(ScriptToken {
                span: start..end,
                value: word.to_string(),
                quoted: false,
            });
        }
        return tokens;
    }
    shell_word_tokens(text)
}

/// Shell-aware word splitter for the executor's rendered declaration:
/// whitespace separates words only outside quotes, quotes are removed from
/// `value`, and `\\` escapes the next character outside single quotes.
fn shell_word_tokens(text: &str) -> Vec<ScriptToken> {
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < text.len() {
        while i < text.len() {
            let c = text[i..].chars().next().expect("i is on a char boundary");
            if c.is_whitespace() {
                i += c.len_utf8();
            } else {
                break;
            }
        }
        if i >= text.len() {
            break;
        }
        let start = i;
        let mut value = String::new();
        let mut quoted = false;
        while i < text.len() {
            let c = text[i..].chars().next().expect("i is on a char boundary");
            if c.is_whitespace() {
                break;
            }
            match c {
                '\'' => {
                    quoted = true;
                    i += 1;
                    while i < text.len() {
                        let inner = text[i..].chars().next().expect("i is on a char boundary");
                        if inner == '\'' {
                            i += 1;
                            break;
                        }
                        value.push(inner);
                        i += inner.len_utf8();
                    }
                }
                '"' => {
                    quoted = true;
                    i += 1;
                    while i < text.len() {
                        let inner = text[i..].chars().next().expect("i is on a char boundary");
                        if inner == '"' {
                            i += 1;
                            break;
                        }
                        if inner == '\\' {
                            i += 1;
                            if i < text.len() {
                                let escaped =
                                    text[i..].chars().next().expect("i is on a char boundary");
                                match escaped {
                                    '"' | '\\' | '$' | '`' => {
                                        value.push(escaped);
                                        i += escaped.len_utf8();
                                    }
                                    '\n' => i += 1,
                                    other => {
                                        value.push('\\');
                                        value.push(other);
                                        i += other.len_utf8();
                                    }
                                }
                            }
                        } else {
                            value.push(inner);
                            i += inner.len_utf8();
                        }
                    }
                }
                '\\' => {
                    quoted = true;
                    i += 1;
                    if i < text.len() {
                        let escaped = text[i..].chars().next().expect("i is on a char boundary");
                        value.push(escaped);
                        i += escaped.len_utf8();
                    }
                }
                _ => {
                    value.push(c);
                    i += c.len_utf8();
                }
            }
        }
        tokens.push(ScriptToken {
            span: start..i,
            value,
            quoted,
        });
    }
    tokens
}

/// One interpreter-led script candidate located in a token list.
struct InterpreterScriptCandidate {
    interpreter: String,
    interpreter_span: Range<usize>,
    path: String,
    path_span: Range<usize>,
    path_quoted: bool,
}

/// Locate every interpreter-led script candidate in `tokens` (the shared
/// scanning model behind D001, E025/W045, the lock, the fingerprint, and the
/// executor's command builder). `shell_quotes` selects the static
/// whitespace/quoted-token view or the shell-aware runtime view.
fn interpreter_script_candidates_with_spans(
    tokens: &[ScriptToken],
    text: &str,
    shell_quotes: bool,
) -> Vec<InterpreterScriptCandidate> {
    let view = |token: &ScriptToken| {
        if shell_quotes {
            token.value.clone()
        } else {
            token.raw(text).to_string()
        }
    };
    let mut candidates = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let word = view(&tokens[i]);
        if !is_interpreter_token(&word) {
            i += 1;
            continue;
        }
        let interpreter_span = tokens[i].span.clone();
        i += 1;
        let mut saw_code_flag = false;
        while i < tokens.len() {
            let next = view(&tokens[i]);
            if CODE_FLAGS.contains(&next.as_str()) {
                if is_inline_code_flag(&word, &next) {
                    saw_code_flag = true;
                }
                i += 1;
            } else if SUBCOMMANDS.contains(&next.as_str()) || next.starts_with('-') {
                i += 1;
            } else {
                break;
            }
        }
        if i < tokens.len() {
            let token = &tokens[i];
            let candidate_word = view(token);
            let accepted = if shell_quotes {
                // After `-c`/`-e`, a quoted argument is inline code, never a
                // script path — even when it looks like `scripts/x.py`.
                !(saw_code_flag && token.quoted) && is_script_candidate_value(&candidate_word)
            } else {
                is_script_candidate(&candidate_word)
            };
            if accepted {
                candidates.push(InterpreterScriptCandidate {
                    interpreter: word.clone(),
                    interpreter_span: interpreter_span.clone(),
                    path: if shell_quotes {
                        token.value.clone()
                    } else {
                        candidate_word
                    },
                    path_span: token.span.clone(),
                    path_quoted: token.quoted,
                });
            }
        }
        i += 1;
    }
    candidates
}

/// True when an unquoted token can be an interpreter's script-path argument
/// at runtime: the same conservative shape as [`is_script_candidate`], but
/// evaluated after the shell has removed quoting.
fn is_script_candidate_value(token: &str) -> bool {
    if token.is_empty() || token.contains('{') || token.contains('*') {
        return false;
    }
    if GUARD_CHARS.iter().any(|c| token.contains(*c)) {
        return false;
    }
    token.contains('/') || SCRIPT_EXTENSIONS.iter().any(|ext| token.ends_with(ext))
}

/// True when `flag` takes inline code for `interpreter` (rather than being a
/// shell option such as `bash -e` errexit). Keeps the runtime parser from
/// mistaking a quoted script path after `bash -e` for inline code while still
/// rejecting `bash -c 'scripts/x.py'` and `perl -e 'scripts/x.pl'`.
fn is_inline_code_flag(interpreter: &str, flag: &str) -> bool {
    let basename = interpreter.rsplit('/').next().unwrap_or(interpreter);
    if matches!(basename, "bash" | "sh" | "zsh") {
        flag == "-c"
    } else {
        CODE_FLAGS.contains(&flag)
    }
}

/// The runtime view of a rendered `script =` declaration (issue #1623).
///
/// Mirrors [`ScriptTarget`] for the executor, but uses shell-aware word spans
/// so only the script-path token is anchored to the workflow root while the
/// interpreter prefix (including `/usr/bin/env`), flags, and arguments stay
/// byte-identical.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScriptInvocation {
    /// Interpreter token that invokes the script: the first token for a direct
    /// form, or the interpreter after `env` for an env-wrapped form.
    pub interpreter: Option<String>,
    /// Byte span of that interpreter token for an explicit override.
    pub interpreter_span: Option<Range<usize>>,
    /// Unquoted script-path token (the file the declaration executes).
    pub path: String,
    /// Byte span of the script-path token in the declaration.
    pub path_span: Range<usize>,
    /// Whether the script-path token carried shell quotes.
    pub quoted: bool,
}

/// Parse a rendered `script =` declaration the way the shell will split it.
///
/// Returns `None` for a declaration with no identifiable script file
/// (`python -m module`, inline `bash -c '…'`) or an empty declaration; the
/// executor then leaves the command exactly as written for the shell.
#[must_use]
pub(crate) fn script_invocation(declared: &str) -> Option<ScriptInvocation> {
    let tokens = script_tokens(declared, true);
    let first = tokens.first()?;
    if first.value.is_empty() {
        return None;
    }
    if is_interpreter_token(&first.value) || is_env_wrapper(&first.value) {
        let candidate = interpreter_script_candidates_with_spans(&tokens, declared, true)
            .into_iter()
            .next()?;
        let env_wrapped = is_env_wrapper(&first.value);
        return Some(ScriptInvocation {
            interpreter: Some(if env_wrapped {
                candidate.interpreter
            } else {
                first.value.clone()
            }),
            interpreter_span: Some(if env_wrapped {
                candidate.interpreter_span
            } else {
                first.span.clone()
            }),
            path: candidate.path,
            path_span: candidate.path_span,
            quoted: candidate.path_quoted,
        });
    }
    Some(ScriptInvocation {
        interpreter: None,
        interpreter_span: None,
        path: first.value.clone(),
        path_span: first.span.clone(),
        quoted: first.quoted,
    })
}

/// The declared script file of `rule` that does not exist under `base_dir`
/// (issue #1486 E2), or `None` when the rule declares no script, the
/// declaration names no statically identifiable file (`python -m module`,
/// `$PWD/scripts/x.sh`, `~/scripts/x.sh`, a wildcard/placeholder), or the
/// file exists.
///
/// A `scratch = true` rule is exempt: its relative scripts anchor to the run
/// workdir (executor semantics), which a plan-time check cannot know.
#[must_use]
pub(crate) fn missing_script_file(
    rule: &Rule,
    vars: &HashMap<String, String>,
    base_dir: &Path,
) -> Option<(String, PathBuf)> {
    let script = rule.script.as_deref()?;
    if rule.scratch {
        return None;
    }
    let target = script_target(&expand_config(script, vars))?;
    if !target.is_static() {
        return None;
    }
    let resolved = resolve_path(&target.path, base_dir);
    (!resolved.exists()).then_some((target.path, resolved))
}

/// Declared `script =` files that do not exist on disk (issue #1486 E2): the
/// plan-time companion to D001 and E019's pixi-manifest preflight.
///
/// Returns `(rule, declared path)` pairs in workflow order. Same gate stance
/// as the missing-input and pixi-manifest preflights: a rule whose `when` is
/// statically false under the current config, or whose scatter fan-out is
/// empty, cannot run this time and is not reported. Dynamic tokens and
/// interpreter-less forms are skipped by `missing_script_file`, never
/// hard-failed.
#[must_use]
pub fn missing_script_files(config: &WorkflowConfig, base_dir: &Path) -> Vec<(String, String)> {
    let vars = config_vars(config);
    let mut missing = Vec::new();
    for rule in &config.rules {
        if rule.script.is_none() {
            continue;
        }
        if rule.when.as_deref().is_some_and(|when| {
            // Same guard as lint W045's `can_never_run`: a gate mentioning a
            // wildcard/placeholder is decided per instance during expansion,
            // so validate must not skip the script check on a
            // placeholder-dependent (default-true) verdict.
            !when.contains('{')
                && !crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                    when,
                    &config.config,
                    &std::collections::HashMap::new(),
                    Some(base_dir),
                )
        }) {
            continue;
        }
        if config.scatter_fan_out_is_empty(rule) {
            continue;
        }
        if let Some((declared, _)) = missing_script_file(rule, &vars, base_dir) {
            missing.push((rule.name.clone(), declared));
        }
    }
    missing
}

/// Compute deep checks on a raw (unexpanded) workflow config.
pub fn compute_deep_check(config: &WorkflowConfig, base_dir: &Path) -> DeepCheckReport {
    compute_deep_check_with_bases(config, base_dir, base_dir)
}

/// [`compute_deep_check`] with a separate root for `script =` files (issue
/// #1486, review): a run anchors relative script paths to the workflow
/// directory whenever `--workdir` differs (`process.rs`'s
/// `build_execution_command_with_root`), while shell commands run with cwd =
/// `base_dir`. `test --deep --workdir` passes the workflow directory as
/// `script_base`, so D001 judges a script with the same base the executor
/// uses. A `scratch = true` rule is the exception: its scripts anchor to the
/// run workdir, so it keeps `base_dir`.
pub fn compute_deep_check_with_bases(
    config: &WorkflowConfig,
    base_dir: &Path,
    script_base: &Path,
) -> DeepCheckReport {
    let vars = config_vars(config);
    let mut report = DeepCheckReport::default();
    // Deduplicate by (code, path): a shared script referenced by five rules
    // is one problem, not five.
    let mut seen: HashSet<(String, String)> = HashSet::new();
    // The [config] table as plain toml values — the `when` evaluator
    // resolves `config.x` references itself and would see no bare keys
    // through deep_check's own `vars`, which carry the `config.` prefix
    // expand_config needs. (Same construction readiness makes.)
    let config_values: HashMap<String, toml::Value> = config
        .config
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    // Shell tokens of gate-passing rules — pass (b)'s derived-index probe
    // consumes these instead of re-collecting over every rule (#739).
    let mut gated_shell_tokens: HashSet<&str> = HashSet::new();

    for rule in &config.rules {
        // A rule whose `when` gate is statically false under the current
        // [config] never executes — probing its paths would report
        // findings for output that can never exist (issue #717). The
        // engine's own evaluator is the verdict (the same call readiness
        // makes). Gates referencing wildcards or `{meta.*}` columns only
        // become decidable per instance during expansion, and this check
        // walks the raw config — those keep their findings, the same
        // `{`-placeholder guard every path probe here already applies.
        if let Some(when) = rule.when.as_deref()
            && !when.contains('{')
            && !crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                when,
                &config_values,
                &std::collections::HashMap::new(),
                Some(base_dir),
            )
        {
            continue;
        }
        if let Some(shell) = rule.shell.as_deref() {
            gated_shell_tokens.extend(shell.split_whitespace());
        }
        let env = config.resolve_environment(rule);
        let env_kind = env
            .as_ref()
            .map(|e| e.selected_backend_offline(None).to_string())
            .unwrap_or_else(|| "system".to_string());

        // 1. Script files (D001, error).
        //
        // The `script =` file resolves against the workflow directory
        // whenever the run workdir differs (executor anchoring), except a
        // scratch rule, whose scripts anchor to the run workdir. Shell
        // interpreter invocations run with cwd = base_dir, so they keep the
        // run base. One shared resolver (`script_target`) decides which file
        // a declaration executes, so D001, E025/W045, the fingerprint, and
        // the lock can never disagree (issue #1486).
        let script_base = if rule.scratch { base_dir } else { script_base };
        if let Some(script) = rule.script.as_deref() {
            let expanded = expand_config(script, &vars);
            if let Some(target) = script_target(&expanded)
                && target.is_static()
            {
                check_script_path(
                    &mut report,
                    &mut seen,
                    script_base,
                    &target.path,
                    &rule.name,
                );
            }
        }
        if let Some(shell) = rule.shell.as_deref() {
            for path in interpreter_script_candidates(&expand_config(shell, &vars)) {
                check_script_path(&mut report, &mut seen, base_dir, &path, &rule.name);
            }
        }

        // 2. Environment definition files (D002, warning).
        if let Some(env) = &env {
            for (path, what) in env_file_candidates(env) {
                if !seen.insert(("D002".to_string(), path.clone())) {
                    continue;
                }
                report.envs_checked += 1;
                if !resolve_path(&path, base_dir).exists() {
                    report.findings.push(DeepFinding {
                        severity: Severity::Warning,
                        code: "D002".to_string(),
                        message: format!("{what} not found: {path}"),
                        rule: Some(rule.name.clone()),
                        suggestion: Some(
                            "ship the environment definition with the workflow repository"
                                .to_string(),
                        ),
                        path,
                    });
                    report.warning_count += 1;
                }
            }
        }

        // 3. System-backend binaries (D003, warning) and explicit-path first
        //    commands (D001). Only the first command of each line is probed —
        //    no `&&`/`|`/`;` pipeline parsing.
        if env_kind == "system"
            && let Some(shell) = rule.shell.as_deref()
        {
            for token in first_command_tokens(&expand_config(shell, &vars)) {
                if !is_resolvable_path(&token)
                    || token.contains('&')
                    || token.contains('|')
                    || SHELL_BUILTINS.contains(&token.as_str())
                    || is_env_assignment(&token)
                {
                    continue;
                }
                if token.contains('/') {
                    // Explicit path: a deterministic failure, like a script.
                    check_script_path(&mut report, &mut seen, base_dir, &token, &rule.name);
                    continue;
                }
                report.commands_probed += 1;
                let path_dirs: Vec<PathBuf> =
                    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
                if find_in_path(&token, path_dirs.iter().map(PathBuf::as_path)).is_none()
                    && seen.insert(("D003".to_string(), token.clone()))
                {
                    report.findings.push(DeepFinding {
                        severity: Severity::Warning,
                        code: "D003".to_string(),
                        message: format!("binary not found in PATH: {token}"),
                        rule: Some(rule.name.clone()),
                        suggestion: Some(
                            "install the tool or load it via the environment/module system"
                                .to_string(),
                        ),
                        path: token.clone(),
                    });
                    report.warning_count += 1;
                }
            }
        }

        // 4. Reference data (D004, warning).
        // (a) Path-like config values referenced by this rule's commands.
        // `vars` is a HashMap — sorted keys keep the findings (and the
        // report) byte-stable across runs.
        let mut var_keys: Vec<&String> = vars.keys().collect();
        var_keys.sort_unstable();
        for key in var_keys {
            let value = &vars[key];
            let placeholder = format!("{{{key}}}");
            let referenced = rule
                .shell
                .as_deref()
                .is_some_and(|s| s.contains(&placeholder))
                || rule
                    .script
                    .as_deref()
                    .is_some_and(|s| s.contains(&placeholder));
            if referenced && looks_like_path_value(value) {
                check_reference_path(&mut report, &mut seen, base_dir, value, Some(&rule.name));
            }
        }

        // 5. Biological input headers (D005, warning).
        if let Some(rule_types) = &rule.types {
            for (channel, type_name) in &rule_types.inputs {
                let matching_paths: Vec<String> = rule
                    .input
                    .iter()
                    .filter(|p| {
                        is_resolvable_path(p)
                            && (channel == "default"
                                || p.contains(channel)
                                || rule_types.inputs.len() == 1)
                    })
                    .cloned()
                    .collect();

                let expected_spec = config.types.get(type_name).cloned().or_else(|| {
                    type_name
                        .parse::<crate::types::BioFormat>()
                        .ok()
                        .map(crate::types::BioTypeSpec::new)
                });

                if let Some(spec) = expected_spec {
                    for path in matching_paths {
                        check_biological_header(
                            &mut report,
                            &mut seen,
                            base_dir,
                            &path,
                            &rule.name,
                            &spec,
                        );
                    }
                }
            }
        }
    }

    // (b) `reference_dir`-derived tool indexes for tools mentioned in shells.
    // Tokens come only from rules that passed the when-gate above (#739):
    // a gated-off rule mentioning gatk must not flag its index as missing
    // when no gate-passing rule will ever use it.
    let derived = config.derive_reference_paths();
    if !derived.is_empty() {
        for (tool, key) in TOOL_INDEX_KEYS {
            if gated_shell_tokens.contains(tool)
                && let Some(path) = derived.get(*key)
            {
                check_reference_path(&mut report, &mut seen, base_dir, path, None);
            }
        }
        if gated_shell_tokens.contains("samtools")
            && gated_shell_tokens.contains("faidx")
            && let Some(path) = derived.get("samtools_faidx")
        {
            check_reference_path(&mut report, &mut seen, base_dir, path, None);
        }
    }

    // (c) `[[references]]` build outputs.
    for reference in &config.references {
        let output = expand_config(&reference.output, &vars);
        if is_resolvable_path(&output) {
            check_reference_path(&mut report, &mut seen, base_dir, &output, None);
        }
    }

    // (d) `[[reference_db]]` declared checksums (D006, warning, issue #1338).
    // The config has no dedicated local-path field, so `source` is treated as
    // a path when it is not a URL and carries no unresolved placeholder; a URL
    // source is never fetched (no external host). Entries outside this loop's
    // reach report nothing (never a false failure).
    for db in &config.reference_databases {
        check_reference_db_checksum(&mut report, &mut seen, base_dir, db);
    }

    report.passed = report.error_count == 0;
    report
}

/// Verify one `[[reference_db]]` entry's declared `checksum` against the file
/// on disk (D006, warning). Reports only a *mismatch* (or an unreadable
/// declared file); an entry that declares no checksum, no local source, a URL
/// source, or an unresolved placeholder is silently skipped. The algorithm is
/// taken from the checksum's `"algo:"` prefix via the shared
/// [`OutputChecksumAlgorithm`](crate::executor::checkpoint::OutputChecksumAlgorithm),
/// defaulting to sha256 for a bare digest — reusing the engine's hashing path
/// so the comparison can never drift from `provenance verify` / checkpoint
/// checksums.
fn check_reference_db_checksum(
    report: &mut DeepCheckReport,
    seen: &mut HashSet<(String, String)>,
    base_dir: &Path,
    db: &crate::ReferenceDatabase,
) {
    use crate::executor::checkpoint::{OutputChecksumAlgorithm, hash_file_with_algorithm};

    let Some(declared) = db.checksum.as_deref() else {
        return;
    };
    let Some(source) = db.source.as_deref() else {
        return;
    };
    // A URL source is not a local file; hashing it would need the network,
    // which deep checks never reach.
    if source.starts_with("http://") || source.starts_with("https://") {
        return;
    }
    // Unresolved placeholders (`{sample}`, `{config.x}`) name no concrete
    // file — the same `{`-guard every path probe here applies.
    if !is_resolvable_path(source) {
        return;
    }
    let resolved = resolve_path(source, base_dir);
    // A missing file is D004's job (and the entry may legitimately arrive
    // later); a checksum over absent data is not a mismatch.
    if !resolved.is_file() {
        return;
    }
    if !seen.insert(("D006".to_string(), source.to_string())) {
        return;
    }

    // Algorithm from the declared prefix, defaulting to sha256. A supported
    // `"<algo>:<hex>"` keeps its algorithm; a bare digest is treated as
    // sha256; an unrecognised prefix is reported rather than guessed.
    let (algorithm, expected_hex) = match declared.split_once(':') {
        Some((algo, hex)) => match OutputChecksumAlgorithm::from_recorded_prefix(declared) {
            Some(a) => (a, hex.to_string()),
            None => {
                report.findings.push(DeepFinding {
                    severity: Severity::Warning,
                    code: "D006".to_string(),
                    message: format!(
                        "reference_db '{}' declares an unsupported checksum algorithm '{}'",
                        db.name, algo
                    ),
                    rule: None,
                    suggestion: Some(
                        "use a 'sha256:<hex>' or 'md5:<hex>' checksum (issue #1338)".to_string(),
                    ),
                    path: source.to_string(),
                });
                report.warning_count += 1;
                return;
            }
        },
        None => (OutputChecksumAlgorithm::Sha256, declared.to_string()),
    };

    let actual = match hash_file_with_algorithm(&resolved, algorithm) {
        Ok(recorded) => recorded,
        Err(_) => {
            report.findings.push(DeepFinding {
                severity: Severity::Warning,
                code: "D006".to_string(),
                message: format!("reference_db '{}': cannot checksum {}", db.name, source),
                rule: None,
                suggestion: Some("make the reference file readable and a regular file".to_string()),
                path: source.to_string(),
            });
            report.warning_count += 1;
            return;
        }
    };
    report.reference_checksums_checked += 1;

    if !actual.eq_ignore_ascii_case(&format!("{}:{}", algorithm.prefix(), expected_hex)) {
        report.findings.push(DeepFinding {
            severity: Severity::Warning,
            code: "D006".to_string(),
            message: format!(
                "reference_db '{}' checksum mismatch: declared {}, actual {}",
                db.name, declared, actual
            ),
            rule: None,
            suggestion: Some(
                "the reference file does not match the declared checksum — re-download or update `checksum`"
                    .to_string(),
            ),
            path: source.to_string(),
        });
        report.warning_count += 1;
    }
}

/// Check one script-file candidate: missing → D001 error.
fn check_script_path(
    report: &mut DeepCheckReport,
    seen: &mut HashSet<(String, String)>,
    base_dir: &Path,
    path: &str,
    rule_name: &str,
) {
    if !seen.insert(("D001".to_string(), path.to_string())) {
        return;
    }
    report.scripts_checked += 1;
    if !resolve_path(path, base_dir).exists() {
        report.findings.push(DeepFinding {
            severity: Severity::Error,
            code: "D001".to_string(),
            message: format!("script file not found: {path}"),
            rule: Some(rule_name.to_string()),
            suggestion: Some("add the file to the repository or fix the path".to_string()),
            path: path.to_string(),
        });
        report.error_count += 1;
    }
}

/// Check one biological source input header: mismatch → D005 warning.
fn check_biological_header(
    report: &mut DeepCheckReport,
    seen: &mut HashSet<(String, String)>,
    base_dir: &Path,
    path: &str,
    rule_name: &str,
    spec: &crate::types::BioTypeSpec,
) {
    let resolved = resolve_path(path, base_dir);
    if !resolved.is_file() {
        return;
    }
    report.biological_headers_checked += 1;
    if let Err(violations) = crate::types::introspect_path_with_spec(&resolved, spec) {
        for v in violations {
            if !seen.insert((
                "D005".to_string(),
                format!("{}:{}:{}", path, v.code, v.message),
            )) {
                continue;
            }
            report.findings.push(DeepFinding {
                severity: Severity::Warning,
                code: "D005".to_string(),
                message: format!(
                    "biological header contract mismatch for '{path}': {}",
                    v.message
                ),
                rule: Some(rule_name.to_string()),
                suggestion: v.suggestion,
                path: path.to_string(),
            });
            report.warning_count += 1;
        }
    }
}

/// Check one reference-data path: missing → D004 warning.
fn check_reference_path(
    report: &mut DeepCheckReport,
    seen: &mut HashSet<(String, String)>,
    base_dir: &Path,
    path: &str,
    rule_name: Option<&str>,
) {
    if !seen.insert(("D004".to_string(), path.to_string())) {
        return;
    }
    report.references_checked += 1;
    if !resolve_path(path, base_dir).exists() {
        report.findings.push(DeepFinding {
            severity: Severity::Warning,
            code: "D004".to_string(),
            message: format!("reference path not found: {path}"),
            rule: rule_name.map(str::to_string),
            suggestion: Some(
                "make the reference data available before running the workflow".to_string(),
            ),
            path: path.to_string(),
        });
        report.warning_count += 1;
    }
}

/// Environment definition files a rule's effective environment depends on,
/// as `(path, human-readable what)` pairs. Container images, module names,
/// and project-local prefixes are not files in the repository, so they are
/// skipped.
fn env_file_candidates(env: &crate::rule::EnvironmentSpec) -> Vec<(String, String)> {
    let mut candidates = Vec::new();
    for (spec, what) in [
        (&env.conda, "conda environment YAML"),
        (&env.mamba, "mamba environment YAML"),
    ] {
        // Bare env names are legal (`conda_env_name_from_spec` falls back to
        // the file stem); only file-like specs are repository files.
        if let Some(value) = spec
            && crate::rule::EnvironmentSpec::spec_is_file_backed(value)
        {
            candidates.push((value.clone(), what.to_string()));
        }
    }
    if let Some(value) = &env.venv {
        candidates.push((value.clone(), "venv directory".to_string()));
    }
    if let Some(value) = &env.venv_requirements {
        candidates.push((value.clone(), "venv requirements file".to_string()));
    }
    if env.pixi.is_some() {
        candidates.push(("pixi.toml".to_string(), "pixi project file".to_string()));
    }
    candidates
}

/// Map every `[config]` value to the `config.<key>` form the executor
/// resolves in commands (`{config.data_dir}` → value).
fn config_vars(config: &WorkflowConfig) -> HashMap<String, String> {
    config.config_placeholder_values()
}

/// Expand `{config.x}` placeholders (simple substitution only, mirroring
/// the executor's config expansion in paths).
fn expand_config(cmd: &str, vars: &HashMap<String, String>) -> String {
    crate::executor::checkpoint::expand_config_in_path(cmd, vars)
}

/// True when a token is a concrete, checkable path (no unresolved
/// placeholders or globs left).
fn is_resolvable_path(token: &str) -> bool {
    !token.is_empty() && !token.contains('{') && !token.contains('*')
}

/// True when a config value looks like a filesystem path rather than a
/// scalar setting or a URL.
fn looks_like_path_value(value: &str) -> bool {
    value.contains('/')
        && !value.starts_with("http://")
        && !value.starts_with("https://")
        && !value.contains('{')
        && !value.contains('*')
}

/// `{config.*}`-expanded `shell` text of `rule` (or empty when the rule
/// uses `script =` — those paths are already anchored at the workflow root
/// by the executor and need no path scanning). Shared by the D001 deep
/// check and issue #837 workdir source linking.
#[must_use]
pub fn rendered_shell_text(rule: &Rule, config: &WorkflowConfig) -> String {
    rule.shell
        .as_deref()
        .map(|shell| expand_config(shell, &config_vars(config)))
        .unwrap_or_default()
}

/// Scan a command for plain interpreter invocations (`Rscript scripts/x.R`,
/// `/usr/bin/python3 scripts/x.py`, `python3.11 scripts/x.py`) and return the
/// script-path candidates. Interpreter names are matched by basename and
/// accept a version suffix (`is_interpreter_token`); inline-code arguments
/// (`-e "...")` and flags are skipped.
pub fn interpreter_script_candidates(cmd: &str) -> Vec<String> {
    let tokens = script_tokens(cmd, false);
    interpreter_script_candidates_with_spans(&tokens, cmd, false)
        .into_iter()
        .map(|candidate| candidate.path)
        .collect()
}

/// True when a token can be a plain script path: a directory component or a
/// script extension, and none of the expression-marker guard characters.
fn is_script_candidate(token: &str) -> bool {
    if !is_resolvable_path(token) || GUARD_CHARS.iter().any(|c| token.contains(*c)) {
        return false;
    }
    token.contains('/') || SCRIPT_EXTENSIONS.iter().any(|ext| token.ends_with(ext))
}

/// True for a shell variable-assignment token (`KEY=VALUE`), which names no
/// executable. A shell that starts with an inline environment
/// (`TMPDIR=/scratch bwa mem …`) otherwise had its assignment probed as the
/// command, reporting a false D001 "script file not found" for the value's
/// path-like text.
fn is_env_assignment(token: &str) -> bool {
    match token.split_once('=') {
        Some((key, _)) => {
            !key.is_empty()
                && key
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    }
}

/// First whitespace token of each non-empty line — the command that line
/// executes.
fn first_command_tokens(cmd: &str) -> Vec<String> {
    cmd.lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_string)
        .collect()
}

/// Join a possibly-relative path onto `base_dir` (absolute paths untouched).
fn resolve_path(path: &str, base_dir: &Path) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    }
}

/// Search for an executable named `name` in the given directories.
///
/// Requires the executable bit (on Unix); takes an explicit directory
/// iterator so tests can probe a tempdir without touching the environment.
pub(crate) fn find_in_path<'a>(
    name: &str,
    dirs: impl Iterator<Item = &'a Path>,
) -> Option<PathBuf> {
    for dir in dirs {
        let exe = dir.join(name);
        if !exe.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let Ok(metadata) = exe.metadata() else {
                continue;
            };
            if metadata.permissions().mode() & 0o111 == 0 {
                continue;
            }
        }
        return Some(exe);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkflowConfig;
    use crate::format::Severity;
    use std::path::Path;

    /// Parse a TOML workflow and run deep checks against `dir` (raw config,
    /// mirroring the CLI's `WorkflowConfig::from_file`).
    fn deep_for(toml: &str, dir: &Path) -> DeepCheckReport {
        let config = WorkflowConfig::parse(toml).expect("parse workflow");
        compute_deep_check(&config, dir)
    }

    /// Minimal valid workflow header around a rules body.
    fn wf(rules: &str) -> String {
        format!(
            "[workflow]\nname = \"deep\"\nversion = \"1.0.0\"\n\
             description = \"deep check fixture\"\nauthor = \"tests\"\n\n{rules}"
        )
    }

    fn findings_of<'a>(report: &'a DeepCheckReport, code: &str) -> Vec<&'a DeepFinding> {
        report.findings.iter().filter(|f| f.code == code).collect()
    }

    // ── D001: script file existence ────────────────────────────────────────

    #[test]
    fn script_field_missing_file_reports_d001_error() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf(
            "[[rules]]\nname = \"analyze\"\noutput = [\"results/a.txt\"]\n\
             description = \"run script\"\nscript = \"scripts/analyze.py --out results/a.txt\"\n",
        );
        let report = deep_for(&toml, dir.path());
        assert_eq!(findings_of(&report, "D001").len(), 1);
        let f = &findings_of(&report, "D001")[0];
        assert_eq!(f.severity, Severity::Error);
        assert_eq!(f.rule.as_deref(), Some("analyze"));
        assert!(
            f.path.ends_with("scripts/analyze.py"),
            "path was {}",
            f.path
        );
    }

    #[test]
    fn missing_script_files_reports_absent_and_ignores_present() {
        // E2: the shared plan-time detector behind validate E025 / lint W045.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(dir.path().join("scripts/here.py"), "print('x')\n").unwrap();
        let toml = wf("[[rules]]\nname = \"missing\"\noutput = [\"a.txt\"]\n\
             script = \"scripts/absent.py --out a.txt\"\n\n\
             [[rules]]\nname = \"present\"\noutput = [\"b.txt\"]\n\
             script = \"scripts/here.py --out b.txt\"\n\n\
             [[rules]]\nname = \"interp\"\noutput = [\"c.txt\"]\n\
             script = \"python scripts/absent_interp.py --out c.txt\"\n");
        let config = WorkflowConfig::parse(&toml).unwrap();
        let missing = missing_script_files(&config, dir.path());
        assert_eq!(
            missing,
            vec![
                ("missing".to_string(), "scripts/absent.py".to_string()),
                ("interp".to_string(), "scripts/absent_interp.py".to_string()),
            ],
            "present files stay silent; a plain interpreter invocation is checked too"
        );
    }

    #[test]
    fn missing_script_files_expands_config_and_skips_placeholders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("code")).unwrap();
        std::fs::write(dir.path().join("code/gen.py"), "print('x')\n").unwrap();
        let toml = "[workflow]\nname = \"t\"\nversion = \"1.0\"\n\n[config]\n\
             scripts_dir = \"code\"\n\n\
             [[rules]]\nname = \"gen\"\noutput = [\"out.txt\"]\n\
             script = \"{config.scripts_dir}/gen.py\"\n\n\
             [[rules]]\nname = \"fan\"\noutput = [\"{sample}.txt\"]\n\
             script = \"scripts/{sample}.py\"\n";
        let config = WorkflowConfig::parse(toml).unwrap();
        assert!(
            missing_script_files(&config, dir.path()).is_empty(),
            "a config-routed present script and a per-instance placeholder are not missing"
        );
    }

    #[test]
    fn missing_script_files_respects_when_gate() {
        // Same gate stance as E019/W020: a statically gated-off rule cannot
        // run this time, so its absent script is not a plan-time error.
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[config]\nrun_qc = false\n\n\
             [[rules]]\nname = \"qc\"\nwhen = \"config.run_qc\"\n\
             output = [\"results/qc.txt\"]\nscript = \"scripts/missing_qc.py\"\n");
        let config = WorkflowConfig::parse(&toml).unwrap();
        assert!(missing_script_files(&config, dir.path()).is_empty());
    }

    #[test]
    fn script_target_resolves_bare_and_interpreter_forms() {
        let bare = script_target("scripts/gen.py --out x.txt").expect("bare path");
        assert_eq!(bare.interpreter.as_deref(), None);
        assert_eq!(bare.path, "scripts/gen.py");
        assert!(bare.is_static());

        let py = script_target("python scripts/gen.py").expect("interpreter + script");
        assert_eq!(py.interpreter.as_deref(), Some("python"));
        assert_eq!(py.path, "scripts/gen.py");

        let bash = script_target("bash scripts/x.sh").expect("bash + script");
        assert_eq!(bash.interpreter.as_deref(), Some("bash"));
        assert_eq!(bash.path, "scripts/x.sh");

        // `/usr/bin/env` is an interpreter wrapper, not the script itself.
        let env = script_target("/usr/bin/env python scripts/x.py").expect("env wrapper");
        assert_eq!(env.interpreter.as_deref(), Some("python"));
        assert_eq!(env.path, "scripts/x.py");

        // Path-qualified and version-suffixed interpreter names (review
        // finding): the script argument is the file, never the interpreter.
        let qualified =
            script_target("/usr/bin/python3 scripts/gen.py").expect("path-qualified interpreter");
        assert_eq!(qualified.interpreter.as_deref(), Some("/usr/bin/python3"));
        assert_eq!(qualified.path, "scripts/gen.py");

        let versioned =
            script_target("python3.11 scripts/x.py").expect("version-suffixed interpreter");
        assert_eq!(versioned.interpreter.as_deref(), Some("python3.11"));
        assert_eq!(versioned.path, "scripts/x.py");

        let env_versioned = script_target("/usr/bin/env python3.11 scripts/x.py")
            .expect("env + version-suffixed interpreter");
        assert_eq!(env_versioned.interpreter.as_deref(), Some("python3.11"));
        assert_eq!(env_versioned.path, "scripts/x.py");

        // A non-interpreter path-qualified tool is the script path itself,
        // and an unknown version-suffixed name (`node20`) is not guessed at.
        let tool = script_target("/usr/bin/tool input.txt").expect("bare tool path");
        assert_eq!(tool.interpreter.as_deref(), None);
        assert_eq!(tool.path, "/usr/bin/tool");
        let node = script_target("node20 scripts/x.js").expect("unknown name stays a path");
        assert_eq!(node.interpreter.as_deref(), None);
        assert_eq!(node.path, "node20");

        // No identifiable script argument: never guessed at.
        assert!(script_target("python -m missing_module").is_none());
        assert!(script_target("bash -c 'echo hi'").is_none());
        assert!(script_target("   ").is_none());
    }

    #[test]
    fn interpreter_script_candidates_accepts_qualified_and_versioned_names() {
        assert_eq!(
            interpreter_script_candidates("/usr/bin/python3 scripts/gen.py"),
            vec!["scripts/gen.py".to_string()]
        );
        assert_eq!(
            interpreter_script_candidates("python3.11 scripts/x.py"),
            vec!["scripts/x.py".to_string()]
        );
        assert!(
            interpreter_script_candidates("/usr/bin/tool input.txt").is_empty(),
            "a non-interpreter path is not a script argument"
        );
    }

    #[test]
    fn script_target_marks_shell_expanded_tokens_dynamic() {
        for declared in [
            "$PWD/scripts/gen.sh",
            "~/scripts/gen.sh",
            "scripts/{sample}.py",
            "scripts/gen*.sh",
            "\"scripts/gen.sh\"",
        ] {
            let target = script_target(declared).expect("a bare path token");
            assert!(
                !target.is_static(),
                "{declared} must be treated as dynamic (shell-expanded)"
            );
        }
        // An interpreter-led dynamic token has no static script argument at
        // all — the same "do not guess" outcome.
        assert!(script_target("python $PWD/x.py").is_none());
    }

    #[test]
    fn script_invocation_spans_match_shell_words_for_runtime_anchoring() {
        // Issue #1623: the executor anchors only the script-file token, so
        // the shared runtime parser must report exact byte spans (including
        // quoted paths with spaces) while static `script_target` keeps its
        // historical quote-is-dynamic semantics.
        let declared = "/usr/bin/env python -u 'scripts/my script.py' --out x";
        let invocation = script_invocation(declared).expect("env-wrapped invocation");
        assert_eq!(invocation.interpreter.as_deref(), Some("python"));
        assert_eq!(invocation.path, "scripts/my script.py");
        assert_eq!(
            &declared[invocation.path_span.clone()],
            "'scripts/my script.py'"
        );
        assert!(invocation.quoted);
        assert_eq!(
            &declared[invocation
                .interpreter_span
                .clone()
                .expect("interpreter span")],
            "python"
        );

        let bare_text = "scripts/x.py --arg";
        let bare = script_invocation(bare_text).expect("bare path invocation");
        assert_eq!(bare.interpreter, None);
        assert_eq!(bare.path, "scripts/x.py");
        assert_eq!(&bare_text[bare.path_span], "scripts/x.py");

        // `-c`/`-e` inline code (quoted, even if it names a .py path) and
        // `-m module` have no script file to resolve.
        for no_script in [
            "python -m module",
            "bash -c 'echo hi'",
            "bash -c 'scripts/x.py'",
            "python -c \"scripts/x.py\"",
            "   ",
        ] {
            assert!(
                script_invocation(no_script).is_none(),
                "{no_script:?} must have no executable script file"
            );
        }
        // `bash -e` is errexit, not inline code: a quoted script after it is
        // still the executed file.
        let errexit = script_invocation("bash -e 'scripts/x.sh'").expect("errexit script");
        assert_eq!(errexit.interpreter.as_deref(), Some("bash"));
        assert_eq!(errexit.path, "scripts/x.sh");
    }

    #[test]
    fn missing_script_files_skips_dynamic_and_unsupported_declarations() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf(r#"[[rules]]
name = "dollar"
output = ["a.txt"]
script = "$PWD/scripts/gen.sh"

[[rules]]
name = "home"
output = ["b.txt"]
script = "~/scripts/gen.sh"

[[rules]]
name = "module"
output = ["c.txt"]
script = "python -m missing_module"

[[rules]]
name = "wild"
output = ["d.txt"]
script = "scripts/{sample}.sh"
"#);
        let config = WorkflowConfig::parse(&toml).unwrap();
        assert!(
            missing_script_files(&config, dir.path()).is_empty(),
            "dynamic/unsupported declarations must not hard-fail"
        );
    }

    #[test]
    fn missing_script_files_skips_scratch_rules() {
        // A scratch rule's relative scripts anchor to the run workdir, which
        // a plan-time check cannot know.
        let dir = tempfile::tempdir().unwrap();
        let toml = wf(
            "[[rules]]\nname = \"scratchy\"\noutput = [\"a.txt\"]\nscratch = true\n\
             script = \"scripts/missing.sh\"\n",
        );
        let config = WorkflowConfig::parse(&toml).unwrap();
        assert!(missing_script_files(&config, dir.path()).is_empty());
    }

    #[test]
    fn deep_check_script_base_is_separate_from_command_base() {
        // Review finding: the executor anchors `script =` to the workflow
        // directory when --workdir differs, so D001 must judge it there even
        // though shell commands run from the workdir.
        let workflow_dir = tempfile::tempdir().unwrap();
        let workdir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(workflow_dir.path().join("scripts")).unwrap();
        std::fs::write(workflow_dir.path().join("scripts/x.sh"), "#!/bin/sh\n").unwrap();
        let toml =
            wf("[[rules]]\nname = \"gen\"\noutput = [\"a.txt\"]\nscript = \"scripts/x.sh\"\n");
        let config = WorkflowConfig::parse(&toml).unwrap();

        // Script in the workflow dir: D001 passes even with a different
        // workdir (the executor runs it from there).
        let report = compute_deep_check_with_bases(&config, workdir.path(), workflow_dir.path());
        assert!(findings_of(&report, "D001").is_empty(), "{report:?}");

        // Script only in the workdir: D001 fails, matching what run does.
        std::fs::remove_file(workflow_dir.path().join("scripts/x.sh")).unwrap();
        std::fs::create_dir_all(workdir.path().join("scripts")).unwrap();
        std::fs::write(workdir.path().join("scripts/x.sh"), "#!/bin/sh\n").unwrap();
        let report = compute_deep_check_with_bases(&config, workdir.path(), workflow_dir.path());
        assert_eq!(
            findings_of(&report, "D001").len(),
            1,
            "the workflow-dir script is missing even though the workdir has one: {report:?}"
        );
    }

    #[test]
    fn missing_script_files_checks_placeholder_gated_rules_like_w045() {
        // Review finding: W045 never skips a gate that mentions a wildcard
        // (its verdict is decided per instance during expansion), so E025
        // must use the same guard instead of trusting a raw-config verdict.
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[config]\nrun = false\n\n\
             [[rules]]\nname = \"gen\"\nwhen = \"config.run && {sample} == 'x'\"\n\
             output = [\"out.txt\"]\nscript = \"scripts/missing.sh\"\n");
        let config = WorkflowConfig::parse(&toml).unwrap();
        assert_eq!(
            missing_script_files(&config, dir.path()),
            vec![("gen".to_string(), "scripts/missing.sh".to_string())],
            "a placeholder-gated rule must still be script-checked by validate"
        );
    }

    #[test]
    fn when_false_rule_skips_deep_check_findings() {
        // #717: a rule whose `when` gate is statically false never runs, so
        // its missing script must not fail `test --deep` — matching run's
        // skip semantics via the engine's own evaluator.
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[config]\nrun_qc = false\n\n\
             [[rules]]\nname = \"qc\"\nwhen = \"config.run_qc\"\n\
             output = [\"results/qc.txt\"]\ndescription = \"qc step\"\n\
             script = \"scripts/missing_qc.py --out results/qc.txt\"\n\n\
             [[rules]]\nname = \"align\"\noutput = [\"results/a.txt\"]\n\
             description = \"always runs\"\n\
             script = \"scripts/missing_align.py --out results/a.txt\"\n");
        let report = deep_for(&toml, dir.path());
        let d001 = findings_of(&report, "D001");
        assert_eq!(d001.len(), 1, "{d001:?}");
        assert_eq!(d001[0].rule.as_deref(), Some("align"));
    }

    #[test]
    fn when_true_rule_keeps_deep_check_findings() {
        // A gate that passes under the current [config] changes nothing:
        // the rule runs, so its findings are real.
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[config]\nrun_qc = true\n\n\
             [[rules]]\nname = \"qc\"\nwhen = \"config.run_qc\"\n\
             output = [\"results/qc.txt\"]\ndescription = \"qc step\"\n\
             script = \"scripts/missing_qc.py --out results/qc.txt\"\n");
        let report = deep_for(&toml, dir.path());
        assert_eq!(findings_of(&report, "D001").len(), 1);
    }

    #[test]
    fn wildcard_when_keeps_deep_check_findings() {
        // A wildcard/`{meta.*}`-dependent gate is not decidable on the raw
        // config (it bakes per instance during expansion) — deep-check
        // keeps the findings rather than guessing the gate off.
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"qc\"\nwhen = \"{sample} == 'S1'\"\n\
             output = [\"results/qc.txt\"]\ndescription = \"qc step\"\n\
             script = \"scripts/missing_qc.py --out results/qc.txt\"\n");
        let report = deep_for(&toml, dir.path());
        assert_eq!(findings_of(&report, "D001").len(), 1);
    }

    #[test]
    fn gated_off_rule_tokens_do_not_trigger_derived_reference_checks() {
        // #739 pass (b): a when-gated-off rule mentioning gatk must not
        // make the derived-index probe flag the gatk dict as missing — no
        // gate-passing rule will ever use it.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        let toml = wf("[config]\nreference_dir = \"ref\"\nrun_vc = false\n\n\
             [[rules]]\nname = \"vc\"\nwhen = \"config.run_vc\"\n\
             output = [\"results/v.vcf\"]\ndescription = \"gated off\"\n\
             shell = \"gatk HaplotypeCaller -R {config.reference_dir}/genome.fa\"\n");
        let report = deep_for(&toml, dir.path());
        let d004 = findings_of(&report, "D004");
        assert!(
            d004.is_empty(),
            "gated-off rule must not emit derived D004 findings: {d004:?}"
        );
        assert_eq!(report.references_checked, 0);
    }

    #[test]
    fn script_field_existing_file_is_clean() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(dir.path().join("scripts/analyze.py"), b"x").unwrap();
        let toml = wf(
            "[[rules]]\nname = \"analyze\"\noutput = [\"results/a.txt\"]\n\
             description = \"run script\"\nscript = \"scripts/analyze.py --out results/a.txt\"\n",
        );
        let report = deep_for(&toml, dir.path());
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        assert_eq!(report.error_count, 0);
        assert!(report.passed);
        assert_eq!(report.scripts_checked, 1);
    }

    #[test]
    fn script_field_templated_path_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf(
            "[[rules]]\nname = \"analyze\"\noutput = [\"results/a.txt\"]\n\
             description = \"run script\"\nscript = \"scripts/{sample}.py --out results/a.txt\"\n",
        );
        let report = deep_for(&toml, dir.path());
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }

    #[test]
    fn script_field_config_expansion_resolves_path() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[config]\nscripts_dir = \"scripts\"\n\n\
             [[rules]]\nname = \"analyze\"\noutput = [\"results/a.txt\"]\n\
             description = \"run script\"\nscript = \"{config.scripts_dir}/analyze.py\"\n");
        let report = deep_for(&toml, dir.path());
        let d001 = findings_of(&report, "D001");
        assert_eq!(d001.len(), 1);
        assert!(d001[0].path.ends_with("scripts/analyze.py"));
    }

    // ── D001 via shell interpreter invocations ─────────────────────────────

    #[test]
    fn shell_interpreter_plain_arg_reports_d001() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf(
            "[[rules]]\nname = \"cluster\"\noutput = [\"results/c.txt\"]\n\
             description = \"run R script\"\n\
             shell = \"Rscript scripts/seurat_analysis.R --out results/c.txt\"\n",
        );
        let report = deep_for(&toml, dir.path());
        let d001 = findings_of(&report, "D001");
        assert_eq!(d001.len(), 1);
        assert!(d001[0].path.ends_with("scripts/seurat_analysis.R"));
    }

    #[test]
    fn shell_r_expression_string_is_not_flagged() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf(
            "[[rules]]\nname = \"report\"\noutput = [\"results/r.html\"]\n\
             description = \"render report\"\n\
             shell = \"Rscript -e \\\"rmarkdown::render('templates/sc_report.Rmd')\\\"\"\n",
        );
        let report = deep_for(&toml, dir.path());
        assert!(
            findings_of(&report, "D001").is_empty(),
            "{:?}",
            findings_of(&report, "D001")
        );
    }

    #[test]
    fn shell_code_flag_import_expression_is_not_flagged() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"py\"\noutput = [\"results/p.txt\"]\n\
             description = \"run python\"\n\
             shell = \"python -c \\\"import scripts.util; print(1)\\\"\"\n");
        let report = deep_for(&toml, dir.path());
        assert!(
            findings_of(&report, "D001").is_empty(),
            "{:?}",
            findings_of(&report, "D001")
        );
    }

    #[test]
    fn shell_module_invocation_is_not_flagged() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"py\"\noutput = [\"results/p.txt\"]\n\
             description = \"run python module\"\n\
             shell = \"python -m pip install --upgrade pip\"\n");
        let report = deep_for(&toml, dir.path());
        assert!(
            findings_of(&report, "D001").is_empty(),
            "{:?}",
            findings_of(&report, "D001")
        );
    }

    #[test]
    fn explicit_path_first_token_missing_reports_d001() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"run\"\noutput = [\"results/x.txt\"]\n\
             description = \"run local script\"\n\
             shell = \"./scripts/run.sh --out results/x.txt\"\n");
        let report = deep_for(&toml, dir.path());
        let d001 = findings_of(&report, "D001");
        assert_eq!(d001.len(), 1);
        assert!(d001[0].path.ends_with("./scripts/run.sh"));
    }

    #[test]
    fn inline_env_assignment_first_token_is_not_probed() {
        // `TMPDIR=/scratch bwa mem …` starts with an assignment, not a
        // command — probing it as a script path reported a false D001.
        let dir = tempfile::tempdir().unwrap();
        let toml = wf(
            "[[rules]]\nname = \"align\"\noutput = [\"results/a.bam\"]\n\
             description = \"align reads\"\n\
             shell = \"TMPDIR=/scratch bwa mem -t 4 ref.fa reads.fq > results/a.bam\"\n",
        );
        let report = deep_for(&toml, dir.path());
        assert!(
            findings_of(&report, "D001").is_empty(),
            "{:?}",
            findings_of(&report, "D001")
        );
        // The assignment must not be probed as a PATH binary either.
        assert!(findings_of(&report, "D003").is_empty());
    }

    // ── D003: system-backend binaries in PATH ──────────────────────────────

    #[test]
    fn missing_binary_reports_d003_warning() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"qc\"\noutput = [\"results/q.txt\"]\n\
             description = \"run fake tool\"\n\
             shell = \"fake_tool_for_deep_check_9f3k --in data.fq\"\n");
        let report = deep_for(&toml, dir.path());
        let d003 = findings_of(&report, "D003");
        assert_eq!(d003.len(), 1);
        assert_eq!(d003[0].severity, Severity::Warning);
        assert_eq!(report.error_count, 0);
        assert!(report.passed);
        assert_eq!(report.commands_probed, 1);
    }

    #[test]
    fn present_binary_is_clean() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"sh\"\noutput = [\"results/s.txt\"]\n\
             description = \"run shell builtin\"\n\
             shell = \"sh -c 'echo hi > results/s.txt'\"\n");
        let report = deep_for(&toml, dir.path());
        assert!(findings_of(&report, "D003").is_empty());
        assert_eq!(report.commands_probed, 1);
    }

    #[test]
    fn denylisted_commands_are_not_probed() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"prep\"\noutput = [\"results/p.txt\"]\n\
             description = \"prepare dirs\"\n\
             shell = \"mkdir -p results && echo hi > results/p.txt\"\n");
        let report = deep_for(&toml, dir.path());
        assert!(findings_of(&report, "D003").is_empty());
        assert_eq!(report.commands_probed, 0);
    }

    #[test]
    fn conda_backend_gates_binary_probe() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"qc\"\noutput = [\"results/q.txt\"]\n\
             description = \"run tool in conda env\"\n\
             shell = \"fake_tool_for_deep_check_9f3k --in data.fq\"\n\
             [rules.environment]\nconda = \"envs/qc.yaml\"\n");
        let report = deep_for(&toml, dir.path());
        assert!(findings_of(&report, "D003").is_empty());
        assert_eq!(report.commands_probed, 0);
        // The env yaml itself is still checked.
        assert_eq!(findings_of(&report, "D002").len(), 1);
    }

    // ── D002: environment definition files ─────────────────────────────────

    #[test]
    fn missing_conda_yaml_reports_d002_warning() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"qc\"\noutput = [\"results/q.txt\"]\n\
             description = \"qc step\"\nshell = \"cat data.fq > results/q.txt\"\n\
             [rules.environment]\nconda = \"envs/qc.yaml\"\n");
        let report = deep_for(&toml, dir.path());
        let d002 = findings_of(&report, "D002");
        assert_eq!(d002.len(), 1);
        assert_eq!(d002[0].severity, Severity::Warning);
        assert!(d002[0].path.ends_with("envs/qc.yaml"));
        assert_eq!(report.envs_checked, 1);
    }

    #[test]
    fn bare_conda_env_name_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"qc\"\noutput = [\"results/q.txt\"]\n\
             description = \"qc step\"\nshell = \"cat data.fq > results/q.txt\"\n\
             [rules.environment]\nconda = \"myenv\"\n");
        let report = deep_for(&toml, dir.path());
        assert!(findings_of(&report, "D002").is_empty());
    }

    #[test]
    fn missing_venv_dir_and_requirements_report_d002() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"py\"\noutput = [\"results/p.txt\"]\n\
             description = \"python step\"\nshell = \"python -c 'print(1)'\"\n\
             [rules.environment]\nvenv = \"envs/venv\"\n\
             venv_requirements = \"envs/requirements.txt\"\n");
        let report = deep_for(&toml, dir.path());
        assert_eq!(findings_of(&report, "D002").len(), 2);
        assert_eq!(report.envs_checked, 2);
    }

    #[test]
    fn pixi_env_checks_base_dir_pixi_toml() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"px\"\noutput = [\"results/p.txt\"]\n\
             description = \"pixi step\"\nshell = \"cat data.fq > results/p.txt\"\n\
             [rules.environment]\npixi = \"default\"\n");
        let report = deep_for(&toml, dir.path());
        let d002 = findings_of(&report, "D002");
        assert_eq!(d002.len(), 1);
        assert!(d002[0].path.ends_with("pixi.toml"));
    }

    #[test]
    fn docker_and_singularity_envs_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"d\"\noutput = [\"results/d.txt\"]\n\
             description = \"docker step\"\nshell = \"cat data.fq > results/d.txt\"\n\
             [rules.environment]\ndocker = \"biocontainers/bwa:0.7.17\"\n\n\
             [[rules]]\nname = \"s\"\noutput = [\"results/s.txt\"]\n\
             description = \"singularity step\"\nshell = \"cat data.fq > results/s.txt\"\n\
             [rules.environment]\nsingularity = \"docker://biocontainers/bwa:0.7.17\"\n");
        let report = deep_for(&toml, dir.path());
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }

    #[test]
    fn env_group_resolution_applies_for_binary_gate() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[env_groups.qc_env]\nconda = \"envs/qc.yaml\"\n\n\
             [[rules]]\nname = \"qc\"\nenv_group = \"qc_env\"\n\
             output = [\"results/q.txt\"]\ndescription = \"qc step\"\n\
             shell = \"fake_tool_for_deep_check_9f3k --in data.fq\"\n");
        let report = deep_for(&toml, dir.path());
        assert!(findings_of(&report, "D003").is_empty());
        assert_eq!(findings_of(&report, "D002").len(), 1);
    }

    // ── D004: reference data readiness ─────────────────────────────────────

    #[test]
    fn missing_config_reference_path_reports_d004_warning() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[config]\nreference = \"/data/refs/GRCh38/genome.fa\"\n\n\
             [[rules]]\nname = \"align\"\noutput = [\"results/a.sam\"]\n\
             description = \"align reads\"\n\
             shell = \"bwa mem {config.reference} data.fq > results/a.sam\"\n");
        let report = deep_for(&toml, dir.path());
        let d004 = findings_of(&report, "D004");
        assert_eq!(d004.len(), 1);
        assert_eq!(d004[0].severity, Severity::Warning);
        assert_eq!(d004[0].path, "/data/refs/GRCh38/genome.fa");
        assert_eq!(report.references_checked, 1);
    }

    #[test]
    fn d004_findings_follow_sorted_config_keys() {
        // The per-rule var loop iterates a HashMap; sorted keys keep the
        // report byte-stable.
        let dir = tempfile::tempdir().unwrap();
        let toml = wf(
            "[config]\nzeta_ref = \"/missing/zeta.fa\"\nalpha_ref = \"/missing/alpha.fa\"\n\n\
             [[rules]]\nname = \"align\"\noutput = [\"results/a.sam\"]\n\
             description = \"align reads\"\n\
             shell = \"tool {config.zeta_ref} {config.alpha_ref} > results/a.sam\"\n",
        );
        let report = deep_for(&toml, dir.path());
        let paths: Vec<&str> = findings_of(&report, "D004")
            .iter()
            .map(|f| f.path.as_str())
            .collect();
        assert_eq!(paths, vec!["/missing/alpha.fa", "/missing/zeta.fa"]);
    }

    #[test]
    fn non_path_and_url_config_values_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf(
            "[config]\nthreads = \"8\"\nurl = \"https://example.com/data.fa\"\n\n\
             [[rules]]\nname = \"x\"\noutput = [\"results/x.txt\"]\n\
             description = \"use config\"\n\
             shell = \"cat data.fq > results/x.txt && echo {config.threads} {config.url}\"\n",
        );
        let report = deep_for(&toml, dir.path());
        assert!(findings_of(&report, "D004").is_empty());
    }

    #[test]
    fn derived_bwa_index_checked_when_reference_dir_set() {
        let dir = tempfile::tempdir().unwrap();
        // `reference_dir` is a top-level key: it must precede the [workflow]
        // table header, or TOML scopes it under [workflow] and it is dropped.
        let toml = format!(
            "reference_dir = \"/data/refs/GRCh38\"\n\n{}",
            wf(
                "[[rules]]\nname = \"align\"\noutput = [\"results/a.sam\"]\n\
                 description = \"align reads\"\n\
                 shell = \"bwa mem genome.fa data.fq > results/a.sam\"\n",
            )
        );
        let report = deep_for(&toml, dir.path());
        let d004 = findings_of(&report, "D004");
        assert_eq!(d004.len(), 1, "{:?}", d004);
        assert_eq!(d004[0].path, "/data/refs/GRCh38/bwa/genome.fa");
    }

    #[test]
    fn reference_block_output_checked() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf(
            "[[references]]\nname = \"faidx\"\nsource = \"/data/refs/genome.fa\"\n\
             output = \"/data/refs/genome.fa.fai\"\n\
             build = \"samtools faidx /data/refs/genome.fa\"\n\n\
             [[rules]]\nname = \"x\"\noutput = [\"results/x.txt\"]\n\
             description = \"step\"\nshell = \"cat data.fq > results/x.txt\"\n",
        );
        let report = deep_for(&toml, dir.path());
        let d004 = findings_of(&report, "D004");
        assert_eq!(d004.len(), 1);
        assert_eq!(d004[0].path, "/data/refs/genome.fa.fai");
    }

    // ── dedupe and accounting ──────────────────────────────────────────────

    #[test]
    fn same_missing_path_across_rules_reports_once() {
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[[rules]]\nname = \"a\"\noutput = [\"results/a.txt\"]\n\
             description = \"step a\"\nscript = \"scripts/shared.py\"\n\n\
             [[rules]]\nname = \"b\"\noutput = [\"results/b.txt\"]\n\
             description = \"step b\"\nscript = \"scripts/shared.py\"\n");
        let report = deep_for(&toml, dir.path());
        assert_eq!(findings_of(&report, "D001").len(), 1);
    }

    // ── D006: reference-db checksum verification (issue #1338) ─────────────

    /// sha256 of `bytes`, in the engine's recorded `"sha256:<hex>"` form.
    fn sha256_record(bytes: &[u8]) -> String {
        use crate::executor::checkpoint::{OutputChecksumAlgorithm, hash_file_with_algorithm};
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("blob");
        std::fs::write(&p, bytes).unwrap();
        hash_file_with_algorithm(&p, OutputChecksumAlgorithm::Sha256).unwrap()
    }

    /// A minimal workflow with one inert rule, so the `[[reference_db]]`
    /// block stands alone (no rule-path findings interfere).
    fn wf_with_rule() -> String {
        wf("[[rules]]\nname = \"a\"\noutput = [\"results/a.txt\"]\n\
             description = \"step\"\nshell = \"cat x > results/a.txt\"\n")
    }

    #[test]
    fn refdb_correct_checksum_passes_and_is_counted() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ref.fa"), b"ACGT").unwrap();
        let checksum = sha256_record(b"ACGT");
        let toml = format!(
            "[[reference_db]]\nname = \"GRCh38\"\nsource = \"ref.fa\"\n\
             checksum = \"{checksum}\"\n\n{}",
            wf_with_rule()
        );
        let report = deep_for(&toml, dir.path());
        assert!(
            findings_of(&report, "D006").is_empty(),
            "a matching checksum must not warn: {:?}",
            findings_of(&report, "D006")
        );
        assert_eq!(report.reference_checksums_checked, 1);
    }

    #[test]
    fn refdb_wrong_checksum_reports_d006_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ref.fa"), b"REAL-CONTENT").unwrap();
        // The declared checksum is sha256 of DIFFERENT bytes -> must mismatch.
        let wrong = sha256_record(b"OTHER-CONTENT");
        let toml = format!(
            "[[reference_db]]\nname = \"dbSNP\"\nsource = \"ref.fa\"\n\
             checksum = \"{wrong}\"\n\n{}",
            wf_with_rule()
        );
        let report = deep_for(&toml, dir.path());
        let d006 = findings_of(&report, "D006");
        assert_eq!(d006.len(), 1, "{d006:?}");
        assert_eq!(d006[0].severity, Severity::Warning);
        assert!(d006[0].message.contains("mismatch"), "{}", d006[0].message);
        assert!(d006[0].message.contains("dbSNP"));
        assert_eq!(report.reference_checksums_checked, 1);
        // A mismatch is a warning: it never flips `passed`.
        assert!(report.passed);
    }

    #[test]
    fn refdb_bare_sha256_hex_is_accepted() {
        // A checksum with no "algo:" prefix is treated as sha256.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ref.fa"), b"ACGT").unwrap();
        let hex = sha256_record(b"ACGT")
            .split_once(':')
            .unwrap()
            .1
            .to_string();
        let toml = format!(
            "[[reference_db]]\nname = \"x\"\nsource = \"ref.fa\"\n\
             checksum = \"{hex}\"\n\n{}",
            wf_with_rule()
        );
        let report = deep_for(&toml, dir.path());
        assert!(findings_of(&report, "D006").is_empty());
        assert_eq!(report.reference_checksums_checked, 1);
    }

    #[test]
    fn refdb_no_checksum_or_url_source_reports_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ref.fa"), b"ACGT").unwrap();
        // (a) no checksum declared; (b) URL source (never fetched);
        // (c) no source at all.
        let toml = format!(
            "[[reference_db]]\nname = \"a\"\nsource = \"ref.fa\"\n\n\
             [[reference_db]]\nname = \"b\"\nsource = \"https://example.com/ref.fa\"\n\
             checksum = \"sha256:00\"\n\n\
             [[reference_db]]\nname = \"c\"\nchecksum = \"sha256:00\"\n\n{}",
            wf_with_rule()
        );
        let report = deep_for(&toml, dir.path());
        assert!(
            findings_of(&report, "D006").is_empty(),
            "{:?}",
            findings_of(&report, "D006")
        );
        assert_eq!(report.reference_checksums_checked, 0);
    }

    #[test]
    fn refdb_missing_local_file_reports_nothing() {
        // A declared checksum over an absent file is D004's concern (data may
        // arrive later) -- never reported as a checksum mismatch.
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            "[[reference_db]]\nname = \"x\"\nsource = \"absent.fa\"\n\
             checksum = \"sha256:00\"\n\n{}",
            wf_with_rule()
        );
        let report = deep_for(&toml, dir.path());
        assert!(findings_of(&report, "D006").is_empty());
        assert_eq!(report.reference_checksums_checked, 0);
    }

    #[test]
    fn refdb_unsupported_algorithm_reports_d006() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ref.fa"), b"ACGT").unwrap();
        let toml = format!(
            "[[reference_db]]\nname = \"x\"\nsource = \"ref.fa\"\n\
             checksum = \"sha1:00\"\n\n{}",
            wf_with_rule()
        );
        let report = deep_for(&toml, dir.path());
        let d006 = findings_of(&report, "D006");
        assert_eq!(d006.len(), 1, "{d006:?}");
        assert!(
            d006[0].message.contains("unsupported"),
            "{}",
            d006[0].message
        );
    }

    // ── find_in_path ───────────────────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn find_in_path_finds_executable_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("mytool");
        std::fs::write(&tool, b"#!/bin/sh\n").unwrap();
        let mut perms = std::fs::metadata(&tool).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&tool, perms).unwrap();

        let found = find_in_path("mytool", std::iter::once(dir.path()));
        assert_eq!(found.as_deref(), Some(tool.as_path()));
    }

    #[cfg(unix)]
    #[test]
    fn find_in_path_skips_non_executable_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notexec"), b"x").unwrap();

        assert!(find_in_path("notexec", std::iter::once(dir.path())).is_none());
    }

    #[test]
    fn find_in_path_returns_none_for_unknown_name() {
        let dir = tempfile::tempdir().unwrap();
        assert!(find_in_path("no_such_tool_xyz", std::iter::once(dir.path())).is_none());
    }

    // ── D005: biological header checks ─────────────────────────────────────

    #[test]
    fn d005_checks_biological_source_input_headers() {
        let dir = tempfile::tempdir().unwrap();
        let sam_path = dir.path().join("in.sam");
        std::fs::write(
            &sam_path,
            b"@HD	VN:1.6	SO:unsorted
@SQ	SN:chr1	LN:248956422
",
        )
        .unwrap();

        let toml = wf(r#"
            [types.sorted_bam]
            format = "bam"
            sort_order = "coordinate"
            index = "bai"

            [[rules]]
            name = "call"
            input = ["in.sam"]
            output = ["out.vcf"]
            shell = "echo out > out.vcf"
            [rules.types]
            inputs = { default = "sorted_bam" }
        "#);

        let report = deep_for(&toml, dir.path());
        assert_eq!(report.biological_headers_checked, 1);
        let d005 = findings_of(&report, "D005");
        assert!(
            !d005.is_empty(),
            "must detect format/sort/index mismatch: {:?}",
            d005
        );
        let messages: Vec<&str> = d005.iter().map(|f| f.message.as_str()).collect();
        assert!(messages.iter().any(|m| m.contains("format mismatch")));
    }
}
