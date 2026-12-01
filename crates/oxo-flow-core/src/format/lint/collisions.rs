use crate::config::WorkflowConfig;
use crate::config::expand_config_vars_in_path;
use crate::format::{Diagnostic, Severity};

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

pub(super) fn check_gated_producer_consumers(
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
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
}

pub(super) fn check_output_collisions(config: &WorkflowConfig, diagnostics: &mut Vec<Diagnostic>) {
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
}
