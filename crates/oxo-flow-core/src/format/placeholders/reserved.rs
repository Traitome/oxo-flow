use crate::config::WorkflowConfig;
use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;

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
pub(crate) fn diagnostic_finding(diagnostic: &Diagnostic) -> String {
    format!(
        "rule '{}': {} ({})",
        diagnostic.rule.as_deref().unwrap_or("<unknown>"),
        diagnostic.message,
        diagnostic.suggestion.as_deref().unwrap_or_default()
    )
}

/// Human-readable E024 findings for a whole workflow, shaped like
/// [`crate::format::plan_gate_error_message`] (`rule '<name>': <message> (<fix>)`). Shared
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
