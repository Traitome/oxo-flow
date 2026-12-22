use crate::config::WorkflowConfig;
use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;
use regex::Regex;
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
pub(super) fn lint_io_placeholder_range(rule: &Rule) -> Vec<Diagnostic> {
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
pub(super) fn lint_dotted_placeholders(rule: &Rule) -> Vec<Diagnostic> {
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
pub(super) fn lint_unbound_sample_domain(rule: &Rule, config: &WorkflowConfig) -> Vec<Diagnostic> {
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

pub(super) fn check_unbound_when_wildcard(
    rule: &Rule,
    declared_wildcards: &std::collections::HashSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W027: `when` references a wildcard key no instance can ever bind
    // (issue #85 live incident: snparcher's
    // `when = "wildcard.input_type == 'srr'"` fired for a fastq cohort
    // whose group metadata declared no `input_type` — the unbound
    // comparison used to evaluate TRUE, running `download_sra` against
    // a literal `{accession}`). Unbound comparisons now evaluate
    // false, so a key outside the bindable vocabulary (standard
    // pair/group keys, declared metadata, [[values]] names, scatter
    // variables) makes the rule never run — worth a warning, never an
    // error: metadata can arrive at run time via a pairs/sample_groups
    // file.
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
                    "when references 'wildcard.{key}' but no [[pairs]]/[[sample_groups]]/[[values]]/scatter can bind it — the condition evaluates false and the rule never runs"
                ),
                rule: Some(rule.name.clone()),
                code: "W027".to_string(),
                suggestion: Some(
                    "declare the key in a [[pairs]]/[[sample_groups]] metadata table, a [[values]] table, or a scatter variable, or check the spelling".to_string(),
                ),
                coercion_rule: None,
            });
        }
    }
}

pub(super) fn check_undeclared_wildcards(
    rule: &Rule,
    config: &WorkflowConfig,
    declared_wildcards: &std::collections::HashSet<String>,
    can_never_run: bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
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
            // The shell surface is the only one the SHELL will parse: a
            // `${VAR}` there is parameter expansion, never an engine
            // wildcard (the execution-time gate applies the same rule —
            // AGENTS.md: "shell ${...} is never a placeholder"). Path
            // surfaces (input/output/log/benchmark/script) are rendered by
            // the engine, not a shell, so they keep the plain wildcard scan.
            let wildcards = if *surface == "shell command" {
                crate::wildcard::extract_shell_wildcards(text)
            } else {
                crate::wildcard::extract_wildcards(text)
            };
            for wc in wildcards {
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
            let mut suggestion = "declare a source for the wildcard (sample_pattern in [config], \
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
