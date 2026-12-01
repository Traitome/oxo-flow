use crate::config::WorkflowConfig;
use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;
use regex::Regex;
use std::sync::LazyLock;

/// Matches Snakemake-style inline wildcard constraints (`{sample:[A-Z]+}`)
/// in input/output patterns. The engine's wildcard grammar is
/// `\{(\w+)\}` only — a `:`-carrying brace group is never parsed as a
/// wildcard, so it stays literal brace text and the tool fails on a path
/// that looks valid. Surfaces as diagnostic `E021` (defense-in-depth,
/// mirroring E004/E020).
static INLINE_WILDCARD_CONSTRAINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{(\w+):[^}]+\}").expect("valid inline-wildcard-constraint regex")
});

pub(super) fn check_output_wildcards(
    rule: &Rule,
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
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
    let output_wildcards = crate::wildcard::extract_wildcards_from_patterns(&rule.output.to_vec());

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
}

pub(super) fn check_wildcard_constraints(
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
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
}

pub(super) fn check_inline_wildcard_constraints(
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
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
}
