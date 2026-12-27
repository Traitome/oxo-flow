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
    /// The script-file token as declared (unquoted shell word, no
    /// interpreter, no arguments).
    pub path: String,
    /// Whether the path token was shell-quoted or backslash-escaped (a
    /// literal shell word).
    pub quoted: bool,
}

impl ScriptTarget {
    /// Whether the script file can be resolved without shell expansion.
    ///
    /// A shell-quoted/escaped literal path (including spaces, parentheses,
    /// or other punctuation that would need quoting) is static; `$VAR`,
    /// backticks, engine `{...}` placeholders, and unquoted wildcards/shell
    /// operators are dynamic and left alone by every consumer (no content
    /// digest, no lock pin, no existence error) — the shell resolves them at
    /// execution.
    #[must_use]
    pub fn is_static(&self) -> bool {
        !script_path_is_dynamic(&self.path, self.quoted)
    }
}

/// True when a script-path token is shell-expanded/dynamic rather than a
/// concrete file. `$`/backtick/`{}` are dynamic even inside quotes because
/// double quotes still expand command substitution and `{...}` is engine
/// placeholder syntax; unquoted tokens keep the conservative guard set.
pub(crate) fn script_path_is_dynamic(value: &str, quoted: bool) -> bool {
    if value.is_empty() {
        return true;
    }
    if value.contains('$') || value.contains('`') || value.contains('{') || value.contains('}') {
        return true;
    }
    if quoted {
        return false;
    }
    value.starts_with('~')
        || value.chars().any(|c| {
            matches!(
                c,
                '~' | '*'
                    | '?'
                    | '['
                    | ']'
                    | '\\'
                    | '\''
                    | '"'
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
/// A path-qualified first token that shares a known interpreter's basename
/// (`scripts/R`, `scripts/env`, `scripts/bash`) is treated as a bare script
/// path unless its path looks like an interpreter location (a `bin`/`shims`
/// component or a path under `/opt`), so workflows can ship executable
/// scripts with those names without misreading their path-like arguments as
/// script files.
///
/// `/usr/bin/tool input` is NOT interpreter-led (the basename is not a known
/// interpreter): the tool path itself is the script file.
#[must_use]
pub(crate) fn script_target(declared: &str) -> Option<ScriptTarget> {
    let tokens = script_tokens(declared);
    let first = tokens.first()?;
    if first.value.is_empty() {
        return None;
    }
    let first_is_env = is_env_wrapper(&first.value);
    if is_interpreter_token(&first.value) || first_is_env {
        if first.value.contains('/') && !looks_like_interpreter_path(&first.value) {
            return Some(bare_target(first));
        }
        if let Some(scan) = scan_interpreter_invocations(&tokens).into_iter().next() {
            if let Some(script) = scan.script {
                return Some(ScriptTarget {
                    interpreter: Some(scan.interpreter),
                    path: script.path,
                    quoted: script.quoted,
                });
            }
            return None;
        }
        return None;
    }
    Some(bare_target(first))
}

/// A declaration whose first token is the script file itself.
fn bare_target(token: &ScriptToken) -> ScriptTarget {
    ScriptTarget {
        interpreter: None,
        path: token.value.clone(),
        quoted: token.quoted,
    }
}

/// True when `token` names a known interpreter: an exact `INTERPRETERS` name,
/// a path-qualified one (`/usr/bin/python3`, `/opt/tools/bash`), or a
/// version-suffixed known name (`python3.11`, `julia1.10`, `bash5.2`).
///
/// The suffix rule is conservative on purpose: only a trailing run of digits
/// and dots is accepted, so a token that bundles flags (`python3 -u`) is not
/// a pure interpreter name, and `node20` is not guessed at (`node` is not in
/// `INTERPRETERS`) and is treated as a bare script path.
pub(crate) fn is_interpreter_token(token: &str) -> bool {
    let basename = token.rsplit('/').next().unwrap_or(token);
    if INTERPRETERS.contains(&basename) {
        return true;
    }
    // Strip a trailing version run (`python3.11` → `python`, `julia1.10` →
    // `julia`) and accept only a prefix the model already knows with a
    // digits/dots suffix. `python3` itself is matched exactly above.
    let Some(digit) = basename.find(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    let prefix = &basename[..digit];
    let suffix = &basename[digit..];
    !prefix.is_empty()
        && INTERPRETERS.contains(&prefix)
        && suffix.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// Whether a token names an interpreter command at the start of a command or
/// env wrapper: a known interpreter (including a version suffix), and for a
/// path-qualified token it must look like an interpreter location rather than
/// a workflow script (`scripts/R` stays a script path).
fn is_interpreter_command_token(token: &str) -> bool {
    is_interpreter_token(token) && (!token.contains('/') || looks_like_interpreter_path(token))
}

/// Whether an `env` wrapper's command word is an interpreter (including an
/// `env -S` split-string token whose first word is one, e.g. `python3 -u`).
fn is_env_command_interpreter(value: &str) -> bool {
    shell_word_tokens(value)
        .first()
        .is_some_and(|word| is_interpreter_command_token(&word.value))
}

/// `env` as a command word (bare or path-qualified, e.g. `/usr/bin/env`): an
/// interpreter wrapper, not the script itself.
fn is_env_wrapper(token: &str) -> bool {
    token.rsplit('/').next().unwrap_or(token) == "env"
}

/// Whether a path-qualified interpreter-like token actually names an
/// interpreter binary rather than a workflow-shipped script whose basename
/// happens to match one (`scripts/R`, `scripts/env`, `scripts/bash`).
///
/// Real path-qualified interpreters live in a `bin`/`shims` component
/// (`/usr/bin/python3`, `.venv/bin/python`, `bin/Rscript`,
/// `/Users/me/.pyenv/shims/python`) or under `/opt` (`/opt/tools/bash`);
/// other paths are treated as scripts.
fn looks_like_interpreter_path(token: &str) -> bool {
    token
        .split('/')
        .any(|component| matches!(component, "bin" | "shims"))
        || token.starts_with("/opt/")
}

/// One word of a `script =` declaration with its byte span.
struct ScriptToken {
    span: Range<usize>,
    /// Exact source slice for this word (quotes/escapes included).
    raw: String,
    /// Unquoted word value (quotes removed, backslash escapes resolved).
    value: String,
    quoted: bool,
}

/// Split a declaration into shell words (used by both static resolution and
/// the executor's command builder, so quoted literal paths resolve, validate,
/// fingerprint, lock, and anchor consistently).
fn script_tokens(text: &str) -> Vec<ScriptToken> {
    shell_word_tokens(text)
}

/// Shell-aware word splitter for a rendered declaration: whitespace
/// separates words only outside quotes, quotes are removed from `value`, and
/// `\\` escapes the next character outside single quotes.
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
            raw: text[start..i].to_string(),
            value,
            quoted,
        });
    }
    tokens
}

/// Interpreter family used to consume flags that take separate values or
/// introduce inline code / modules (must-fix review #1623).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterpreterKind {
    Python,
    Perl,
    Shell,
    R,
    Ruby,
    Julia,
    Other,
}

impl InterpreterKind {
    fn from_token(token: &str) -> Self {
        let basename = token.rsplit('/').next().unwrap_or(token);
        let stem = match basename.find(|c: char| c.is_ascii_digit()) {
            Some(index) if index > 0 => &basename[..index],
            _ => basename,
        };
        match stem {
            "python" => Self::Python,
            "perl" => Self::Perl,
            "bash" | "sh" | "zsh" => Self::Shell,
            "R" | "Rscript" => Self::R,
            "ruby" => Self::Ruby,
            "julia" => Self::Julia,
            _ => Self::Other,
        }
    }

    /// Short options that consume an argument as inline code. Shell `-c`
    /// behaves differently (it is a flag; options may follow and the code is
    /// the first positional token), handled below.
    fn short_code_chars(self) -> &'static [char] {
        match self {
            Self::Python | Self::Shell => &['c'],
            Self::Perl => &['e', 'E'],
            Self::Julia => &['e', 'E'],
            Self::R | Self::Ruby => &['e'],
            Self::Other => &[],
        }
    }

    /// Short options whose value may be attached or the next token.
    fn short_value_chars(self) -> &'static [char] {
        match self {
            Self::Python => &['W', 'X'],
            Self::Perl => &['I', 'M', 'm'],
            Self::Shell => &['o', 'O'],
            Self::Ruby => &['I', 'r', 'C', 'E', 'F'],
            // Julia: -L load, -J sysimage, -t threads, -p procs,
            // -C cpu target, -H home, -O optimize level, -g debug-info level.
            Self::Julia => &['L', 'J', 't', 'p', 'C', 'H', 'O', 'g'],
            Self::R | Self::Other => &[],
        }
    }

    /// Short options that run a module instead of a script file.
    fn short_module_chars(self) -> &'static [char] {
        match self {
            Self::Python | Self::Julia => &['m'],
            _ => &[],
        }
    }

    /// Long options that consume an argument as inline code or a module entry
    /// point and therefore have no script file.
    fn long_code_flags(self) -> &'static [&'static str] {
        match self {
            Self::Julia => &["--eval", "--expression", "--print", "--module"],
            Self::R | Self::Ruby | Self::Other => &["--eval", "--expression"],
            Self::Python | Self::Perl | Self::Shell => &[],
        }
    }

    /// Long options whose value is optional and attached only
    /// (`--project=DIR`; standalone `--project` keeps the next token).
    fn long_optional_value_flags(self) -> &'static [&'static str] {
        match self {
            Self::Julia => &[
                "--project",
                "--optimize",
                "--debug-info",
                "--min-optlevel",
                "--code-coverage",
                "--track-allocation",
            ],
            _ => &[],
        }
    }

    /// Long options whose value may be attached (`--flag=value`) or the next
    /// token (`--flag value`).
    fn long_value_flags(self) -> &'static [&'static str] {
        match self {
            Self::Python => &["--check-hash-based-pycs"],
            Self::Shell => &["--rcfile", "--init-file"],
            Self::R => &["--encoding", "--default-packages", "--debugger", "--gui"],
            Self::Ruby => &[
                "--encoding",
                "--external-encoding",
                "--internal-encoding",
                "--dump",
                "--enable",
                "--disable",
                "--backtrace-limit",
                "--require",
            ],
            Self::Julia => &[
                "--threads",
                "--sysimage",
                "--cpu-target",
                "--startup-file",
                "--compiled-modules",
                "--pkgimages",
                "--depwarn",
                "--warn-overwrite",
                "--warn-scope",
                "--color",
                "--history-file",
                "--banner",
                "--home",
                "--load",
                "--procs",
                "--gcthreads",
                "--compile",
                "--inline",
                "--polly",
                "--math-mode",
                "--sysimage-native-code",
                "--handle-signals",
                "--task-metrics",
                "--code-coverage-mode",
                "--output-incremental",
                "--trace-dispatch",
                "--output-unopt-bc",
                "--output-o",
                "--output-bc",
                "--output-ji",
                "--output-asm",
                "--output-ll",
                "--heap-size-hint",
                "--check-bounds",
                "--permalloc-pkgimg",
                "--bug-report",
                "--machine-file",
                "--trace-compile",
            ],
            Self::Perl | Self::Other => &[],
        }
    }
}

/// One interpreter invocation found in a token list. `script` is `None` for
/// inline code, `python -m MODULE`, flags with no script, or a dynamic token.
struct InterpreterScan {
    interpreter: String,
    interpreter_span: Range<usize>,
    script: Option<ScriptPathCandidate>,
    /// True when the invocation is inline code or a module entry point
    /// (`bash -c`, `python -m`, `bash -e` is not), so any trailing arguments
    /// are not a script file.
    inline_or_module: bool,
    /// First token after this interpreter invocation's flags/script argument,
    /// so a shell command can continue scanning (`... && python other.py`).
    next_index: usize,
}

/// One script-path candidate token located in a token list.
struct ScriptPathCandidate {
    path: String,
    span: Range<usize>,
    quoted: bool,
    /// Set when the shell word wrapping the option was quoted as a whole
    /// (`"--file=scripts/x.R"`): runtime must escape the anchored value for
    /// that outer quote, not wrap it in quotes of its own.
    outer_quote: Option<char>,
}

fn split_long_flag(word: &str) -> (&str, bool) {
    match word.split_once('=') {
        Some((name, _)) => (name, true),
        None => (word, false),
    }
}

/// Plain `R` (not `Rscript`), including a version-suffixed `R4.4`: only plain
/// `R` accepts `--file=FILE` and `-f FILE` as the script argument; `Rscript`
/// rejects those forms.
fn is_plain_r(interpreter: &str) -> bool {
    let basename = interpreter.rsplit('/').next().unwrap_or(interpreter);
    basename == "R"
        || basename.strip_prefix('R').is_some_and(|suffix| {
            !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit() || c == '.')
        })
}

/// Locate every interpreter invocation in `tokens` (the shared scanning model
/// behind D001, E025/W045, the lock, the fingerprint, and the executor's
/// command builder).
fn scan_interpreter_invocations(tokens: &[ScriptToken]) -> Vec<InterpreterScan> {
    let mut scans = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if is_env_wrapper(&tokens[i].value) {
            if let Some(command_idx) = env_command_index(tokens, i) {
                if is_env_command_interpreter(&tokens[command_idx].value) {
                    let scan = scan_interpreter_invocation(tokens, command_idx);
                    let next = scan.next_index.max(command_idx + 1);
                    scans.push(scan);
                    i = next;
                } else {
                    i = command_idx + 1;
                }
            } else {
                i += 1;
            }
            continue;
        }
        if !is_interpreter_command_token(&tokens[i].value) {
            i += 1;
            continue;
        }
        let scan = scan_interpreter_invocation(tokens, i);
        let next = scan.next_index.max(i + 1);
        scans.push(scan);
        i = next;
    }
    scans
}

/// Index of the command word after `env` options and `NAME=VALUE` assignments.
fn env_command_index(tokens: &[ScriptToken], env_idx: usize) -> Option<usize> {
    let mut j = env_idx + 1;
    while j < tokens.len() {
        let word = tokens[j].value.as_str();
        if word == "--" {
            return (j + 1 < tokens.len()).then_some(j + 1);
        }
        if word.starts_with("--") && word.len() > 2 {
            let (name, attached) = split_long_flag(word);
            match name {
                "--unset" | "--chdir" | "--argv0" => {
                    j += if attached { 1 } else { 2 };
                }
                "--split-string" => {
                    if !attached
                        && j + 1 < tokens.len()
                        && is_env_command_interpreter(&tokens[j + 1].value)
                    {
                        return Some(j + 1);
                    }
                    j += if attached { 1 } else { 2 };
                }
                _ => j += 1,
            }
            continue;
        }
        if word.starts_with('-') && word.len() > 1 && word != "-" {
            let chars: Vec<char> = word[1..].chars().collect();
            let mut skip_next = false;
            let mut idx = 0;
            while idx < chars.len() {
                let ch = chars[idx];
                if matches!(ch, 'u' | 'C' | 'a') {
                    skip_next = idx + 1 == chars.len();
                    break;
                }
                if ch == 'S' {
                    if idx + 1 == chars.len() {
                        if j + 1 < tokens.len() && is_env_command_interpreter(&tokens[j + 1].value)
                        {
                            return Some(j + 1);
                        }
                        skip_next = true;
                    }
                    break;
                }
                idx += 1;
            }
            j += if skip_next { 2 } else { 1 };
            continue;
        }
        if is_env_assignment(word) {
            j += 1;
            continue;
        }
        return Some(j);
    }
    None
}

/// A script path supplied explicitly by an option (`R --file FILE`,
/// `R -f FILE`): it is a script file regardless of extension or directory.
fn explicit_script_candidate(token: &ScriptToken) -> Option<ScriptPathCandidate> {
    if token.value.is_empty()
        || token.value.starts_with('-')
        || script_path_is_dynamic(&token.value, token.quoted)
    {
        return None;
    }
    Some(ScriptPathCandidate {
        path: token.value.clone(),
        span: token.span.clone(),
        quoted: token.quoted,
        outer_quote: None,
    })
}

/// The script value attached to an option (`--file=scripts/real.R`) with its
/// byte span inside the raw token so runtime anchoring preserves the option
/// prefix.
fn attached_script_candidate(
    token: &ScriptToken,
    path: String,
    option_prefix: &str,
) -> Option<ScriptPathCandidate> {
    if path.is_empty() || script_path_is_dynamic(&path, token.quoted) {
        return None;
    }
    let start_in_raw = token.raw.find(option_prefix)? + option_prefix.len();
    let mut end_in_raw = token.raw.len();
    let bytes = token.raw.as_bytes();
    let outer_quote = match bytes.first().copied() {
        Some(b'"') if bytes.last().copied() == Some(b'"') => Some('"'),
        Some(b'\'') if bytes.last().copied() == Some(b'\'') => Some('\''),
        _ => None,
    };
    if outer_quote.is_some() && end_in_raw > start_in_raw {
        end_in_raw -= 1;
    }
    if start_in_raw >= end_in_raw {
        return None;
    }
    Some(ScriptPathCandidate {
        path,
        span: (token.span.start + start_in_raw)..(token.span.start + end_in_raw),
        quoted: token.quoted,
        outer_quote,
    })
}

/// Interpreter scan for R's `--file`/`-f` script option.
fn r_file_scan(
    tokens: &[ScriptToken],
    flag_idx: usize,
    attached: Option<(String, String)>,
    interpreter: String,
    interpreter_span: Range<usize>,
) -> InterpreterScan {
    let (script, next_index) = if let Some((path, prefix)) = attached {
        (
            attached_script_candidate(&tokens[flag_idx], path, &prefix),
            flag_idx + 1,
        )
    } else if let Some(token) = tokens.get(flag_idx + 1) {
        (explicit_script_candidate(token), flag_idx + 2)
    } else {
        (None, flag_idx + 1)
    };
    InterpreterScan {
        interpreter,
        interpreter_span,
        script,
        inline_or_module: false,
        next_index,
    }
}

/// Parse one interpreter invocation starting at `interp_idx`, consuming
/// flags and their values until a script candidate or an inline-code/module
/// form. The shell's `-c` cluster is the one case where options may continue
/// after the flag and the code string is the first positional token.
fn scan_interpreter_invocation(tokens: &[ScriptToken], interp_idx: usize) -> InterpreterScan {
    let interpreter = tokens[interp_idx].value.clone();
    let interpreter_span = tokens[interp_idx].span.clone();
    let kind = InterpreterKind::from_token(&interpreter);
    // An `env -S` split-string token such as `'python3 -m pkg'` carries its
    // own command words; if those select inline code or a module, trailing
    // outer arguments are arguments to it, not a script file.
    if interpreter.chars().any(char::is_whitespace) {
        let inner = shell_word_tokens(&interpreter);
        if inner.len() > 1
            && !inner[0].value.chars().any(char::is_whitespace)
            && scan_interpreter_invocation(&inner, 0).inline_or_module
        {
            return InterpreterScan {
                interpreter,
                interpreter_span,
                script: None,
                inline_or_module: true,
                next_index: interp_idx + 1,
            };
        }
    }
    let mut j = interp_idx + 1;
    let mut shell_code_mode = false;
    let mut end_options = false;
    while j < tokens.len() {
        let word = tokens[j].value.as_str();
        if !end_options {
            if word == "--" {
                end_options = true;
                j += 1;
                continue;
            }
            if word.starts_with("--") && word.len() > 2 {
                let (name, attached) = split_long_flag(word);
                if kind == InterpreterKind::R && name == "--file" {
                    if is_plain_r(&interpreter) {
                        if attached {
                            let attached_value = word
                                .split_once('=')
                                .map(|(prefix, value)| (value.to_string(), format!("{prefix}=")));
                            return r_file_scan(
                                tokens,
                                j,
                                attached_value,
                                interpreter,
                                interpreter_span,
                            );
                        }
                        // `R --file FILE` is invalid: consume the value but
                        // never treat it as the script file.
                        let consumed = if j + 1 < tokens.len() { 2 } else { 1 };
                        return InterpreterScan {
                            interpreter,
                            interpreter_span,
                            script: None,
                            inline_or_module: false,
                            next_index: j + consumed,
                        };
                    }
                    if !attached {
                        // Rscript warns about unknown --file and runs the next
                        // token as the positional script, so check/anchor it.
                        return r_file_scan(tokens, j, None, interpreter, interpreter_span);
                    }
                    // `Rscript --file=FILE` is unsupported; never a script.
                    return InterpreterScan {
                        interpreter,
                        interpreter_span,
                        script: None,
                        inline_or_module: false,
                        next_index: j + 1,
                    };
                }
                if kind.long_code_flags().contains(&name) {
                    let consumed = if attached { 1 } else { 2 };
                    return InterpreterScan {
                        interpreter,
                        interpreter_span,
                        script: None,
                        inline_or_module: true,
                        next_index: j + consumed,
                    };
                }
                if kind.long_optional_value_flags().contains(&name) {
                    // Optional value is attached only (`--project=DIR`);
                    // standalone `--project` keeps the next token.
                    j += 1;
                    continue;
                }
                if kind.long_value_flags().contains(&name) {
                    j += if attached { 1 } else { 2 };
                    continue;
                }
                j += 1;
                continue;
            }
            if word.starts_with('-') && word.len() > 1 && word != "-" {
                let chars: Vec<char> = word[1..].chars().collect();
                let mut skip_next = false;
                let mut code_consumed_in_token = false;
                let mut idx = 0;
                while idx < chars.len() {
                    let ch = chars[idx];
                    if kind == InterpreterKind::R && ch == 'f' {
                        let opt_end_in_word =
                            1 + chars[..=idx].iter().map(|c| c.len_utf8()).sum::<usize>();
                        let attached_empty = opt_end_in_word == word.len();
                        if is_plain_r(&interpreter) && attached_empty {
                            // Valid `R -f FILE`: the next token is the script.
                            return r_file_scan(tokens, j, None, interpreter, interpreter_span);
                        }
                        // `R -fFILE` and `Rscript -f...` are invalid: consume
                        // the option value (if any) without flagging a script.
                        let next_index = if attached_empty && j + 1 < tokens.len() {
                            j + 2
                        } else {
                            j + 1
                        };
                        return InterpreterScan {
                            interpreter,
                            interpreter_span,
                            script: None,
                            inline_or_module: false,
                            next_index,
                        };
                    }
                    if kind.short_code_chars().contains(&ch) {
                        if kind == InterpreterKind::Shell {
                            // `bash -c` is a mode flag: keep consuming options;
                            // the first positional token is the code string.
                            shell_code_mode = true;
                            idx += 1;
                            continue;
                        }
                        if idx + 1 == chars.len() {
                            skip_next = true;
                        }
                        code_consumed_in_token = true;
                        break;
                    }
                    if kind.short_module_chars().contains(&ch) {
                        if idx + 1 == chars.len() {
                            skip_next = true;
                        }
                        code_consumed_in_token = true;
                        break;
                    }
                    if kind.short_value_chars().contains(&ch) {
                        if idx + 1 == chars.len() {
                            skip_next = true;
                        }
                        break;
                    }
                    idx += 1;
                }
                j += if skip_next { 2 } else { 1 };
                if code_consumed_in_token {
                    return InterpreterScan {
                        interpreter,
                        interpreter_span,
                        script: None,
                        inline_or_module: true,
                        next_index: j,
                    };
                }
                continue;
            }
            if SUBCOMMANDS.contains(&word) {
                j += 1;
                continue;
            }
        }
        if shell_code_mode {
            // The command string and positional arguments follow; none is a
            // script file.
            return InterpreterScan {
                interpreter,
                interpreter_span,
                script: None,
                inline_or_module: true,
                next_index: j + 1,
            };
        }
        let token = &tokens[j];
        let script = if is_script_candidate_value(&token.value, token.quoted) {
            Some(ScriptPathCandidate {
                path: token.value.clone(),
                span: token.span.clone(),
                quoted: token.quoted,
                outer_quote: None,
            })
        } else {
            None
        };
        return InterpreterScan {
            interpreter,
            interpreter_span,
            script,
            inline_or_module: false,
            next_index: j + 1,
        };
    }
    InterpreterScan {
        interpreter,
        interpreter_span,
        script: None,
        inline_or_module: shell_code_mode,
        next_index: j,
    }
}

/// True when a token can be an interpreter's script-path argument: a shell
/// word naming a path/script extension and not a dynamic shell expression
/// (quoted literal punctuation and spaces are allowed).
fn is_script_candidate_value(token: &str, quoted: bool) -> bool {
    if script_path_is_dynamic(token, quoted) {
        return false;
    }
    token.contains('/') || SCRIPT_EXTENSIONS.iter().any(|ext| token.ends_with(ext))
}

/// The runtime view of a rendered `script =` declaration (issue #1623).
///
/// Mirrors [`ScriptTarget`] for the executor, but carries shell-aware word
/// spans so only the script-path token is anchored to the workflow root while
/// the interpreter prefix (including `/usr/bin/env`), flags, and arguments
/// stay byte-identical. `path`/`path_span` are `None` for interpreter-led
/// forms with no identifiable script file (`python -m`, inline `bash -c`, a
/// dynamic path) — the interpreter fields are still populated so an explicit
/// `interpreter =` override applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScriptInvocation {
    /// Interpreter token that invokes the script: the first token for a direct
    /// form, or the interpreter after `env` for an env-wrapped form.
    pub interpreter: Option<String>,
    /// Byte span of that interpreter token for an explicit override.
    pub interpreter_span: Option<Range<usize>>,
    /// Unquoted script-path token, when a script file is identifiable.
    pub path: Option<String>,
    /// Byte span of the script-path token in the declaration.
    pub path_span: Option<Range<usize>>,
    /// Whether the script-path token carried shell quotes.
    pub quoted: bool,
    /// Outer quote when the whole token was quoted (`"--file=scripts/x.R"`),
    /// so runtime anchoring escapes the inner value in place.
    pub outer_quote: Option<char>,
}

/// Parse a rendered `script =` declaration the way the shell will split it.
///
/// Returns `None` only for an empty declaration or a bare `env` wrapper with
/// no command; an interpreter-led form with no identifiable script file is
/// returned with `path: None` so an explicit `interpreter =` override still
/// replaces the declared interpreter token.
#[must_use]
pub(crate) fn script_invocation(declared: &str) -> Option<ScriptInvocation> {
    let tokens = script_tokens(declared);
    let first = tokens.first()?;
    if first.value.is_empty() {
        return None;
    }
    let first_is_env = is_env_wrapper(&first.value);
    if is_interpreter_token(&first.value) || first_is_env {
        if first.value.contains('/') && !looks_like_interpreter_path(&first.value) {
            return Some(bare_invocation(first));
        }
        if let Some(scan) = scan_interpreter_invocations(&tokens).into_iter().next() {
            if let Some(script) = scan.script {
                return Some(ScriptInvocation {
                    interpreter: Some(scan.interpreter),
                    interpreter_span: Some(scan.interpreter_span),
                    path: Some(script.path),
                    path_span: Some(script.span),
                    quoted: script.quoted,
                    outer_quote: script.outer_quote,
                });
            }
            return Some(ScriptInvocation {
                interpreter: Some(scan.interpreter),
                interpreter_span: Some(scan.interpreter_span),
                path: None,
                path_span: None,
                quoted: false,
                outer_quote: None,
            });
        }
        return None;
    }
    Some(bare_invocation(first))
}

/// A declaration whose first token is the script file itself.
fn bare_invocation(token: &ScriptToken) -> ScriptInvocation {
    ScriptInvocation {
        interpreter: None,
        interpreter_span: None,
        path: Some(token.value.clone()),
        path_span: Some(token.span.clone()),
        quoted: token.quoted,
        outer_quote: None,
    }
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
            // Same guard as lint W045's `can_never_run` (issue #1717): the
            // shared static probe accepts braced `{config.<key>}` operands
            // and keeps wildcard/`{meta.*}`/other placeholder-dependent
            // gates conservatively live (decided per instance at expansion).
            crate::executor::process::condition_statically_disabled(
                when,
                &config.config,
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
        // shared static probe is the verdict (same call lint/validate use,
        // issue #1717): braced `{config.<key>}` operands are resolved, while
        // gates referencing wildcards, `{meta.*}` columns or other
        // placeholders only become decidable per instance during expansion —
        // those keep their findings.
        if let Some(when) = rule.when.as_deref()
            && crate::executor::process::condition_statically_disabled(
                when,
                &config_values,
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
    let tokens = script_tokens(cmd);
    scan_interpreter_invocations(&tokens)
        .into_iter()
        .filter_map(|scan| scan.script)
        .map(|script| script.path)
        .collect()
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

        // No identifiable script argument: never guessed at — including a
        // path-qualified interpreter in module/inline/no-argument form.
        assert!(script_target("python -m missing_module").is_none());
        assert!(script_target("bash -c 'echo hi'").is_none());
        assert!(script_target("/usr/bin/python3 -m missing_module").is_none());
        assert!(script_target("/usr/bin/python3 -c 'print(1)'").is_none());
        assert!(script_target("/usr/bin/python3 $DIR/gen.py").is_none());
        assert!(script_target("/usr/bin/python3").is_none());
        assert!(script_target("   ").is_none());
    }

    #[test]
    fn script_target_consumes_interpreter_flag_values() {
        // Must-fix review #1623: flags taking a separate value must not let
        // the value be misread as the script path (or hide the real script).
        let cases = [
            (
                "python3 -X utf8 scripts/gen.py",
                "python3",
                "scripts/gen.py",
            ),
            ("python3 -Xutf8 scripts/gen.py", "python3", "scripts/gen.py"),
            ("python -W ignore scripts/x.py", "python", "scripts/x.py"),
            (
                "python -X /opt/utf8 scripts/gen.py",
                "python",
                "scripts/gen.py",
            ),
            ("perl -I lib scripts/x.pl", "perl", "scripts/x.pl"),
            ("perl -Ilib scripts/x.pl", "perl", "scripts/x.pl"),
            ("bash -o pipefail scripts/x.sh", "bash", "scripts/x.sh"),
            ("bash -euo pipefail scripts/x.sh", "bash", "scripts/x.sh"),
            ("bash -O extglob scripts/x.sh", "bash", "scripts/x.sh"),
            ("bash --rcfile rc.sh scripts/x.sh", "bash", "scripts/x.sh"),
            (
                "bash --init-file rc.sh scripts/x.sh",
                "bash",
                "scripts/x.sh",
            ),
            (
                "Rscript --encoding UTF-8 scripts/x.R",
                "Rscript",
                "scripts/x.R",
            ),
            (
                "Rscript --encoding=UTF-8 scripts/x.R",
                "Rscript",
                "scripts/x.R",
            ),
            ("R --file=scripts/real.R", "R", "scripts/real.R"),
            ("R -f scripts/real.R", "R", "scripts/real.R"),
            ("R --vanilla --file=scripts/real.R", "R", "scripts/real.R"),
            ("ruby -I lib scripts/x.rb", "ruby", "scripts/x.rb"),
            ("ruby -F: scripts/x.rb", "ruby", "scripts/x.rb"),
            ("ruby --dump insns scripts/x.rb", "ruby", "scripts/x.rb"),
            ("ruby --dump insns -c scripts/x.rb", "ruby", "scripts/x.rb"),
            ("ruby --dump=insns scripts/x.rb", "ruby", "scripts/x.rb"),
            (
                "ruby --external-encoding UTF-8 scripts/x.rb",
                "ruby",
                "scripts/x.rb",
            ),
            (
                "julia --threads auto scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --threads=auto scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            ("julia -t auto scripts/gen.jl", "julia", "scripts/gen.jl"),
            (
                "julia -L scripts/setup.jl scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia -J image.so scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            ("julia -p 2 scripts/gen.jl", "julia", "scripts/gen.jl"),
            (
                "julia --sysimage image.so scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            ("julia --project scripts/gen.jl", "julia", "scripts/gen.jl"),
            (
                "julia --project=. scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --startup-file no scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --compiled-modules no scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            ("julia --optimize scripts/gen.jl", "julia", "scripts/gen.jl"),
            (
                "julia --debug-info scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --min-optlevel scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --optimize=2 scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --debug-info=1 scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --min-optlevel=0 scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            ("julia -O2 -g1 scripts/gen.jl", "julia", "scripts/gen.jl"),
            ("julia -O 2 scripts/gen.jl", "julia", "scripts/gen.jl"),
            ("julia -g 1 scripts/gen.jl", "julia", "scripts/gen.jl"),
            ("julia -C generic scripts/gen.jl", "julia", "scripts/gen.jl"),
            (
                "julia --cpu-target native scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia -H /opt/julia scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --compile min scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --inline yes scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            ("julia --polly no scripts/gen.jl", "julia", "scripts/gen.jl"),
            (
                "julia --math-mode fast scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --sysimage-native-code no scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --handle-signals no scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --task-metrics yes scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --output-incremental yes scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --trace-dispatch trace.log scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --output-unopt-bc out.bc scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --code-coverage-mode all scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --permalloc-pkgimg yes scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "julia --bug-report always scripts/gen.jl",
                "julia",
                "scripts/gen.jl",
            ),
            (
                "/usr/bin/env -u FOO python scripts/x.py",
                "python",
                "scripts/x.py",
            ),
            (
                "/usr/bin/env -S python3 -u scripts/x.py",
                "python3",
                "scripts/x.py",
            ),
        ];
        for (declared, interpreter, path) in cases {
            let target = script_target(declared).unwrap_or_else(|| panic!("{declared} resolves"));
            assert_eq!(
                target.interpreter.as_deref(),
                Some(interpreter),
                "{declared}"
            );
            assert_eq!(target.path, path, "{declared}");
            assert!(target.is_static(), "{declared}");
        }

        // R --file= accepts a quoted literal path, and attached dynamic tokens
        // are not guessed at.
        let r_quoted = script_target("R --file=\"scripts/my real.R\" --vanilla")
            .expect("quoted R --file path");
        assert_eq!(r_quoted.interpreter.as_deref(), Some("R"));
        assert_eq!(r_quoted.path, "scripts/my real.R");
        assert!(r_quoted.quoted);
        assert!(r_quoted.is_static());
        let r_whole = script_target("R \"--file=scripts/rw.R\"").expect("whole-quoted R --file");
        assert_eq!(r_whole.interpreter.as_deref(), Some("R"));
        assert_eq!(r_whole.path, "scripts/rw.R");
        assert!(r_whole.quoted);
        assert!(r_whole.is_static());
        let r_whole_f = script_target("R \"-f\" \"scripts/my rw.R\"").expect("quoted R -f path");
        assert_eq!(r_whole_f.path, "scripts/my rw.R");
        assert!(r_whole_f.quoted);
        assert!(script_target("R --file=$DIR/real.R").is_none());
        assert!(script_target("R -f $DIR/real.R").is_none());

        // Version-suffixed plain R (`R4.4`) behaves like R, not Rscript.
        let r44 = script_target("R4.4 --file=scripts/real.R").expect("R4.4 --file= path");
        assert_eq!(r44.interpreter.as_deref(), Some("R4.4"));
        assert_eq!(r44.path, "scripts/real.R");
        let r44_f = script_target("R4.4 -f scripts/real.R").expect("R4.4 -f path");
        assert_eq!(r44_f.interpreter.as_deref(), Some("R4.4"));
        assert_eq!(r44_f.path, "scripts/real.R");

        // Invalid R/Rscript forms: R --file FILE and attached -fFILE, and
        // Rscript -f/-fFILE/--file=FILE, never name a script file.
        for invalid in [
            "R --file scripts/missing.R",
            "R -fscripts/missing.R",
            "Rscript -f scripts/missing.R",
            "Rscript --file=scripts/missing.R",
            "Rscript -fscripts/missing.R",
        ] {
            assert!(
                script_target(invalid).is_none(),
                "{invalid:?} must not resolve a script file"
            );
        }
        // Rscript --file FILE warns and runs FILE as the positional script.
        let rscript_sep =
            script_target("Rscript --file scripts/missing.R").expect("Rscript --file FILE");
        assert_eq!(rscript_sep.interpreter.as_deref(), Some("Rscript"));
        assert_eq!(rscript_sep.path, "scripts/missing.R");
        let rscript_pos =
            script_target("Rscript --vanilla scripts/x.R").expect("Rscript positional script");
        assert_eq!(rscript_pos.interpreter.as_deref(), Some("Rscript"));
        assert_eq!(rscript_pos.path, "scripts/x.R");
        // Julia -O/-g require a level argument: a script placed where the
        // level belongs is the invalid option value, not a script file.
        assert!(script_target("julia -O scripts/missing.jl").is_none());
        assert!(script_target("julia -g scripts/missing.jl").is_none());

        // An `env -S` split-string token with flags still identifies its
        // script argument; only the override span is constrained.
        let split = script_target("/usr/bin/env -S 'python3 -u' scripts/x.py")
            .expect("env -S split-string interpreter");
        assert_eq!(split.path, "scripts/x.py");
        assert!(split.is_static());
        // Split-string inline code/module forms have no script argument.
        assert!(script_target("env -S 'python3 -m pkg' scripts/missing.py").is_none());
        assert!(script_target("env -S 'bash -c \"echo hi\"' scripts/missing.py").is_none());
    }

    #[test]
    fn script_target_ignores_inline_code_and_modules() {
        // Must-fix review #1623: bundled inline-code flags and their
        // arguments (quoted or path-like) are never script files.
        for declared in [
            "bash -c 'echo hi'",
            "bash -lc 'echo scripts/x.sh && echo OK > a.txt'",
            "bash -c scripts/x.py",
            "bash -ec scripts/x.py",
            "python -c scripts/x.py",
            "python -Bc scripts/x.py",
            "python -c 'scripts/x.py'",
            "perl -e 'print 1'",
            "perl -ne 'print 1'",
            "perl -ne scripts/x.pl",
            "julia -e 'println(1)'",
            "julia -E 'println(1)'",
            "julia --eval 'println(1)'",
            "julia --print 'println(1)'",
            "julia -m MyModule",
            "julia --module MyModule",
            "julia --module=MyModule",
            "python -m missing_module",
            "python -m scripts/x.py",
        ] {
            assert!(
                script_target(declared).is_none(),
                "{declared:?} must have no script file"
            );
        }
        // `bash -e` is errexit, not inline code: the script after it remains
        // the executed file.
        let errexit = script_target("bash -e 'scripts/x.sh'").expect("errexit script");
        assert_eq!(errexit.path, "scripts/x.sh");
        assert!(errexit.is_static());
    }

    #[test]
    fn script_target_treats_path_qualified_interpreter_names_as_scripts() {
        // Must-fix review #1623: a workflow-shipped script whose basename
        // matches an interpreter (`scripts/R`, `scripts/env`, ...) is a bare
        // script path when no script argument follows its flags.
        for declared in [
            "scripts/R",
            "scripts/R --out out.txt",
            "scripts/env",
            "scripts/env --flag",
            "scripts/bash",
            "scripts/Rscript",
        ] {
            let target = script_target(declared).unwrap_or_else(|| panic!("{declared} resolves"));
            assert_eq!(target.interpreter.as_deref(), None, "{declared}");
            assert!(
                target.path.starts_with("scripts/"),
                "{declared}: path was {}",
                target.path
            );
            assert!(target.is_static(), "{declared}");
        }
        // Path-like arguments (including nested paths) must not turn a
        // path-qualified script name into an interpreter invocation.
        let nested =
            script_target("scripts/R --in data/input.txt").expect("nested R argument resolves");
        assert_eq!(nested.interpreter.as_deref(), None);
        assert_eq!(nested.path, "scripts/R");

        // An absolute workflow path under a home directory is a script, not
        // an interpreter location (only bin/shims components and /opt paths
        // look like interpreters).
        let home_abs = script_target("/Users/me/wf/scripts/R --in /Users/me/data/input.txt")
            .expect("absolute home script resolves");
        assert_eq!(home_abs.interpreter.as_deref(), None);
        assert_eq!(home_abs.path, "/Users/me/wf/scripts/R");
        assert!(home_abs.is_static());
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
        assert_eq!(
            interpreter_script_candidates("bash -o pipefail scripts/x.sh"),
            vec!["scripts/x.sh".to_string()]
        );
        assert_eq!(
            interpreter_script_candidates("Rscript -e \"rmarkdown::render('a.Rmd')\""),
            Vec::<String>::new()
        );
        assert!(
            interpreter_script_candidates("bash -lc 'echo scripts/x.sh'").is_empty(),
            "inline code is not a script argument"
        );
        assert!(
            interpreter_script_candidates("perl -ne 'print 1'").is_empty(),
            "bundled inline-code flag is not a script argument"
        );
        assert!(
            interpreter_script_candidates("/usr/bin/tool input.txt").is_empty(),
            "a non-interpreter path is not a script argument"
        );
        assert!(
            interpreter_script_candidates("scripts/R --in scripts/input.txt").is_empty(),
            "a path-qualified script sharing an interpreter basename is not an invocation"
        );
        assert_eq!(
            interpreter_script_candidates("R --file=scripts/real.R"),
            vec!["scripts/real.R".to_string()]
        );
        assert_eq!(
            interpreter_script_candidates("ruby --dump insns scripts/x.rb"),
            vec!["scripts/x.rb".to_string()]
        );
        assert_eq!(
            interpreter_script_candidates("julia --threads auto scripts/gen.jl"),
            vec!["scripts/gen.jl".to_string()]
        );
        assert_eq!(
            interpreter_script_candidates("julia -O2 scripts/gen.jl"),
            vec!["scripts/gen.jl".to_string()]
        );
        assert_eq!(
            interpreter_script_candidates("julia -O 2 scripts/gen.jl"),
            vec!["scripts/gen.jl".to_string()]
        );
        assert!(
            interpreter_script_candidates("julia -O scripts/missing.jl").is_empty(),
            "short -O requires a level argument"
        );
        assert_eq!(
            interpreter_script_candidates("julia --optimize scripts/gen.jl"),
            vec!["scripts/gen.jl".to_string()]
        );
        assert_eq!(
            interpreter_script_candidates("julia --project scripts/gen.jl"),
            vec!["scripts/gen.jl".to_string()]
        );
        assert!(
            interpreter_script_candidates("julia -m MyModule scripts/arg.jl").is_empty(),
            "a module entry point has no script file"
        );
        assert!(
            interpreter_script_candidates("R --file scripts/missing.R").is_empty(),
            "invalid R --file FILE form is not a script"
        );
        assert_eq!(
            interpreter_script_candidates("R4.4 --file=scripts/real.R"),
            vec!["scripts/real.R".to_string()]
        );
        assert!(
            interpreter_script_candidates("Rscript -f scripts/missing.R").is_empty(),
            "Rscript does not support -f FILE"
        );
        assert!(
            interpreter_script_candidates("Rscript --file=scripts/missing.R").is_empty(),
            "Rscript does not support --file=FILE"
        );
        assert_eq!(
            interpreter_script_candidates("Rscript --file scripts/x.R"),
            vec!["scripts/x.R".to_string()]
        );
        assert_eq!(
            interpreter_script_candidates("/usr/bin/env -S 'python3 -u' scripts/x.py"),
            vec!["scripts/x.py".to_string()]
        );
        assert!(
            interpreter_script_candidates("env -S 'python3 -m pkg' scripts/missing.py").is_empty(),
            "split-string module form has no script file"
        );
    }

    #[test]
    fn script_target_marks_shell_expanded_tokens_dynamic() {
        for declared in [
            "$PWD/scripts/gen.sh",
            "~/scripts/gen.sh",
            "scripts/{sample}.py",
            "scripts/gen*.sh",
            "scripts/a(1).py",
            "scripts/a=b.py",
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
        assert!(script_target("python \"$PWD/x.py\"").is_none());

        // Quoted literal paths are one shell word: punctuation and spaces are
        // literal, static, and resolved by every consumer (secondary #1623).
        for (declared, path) in [
            ("\"scripts/gen.sh\"", "scripts/gen.sh"),
            ("\"scripts/a(1).py\"", "scripts/a(1).py"),
            ("\"scripts/a=b.py\"", "scripts/a=b.py"),
            ("\"scripts/my script.py\"", "scripts/my script.py"),
            ("'scripts/my script.py'", "scripts/my script.py"),
            ("scripts/my\\ file.py", "scripts/my file.py"),
        ] {
            let target = script_target(declared).unwrap_or_else(|| panic!("{declared} resolves"));
            assert_eq!(target.path, path, "{declared}");
            assert!(target.quoted, "{declared}");
            assert!(target.is_static(), "{declared}");
        }
    }

    #[test]
    fn script_invocation_spans_match_shell_words_for_runtime_anchoring() {
        // Issue #1623: the executor anchors only the script-file token, so
        // the shared parser must report exact byte spans (including quoted
        // paths with spaces) and agree with static `script_target`.
        let declared = "/usr/bin/env python -u 'scripts/my script.py' --out x";
        let invocation = script_invocation(declared).expect("env-wrapped invocation");
        assert_eq!(invocation.interpreter.as_deref(), Some("python"));
        assert_eq!(invocation.path.as_deref(), Some("scripts/my script.py"));
        assert_eq!(
            &declared[invocation.path_span.clone().expect("path span")],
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
        assert_eq!(bare.path.as_deref(), Some("scripts/x.py"));
        assert_eq!(
            &bare_text[bare.path_span.clone().expect("path span")],
            "scripts/x.py"
        );

        // Interpreter-led forms without a script file still carry the
        // interpreter span so an explicit `interpreter =` override applies.
        for no_script in [
            "python -m module",
            "/usr/bin/python3 -m module",
            "/usr/bin/python3 $DIR/gen.py",
            "/usr/bin/python3",
            "bash -c 'echo hi'",
            "/bin/bash -c 'echo hi'",
            "bash -c 'scripts/x.py'",
            "bash -lc 'echo scripts/x.sh && echo OK > a.txt'",
            "python -c \"scripts/x.py\"",
            "python -Bc scripts/x.py",
            "perl -ne 'print 1'",
            "julia -m MyModule",
            "julia --module MyModule",
            "julia -e 'println(1)'",
            "R --file scripts/missing.R",
            "Rscript -f scripts/missing.R",
            "env -S 'python3 -m pkg' scripts/missing.py",
            "env -S 'bash -c \"echo hi\"' scripts/x.py",
        ] {
            let invocation =
                script_invocation(no_script).unwrap_or_else(|| panic!("{no_script} parses"));
            assert!(
                invocation.interpreter.is_some() && invocation.interpreter_span.is_some(),
                "{no_script:?} must keep interpreter info for overrides"
            );
            assert!(
                invocation.path.is_none() && invocation.path_span.is_none(),
                "{no_script:?} must have no executable script file"
            );
        }
        assert!(script_invocation("   ").is_none());
        // `bash -e` is errexit, not inline code: a quoted script after it is
        // still the executed file.
        let errexit = script_invocation("bash -e 'scripts/x.sh'").expect("errexit script");
        assert_eq!(errexit.interpreter.as_deref(), Some("bash"));
        assert_eq!(errexit.path.as_deref(), Some("scripts/x.sh"));

        // Path-qualified scripts named like interpreters fall back to a bare
        // script invocation (`scripts/R`), not an interpreter with no script.
        let bare_r = script_invocation("scripts/R --out out.txt").expect("bare R script");
        assert_eq!(bare_r.interpreter, None);
        assert_eq!(bare_r.path.as_deref(), Some("scripts/R"));

        // Whole-token quoted R --file keeps an interior span and records the
        // outer quote so runtime escapes instead of re-quoting the span.
        let whole_r_text = "R \"--file=scripts/rw.R\"";
        let whole_r = script_invocation(whole_r_text).expect("whole-quoted R --file");
        assert_eq!(whole_r.path.as_deref(), Some("scripts/rw.R"));
        assert_eq!(whole_r.outer_quote, Some('"'));
        assert_eq!(
            &whole_r_text[whole_r.path_span.clone().expect("path span")],
            "scripts/rw.R"
        );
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
    fn missing_script_files_handles_quoted_literal_paths() {
        // Secondary review #1623: static resolution now uses the same
        // shell-aware tokenizer as the executor, so quoted literal paths
        // (spaces, parentheses) are checked/pinned by the executed path.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(dir.path().join("scripts/my task.sh"), "echo ok\n").unwrap();
        std::fs::write(dir.path().join("scripts/a(1).py"), "print('ok')\n").unwrap();
        let toml = wf(r#"[[rules]]
name = "quoted_missing"
output = ["a.txt"]
script = "\"scripts/missing task.sh\" --arg"

[[rules]]
name = "quoted_present"
output = ["b.txt"]
script = "\"scripts/my task.sh\" --arg"

[[rules]]
name = "quoted_paren"
output = ["c.txt"]
script = "python3 -X utf8 \"scripts/a(1).py\" --arg"
"#);
        let config = WorkflowConfig::parse(&toml).unwrap();
        let missing = missing_script_files(&config, dir.path());
        assert_eq!(
            missing,
            vec![(
                "quoted_missing".to_string(),
                "scripts/missing task.sh".to_string()
            )]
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
    fn braced_config_when_gate_skips_deep_check_findings_when_off() {
        // Issue #1717: deep_check shares `condition_statically_disabled`
        // with lint/validate, so a braced `{config.run_qc} == true` gate with
        // run_qc = false skips the rule's findings; the complementary
        // `{config.run_qc} == false` gate is live and keeps them.
        let dir = tempfile::tempdir().unwrap();
        let toml = wf("[config]\nrun_qc = false\n\n\
             [[rules]]\nname = \"qc\"\nwhen = \"{config.run_qc} == true\"\n\
             output = [\"results/qc.txt\"]\ndescription = \"qc step\"\n\
             script = \"scripts/missing_qc.py --out results/qc.txt\"\n");
        let report = deep_for(&toml, dir.path());
        assert!(
            findings_of(&report, "D001").is_empty(),
            "a braced-config-gated-off rule must be skipped: {report:?}"
        );

        let toml_live = toml.replace("== true", "== false");
        let report = deep_for(&toml_live, dir.path());
        assert_eq!(
            findings_of(&report, "D001").len(),
            1,
            "the complementary braced gate is live and must keep D001"
        );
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
