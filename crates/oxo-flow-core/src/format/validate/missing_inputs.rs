//! Shared missing-input collection for CLI `validate` and Web
//! `/api/pipelines/validate` (issue #1677).
//!
//! One implementation of the required-input existence classification keeps
//! the two surfaces from drifting: optional rules, zero-fan-out scatter
//! rules, `when`-gated-off rules, config-empty inputs, plain globs,
//! declared/patterned directory inputs, unreadable roots, and bound wildcard
//! (`sample_pattern`/`pairs`/`scatter`/`expand_inputs`) instances all follow
//! the same rules and the same base-directory resolution.

use crate::config::WorkflowConfig;
use std::path::Path;

const SAMPLE_PLACEHOLDERS: &[&str] = &[
    "{sample}",
    "{group}",
    "{pair_id}",
    "{experiment}",
    "{control}",
    "{tumor}",
    "{normal}",
    "{log}",
];

/// Inputs that resolve to no file and no producer — the CLI validate /
/// doctor missing-input pass (issue #467), shared with Web validation
/// (issue #1677).
///
/// `{config.*}` placeholders expand against the parsed config before the
/// concrete checks so a config-routed input is existence-checked against
/// its real path, and a concrete input whose producer declares the same
/// path through a config-routed output template is recognized as
/// generated instead of "missing". Engine wildcards (`{sample}`, …) keep
/// their raw-token handling: they need a declared sample domain to ever
/// bind (issue #324 F-3), and without one the run fails mid-flight with
/// a literal brace token — validate must flag that here.
///
/// `base_dir` is the directory relative inputs resolve against (the
/// workflow file's directory for the CLI, the caller-supplied workspace
/// directory for the Web). `None` keeps the Web in-memory validation
/// contract: no filesystem evidence is available, so concrete non-produced
/// inputs count as missing and disk-dependent bound-wildcard readiness
/// checks are skipped. Relative `base_dir` values resolve against the
/// process cwd exactly as the CLI's workflow directory does.
#[must_use]
pub fn collect_missing_inputs(config: &WorkflowConfig, base_dir: Option<&Path>) -> Vec<String> {
    // Sample placeholders need a declared sample domain to resolve at
    // run time: without any of sample_groups / pairs / sample_pattern the
    // wildcard can never bind.
    let sample_domain_declared = !config.sample_groups.is_empty()
        || !config.pairs.is_empty()
        || config.workflow.sample_pattern.is_some();
    let expand = |path: &str| crate::config::expand_config_vars_in_path(path, &config.config);
    let config_values = config.config_placeholder_values();
    // Expansion-domain-aware producer sets: the SAME machinery dry-run/run
    // use (`expand_wildcards` + `readiness::produced_paths_by_template`).
    // Computed once; a domain that cannot be expanded yields `None`, so a
    // path that cannot be proven producible is reported missing (never
    // suppressed). Per-template sets let the rule's own write-back outputs
    // be excluded from directory satisfaction.
    let produced_by_template = crate::format::expanded_produced_paths_by_template_set(config);
    let excluded_by_template = produced_by_template
        .as_ref()
        .map(crate::readiness::exclusive_outputs_by_producer_sets);
    let producible: Option<crate::dag::ProducedPaths> =
        produced_by_template.as_ref().map(|by_template| {
            let mut produced = crate::dag::ProducedPaths::default();
            for paths in by_template.values() {
                produced.extend(paths);
            }
            produced
        });
    let mut missing = Vec::new();
    // Reuse one directory/glob presence result across rules sharing an input
    // (issue #1670).
    let mut presence_cache = crate::dag::InputPresenceCache::default();
    for rule in &config.rules {
        // A `when`-gated-off rule can never run in this configuration —
        // its inputs are not required to exist (issue #493, same stance as
        // the validate-side E010/W020 gate). The shared static probe
        // resolves braced `{config.<key>}` operands and keeps
        // wildcard/placeholder-dependent gates conservatively live (issue
        // #1717).
        if rule.when.as_deref().is_some_and(|when| {
            crate::executor::process::condition_statically_disabled(when, &config.config, base_dir)
        }) {
            continue;
        }
        // Same stance for a scatter rule with zero fan-out (issue #616):
        // declared `values` win; an unresolvable `values_from` keeps the
        // rule checked so the typo surfaces instead of passing silently.
        if config.scatter_fan_out_is_empty(rule) {
            continue;
        }
        // Optional rules with absent inputs are skipped by the executor, not
        // required missing sources (issue #1646): readiness already excludes
        // them, and both validate --json and dry-run --json classify them
        // under `optional_skipped` instead of `missing_inputs`.
        if rule.optional.is_optional() {
            continue;
        }
        let input_kind = crate::dag::InputPathKind::of_with_config(rule, &config_values);
        let own_outputs = excluded_by_template
            .as_ref()
            .and_then(|by_template| by_template.get(&rule.name));
        for input in &rule.input {
            let expanded = expand(input);
            if expanded.is_empty() {
                continue;
            }
            if expanded.contains('{') {
                if !sample_domain_declared
                    && SAMPLE_PLACEHOLDERS.iter().any(|ph| input.contains(ph))
                {
                    // Wildcard input with no sample domain to bind it.
                    missing.push(format!(
                        "{input} (no sample groups/pairs/sample_pattern declared)"
                    ));
                }
                continue;
            }
            // Syntactically valid plain glob-shaped inputs are shell-glob
            // patterns, not literal paths: a matching file is present and a
            // zero-match glob is a degenerate set, so validate does not flag
            // the literal pattern text as missing. Malformed globs are
            // unresolvable and must be reported missing like dry-run/run.
            let plain_glob_input = matches!(&input_kind, crate::dag::InputPathKind::Plain)
                && !expanded.ends_with('/')
                && crate::executor::checkpoint::is_glob_pattern(&expanded);
            let valid_plain_glob =
                plain_glob_input && crate::executor::checkpoint::is_valid_glob_pattern(&expanded);
            if valid_plain_glob {
                continue;
            }
            let input_present = if plain_glob_input {
                false
            } else {
                base_dir.is_some_and(|dir| {
                    let input_path = dir.join(&expanded);
                    crate::dag::input_path_present_cached(
                        &input_kind,
                        &expanded,
                        &input_path,
                        &mut presence_cache,
                    )
                })
            };
            if !input_present {
                // Produced only when the EXPANDED workflow declares this
                // path (the same set dry-run treats as produced), so a
                // scatter/values/sample domain cannot hide an unbound path
                // behind a literal template. Directory inputs are satisfied
                // by any upstream produced output under the directory —
                // shared with DAG edge inference, readiness, and lint W020,
                // excluding the rule's own write-back outputs.
                let is_generated = producible.as_ref().is_some_and(|produced| {
                    crate::dag::input_is_produced_excluding_paths(
                        produced,
                        &expanded,
                        input_kind.clone(),
                        own_outputs,
                    )
                });
                if !is_generated {
                    missing.push(expanded);
                }
            }
        }
    }
    // A wildcard input with a DECLARED sample domain — or any rule whose
    // `expand_inputs` patterns only materialize through plan expansion — must
    // be bound before it can be existence-checked. Bind it through the SAME
    // expansion and readiness pass dry-run/run use (`expand_wildcards` +
    // `readiness::compute_readiness`) and report the concrete unproducible
    // paths — otherwise validate stays green while dry-run reports the very
    // same inputs (audit P1: `refs/{r}.fa` from `expand_inputs`). Missing
    // inputs remain warnings here, matching the documented validate
    // contract.
    if sample_domain_declared
        || config
            .rules
            .iter()
            .any(|rule| !rule.expand_inputs.is_empty())
    {
        for path in collect_bound_wildcard_missing_inputs(config, base_dir) {
            if !missing.contains(&path) {
                missing.push(path);
            }
        }
    }
    // Two rules may reference the same missing file (or one rule may list an
    // input twice): dedupe preserving first-occurrence order, matching
    // dry-run's deduped `missing_inputs` JSON field so the machine surfaces
    // agree (dry-run builds its list through a BTreeSet instead).
    let mut seen = std::collections::HashSet::new();
    missing.retain(|path| seen.insert(path.clone()));
    missing
}

/// Concrete input paths that stay missing after binding every wildcard
/// against the declared sample domain and materializing every `expand_inputs`
/// pattern.
///
/// Delegates to the shared engine primitives — `expand_wildcards` (the
/// executor's own expansion) and `readiness::compute_readiness` (the pass
/// dry-run prints) — so validate cannot drift from the surfaces that gate
/// execution. An expansion failure adds nothing here: the diagnostics that
/// explain it are emitted by the expansion path itself.
fn collect_bound_wildcard_missing_inputs(
    cfg: &WorkflowConfig,
    base_dir: Option<&Path>,
) -> Vec<String> {
    let mut expanded = cfg.clone();
    expanded.apply_defaults();
    // In-memory configs (Web string validation) do not carry `base_dir`;
    // give expansion the caller's base so relative runtime-reader `when`
    // paths resolve like a file-loaded config.
    if let Some(dir) = base_dir {
        expanded.base_dir = Some(dir.to_path_buf());
    }
    // Issue #1153 WF-02: expansion now FAILS CLOSED when a declared sample
    // domain binds zero instances (e.g. `sample_pattern` matched no files).
    // That error belongs to dry-run/run; validate keeps its documented
    // warning contract and still names the concrete unproducible inputs.
    let expand_ok = expanded.expand_wildcards().is_ok();
    let mut missing = Vec::new();
    if expand_ok && let Some(dir) = base_dir {
        let report = crate::readiness::compute_readiness(&expanded, dir);
        for status in &report.waiting {
            for path in &status.missing {
                if !missing.contains(path) {
                    missing.push(path.clone());
                }
            }
        }
        for path in &report.missing_global {
            if !missing.contains(path) {
                missing.push(path.clone());
            }
        }
    }
    // A declared domain that binds NO value (e.g. `sample_pattern` matched no
    // files) leaves the placeholder in the expanded rule; the run then fails
    // on its first instance with an unbound wildcard. Report the template
    // explicitly so validate is not the only green step in the chain. On an
    // expansion error the rule list is still the unexpanded template set.
    // Share the plan-time binding semantics instead of guessing from the
    // text: an expansion failure for an UNRELATED reason (e.g. a transform
    // `split.glob` matching nothing) must not manufacture a "declared sample
    // domain binds no value" finding for a workflow whose cohort is valid
    // (review of #1153, D2).
    let scan_config = if expand_ok { &expanded } else { cfg };
    let expand = |path: &str| crate::config::expand_config_vars_in_path(path, &scan_config.config);
    let mut unbound: Vec<String> = Vec::new();
    for rule in &scan_config.rules {
        // Optional rules with absent/unbound inputs are classified under
        // `optional_skipped` (or skipped at execution), never required
        // missing_inputs — matching dry-run's readiness pass.
        if rule.optional.is_optional() {
            continue;
        }
        // Only inputs that still hold a placeholder can be unbound. Collect
        // them first: the token scan below walks the whole sample domain, so
        // running it for every expanded instance is quadratic in the cohort.
        let open_inputs: Vec<String> = rule
            .input
            .iter()
            .map(|input| expand(input))
            .filter(|input| input.contains('{'))
            .collect();
        if open_inputs.is_empty() {
            continue;
        }
        let unbound_tokens = cfg.unbound_sample_domain_tokens_at_plan(rule);
        if unbound_tokens.is_empty() {
            continue;
        }
        for input in open_inputs {
            if unbound_tokens
                .iter()
                .any(|token| input.contains(token.as_str()))
                && !unbound.contains(&input)
            {
                unbound.push(input);
            }
        }
    }

    for input in unbound {
        missing.push(format!("{input} (declared sample domain binds no value)"));
    }
    missing
}
