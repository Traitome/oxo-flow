use crate::config::WorkflowConfig;
use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;
use std::sync::LazyLock;

/// The argument lists of every call of `function` in a `when` string, outside
/// quoted text. The scanners are quote-aware, so quotes, commas and parens
/// inside an argument do not split it.
fn when_call_args<'a>(when: &'a str, function: &str) -> Vec<Vec<&'a str>> {
    let bytes = when.as_bytes();
    let needle = format!("{function}(");
    let mut quotes = crate::executor::process::QuoteState::default();
    let mut calls = Vec::new();
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        quotes.advance(bytes, i);
        if !quotes.in_quote() && bytes[i..].starts_with(needle.as_bytes()) {
            // The call spans multiple quoted arguments — parse the parens
            // and args from the FULL string. `find_matching_paren` scans
            // text AFTER the opening paren.
            let args = i + needle.len();
            let Some(close) = crate::executor::process::find_matching_paren(&when[args..]) else {
                i = args;
                continue;
            };
            calls.push(crate::executor::process::split_top_level_commas(
                &when[args..args + close],
            ));
            i = args + close + 1;
        } else {
            i += 1;
        }
    }
    calls
}

/// Warning for a malformed call of a runtime reader: a silent always-false
/// gate at execution time, so the authoring error must be loud at
/// validate/lint time.
fn malformed_call_diagnostic(
    code: &str,
    function: &str,
    reason: &str,
    suggestion: &str,
    rule: &Rule,
) -> Diagnostic {
    Diagnostic {
        severity: Severity::Warning,
        message: format!(
            "when condition has a malformed {function} call: {reason} — the gate silently evaluates false at execution time"
        ),
        rule: Some(rule.name.clone()),
        code: code.to_string(),
        suggestion: Some(suggestion.to_string()),
        coercion_rule: None,
    }
}

/// W030: `regex_extract(path, pattern, group?)` call-shape checks for
/// `when` strings (issue #312) — wrong arity, non-numeric group, or an
/// uncompilable pattern.
fn lint_regex_extract_calls(when: &str, rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    for parts in when_call_args(when, "regex_extract") {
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
            diagnostics.push(malformed_call_diagnostic(
                "W030",
                "regex_extract",
                &reason,
                "use regex_extract('path', 'pattern', group?) with a numeric group \
                 (default 0 = whole match)",
                rule,
            ));
        }
    }
}

/// W048: `json_value(path, field)` call-shape checks for `when` strings
/// (issue #1882) — wrong arity, or a field that is no JSON Pointer without its
/// leading slash.
fn lint_json_value_calls(when: &str, rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    for parts in when_call_args(when, "json_value") {
        let reason = match parts.as_slice() {
            [_, field] => crate::executor::process::json_field_error(
                crate::executor::process::strip_matching_quotes(field.trim()),
            )
            .map(str::to_string),
            _ => Some(format!("{} arguments (expected 2)", parts.len())),
        };
        if let Some(reason) = reason {
            diagnostics.push(malformed_call_diagnostic(
                "W048",
                "json_value",
                &reason,
                "use json_value('path', 'field') with a slash between the levels, \
                 such as 'summary/after_filtering/total_reads'",
                rule,
            ));
        }
    }
}

/// W029 (issue #252): `len(config.<key>)` compared against a non-numeric
/// threshold is a silent always-false gate — flag it. Shares
/// [`crate::executor::process::classify_runtime_threshold`] with the
/// evaluator, so the lint and the runtime verdict cannot disagree: numbers
/// (whole or decimal, quoted or bare), numeric `config.<key>` values, and
/// per-instance `wildcard.<key>` / `{meta.<column>}` thresholds are all
/// accepted.
fn lint_len_non_numeric_comparisons(
    when: &str,
    rule: &Rule,
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let bytes = when.as_bytes();
    let needle = b"len(";
    let mut quotes = crate::executor::process::QuoteState::default();
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        quotes.advance(bytes, i);
        // `len(` must start an identifier: `my_len(` is not the builtin.
        let prev_is_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if !quotes.in_quote() && !prev_is_ident && &bytes[i..i + needle.len()] == needle {
            let open = i + needle.len() - 1;
            let Some(close) = crate::executor::process::find_matching_paren(&when[open + 1..])
            else {
                i += needle.len();
                continue;
            };
            let end = open + 1 + close + 1;
            let inner = when[open + 1..open + 1 + close].trim();
            let inner = crate::executor::process::normalize_braced_namespace_operand(inner)
                .unwrap_or(inner);
            if let Some(key) = inner.strip_prefix("config.") {
                let after = comparison_remainder(&when[end..]).trim_start();
                if let Some((_, rhs_text)) = crate::executor::process::WHEN_COMPARISON_OPS
                    .iter()
                    .find_map(|op| after.strip_prefix(op).map(|rhs| (*op, rhs)))
                    && crate::executor::process::classify_runtime_threshold(
                        rhs_text,
                        &config.config,
                    ) == crate::executor::process::ThresholdShape::NonNumeric
                {
                    let key = key.trim();
                    let rhs_text = rhs_text.trim();
                    let displayed = crate::executor::process::strip_quotes(rhs_text)
                        .map(|unquoted| format!("'{unquoted}'"))
                        .unwrap_or_else(|| format!("'{rhs_text}'"));
                    diagnostics.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!(
                            "len(config.{key}) comparison against {displayed} is not numeric - len() compares element counts and always evaluates false here"
                        ),
                        rule: Some(rule.name.clone()),
                        code: "W029".to_string(),
                        suggestion: Some(
                            "compare against a number (whole or decimal), a numeric config.<key>, or a per-instance wildcard.<key> / {meta.<column>} value"
                                .to_string(),
                        ),
                        coercion_rule: None,
                    });
                }
                // Skip the whole call: its arguments are not `len()` atoms.
                for j in (i + 1)..end {
                    quotes.advance(bytes, j);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

/// The slice of text after a comparison's left-hand atom that belongs to
/// its right-hand threshold: everything before the first top-level (outside
/// quotes and parens) `&&`, `||`, or closing `)`. Keeps a chained
/// `len(config.a) > 'few' && config.flag` from swallowing the conjunction
/// into the threshold text.
fn comparison_remainder(rest: &str) -> &str {
    let bytes = rest.as_bytes();
    let mut quotes = crate::executor::process::QuoteState::default();
    let mut depth: i32 = 0;
    let mut i = 0usize;
    while i < bytes.len() {
        quotes.advance(bytes, i);
        if !quotes.in_quote() {
            match bytes[i] {
                b'(' => depth += 1,
                b')' if depth == 0 => return &rest[..i],
                b')' => depth -= 1,
                b'&' | b'|' if depth == 0 && bytes.get(i + 1) == Some(&bytes[i]) => {
                    return &rest[..i];
                }
                _ => {}
            }
        }
        i += 1;
    }
    rest
}

/// E018 (issue #791): a bare identifier in `when` — anything outside the
/// condition vocabulary (`config.*`, `wildcard.*`, `{...}` placeholders,
/// the built-in functions, `true`/`false`) — has no defined value. Since
/// issue #1717 the evaluator fails closed on an undecidable atom (a bare
/// truthiness term decides false; an undecidable comparison decides false
/// unless it still carries an unexpanded `{...}` placeholder), so the rule
/// never runs instead of silently running. Every other unresolved-reference
/// path is fail-closed too (E005, absent-key truthiness, snparcher-incident
/// wildcard comparison), and an unrecognized atom must be loud at
/// validate/lint time rather than silently disabling a rule at run time.
fn lint_when_bare_identifiers(when: &str, rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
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
                    // Hyphenated config keys (`config.my-key`) are one
                    // identifier chain: a `-` followed by a key character
                    // continues the token so the member after the hyphen is
                    // treated like any other dotted member below.
                    while i < chars.len() {
                        let ch = chars[i];
                        let continues = ch.is_ascii_alphanumeric()
                            || ch == '_'
                            || (ch == '-'
                                && i + 1 < chars.len()
                                && (chars[i + 1].is_ascii_alphanumeric() || chars[i + 1] == '_'));
                        if !continues {
                            break;
                        }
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
                    if next == '(' && crate::executor::process::is_condition_function(&ident) {
                        continue;
                    }
                    if ident == "true" || ident == "false" {
                        continue;
                    }
                    diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "when condition uses unrecognized bare identifier '{ident}' - the evaluator fails closed (the condition is false and the rule never runs)"
                        ),
                        rule: Some(rule.name.clone()),
                        code: "E018".to_string(),
                        suggestion: Some(format!(
                            "reference config keys as 'config.{ident}' or '{{config.{ident}}}' (define them in [config]) — braced {{config.<key>}}/{{wildcard.<key>}} forms are accepted as a comparison operand (either side), inside len(...), or as a whole truthiness term — or use a quoted literal, a per-instance {{sample}}-style placeholder (baked at expansion time), or a built-in function (len/file_exists/regex_extract/reads_count/wc_lines/file_size)"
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
    // every rule in every validate/lint pass. The key grammar matches
    // `config/model.rs` (`config.<key>` may be dotted or hyphenated, e.g.
    // `config.seq.type`).
    static WHEN_REF_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"config\.([A-Za-z_][A-Za-z0-9_.\-]*)").expect("valid regex")
    });
    let config_ref_re = config_ref_regex();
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
    // Issue #1718: environment specs expand `{config.*}` too (inline rule
    // environment here; `[env_groups]` / `[defaults] environment` are
    // workflow-level and reported by [`undefined_config_env_refs`]).
    for (field, text) in rule.environment.config_ref_fields() {
        check(&format!("environment.{field}"), text, &mut diagnostics);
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
        // W048 (issue #1882): the same for `json_value(...)`.
        lint_json_value_calls(when, rule, &mut diagnostics);
        // E018 (issue #791): an unrecognized bare identifier has no value,
        // and since issue #1717 the evaluator fails closed on it — the
        // condition is false and the rule never runs.
        lint_when_bare_identifiers(when, rule, &mut diagnostics);
        // W029 (issue #252): `len(config.<key>)` compared against a
        // non-numeric threshold is a silent always-false — flag it.
        lint_len_non_numeric_comparisons(when, rule, config, &mut diagnostics);
    }
    diagnostics
}

/// Workflow-level E005 scan for shared environment specs: every
/// `[env_groups.<name>]` (sorted by name) and `[defaults] environment`
/// `{config.<key>}` reference whose key is absent from `[config]`
/// (issue #1718). Inline `[rules.environment]` refs are covered by
/// [`undefined_config_refs`] per rule.
#[must_use]
pub fn undefined_config_env_refs(config: &WorkflowConfig) -> Vec<Diagnostic> {
    // Same regex as `undefined_config_refs` — one pattern, one definition.
    let config_ref_re = config_ref_regex();
    let mut diagnostics = Vec::new();
    let check =
        |label: &str, spec: &crate::rule::EnvironmentSpec, diagnostics: &mut Vec<Diagnostic>| {
            for (field, text) in spec.config_ref_fields() {
                for cap in config_ref_re.captures_iter(text) {
                    let key = &cap[1];
                    if config.get_config_value(key).is_none() {
                        diagnostics.push(Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "{label} {field} references undefined config variable '{key}'"
                            ),
                            rule: None,
                            code: "E005".to_string(),
                            suggestion: Some(format!("define '{key}' in the [config] section")),
                            coercion_rule: None,
                        });
                    }
                }
            }
        };
    let mut groups: Vec<(&String, &crate::rule::EnvironmentSpec)> =
        config.env_groups.iter().collect();
    groups.sort_by(|a, b| a.0.cmp(b.0));
    for (name, spec) in groups {
        check(&format!("env_group '{name}'"), spec, &mut diagnostics);
    }
    if let Some(ref env) = config.defaults.environment {
        check("defaults.environment", env, &mut diagnostics);
    }
    diagnostics
}

/// The `{config.<key>}` reference pattern shared by every E005 scan. The key
/// grammar matches `config/model.rs` (dotted and hyphenated config keys).
fn config_ref_regex() -> &'static regex::Regex {
    static CONFIG_REF_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\{config\.([A-Za-z_][A-Za-z0-9_.\-]*)\}").expect("valid regex")
    });
    &CONFIG_REF_RE
}

/// Header of the plan-time gate message when at least one finding is an
/// undefined `{config.*}` reference (E005).
pub const UNDEFINED_CONFIG_GATE_HEADER: &str =
    "workflow references undefined config variables — fix before running";

/// Header of the plan-time gate message when every finding is a malformed
/// `when` condition (E018 unrecognized identifier, W030 malformed
/// `regex_extract`).
pub const INVALID_WHEN_GATE_HEADER: &str =
    "workflow has invalid when conditions — fix before running";

/// Diagnostic codes that fail a `run`/`dry-run` at plan time (and web run
/// admission) before any rule is planned: an undefined `{config.*}`
/// reference (E005), an unrecognized bare `when` identifier (E018), and a
/// malformed `regex_extract(...)` call (W030) are all silent-false traps at
/// execution time. W029 stays lint-only: the evaluator decides the
/// comparison false and prunes the rule normally, and `validate`/`lint`
/// explain why.
const PLAN_GATE_CODES: [&str; 4] = ["E005", "E018", "W030", "W048"];

/// Plan-time gate message for a whole workflow, or `None` when clean.
///
/// Collects every rule finding from [`undefined_config_refs`] whose code is
/// in `PLAN_GATE_CODES` plus the workflow-level environment findings from
/// [`undefined_config_env_refs`]. Rule findings render as
/// `rule '<name>': <message> (<fix>)` and environment findings as
/// `environment: <message> (<fix>)`, under a header naming the class of
/// problem: [`UNDEFINED_CONFIG_GATE_HEADER`] when any E005 is present,
/// otherwise [`INVALID_WHEN_GATE_HEADER`].
///
/// Single source of truth shared by the CLI plan-time gate (`run`/`dry-run`)
/// and the web run-admission path (issue #1289), so every surface rejects
/// the same workflow with the same words and can never admit by one surface
/// what another rejected.
#[must_use]
pub fn plan_gate_error_message(config: &WorkflowConfig) -> Option<String> {
    let rule_diagnostics: Vec<Diagnostic> = config
        .rules
        .iter()
        .flat_map(|rule| undefined_config_refs(rule, config))
        .filter(|d| PLAN_GATE_CODES.contains(&d.code.as_str()))
        .collect();
    let env_diagnostics = undefined_config_env_refs(config);
    if rule_diagnostics.is_empty() && env_diagnostics.is_empty() {
        return None;
    }
    let has_undefined_config =
        !env_diagnostics.is_empty() || rule_diagnostics.iter().any(|d| d.code == "E005");
    let mut findings: Vec<String> = rule_diagnostics
        .iter()
        .map(super::reserved::diagnostic_finding)
        .collect();
    findings.extend(env_diagnostics.into_iter().map(|d| {
        format!(
            "environment: {} ({})",
            d.message,
            d.suggestion.unwrap_or_default()
        )
    }));
    let header = if has_undefined_config {
        UNDEFINED_CONFIG_GATE_HEADER
    } else {
        INVALID_WHEN_GATE_HEADER
    };
    Some(format!("{header}:\n  {}", findings.join("\n  ")))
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
    let rule_findings: Vec<Diagnostic> = config
        .rules
        .iter()
        .flat_map(|rule| undefined_config_refs(rule, &config))
        .collect();
    for d in rule_findings
        .iter()
        .chain(undefined_config_env_refs(&config).iter())
    {
        if d.code != "E005" {
            continue;
        }
        // Extract the key after the fixed marker, not the first quoted token:
        // env_group messages quote the group name before the key
        // (`env_group 'tools' singularity references undefined config
        // variable 'img'`).
        if let Some(pos) = d.message.find("variable '") {
            let rest = &d.message[pos + "variable '".len()..];
            if let Some(end) = rest.find('\'') {
                let key = &rest[..end];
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
