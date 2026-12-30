//! Wildcard expansion engine. (issue #206 extraction).
//! Workflow configuration and `.oxoflow` file parsing.
// Accesses deprecated `Rule::threads` / `Rule::memory` shorthand fields to
// apply defaults and expand rules.  Will be removed once the shorthand
// fields are retired.
#![allow(deprecated)]
//!
//! The `.oxoflow` format is TOML-based with workflow metadata, configuration
//! variables, default settings, and a list of rules.

use super::*;
use crate::error::{OxoFlowError, Result};
use crate::rule::{EnvironmentSpec, FilePatterns, Rule};
use std::collections::HashMap;

/// Classification of `transform.split.n` (issue #1153 WF-02).
///
/// [`WorkflowConfig::classify_split_n`] is the single source of truth for
/// the validate-time E023 gate and the plan-time error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SplitNResolution {
    /// A concrete, in-range instance count.
    Count(usize),
    /// `split.n` names a `config.<key>` this document does not define —
    /// a CLI `--arg` override or a parent include may still supply it.
    UnresolvedConfig,
    /// Statically degenerate: zero, negative, non-integer, an empty
    /// referenced config list, or above the expansion cap.
    Invalid {
        /// Why the value cannot produce a plan, as a phrase completing
        /// `split.n '<raw>' <reason>`.
        reason: String,
    },
}

/// Outcome of the per-instance `when` gate for one expansion combo
/// (issue #1625). A `Drop` with non-empty `runtime_paths` means the gate
/// closed only because a runtime file atom was undecidable at plan time —
/// the caller records `W047` alongside the skipped outputs.
enum InstanceWhenDecision {
    /// Instance survives; `baked` is the per-instance `when` for the kept
    /// rule (only when the authored condition carried `wildcard.` /
    /// `{meta.`), ready to hand to the execution-time re-check.
    Keep { baked: Option<String> },
    /// Instance is dropped at plan time.
    Drop {
        runtime_paths: Vec<crate::executor::process::DeferredRuntimePath>,
    },
}

/// Phase in which a per-instance `when` gate was evaluated and dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WarningPhase {
    /// `WorkflowConfig::expand_wildcards` plan-time instance filtering.
    Plan,
    /// Runtime `output_pattern` consumer instantiation.
    Runtime,
}

/// Indexed producer attribution for W047 (issue #1625 review): only
/// CONCRETE instantiated outputs are indexed, never raw templates whose
/// wildcard placeholders would falsely attribute non-instantiated names.
/// Literal paths resolve in O(1) and per-path results are cached so a
/// large fan-out sharing a path does not rescan every output per warning.
struct ProducerIndex {
    owners: HashMap<String, Vec<String>>,
    cache: std::cell::RefCell<HashMap<String, Vec<String>>>,
}

impl ProducerIndex {
    fn from_outputs(outputs: &[ConcreteOutput]) -> Self {
        let mut owners: HashMap<String, Vec<String>> = HashMap::new();
        for output in outputs {
            owners
                .entry(output.path.clone())
                .or_default()
                .push(output.rule.clone());
        }
        Self {
            owners,
            cache: std::cell::RefCell::new(HashMap::new()),
        }
    }

    fn producers_for(&self, path: &str) -> Vec<String> {
        if let Some(hit) = self.cache.borrow().get(path) {
            return hit.clone();
        }
        let mut producers = self.owners.get(path).cloned().unwrap_or_default();
        producers.sort();
        producers.dedup();
        self.cache
            .borrow_mut()
            .insert(path.to_string(), producers.clone());
        producers
    }
}

/// Record a warning once (O(1) via `seen`), cap the per-expansion list at
/// [`MAX_PLAN_WARNINGS`], and emit its human `tracing::warn!` line at most
/// once per process (scratch readiness clones, validation clones, and
/// re-expansions otherwise repeat the same line). Free function so
/// expansion loops can pass disjoint `&mut self.plan_warnings` /
/// `&mut self.plan_warning_seen` fields while iterating `&self.rules`.
fn emit_plan_warning(
    warnings: &mut Vec<PlanWarning>,
    seen: &mut std::collections::HashSet<PlanWarning>,
    warning: PlanWarning,
) {
    if warnings.len() >= MAX_PLAN_WARNINGS {
        return;
    }
    if !seen.insert(warning.clone()) {
        return;
    }
    static EMITTED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    let should_log = {
        let mut emitted = EMITTED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        emitted.insert(warning.message.clone())
    };
    if should_log {
        tracing::warn!("{}", warning.message);
    }
    warnings.push(warning);
}

/// Render a bound fan-out value as a quoted `when` literal: single-quoted
/// unless the value contains `'`, in which case double-quoted. The wrapper
/// quote is escaped by DOUBLING it — the evaluator's `strip_quotes` undoes
/// exactly this (#537: a value containing both quote types used to be
/// double-quoted with its inner `"` raw, breaking the predicate for every
/// later resume/re-check).
fn render_quoted_when_literal(value: &str) -> String {
    let rendered = crate::executor::process::render_wildcard_value(value);
    if rendered.contains('\'') {
        format!("\"{}\"", rendered.replace('"', "\"\""))
    } else {
        format!("'{}'", rendered.replace('\'', "''"))
    }
}

/// Matches a bare `{<name>}` placeholder whose name is word characters only
/// — the same grammar as [`crate::wildcard::extract_wildcards`] — for baking
/// `input_groups` instance bindings into `when`. Namespaced tokens
/// (`input_group.x`, `meta.x`, `config.x`, `wildcard.x`) contain a dot and
/// never match, so an unknown `{input_group.<name>}` stays visible to the
/// residual-reference check.
static INSTANCE_PLACEHOLDER_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\{(\w+)\}").expect("valid instance placeholder regex")
    });

/// If the `wildcard.<key>` match at `start..end` is the whole braced
/// token `{wildcard.<key>}` (optional whitespace inside the braces, e.g.
/// `{ wildcard.k }`), return the full brace span. The caller has already
/// ruled out quoted literals, so braces here are placeholders.
fn braced_wildcard_token_span(when: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let prefix = when[..start].trim_end();
    let open = prefix.strip_suffix('{')?;
    let suffix = &when[end..];
    let trimmed = suffix.trim_start();
    if !trimmed.starts_with('}') {
        return None;
    }
    let token_end = end + (suffix.len() - trimmed.len()) + '}'.len_utf8();
    Some((open.len(), token_end))
}

impl WorkflowConfig {
    /// Expand rules that contain pair or group wildcards into concrete instances.
    ///
    /// Scans each rule for wildcard placeholders:
    /// - Rules containing `{experiment}`, `{control}`, or `{pair_id}` are
    ///   expanded once per entry in `self.pairs`.
    /// - Backward-compatible aliases `{tumor}` and `{normal}` are also
    ///   recognized.
    /// - Rules containing `{group}` or `{sample}` are expanded once per
    ///   (group, sample) combination in `self.sample_groups`.
    /// - Rules without any of these wildcards are kept unchanged.
    ///
    /// The expanded rule names follow the pattern `{original_name}_{suffix}`,
    /// where the suffix is the `pair_id` for pair rules or `{group}_{sample}`
    /// for group rules.
    ///
    /// After calling this method, `self.rules` contains only concrete rules
    /// (no pair/group wildcards) and the DAG can be built normally.
    ///
    /// # Errors
    ///
    /// Returns an error if duplicate rule names would be produced (e.g., two
    /// pairs with the same `pair_id`), or if a pair/group is defined but no
    /// rules reference its wildcards (this is not an error—those pairs are
    /// simply ignored).
    /// Build the `wildcard.<key>` evaluation context for one expansion combo.
    ///
    /// Optional pair wildcards (`experiment_type`, `tumor_type`) are filled
    /// with empty strings so `wildcard.experiment_type != ''` predicates see
    /// a definite value (missing keys otherwise evaluate false). Metadata
    /// keys flow in through the combo itself.
    pub(crate) fn expansion_when_context(
        combo: &crate::wildcard::WildcardValues,
    ) -> HashMap<String, String> {
        let mut ctx: HashMap<String, String> =
            combo.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for key in [
            "pair_id",
            "experiment",
            "control",
            "tumor",
            "normal",
            "experiment_type",
            "tumor_type",
            "group",
            "sample",
        ] {
            ctx.entry(key.to_string()).or_default();
        }
        ctx
    }

    /// Resolve a kept instance's `when` wildcard references to that
    /// instance's own bindings, so the execution-time re-check re-evaluates
    /// the same per-instance verdict without a wildcard context.
    ///
    /// Both spellings are recognized: bare `wildcard.<key>` and the braced
    /// placeholder `{wildcard.<key>}` (issue #1717; optional whitespace
    /// inside the braces such as `{ wildcard.k }`). Braced tokens are
    /// treated as a unit — the braces are part of the token span, the
    /// operator context is read from text outside the braces, and an
    /// unbound braced token is left exactly as written (the evaluator
    /// normalizes it and an absent key decides false, like the bare form).
    ///
    /// Context rules (bound values only):
    ///
    /// - comparison operand (`==`, `!=`, `>=`, `<=`, `>`, `<` on either
    ///   side) → the bound value as a quoted literal (the evaluator
    ///   compares literals properly),
    /// - `len(<operand>)` → the bound value as a quoted literal, so the
    ///   evaluator's `len(...)` counts the value's characters instead of
    ///   the word `true`/`false`,
    /// - any other position (standalone, after `!`, inside `&&`/`||`) →
    ///   the literal `true`/`false` for the bound value.
    ///
    /// A match that starts or ends inside a single- or double-quoted
    /// literal (quote state tracked with the evaluator's own
    /// [`QuoteState`](crate::executor::process::QuoteState), including
    /// escaped quotes) is left byte-for-byte untouched and is not part of
    /// any replacement — `'wildcard.sample'` inside quotes is data, not a
    /// reference. Keys absent from the combo are left untouched: they were
    /// non-decisive for a kept instance, and the strict unbound→false
    /// semantics at execution mirror the expansion-time verdict.
    ///
    /// Without this, the strict missing-key semantics added to the `when`
    /// evaluator would veto every fan-out instance at execution time (no
    /// pair/group context exists there) — the live snparcher incident was
    /// the reverse failure: an unbound key evaluated TRUE at expansion.
    pub(crate) fn bake_wildcard_when(
        when: &str,
        combo: &crate::wildcard::WildcardValues,
    ) -> String {
        // Longest-first so `>=` wins over `>`, `==`/`!=` are not confused
        // with `=`/`!` (which are not comparison operators here).
        const OPS: &[&str] = &[">=", "<=", "==", "!=", ">", "<"];

        let bytes = when.as_bytes();
        let mut quote = crate::executor::process::QuoteState::default();
        let mut quote_pos = 0usize;
        let advance_quote =
            |quote: &mut crate::executor::process::QuoteState, from: usize, to: usize| {
                for i in from..to {
                    quote.advance(bytes, i);
                }
            };

        let mut result = String::with_capacity(when.len());
        let mut cursor = 0usize;
        for cap in WHEN_WILDCARD_REF_RE.captures_iter(when) {
            let m = cap.get(0).expect("full match");
            let key = cap.get(1).expect("key group").as_str();
            let (start, end) = (m.start(), m.end());

            advance_quote(&mut quote, quote_pos, start);
            let starts_in_quote = quote.in_quote();
            advance_quote(&mut quote, start, end);
            quote_pos = end;
            // Inside a quoted literal the text is data, not a reference:
            // leave it untouched and let the cursor pick it up verbatim.
            if starts_in_quote || quote.in_quote() {
                continue;
            }

            // Braced token: `{wildcard.<key>}` with optional whitespace
            // inside the braces; the braces are part of the token span.
            let braced_span = braced_wildcard_token_span(when, start, end);
            let (token_start, token_end) = braced_span.unwrap_or((start, end));
            result.push_str(&when[cursor..token_start]);

            // Non-space context around the token (outside any braces)
            // decides its position.
            let after = when[token_end..].trim_start();
            let before = when[..token_start].trim_end();
            let in_len = before.ends_with("len(") && after.starts_with(')');
            let in_comparison = OPS
                .iter()
                .any(|op| after.starts_with(op) || before.ends_with(op));

            match combo.get(key) {
                // Comparison / len operand → quoted literal of the value.
                Some(value) if in_len || in_comparison => {
                    result.push_str(&render_quoted_when_literal(value));
                }
                // Truthiness position → literal true/false.
                Some(value) => {
                    let truthy = !value.is_empty() && value != "false" && value != "0";
                    result.push_str(if truthy { "true" } else { "false" });
                }
                // Unbound: leave the token (braced or bare) for the strict
                // execution-time evaluator (false — same verdict as
                // expansion).
                None => result.push_str(&when[token_start..token_end]),
            }
            cursor = token_end;
        }
        result.push_str(&when[cursor..]);
        result
    }

    /// Per-instance `{<name>}` placeholder substitution for `when`
    /// expressions in `input_groups` fan-out (issue #1717): the instance
    /// map binds the group key and `keep` wildcards under bare names
    /// (`{sample}`, `{lane}`), and the generic `expand_group_text` pass
    /// would splice them unquoted — `{sample} == 'S1'` would become
    /// `S1 == 'S1'`, which the symmetric, fail-closed evaluator decides
    /// false. This baker applies the same context rules as
    /// [`Self::bake_wildcard_when`]:
    ///
    /// - comparison operand (`==`, `!=`, `>=`, `<=`, `>`, `<` on either
    ///   side) or `len(<operand>)` → the value as a quoted literal,
    /// - any other position (standalone, after `!`, inside `&&`/`||`) →
    ///   the literal `true`/`false` for the value.
    ///
    /// Names absent from `instance_map` (e.g. `{threads}`) and namespaced
    /// tokens (`{input_group.x}`, `{meta.x}`, `{config.x}`, `{wildcard.x}` —
    /// all contain a dot and do not match the `\w+` placeholder grammar)
    /// are left byte-for-byte untouched. Matches inside quoted literals are
    /// data and left untouched, using the evaluator's own [`QuoteState`]
    /// (including escaped quotes).
    pub(crate) fn bake_instance_placeholders_when(
        when: &str,
        instance_map: &crate::wildcard::WildcardValues,
    ) -> String {
        const OPS: &[&str] = &[">=", "<=", "==", "!=", ">", "<"];

        let bytes = when.as_bytes();
        let mut quote = crate::executor::process::QuoteState::default();
        let mut quote_pos = 0usize;
        let advance_quote =
            |quote: &mut crate::executor::process::QuoteState, from: usize, to: usize| {
                for i in from..to {
                    quote.advance(bytes, i);
                }
            };

        let mut result = String::with_capacity(when.len());
        let mut cursor = 0usize;
        for cap in INSTANCE_PLACEHOLDER_RE.captures_iter(when) {
            let m = cap.get(0).expect("full match");
            let name = cap.get(1).expect("name group").as_str();
            let (start, end) = (m.start(), m.end());

            advance_quote(&mut quote, quote_pos, start);
            let starts_in_quote = quote.in_quote();
            advance_quote(&mut quote, start, end);
            quote_pos = end;
            if starts_in_quote || quote.in_quote() {
                continue;
            }
            let Some(value) = instance_map.get(name) else {
                continue;
            };
            result.push_str(&when[cursor..start]);

            // Non-space context around the token decides its position.
            let after = when[end..].trim_start();
            let before = when[..start].trim_end();
            let in_len = before.ends_with("len(") && after.starts_with(')');
            let in_comparison = OPS
                .iter()
                .any(|op| after.starts_with(op) || before.ends_with(op));

            if in_len || in_comparison {
                // Comparison / len operand → quoted literal of the value.
                result.push_str(&render_quoted_when_literal(value));
            } else {
                // Truthiness position → literal true/false.
                let truthy = !value.is_empty() && value != "false" && value != "0";
                result.push_str(if truthy { "true" } else { "false" });
            }
            cursor = end;
        }
        result.push_str(&when[cursor..]);
        result
    }

    /// Per-instance `{meta.<column>}` substitution for `when` expressions,
    /// mirroring [`Self::bake_wildcard_when`] so the execution-time re-check
    /// re-evaluates the same per-instance verdict:
    ///
    /// - comparison operand → the metadata value as a quoted literal
    ///   (`'SE' == 'SE'` — the evaluator's literal comparison requires
    ///   quotes on both sides),
    /// - bare truthiness position → `true`/`false` for the value,
    /// - missing row OR column → `''` in a comparison (a closed gate) and
    ///   `false` in a truthiness position — never a bare token, which the
    ///   evaluator's default-true fallback would run.
    pub(crate) fn bake_meta_when(
        when: &str,
        table: &crate::wildcard::MetadataTable,
        combo: &crate::wildcard::WildcardValues,
    ) -> String {
        const OPS: &[&str] = &[">=", "<=", "==", "!=", ">", "<"];

        let row = crate::wildcard::metadata_row_for(combo, table);
        let mut result = String::with_capacity(when.len());
        let mut cursor = 0usize;
        for cap in crate::config::META_NS_RE.captures_iter(when) {
            let m = cap.get(0).expect("full match");
            let column = cap.get(1).expect("column group").as_str();
            let (start, end) = (m.start(), m.end());
            result.push_str(&when[cursor..start]);

            // Non-space context around the token decides its position.
            let after = when[end..]
                .find(|c: char| !c.is_whitespace())
                .map(|i| &when[end + i..])
                .unwrap_or_default();
            let before = when[..start].trim_end();
            let in_comparison = OPS
                .iter()
                .any(|op| after.starts_with(op) || before.ends_with(op));

            match row.and_then(|r| r.get(column)) {
                // Comparison operand → quoted literal of the metadata value.
                Some(value) if in_comparison => {
                    result.push_str(&render_quoted_when_literal(value));
                }
                // Bare truthiness position → literal true/false.
                Some(value) => {
                    let truthy = !value.is_empty() && value != "false" && value != "0";
                    result.push_str(if truthy { "true" } else { "false" });
                }
                // Missing row or column: a closed gate, never a bare token.
                None if in_comparison => result.push_str("''"),
                None => result.push_str("false"),
            }
            cursor = end;
        }
        result.push_str(&when[cursor..]);
        result
    }

    /// The pairs that survive the pair-level `when` gate (config-only
    /// evaluation) — the combo source for the pair fan-out and for the
    /// static binding model, so the two cannot disagree on which pairs
    /// exist at plan time.
    pub(crate) fn active_pairs_with(
        &self,
        config_values: &HashMap<String, toml::Value>,
    ) -> Vec<crate::config::ExperimentControlPair> {
        self.pairs
            .iter()
            .filter(|pair| {
                pair.when.as_deref().is_none_or(|when| {
                    crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                        when,
                        config_values,
                        &HashMap::new(),
                        self.base_dir.as_deref(),
                    )
                })
            })
            .cloned()
            .collect()
    }

    /// Whether one fan-out instance survives the rule-level `when` gate
    /// (`snakemake`-style DAG morphing). Both namespaces are baked before
    /// evaluation — a raw `{meta.<col>}` token hits the evaluator's
    /// default-true fallback otherwise. Shared by `expand_wildcards` (the
    /// instance set it materializes) and [`Self::common_fanout_bindings`]
    /// (the static model of that set), so the two cannot drift.
    pub(crate) fn instance_when_survives(
        &self,
        rule: &Rule,
        combo: &crate::wildcard::WildcardValues,
        config_values: &HashMap<String, toml::Value>,
    ) -> bool {
        matches!(
            self.instance_when_decision(rule, combo, config_values, &[]),
            InstanceWhenDecision::Keep { .. }
        )
    }

    /// Per-instance `when` decision for one expansion combo (issue #1625).
    ///
    /// `Drop` carries `runtime_paths`: when the plan-time verdict is
    /// decided false only because a runtime file atom cannot be evaluated
    /// yet (a missing `file_exists` target, or a stale pending output read
    /// by a runtime reader), the probe returns those paths so the caller
    /// can emit `W047`. An ordinary plan-time prune (wildcard/config
    /// mismatch, or a present `file_exists` target) yields an empty list.
    fn instance_when_decision(
        &self,
        rule: &Rule,
        combo: &crate::wildcard::WildcardValues,
        config_values: &HashMap<String, toml::Value>,
        pending_outputs: &[String],
    ) -> InstanceWhenDecision {
        let Some(when) = rule.when.as_deref() else {
            return InstanceWhenDecision::Keep { baked: None };
        };
        if !(when.contains("wildcard.") || when.contains("{meta.")) {
            return InstanceWhenDecision::Keep { baked: None };
        }
        let combo_values = Self::expansion_when_context(combo);
        // A rule's own scatter variable is bound later by the scatter pass,
        // after pair/group/value filtering (issue #1669 review). Treat
        // `wildcard.<scatter_var>` as undecided here so a condition that
        // depends on it cannot prune the pre-scatter instance; the verdict
        // is re-evaluated per scatter instance at plan and execution time.
        let deferred_scatter: Option<std::collections::HashSet<String>> = rule
            .scatter
            .as_ref()
            .map(|scatter| scatter.variable.trim())
            .filter(|variable| !variable.is_empty())
            .map(|variable| std::collections::HashSet::from([variable.to_string()]));
        let baked = Self::bake_wildcard_when(when, combo);
        let baked = Self::bake_meta_when(&baked, &self.metadata, combo);
        // Resolve relative runtime-reader paths against the run workdir
        // when the caller supplied one, falling back to the workflow root
        // (never the process cwd) for plan-only callers.
        let eval_workdir = self.when_workdir.as_deref().or(self.base_dir.as_deref());
        if crate::executor::process::evaluate_condition_with_wildcards_and_base_dir_deferring(
            &baked,
            config_values,
            &combo_values,
            eval_workdir,
            self.base_dir.as_deref(),
            deferred_scatter.as_ref(),
        ) {
            return InstanceWhenDecision::Keep { baked: Some(baked) };
        }
        let runtime_paths = crate::executor::process::plan_time_runtime_file_dependencies_detailed(
            &baked,
            config_values,
            &combo_values,
            eval_workdir,
            self.base_dir.as_deref(),
            pending_outputs,
            deferred_scatter.as_ref(),
        )
        .unwrap_or_default();
        InstanceWhenDecision::Drop { runtime_paths }
    }

    /// Concrete declared outputs for every instance the current expansion
    /// domains can materialize: wildcard values come from the actual active
    /// pairs / sample groups / `[[values]]` tables (constraints and
    /// per-instance `when` gates applied), with scatter values and
    /// `{meta.*}` substitution expanded. Unresolved templates (fresh
    /// `output_pattern` wildcards, orphan placeholders) are omitted so they
    /// cannot falsely match non-instantiated paths (issue #1625 review).
    fn expansion_concrete_outputs(
        &self,
        pair_combos: &[crate::wildcard::WildcardValues],
        group_combos: &[crate::wildcard::WildcardValues],
        compiled_constraints: &HashMap<String, regex::Regex>,
        config_values: &HashMap<String, toml::Value>,
    ) -> Result<Vec<ConcreteOutput>> {
        let mut outputs = Vec::new();
        for rule in &self.rules {
            if !rule.input_groups.is_empty() {
                self.push_concrete_rule_outputs(
                    rule,
                    &crate::wildcard::WildcardValues::new(),
                    true,
                    &mut outputs,
                );
                continue;
            }
            let active_tables = self.active_value_tables_for_rule(rule);
            let active_refs: Vec<&ValueGroup> = active_tables.iter().collect();
            let value_combos = self.cartesian_value_combos(&active_refs)?;
            let meta_keyed = if self.metadata.is_empty() {
                false
            } else if !group_combos.is_empty() {
                self.meta_outputs_keyed(rule, group_combos)
            } else {
                self.meta_outputs_keyed(rule, pair_combos)
            };
            let branch = self.rule_fanout_branch(
                rule,
                !pair_combos.is_empty(),
                !group_combos.is_empty(),
                meta_keyed,
            );
            let mut combos: Vec<crate::wildcard::WildcardValues> = Vec::new();
            match branch {
                super::RuleFanoutBranch::Pair => {
                    for value_combo in &value_combos {
                        for pair_combo in pair_combos {
                            let mut combo = pair_combo.clone();
                            combo.extend(value_combo.clone());
                            if crate::wildcard::validate_wildcard_constraints_compiled(
                                &combo,
                                compiled_constraints,
                            )
                            .is_err()
                            {
                                continue;
                            }
                            if self.instance_when_survives(rule, &combo, config_values) {
                                combos.push(combo);
                            }
                        }
                    }
                }
                super::RuleFanoutBranch::Group => {
                    for value_combo in &value_combos {
                        for group_combo in group_combos {
                            let mut combo = group_combo.clone();
                            combo.extend(value_combo.clone());
                            if crate::wildcard::validate_wildcard_constraints_compiled(
                                &combo,
                                compiled_constraints,
                            )
                            .is_err()
                            {
                                continue;
                            }
                            if self.instance_when_survives(rule, &combo, config_values) {
                                combos.push(combo);
                            }
                        }
                    }
                }
                super::RuleFanoutBranch::Values => {
                    for combo in &value_combos {
                        if crate::wildcard::validate_wildcard_constraints_compiled(
                            combo,
                            compiled_constraints,
                        )
                        .is_err()
                        {
                            continue;
                        }
                        if self.instance_when_survives(rule, combo, config_values) {
                            combos.push(combo.clone());
                        }
                    }
                }
                super::RuleFanoutBranch::None => {
                    combos.push(crate::wildcard::WildcardValues::new());
                }
            }
            if let Some(scatter) = &rule.scatter {
                let mut values = scatter.values.clone();
                if values.is_empty()
                    && let Some(ref origin) = scatter.values_from
                    && let Some(resolved) = self.resolve_config_list(origin)
                {
                    values = resolved;
                }
                if !values.is_empty() {
                    let base_combos = std::mem::take(&mut combos);
                    for base in base_combos {
                        for value in &values {
                            let mut combo = base.clone();
                            combo.insert(scatter.variable.clone(), value.clone());
                            combos.push(combo);
                        }
                    }
                }
            }
            let meta_guarded = matches!(
                branch,
                super::RuleFanoutBranch::Values | super::RuleFanoutBranch::None
            );
            for combo in &combos {
                self.push_concrete_rule_outputs(rule, combo, meta_guarded, &mut outputs);
            }
        }
        Ok(outputs)
    }

    /// Expand one rule's declared output(s) for one concrete combo into
    /// config-expanded paths, dropping anything with unresolved placeholders.
    fn push_concrete_rule_outputs(
        &self,
        rule: &Rule,
        combo: &crate::wildcard::WildcardValues,
        meta_guarded: bool,
        outputs: &mut Vec<ConcreteOutput>,
    ) {
        let mut paths = expand_rule_patterns(&rule.output, combo).to_vec();
        if paths.iter().any(|path| path.contains("{meta.")) {
            let mut temp = rule.clone();
            temp.output = FilePatterns::List(paths);
            if meta_guarded {
                self.apply_instance_meta_guarded(&mut temp, combo);
            } else {
                self.apply_instance_meta(&mut temp, combo);
            }
            paths = temp.output.to_vec();
        }
        for path in paths {
            let expanded = expand_config_vars_in_path(&path, &self.config);
            if expanded.contains('{') {
                continue;
            }
            outputs.push(ConcreteOutput {
                rule: rule.name.clone(),
                path: expanded,
            });
        }
        if let Some(pattern) = &rule.output_pattern {
            let mut expanded =
                crate::wildcard::expand_pattern(pattern, combo).unwrap_or_else(|_| pattern.clone());
            expanded = crate::wildcard::expand_values_namespace(&expanded, combo);
            if expanded.contains("{meta.") {
                let mut temp = rule.clone();
                temp.output_pattern = Some(expanded);
                if meta_guarded {
                    self.apply_instance_meta_guarded(&mut temp, combo);
                } else {
                    self.apply_instance_meta(&mut temp, combo);
                }
                expanded = temp.output_pattern.unwrap_or_default();
            }
            let expanded = expand_config_vars_in_path(&expanded, &self.config);
            if !expanded.contains('{') {
                outputs.push(ConcreteOutput {
                    rule: rule.name.clone(),
                    path: expanded,
                });
            }
        }
    }

    /// Build the `W047` [`PlanWarning`] for a dropped per-instance `when`
    /// (issue #1625). `runtime_paths` are the expanded runtime file atoms
    /// the probe reported as unavailable when the gate was evaluated in
    /// `phase`, each classified as ordinary missing vs pending output of
    /// this run (stale/absent, regenerated by a producer).
    fn build_instance_when_warning(
        &self,
        rule: &Rule,
        combo: &crate::wildcard::WildcardValues,
        runtime_paths: &[crate::executor::process::DeferredRuntimePath],
        phase: WarningPhase,
        producer_index: &ProducerIndex,
    ) -> PlanWarning {
        let condition = rule.when.clone().unwrap_or_default();
        let mut wildcard_context = std::collections::BTreeMap::new();
        for cap in WHEN_WILDCARD_REF_RE.captures_iter(&condition) {
            let Some(key) = cap.get(1).map(|m| m.as_str().to_string()) else {
                continue;
            };
            if wildcard_context.contains_key(&key) {
                continue;
            }
            let value = combo
                .get(&key)
                .cloned()
                .unwrap_or_else(|| "<unbound>".to_string());
            wildcard_context.insert(key, value);
        }
        let metadata_row = crate::wildcard::metadata_row_for(combo, &self.metadata);
        let mut meta_context = std::collections::BTreeMap::new();
        for cap in crate::config::META_NS_RE.captures_iter(&condition) {
            let Some(column) = cap.get(1).map(|m| m.as_str().to_string()) else {
                continue;
            };
            if meta_context.contains_key(&column) {
                continue;
            }
            let value = metadata_row
                .and_then(|row| row.get(&column))
                .cloned()
                .unwrap_or_else(|| "<unbound>".to_string());
            meta_context.insert(column, value);
        }
        let mut context_parts: Vec<String> = wildcard_context
            .iter()
            .map(|(key, value)| format!("wildcard.{key}={value:?}"))
            .collect();
        context_parts.extend(
            meta_context
                .iter()
                .map(|(column, value)| format!("meta.{column}={value:?}")),
        );
        let context_display = if context_parts.is_empty() {
            "no wildcard/meta binding".to_string()
        } else {
            context_parts.join(", ")
        };
        let mut produced_by: Vec<String> = runtime_paths
            .iter()
            .flat_map(|entry| producer_index.producers_for(&entry.path))
            .collect();
        produced_by.sort();
        produced_by.dedup();
        let missing_paths: Vec<&str> = runtime_paths
            .iter()
            .filter(|entry| !entry.pending)
            .map(|entry| entry.path.as_str())
            .collect();
        let pending_paths: Vec<&str> = runtime_paths
            .iter()
            .filter(|entry| entry.pending)
            .map(|entry| entry.path.as_str())
            .collect();
        let display = |paths: &[&str]| -> String {
            paths
                .iter()
                .map(|path| format!("'{path}'"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let names_for = |paths: &[&str]| -> Vec<String> {
            let mut names: Vec<String> = paths
                .iter()
                .flat_map(|path| producer_index.producers_for(path))
                .collect();
            names.sort();
            names.dedup();
            names
        };
        let producer_note = |names: &[String], fallback: &str| -> String {
            if names.is_empty() {
                fallback.to_string()
            } else {
                format!("declared output of rule(s): {}", names.join(", "))
            }
        };
        let (phase_display, phase_short) = match phase {
            WarningPhase::Plan => ("at plan time", "plan time"),
            WarningPhase::Runtime => (
                "during runtime output_pattern instantiation",
                "runtime output_pattern instantiation",
            ),
        };
        let (message, suggestion) = if pending_paths.is_empty() {
            let paths_display = display(&missing_paths);
            let note = producer_note(
                &produced_by,
                "no rule declares it as an output (a dynamic runtime flag)",
            );
            let first_path = runtime_paths
                .first()
                .map(|entry| entry.path.as_str())
                .unwrap_or("the flag file");
            let remediation = match phase {
                WarningPhase::Plan => format!(
                    "pre-create '{first_path}' before planning/run, arrange inputs so it \
                     exists at plan time"
                ),
                WarningPhase::Runtime => format!(
                    "ensure '{first_path}' exists when the consumer is instantiated, arrange \
                     inputs so it is available at that point"
                ),
            };
            let message = format!(
                "[W047] when dropped wildcard-gated instance of rule '{}' {phase_display} ({}): \
                 runtime file path(s) not yet available: {} ({}); condition: `{}`. The instance \
                 is not in the plan, so a producer writing the file later cannot re-admit it — \
                 {remediation}, or replace the runtime file atom with a plan-time predicate \
                 (config.*, wildcard.*, {{meta.*}})",
                rule.name, context_display, paths_display, note, condition
            );
            let suggestion = match phase {
                WarningPhase::Plan => format!(
                    "pre-create {} before planning/run (e.g. `touch {first_path}`), arrange the \
                     workflow/inputs so the file exists when the plan is built, or replace the runtime \
                     `file_exists(...)` term with plan-time values (`config.*`, `wildcard.*`, \
                     `{{meta.*}}`). A `file_exists` atom inside a per-instance (`wildcard.*`/`{{meta.*}}`) \
                     `when` is decided at plan time (issue #241/#1625); a flag produced during the run \
                     cannot re-admit a dropped instance",
                    paths_display
                ),
                WarningPhase::Runtime => format!(
                    "ensure {} exists when the runtime `output_pattern` consumer is instantiated \
                     (e.g. `touch {first_path}`), arrange the workflow/inputs so the runtime value is \
                     available then, or replace the runtime file atom with plan-time values \
                     (`config.*`, `wildcard.*`, `{{meta.*}}`). The per-instance `when` gate is \
                     evaluated per output_pattern instance (issue #1625); a missing runtime value \
                     drops that instance from the instantiated plan",
                    paths_display
                ),
            };
            (message, suggestion)
        } else {
            let missing_display = display(&missing_paths);
            let pending_display = display(&pending_paths);
            let missing_note = producer_note(
                &names_for(&missing_paths),
                "no rule declares it as an output (a dynamic runtime flag)",
            );
            let pending_note =
                producer_note(&names_for(&pending_paths), "declared output of this run");
            let missing_part = if missing_paths.is_empty() {
                String::new()
            } else {
                format!(
                    "runtime file path(s) not yet available: {missing_display} ({missing_note}); "
                )
            };
            let message = format!(
                "[W047] when dropped wildcard-gated instance of rule '{}' {phase_display} ({}): \
                 {missing_part}pending output path(s) not yet regenerated: {pending_display} \
                 ({pending_note}); condition: `{}`. The instance is not in the plan, so the \
                 stale or absent value read at {phase_short} cannot be re-admitted once the \
                 producer regenerates it — treat pending output(s) as outputs of this run; \
                 avoid deciding a per-instance `when` from a pending output, or replace the \
                 runtime reader with plan-time values (config.*, wildcard.*, {{meta.*}})",
                rule.name, context_display, condition
            );
            let missing_clause = if missing_paths.is_empty() {
                String::new()
            } else {
                let first_missing = missing_paths[0];
                format!(
                    "for the ordinary missing positive path(s) {missing_display} ({missing_note}), \
                     pre-create them before planning/run (e.g. `touch {first_missing}`) or arrange \
                     inputs so they exist; "
                )
            };
            let suggestion = format!(
                "{missing_clause}do not supply placeholder files for pending output(s) \
                 {pending_display} ({pending_note}): a producer rule of this run regenerates \
                 them, so the value read at {phase_short} is stale or absent. Avoid deciding a \
                 per-instance (`wildcard.*`/`{{meta.*}}`) `when` from a pending output, or replace \
                 the runtime reader with plan-time values (`config.*`, `wildcard.*`, `{{meta.*}}`)"
            );
            (message, suggestion)
        };
        PlanWarning {
            code: "W047".to_string(),
            rule: rule.name.clone(),
            wildcard_context,
            meta_context,
            condition,
            missing_paths: runtime_paths
                .iter()
                .map(|entry| entry.path.clone())
                .collect(),
            produced_by,
            message,
            suggestion,
        }
    }

    /// Record a plan warning once (deduped by O(1) content hash) and emit
    /// its human `tracing::warn!` line (once per process).
    fn emit_plan_warning(&mut self, warning: PlanWarning) {
        emit_plan_warning(
            &mut self.plan_warnings,
            &mut self.plan_warning_seen,
            warning,
        );
    }

    /// The wildcard names bound on EVERY instance this rule materializes
    /// in its pair/group fan-out: the intersection of the per-combo key
    /// sets over the (value-combo × fan-out-combo) grid `expand_wildcards`
    /// creates, after the pair-level `when`, the wildcard constraints, and
    /// the per-instance `when` filter.
    ///
    /// The static E024 exemption must not out-approximate the runtime
    /// binding: a metadata column declared on only SOME [[sample_groups]]
    /// entries or [[pairs]] leaves the other instances without it, so a
    /// token naming it is a real defect for those instances — validate/
    /// lint may not stay green while the plan/runtime gate rejects the
    /// workflow (issue #1470 review).
    ///
    /// `None` when the instance set cannot be computed (an invalid value
    /// table or constraint regex, reported by its own diagnostic) or is
    /// empty (no instance materializes, so nothing can fail). Callers
    /// then fall back to the historical declared vocabulary.
    pub(crate) fn common_fanout_bindings(
        &self,
        rule: &Rule,
        branch: super::RuleFanoutBranch,
    ) -> Option<std::collections::HashSet<String>> {
        let config_values: HashMap<String, toml::Value> = self
            .config
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let active_tables = self.active_value_tables_for_rule(rule);
        let active_tables: Vec<&ValueGroup> = active_tables.iter().collect();
        let value_combos = self.cartesian_value_combos(&active_tables).ok()?;
        let compiled_constraints = self.compiled_wildcard_constraints().ok()?;
        let combos: Vec<crate::wildcard::WildcardValues> = match branch {
            super::RuleFanoutBranch::Pair => crate::wildcard::wildcard_combinations_from_pairs(
                &self.active_pairs_with(&config_values),
            ),
            super::RuleFanoutBranch::Group => {
                crate::wildcard::wildcard_combinations_from_groups(&self.sample_groups)
            }
            _ => return None,
        };
        let mut common: Option<std::collections::HashSet<String>> = None;
        for value_combo in &value_combos {
            for fanout_combo in &combos {
                let mut merged = fanout_combo.clone();
                merged.extend(value_combo.clone());
                if crate::wildcard::validate_wildcard_constraints_compiled(
                    &merged,
                    &compiled_constraints,
                )
                .is_err()
                {
                    continue;
                }
                if !self.instance_when_survives(rule, &merged, &config_values) {
                    continue;
                }
                let keys: std::collections::HashSet<String> = merged.into_keys().collect();
                common = Some(match common {
                    None => keys,
                    Some(previous) => previous.intersection(&keys).cloned().collect(),
                });
            }
        }
        common
    }

    pub fn expand_wildcards(&mut self) -> Result<()> {
        // Preserve the unexpanded templates on first expansion — checkpoint
        // re-entry (issue #78 P3) re-expands from them with merged values.
        if self.rule_templates.is_empty() {
            self.rule_templates = self.rules.clone();
        }
        use crate::wildcard::{
            expand_pattern, validate_wildcard_constraints_compiled,
            wildcard_combinations_from_groups, wildcard_combinations_from_pairs,
        };

        // Pair-level `when` gating (snakemake-style DAG morphing at pair
        // scope): pairs whose `when` evaluates false declare no rule
        // instances. The static [[pairs]] table can therefore carry
        // profile-switched sample sets — a toggle in `config` decides
        // which pairs fan out.
        //
        // Plan-time typo guard: a `config.<key>` reference absent from
        // [config] evaluates false (unbound→false, #199) — at pair scope
        // that silently drops the pair's whole rule set, so warn once per
        // pair+key, matching the {meta.<column>} typo-warning style.
        for pair in &self.pairs {
            if let Some(when) = pair.when.as_deref() {
                for key in crate::config::pair_when_unknown_config_keys(when, &self.config) {
                    tracing::warn!(
                        pair_id = %pair.pair_id,
                        key,
                        "pair `when` references 'config.{key}' but [config] defines no such key — the condition evaluates false and the pair fans out no rules"
                    );
                }
            }
        }
        // `config_values` is loop-invariant across the pair gate above and
        // every per-instance `when` filter below (it mirrors `self.config`,
        // which never changes during expansion) — cloned once per workflow,
        // not once per wildcard combination (#268 item 4).
        let config_values: HashMap<String, toml::Value> = self
            .config
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let active_pairs = self.active_pairs_with(&config_values);
        let pair_combos = wildcard_combinations_from_pairs(&active_pairs);
        let group_combos = wildcard_combinations_from_groups(&self.sample_groups);

        // Rebuild expansion provenance from scratch — this method may run on a
        // config that was expanded before.
        self.expansion_samples.clear();
        self.expansion_values.clear();
        self.expansion_pairs.clear();
        self.expansion_instance_combos.clear();
        self.when_skipped_outputs.clear();
        // Issue #1625: plan warnings are rebuilt with the expansion.
        self.plan_warnings.clear();
        self.plan_warning_seen.clear();

        // Environment field-level validation (the CLI run path does not
        // call per-rule `validate`): `gpus` requires a container backend.
        for rule in &self.rules {
            rule.environment.validate_gpus().map_err(|e| match e {
                crate::error::OxoFlowError::Validation {
                    message,
                    suggestion,
                    ..
                } => crate::error::OxoFlowError::Validation {
                    message: format!("rule '{}': {message}", rule.name),
                    rule: Some(rule.name.clone()),
                    suggestion,
                },
                other => other,
            })?;
        }
        for (name, spec) in &self.env_groups {
            spec.validate_gpus().map_err(|e| match e {
                crate::error::OxoFlowError::Validation {
                    message,
                    suggestion,
                    ..
                } => crate::error::OxoFlowError::Validation {
                    message: format!("environment group '{name}': {message}"),
                    rule: None,
                    suggestion,
                },
                other => other,
            })?;
        }

        // [[values]] tables: the shared validation (issue #760) — also
        // enforced at parse/validate time, so this call keeps the
        // standalone-expansion path equally strict.
        self.validate_values_tables()?;

        // Pre-compile constraints for performance
        let compiled_constraints = self.compiled_wildcard_constraints()?;

        // Wildcards that trigger pair expansion: the shared vocabulary
        // (#530) — fixed aliases plus every pair metadata key.
        let pair_wildcards = self.pair_fanout_wildcards();

        // Wildcards that trigger group expansion: the same shared vocabulary
        // as pairs (#530) — `wildcard_combinations_from_groups` binds
        // "group"/"sample" AND every group metadata key into every combo, so
        // trigger detection must use the identical vocabulary or a rule
        // referencing a bare `{<metadata_key>}` never expands.
        let group_wildcards = self.group_fanout_wildcards();

        // The known `{meta.<column>}` vocabulary (issue #227 item 2): the
        // union of columns any metadata row defines. Used for the
        // plan-time typo warning below.
        let metadata_columns: std::collections::HashSet<String> =
            crate::wildcard::metadata_columns(&self.metadata);

        let mut expanded_rules: Vec<Rule> = Vec::new();
        let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();
        // Track original → expanded name mapping for depends_on resolution
        let mut name_map: HashMap<String, Vec<String>> = HashMap::new();
        // input_groups rules (issue #227 item 3): fanned out in the
        // post-loop pass below, where producer outputs are known.
        let mut pending_input_groups: Vec<Rule> = Vec::new();

        // output_pattern plan-time registration (issue #227 item 5): the
        // FRESH wildcard vocabulary — wildcards of every declared
        // `output_pattern` that no existing fan-out source binds (pairs,
        // groups/{sample}, [[values]] tables). Rules referencing a fresh
        // wildcard cannot be instantiated until the producer has run and
        // the domain has been discovered: they are deferred to runtime.
        // One producer per fresh wildcard (v1); chained producers (a rule
        // consuming one fresh wildcard and producing another) are legal.
        let mut fresh_wildcards: HashMap<String, String> = HashMap::new();
        for rule in &self.rules {
            if rule.output_pattern.is_none() {
                continue;
            }
            rule.validate_output_pattern()?;
            let wildcards = crate::wildcard::extract_wildcards(
                rule.output_pattern.as_deref().unwrap_or_default(),
            );
            for w in wildcards {
                if pair_wildcards.iter().any(|pw| pw == w.as_str())
                    || group_wildcards.iter().any(|gw| gw == w.as_str())
                    || self.values.iter().any(|v| v.name == w)
                    || w.starts_with("meta.")
                    || w.starts_with("config.")
                {
                    continue;
                }
                if let Some(prev) = fresh_wildcards.get(&w) {
                    if prev == &rule.name {
                        continue;
                    }
                    // Cross-reference (chain): a producer whose pattern
                    // reuses an ALREADY-declared fresh wildcard is legal
                    // only when the rule consumes it (the wildcard appears
                    // in its inputs/shell/… and is baked per instance). A
                    // bare redeclaration would claim the same vocabulary
                    // for two producers.
                    let refs = consumer_scan_text(rule);
                    let consumes = refs.iter().any(|t| t.contains(&format!("{{{w}}}")));
                    if !consumes {
                        return Err(OxoFlowError::Validation {
                            message: format!(
                                "output_pattern rules '{prev}' and '{}' both declare the fresh \
                                 wildcard '{{{w}}}'; one producer per fresh wildcard (v1)",
                                rule.name
                            ),
                            rule: Some(rule.name.clone()),
                            suggestion: Some(
                                "rename one wildcard, or declare a single rule whose pattern \
                                 covers both domains"
                                    .to_string(),
                            ),
                        });
                    }
                    continue;
                }
                fresh_wildcards.insert(w.clone(), rule.name.clone());
            }
        }
        self.output_pattern_producers = fresh_wildcards.clone();
        // Rebuilt from scratch on every expansion (re-expansion included);
        // runtime-instantiated consumers re-enter the pending set only when
        // their domain is still empty.
        self.pending_output_pattern.clear();

        // `{meta.<column>}` plan-time typo check (issue #227 item 2, report
        // format in #375 §1): a column no row defines renders empty on
        // every instance. Collected per rule here and emitted ONCE PER
        // COLUMN after the loop — a 161-rule pipeline missing one column
        // used to print 30+ identical WARN lines.
        let mut missing_meta_columns: HashMap<String, Vec<String>> = HashMap::new();

        // Rules that mention a pair wildcard but have no pair fan-out
        // source left (issue #639 Behavior 1): `--samples` can drop every
        // [[pairs]] entry (pairs-as-regions workflows carry non-sample
        // names there), and pair-level `when` gates can exclude the whole
        // table. Collected per rule and emitted once after the loop —
        // these rules fall through the no-expansion branch and execute as
        // unexpanded templates, which the execution-time residual-wildcard
        // gate rejects with advice ("declare a value source") that does
        // not fit the actual cause.
        let mut pair_orphan_rules: Vec<String> = Vec::new();

        // Issue #1625 review: pending outputs and producer attribution are
        // CONCRETE instance outputs expanded over the actual domain values
        // (never raw templates, whose `{sample}` would match non-instantiated
        // names like `out/summary.txt`). Skip the domain expansion entirely
        // when no condition can produce a W047 warning.
        let needs_pending = self.rules.iter().any(|rule| {
            rule.when
                .as_deref()
                .is_some_and(crate::executor::process::condition_has_runtime_file_atom)
        });
        let (when_pending_outputs, producer_index) = if needs_pending {
            let concrete_outputs = self.expansion_concrete_outputs(
                &pair_combos,
                &group_combos,
                &compiled_constraints,
                &config_values,
            )?;
            let when_pending_outputs: Vec<String> = concrete_outputs
                .iter()
                .map(|output| output.path.clone())
                .collect();
            (
                when_pending_outputs,
                ProducerIndex::from_outputs(&concrete_outputs),
            )
        } else {
            (Vec::new(), ProducerIndex::from_outputs(&[]))
        };

        for rule in &self.rules {
            if !rule.input_groups.is_empty() {
                // Per-sample multi-file grouping (issue #227 item 3 — the
                // groupTuple pattern). The fan-out runs in a post-loop pass
                // once every producer's expanded literal outputs are known:
                // group enumeration must see the files the workflow ITSELF
                // will produce, not only files that pre-exist on disk. Rules
                // declaring input_groups never fan out on pair/group/value
                // wildcards — the discovered group key IS the instance's
                // binding source; any wildcard the instance map does not
                // bind stays literal and hits the execution-time
                // residual-placeholder guard (loud, attributable).
                pending_input_groups.push(rule.clone());
                continue;
            }

            // Text fields that carry per-instance substitutions, and the
            // fan-out TRIGGER set. Both definitions live on `Rule`
            // (issue #1078 F1) so lint W041 and this engine cannot drift.
            // `output_pattern` joins the trigger set; `log`, `script`, and
            // the hooks never start a fan-out (a `{sample}` only in a log
            // path would clone the rule into N instances writing the same
            // declared outputs, and `${name}` shell spellings inside a
            // script path must not be mistaken for wildcards).
            let all_text: Vec<&str> = rule.expansion_texts();
            let trigger_text: Vec<&str> = rule.fanout_trigger_texts();

            // `{meta.<column>}` plan-time typo check (issue #227 item 2): a
            // column no row defines renders empty on every instance —
            // collect once per rule+column; the aggregated warn fires after
            // the loop (issue #375 §1), matching the `{values.name}` stance
            // (warn, never error). Free-text fields (log, script, hooks)
            // are scanned too.
            if !metadata_columns.is_empty() || all_text.iter().any(|t| t.contains("{meta.")) {
                let mut meta_texts: Vec<&str> = all_text.clone();
                if let Some(ref log) = rule.log {
                    meta_texts.push(log);
                }
                // `output_pattern` carries the same per-instance
                // substitution (see `apply_instance_meta`) — a typo'd
                // column must warn here too.
                if let Some(ref op) = rule.output_pattern {
                    meta_texts.push(op);
                }
                for text in [
                    &rule.script,
                    &rule.pre_exec,
                    &rule.on_success,
                    &rule.on_failure,
                ]
                .into_iter()
                .flatten()
                {
                    meta_texts.push(text);
                }
                for column in crate::config::missing_meta_columns(&meta_texts, &metadata_columns) {
                    let refs = missing_meta_columns.entry(column.to_string()).or_default();
                    if !refs.iter().any(|r| r == &rule.name) {
                        refs.push(rule.name.clone());
                    }
                }
            }

            // #531: pair/group scope may be expressed ONLY in `when`
            // (snakemake-style per-combo gating, e.g.
            // `when = "wildcard.control != ''"`). The literal text
            // `wildcard.control` contains no `{control}`, so the bare
            // brace match missed it and the rule fell through to the
            // no-expansion branch — the strict unbound→false evaluator
            // then skipped every instance and the rule silently ran zero
            // times. Match both spellings.
            let mentions_pair = trigger_text.iter().any(|t| {
                pair_wildcards.iter().any(|w| {
                    t.contains(&format!("{{{w}}}")) || t.contains(&format!("wildcard.{w}"))
                })
            });
            if mentions_pair && pair_combos.is_empty() {
                // Collector before the fresh-wildcard `continue` below:
                // deferred consumers that lost their pair source are
                // flagged too (collectors never short-circuit).
                pair_orphan_rules.push(rule.name.clone());
            }

            // Issue #1078 F1: a `{meta.<column>}` reference in OUTPUT can
            // imply the sample domain when a metadata table and group/pair
            // combos exist. The output must be uniquely keyed by its meta
            // tokens (H5): fanning out `batch_{meta.batch}.tsv` would make N
            // instances write one file. `singleton = true` opts out, and a
            // meta reference in `when` never triggers (the values gate
            // relies on the values combo having no sample-like binding).
            let meta_keyed = if self.metadata.is_empty() {
                false
            } else if !group_combos.is_empty() {
                self.meta_outputs_keyed(rule, &group_combos)
            } else {
                self.meta_outputs_keyed(rule, &pair_combos)
            };
            // One branch predicate feeds expansion and lint W041
            // (`rule_fanout_branch`); expand passes the real combo sets.
            let branch = self.rule_fanout_branch(
                rule,
                !pair_combos.is_empty(),
                !group_combos.is_empty(),
                meta_keyed,
            );

            // `[[values]]` fan-out: tables whose names appear in the rule —
            // in inputs/outputs/shells, `expand_inputs` patterns, or its own
            // `output_pattern` (issue #296) — become an additional Cartesian
            // dimension, orthogonal to pairs and groups. `{values.name}` is
            // the namespaced sibling of the bare `{name}` form.
            let expand_texts: Vec<&str> = all_text
                .iter()
                .copied()
                .chain(rule.expand_inputs.iter().map(|e| e.pattern.as_str()))
                .collect();
            let active_value_tables = self.active_value_tables_for_rule(rule);
            let active_value_tables: Vec<&ValueGroup> = active_value_tables.iter().collect();

            // output_pattern consumer detection (issue #227 item 5): a rule
            // referencing a fresh wildcard — in inputs, outputs, shell,
            // `when`, or `expand_inputs` patterns (its OWN output_pattern
            // excluded: a rule's own fresh wildcard is what it produces) —
            // cannot be instantiated until the producer's domain has been
            // discovered at runtime. Defer the template whole: its own
            // pair/group/value fan-out, if any, is baked from the producer
            // instance bindings when the domain is projected. A consumer of
            // TWO producers' fresh wildcards is a v1 error; a rule that is
            // both consumer and producer (chain) is legal.
            if !fresh_wildcards.is_empty() {
                let mut referenced: Vec<String> = Vec::new();
                for text in &expand_texts {
                    for w in fresh_wildcards.keys() {
                        if text.contains(&format!("{{{w}}}")) && !referenced.contains(w) {
                            referenced.push(w.clone());
                        }
                    }
                }
                if !referenced.is_empty() {
                    let mut producers: Vec<&str> = Vec::new();
                    for w in &referenced {
                        let p = fresh_wildcards[w].as_str();
                        if !producers.contains(&p) {
                            producers.push(p);
                        }
                    }
                    if producers.len() > 1 {
                        return Err(OxoFlowError::Validation {
                            message: format!(
                                "rule '{}' references the fresh wildcards {{{}}} of \
                                 output_pattern producers {}; one producer per consumer (v1)",
                                rule.name,
                                referenced.join("}, {"),
                                producers
                                    .iter()
                                    .map(|p| format!("'{}'", p))
                                    .collect::<Vec<_>>()
                                    .join(" and ")
                            ),
                            rule: Some(rule.name.clone()),
                            suggestion: Some(
                                "split the consumer into one rule per producer".to_string(),
                            ),
                        });
                    }
                    // Declaration-order constraint: the consumer must be
                    // declared AFTER its producer so the runtime fan-out
                    // attribution is stable and diagnosable. Warn — the
                    // pass still resolves (all producers are registered
                    // upfront).
                    let producer_name = producers[0];
                    let producer_idx = self.rules.iter().position(|r| r.name == producer_name);
                    let consumer_idx = self.rules.iter().position(|r| r.name == rule.name);
                    if let (Some(p), Some(c)) = (producer_idx, consumer_idx)
                        && p > c
                    {
                        tracing::warn!(
                            rule = %rule.name,
                            producer = producer_name,
                            "output_pattern consumer declared BEFORE its producer; \
                             the fan-out still resolves, but declare the producer first \
                             for stable run attribution"
                        );
                    }
                    self.pending_output_pattern.push(rule.clone());
                    continue;
                }
            }

            // Unbound `{values.name}` namespace references have no fan-out
            // source: warn (never error — same stance as unbound `{sample}`)
            // so the author notices before runtime. The binding model is
            // the SAME one E024 uses (`values_namespace_bound_names`): a
            // declared `[[values]]` table, a pair/group metadata column,
            // `sample`/`group`, an input_groups key, and a
            // producer-discovered wildcard on a real consumer bind the
            // namespaced form (`expand_values_namespace` resolves the
            // combo keys) — a scatter variable does NOT, because the
            // scatter pass is wildcard-only. Bare `{name}` is
            // indistinguishable from engine placeholders (`{input}`,
            // `{threads}`) and stays silent.
            let mut namespace_bound: Option<std::collections::HashSet<String>> = None;
            let mut warned_value_ns: Vec<String> = Vec::new();
            for text in &expand_texts {
                for cap in VALUES_NS_RE.captures_iter(text) {
                    let name = cap[1].to_string();
                    if warned_value_ns.contains(&name) {
                        continue;
                    }
                    let has_table = self.values.iter().any(|v| v.name == name);
                    if has_table {
                        continue;
                    }
                    let bound = namespace_bound
                        .get_or_insert_with(|| self.values_namespace_bound_names(rule));
                    if bound.contains(&name) {
                        continue;
                    }
                    tracing::warn!(
                        rule = %rule.name,
                        "rule references '{{values.{name}}}' but no [[values]] table or fan-out binding supplies '{name}'; the placeholder will be left unexpanded"
                    );
                    warned_value_ns.push(name);
                }
            }

            // Cartesian product of the active tables, deterministic: the
            // last referenced table varies fastest, mirroring declaration
            // order. Rules using no value table get a single empty combo —
            // the identity element, so the pair/group branches below run
            // exactly as before.
            let value_combos = self.cartesian_value_combos(&active_value_tables)?;

            if branch == super::RuleFanoutBranch::Pair {
                let orig_name = rule.name.clone();
                let mut expanded_names = Vec::new();
                // Expand for each value-combo × pair combination (orthogonal
                // fan-out — [[values]] adds a dimension on top of pairs).
                for value_combo in &value_combos {
                    for pair_combo in &pair_combos {
                        // Merge the binding sources so `{assembler}` and
                        // `{experiment}` both resolve during expansion.
                        let mut combo = pair_combo.clone();
                        combo.extend(value_combo.clone());

                        // Filter by constraints (non-matching combos are
                        // skipped, per docs).
                        if validate_wildcard_constraints_compiled(&combo, &compiled_constraints)
                            .is_err()
                        {
                            continue;
                        }

                        // Per-instance `when` filtering (snakemake-style DAG
                        // morphing): conditions referencing `wildcard.<key>`
                        // or `{meta.<col>}` resolve against this combo and
                        // non-matching instances never enter the DAG.
                        // Conditions without per-instance references keep
                        // the execution-time flow. The predicate is shared
                        // with the static binding model, so the two cannot
                        // disagree on which instances exist.
                        if let InstanceWhenDecision::Drop { runtime_paths } = self
                            .instance_when_decision(
                                rule,
                                &combo,
                                &config_values,
                                &when_pending_outputs,
                            )
                        {
                            // The instance never enters the DAG (#882):
                            // record its would-be outputs so a consumer's
                            // `expand_inputs` does not bake dead literals.
                            let skipped = expand_rule_patterns(&rule.output, &combo);
                            self.when_skipped_outputs.extend(skipped.to_vec());
                            if !runtime_paths.is_empty()
                                && self.plan_warnings.len() < MAX_PLAN_WARNINGS
                            {
                                let warning = self.build_instance_when_warning(
                                    rule,
                                    &combo,
                                    &runtime_paths,
                                    WarningPhase::Plan,
                                    &producer_index,
                                );
                                emit_plan_warning(
                                    &mut self.plan_warnings,
                                    &mut self.plan_warning_seen,
                                    warning,
                                );
                            }
                            continue;
                        }

                        let suffix = pair_combo.get("pair_id").cloned().unwrap_or_else(|| {
                            pair_combo.values().cloned().collect::<Vec<_>>().join("_")
                        });
                        let new_name = format!(
                            "{}{}_{}",
                            rule.name,
                            value_instance_suffix(value_combo, &active_value_tables),
                            suffix
                        );
                        expanded_names.push(new_name.clone());

                        if !seen_names.insert(new_name.clone()) {
                            return Err(OxoFlowError::DuplicateRule { name: new_name });
                        }

                        let mut expanded = rule.clone();
                        expanded.name = new_name;

                        // Bake the per-instance bindings into the `when`
                        // (the instance survived filtering above), so the
                        // execution-time re-check re-evaluates this same
                        // verdict with no wildcard/meta context — both
                        // namespaces, mirroring the input_groups path.
                        if let Some(ref when) = rule.when
                            && (when.contains("wildcard.") || when.contains("{meta."))
                        {
                            let baked = Self::bake_wildcard_when(when, &combo);
                            expanded.when =
                                Some(Self::bake_meta_when(&baked, &self.metadata, &combo));
                        }

                        // Expand input/output/shell/log patterns
                        expanded.input = expand_rule_patterns(&rule.input, &combo);
                        expanded.output = expand_rule_patterns(&rule.output, &combo);
                        if let Some(ref shell) = rule.shell {
                            expanded.shell = Some(expand_rule_shell(shell, &combo));
                        }
                        if let Some(ref log) = rule.log {
                            expanded.log = Some(expand_rule_shell(log, &combo));
                        }
                        // output_pattern (issue #227 item 5): bake the
                        // bound wildcards so each instance scans only its
                        // own files; the fresh wildcard stays unbound.
                        if let Some(ref op) = rule.output_pattern {
                            expanded.output_pattern = Some(expand_rule_shell(op, &combo));
                        }
                        // Script and hooks carry the per-instance
                        // substitution too (issue #98) — same class as
                        // shell/log.
                        expand_command_text_fields(&mut expanded, rule, |s| {
                            expand_rule_shell(s, &combo)
                        });
                        // Per-instance `{meta.<column>}` substitution from
                        // the sample-like bindings (issue #227 item 2).
                        self.apply_instance_meta(&mut expanded, &combo);

                        // Record which sample names this expansion belongs to
                        // (issue #63 readiness attribution).
                        let mut involved: Vec<String> = Vec::new();
                        for key in ["experiment", "control"] {
                            if let Some(value) = combo.get(key)
                                && !value.is_empty()
                                && !involved.contains(value)
                            {
                                involved.push(value.clone());
                            }
                        }
                        self.expansion_samples
                            .insert(expanded.name.clone(), involved);
                        // Per-instance pair/group bindings for expand_inputs
                        // pattern resolution (see the field docs).
                        self.expansion_pairs
                            .insert(expanded.name.clone(), combo.clone());

                        if !value_combo.is_empty() {
                            self.expansion_values
                                .insert(expanded.name.clone(), value_combo.clone());
                        }
                        self.expansion_templates
                            .insert(expanded.name.clone(), orig_name.clone());

                        expanded_rules.push(expanded);
                    }
                }
                name_map.insert(orig_name, expanded_names);
            } else if branch == super::RuleFanoutBranch::Group {
                let orig_name = rule.name.clone();
                let mut expanded_names = Vec::new();
                // Expand for each value-combo × (group, sample) combination
                // (orthogonal fan-out — [[values]] adds a dimension on top
                // of sample groups).
                for value_combo in &value_combos {
                    for combo in &group_combos {
                        let mut merged = combo.clone();
                        merged.extend(value_combo.clone());

                        // Filter by constraints (non-matching combos are
                        // skipped, per docs).
                        if validate_wildcard_constraints_compiled(&merged, &compiled_constraints)
                            .is_err()
                        {
                            continue;
                        }

                        // Per-instance `when` filtering (snakemake-style DAG
                        // morphing) — see the pair branch above; the shared
                        // predicate bakes both namespaces before evaluation
                        // so the plan-time instance set matches the
                        // execution-time verdict.
                        if let InstanceWhenDecision::Drop { runtime_paths } = self
                            .instance_when_decision(
                                rule,
                                &merged,
                                &config_values,
                                &when_pending_outputs,
                            )
                        {
                            // Instance skipped (#882) — record its
                            // would-be outputs for expand_inputs
                            // filtering (mirrors the pair branch, via
                            // the same shared helper).
                            let expanded_out =
                                super::model::expand_rule_patterns(&rule.output, &merged);
                            let skipped: Vec<String> = match expanded_out {
                                crate::rule::FilePatterns::List(v) => v,
                                crate::rule::FilePatterns::Map(m) => m.into_values().collect(),
                                crate::rule::FilePatterns::Dir { path, .. } => vec![path],
                            };
                            self.when_skipped_outputs.extend(skipped);
                            if !runtime_paths.is_empty()
                                && self.plan_warnings.len() < MAX_PLAN_WARNINGS
                            {
                                let warning = self.build_instance_when_warning(
                                    rule,
                                    &merged,
                                    &runtime_paths,
                                    WarningPhase::Plan,
                                    &producer_index,
                                );
                                emit_plan_warning(
                                    &mut self.plan_warnings,
                                    &mut self.plan_warning_seen,
                                    warning,
                                );
                            }
                            continue;
                        }

                        let group = combo.get("group").map(String::as_str).unwrap_or("group");
                        let sample = combo.get("sample").map(String::as_str).unwrap_or("sample");
                        let new_name = format!(
                            "{}{}_{}_{}",
                            rule.name,
                            value_instance_suffix(value_combo, &active_value_tables),
                            group,
                            sample
                        );
                        expanded_names.push(new_name.clone());

                        if !seen_names.insert(new_name.clone()) {
                            return Err(OxoFlowError::DuplicateRule { name: new_name });
                        }

                        let mut expanded = rule.clone();
                        expanded.name = new_name;

                        // Bake the per-instance bindings into the `when`
                        // (the instance survived filtering above) — both
                        // namespaces, see the pair branch for the rationale.
                        if let Some(ref when) = rule.when
                            && (when.contains("wildcard.") || when.contains("{meta."))
                        {
                            let baked = Self::bake_wildcard_when(when, &merged);
                            expanded.when =
                                Some(Self::bake_meta_when(&baked, &self.metadata, &merged));
                        }

                        // The shared expansion helpers (same functions the
                        // pair/values branches call) — this block used to be
                        // a third hand-copied mirror of the exact same
                        // has_wildcards → expand_pattern →
                        // expand_values_namespace dance.
                        expanded.input = super::model::expand_rule_patterns(&rule.input, &merged);
                        expanded.output = super::model::expand_rule_patterns(&rule.output, &merged);
                        if let Some(ref shell) = rule.shell {
                            expanded.shell = Some(super::model::expand_rule_shell(shell, &merged));
                        }
                        if let Some(ref log) = rule.log {
                            expanded.log = Some(super::model::expand_rule_shell(log, &merged));
                        }
                        // output_pattern (issue #227 item 5): bake the bound
                        // wildcards per instance (see the pair branch).
                        if let Some(ref op) = rule.output_pattern {
                            expanded.output_pattern = Some(expand_rule_shell(op, &merged));
                        }
                        // Free-text command fields take the same per-instance
                        // substitution as shell/log (issue #98): script and
                        // the hooks render through the same placeholder pass
                        // at execution time, which never sees pair/group
                        // names, so the values must be baked in here.
                        expand_command_text_fields(&mut expanded, rule, |s| {
                            expand_rule_shell(s, &merged)
                        });
                        // Per-instance `{meta.<column>}` substitution from
                        // the instance's `{sample}` binding (issue #227
                        // item 2).
                        self.apply_instance_meta(&mut expanded, &merged);

                        // Record which sample this expansion belongs to
                        // (issue #63 readiness attribution).
                        let involved: Vec<String> = combo
                            .get("sample")
                            .cloned()
                            .into_iter()
                            .filter(|name| !name.is_empty())
                            .collect();
                        self.expansion_samples
                            .insert(expanded.name.clone(), involved);
                        // Per-instance pair/group bindings for expand_inputs
                        // pattern resolution (see the field docs).
                        self.expansion_pairs
                            .insert(expanded.name.clone(), combo.clone());

                        if !value_combo.is_empty() {
                            self.expansion_values
                                .insert(expanded.name.clone(), value_combo.clone());
                        }
                        self.expansion_templates
                            .insert(expanded.name.clone(), orig_name.clone());

                        expanded_rules.push(expanded);
                    }
                }
                name_map.insert(orig_name, expanded_names);
            } else if branch == super::RuleFanoutBranch::Values {
                // [[values]] fan-out without pair/group wildcards.
                let orig_name = rule.name.clone();
                let mut expanded_names = Vec::new();
                for combo in &value_combos {
                    // Filter by constraints (non-matching combos are skipped,
                    // per docs).
                    if validate_wildcard_constraints_compiled(combo, &compiled_constraints).is_err()
                    {
                        continue;
                    }

                    // Per-instance `when` filtering (snakemake-style DAG
                    // morphing) — see the pair branch above; the shared
                    // predicate bakes both namespaces before evaluation, so
                    // a raw `{meta.<col>}` token cannot leave phantom
                    // instances behind (plan/execution mismatch).
                    if let InstanceWhenDecision::Drop { runtime_paths } = self
                        .instance_when_decision(rule, combo, &config_values, &when_pending_outputs)
                    {
                        // Instance skipped (#882) — record its would-be
                        // outputs for expand_inputs filtering (mirrors
                        // the pair branch).
                        let skipped = expand_rule_patterns(&rule.output, combo);
                        self.when_skipped_outputs.extend(skipped.to_vec());
                        if !runtime_paths.is_empty() && self.plan_warnings.len() < MAX_PLAN_WARNINGS
                        {
                            let warning = self.build_instance_when_warning(
                                rule,
                                combo,
                                &runtime_paths,
                                WarningPhase::Plan,
                                &producer_index,
                            );
                            emit_plan_warning(
                                &mut self.plan_warnings,
                                &mut self.plan_warning_seen,
                                warning,
                            );
                        }
                        continue;
                    }

                    let new_name = format!(
                        "{}{}",
                        rule.name,
                        value_instance_suffix(combo, &active_value_tables)
                    );
                    expanded_names.push(new_name.clone());

                    if !seen_names.insert(new_name.clone()) {
                        return Err(OxoFlowError::DuplicateRule { name: new_name });
                    }

                    let mut expanded = rule.clone();
                    expanded.name = new_name.clone();

                    // Bake the per-instance wildcard bindings into the
                    // `when` (the instance survived filtering above) — see
                    // the pair branch for the rationale. Both namespaces:
                    // `{meta.<col>}` tokens would otherwise fall through to
                    // the execution-time evaluator's default-true fallback.
                    if let Some(ref when) = rule.when
                        && (when.contains("wildcard.") || when.contains("{meta."))
                    {
                        let baked = Self::bake_wildcard_when(when, combo);
                        expanded.when = Some(Self::bake_meta_when(&baked, &self.metadata, combo));
                    }

                    // Structure-preserving expansion (List / Map / Dir).
                    expanded.input = expand_rule_patterns(&rule.input, combo);
                    expanded.output = expand_rule_patterns(&rule.output, combo);
                    if let Some(ref shell) = rule.shell {
                        expanded.shell = Some(expand_rule_shell(shell, combo));
                    }
                    if let Some(ref log) = rule.log {
                        expanded.log = Some(expand_rule_shell(log, combo));
                    }
                    // output_pattern (issue #227 item 5): bake the bound
                    // wildcards per instance (see the pair branch).
                    if let Some(ref op) = rule.output_pattern {
                        expanded.output_pattern = Some(expand_rule_shell(op, combo));
                    }
                    // Script and hooks carry the per-instance substitution
                    // too (issue #98) — same class as shell/log.
                    expand_command_text_fields(&mut expanded, rule, |s| {
                        expand_rule_shell(s, combo)
                    });
                    // A values-only combo has no sample-like binding; the
                    // guarded pass leaves `{meta.*}` literal (for the
                    // execution gate) unless a row resolves (issue #1078 R3).
                    self.apply_instance_meta_guarded(&mut expanded, combo);

                    self.expansion_values
                        .insert(new_name.clone(), combo.clone());
                    self.expansion_templates
                        .insert(new_name.clone(), orig_name.clone());
                    expanded_rules.push(expanded);
                }
                name_map.insert(orig_name, expanded_names);
            } else {
                // No fan-out: one instance. A one-row metadata table is an
                // unambiguous constant read, so `{meta.<column>}` resolves
                // against that row. With no sample-like binding and more than
                // one row there is no row to choose: the command tokens stay
                // LITERAL so the execution-time placeholder gate rejects the
                // rule (warning only for `singleton = true`) instead of
                // silently passing an empty `--reference ''` (issue #1078
                // H1). The `when` gate still closes (missing row → false).
                //
                // Issue #1153 WF-02: a sample/group placeholder that reaches
                // this branch has no fan-out source at all — the sample
                // domain is declared-but-empty (`[[sample_groups]]` with an
                // empty samples list, or a `sample_pattern` that matched
                // zero files). Planning it as a literal template would exit
                // 0 while executing the placeholder text, so fail closed.
                //
                // Scope is deliberately the DECLARED sample domain: a rule
                // with no sample source at all keeps the historical
                // behavior (lint W041 warning + the execution-time
                // placeholder gate), which the cluster/preview tests and
                // the documented undeclared-wildcard contract rely on.
                // Scatter rules are exempt: their own pass below binds the
                // scatter variable (the W041 binding model is shared).
                // `output_pattern` rules are exempt for the tokens their
                // pattern declares: the runtime discovery scan projects
                // EVERY wildcard of the pattern (including `{sample}`)
                // from discovered filenames, so such a token is not an
                // empty domain — it is a runtime-discovered one.
                let domain_source_declared = !self.sample_groups.is_empty()
                    || self.workflow.sample_pattern.is_some()
                    || !self.pairs.is_empty()
                    || self.workflow.pairs_pattern.is_some();
                if rule.scatter.is_none() && domain_source_declared {
                    let output_pattern = rule.output_pattern.as_deref().unwrap_or("");
                    let unbound: Vec<String> = self
                        .unbound_sample_domain_tokens_at_plan(rule)
                        .into_iter()
                        .filter(|token| {
                            // Pair domains ([[pairs]] / pairs_pattern) are the
                            // same empty-domain hole as samples (review of
                            // #1153, D3): a zero-match pairs_pattern leaves a
                            // literal {pair_id}/{experiment}/{control} rule.
                            const PAIR_DOMAIN_TOKENS: &[&str] = &[
                                "{pair_id}",
                                "{wildcard.pair_id}",
                                "{experiment}",
                                "{wildcard.experiment}",
                                "{control}",
                                "{wildcard.control}",
                                "{tumor}",
                                "{wildcard.tumor}",
                                "{normal}",
                                "{wildcard.normal}",
                                "{experiment_type}",
                                "{wildcard.experiment_type}",
                                "{tumor_type}",
                                "{wildcard.tumor_type}",
                            ];
                            const DOMAIN_TOKENS: &[&str] = &[
                                "{sample}",
                                "{wildcard.sample}",
                                "{group}",
                                "{wildcard.group}",
                                "{pair_id}",
                                "{wildcard.pair_id}",
                                "{experiment}",
                                "{wildcard.experiment}",
                                "{control}",
                                "{wildcard.control}",
                                "{tumor}",
                                "{wildcard.tumor}",
                                "{normal}",
                                "{wildcard.normal}",
                                "{experiment_type}",
                                "{wildcard.experiment_type}",
                                "{tumor_type}",
                                "{wildcard.tumor_type}",
                            ];
                            // Pair placeholders are only an empty-domain
                            // hole when a `pairs_pattern` discovery source
                            // was declared and matched nothing. A `[[pairs]]`
                            // table emptied by `--samples` filtering keeps
                            // the documented issue-#639 contract: the rule
                            // survives unexpanded with a plan-time warning.
                            let pair_token = PAIR_DOMAIN_TOKENS.contains(&token.as_str());
                            let pair_active = self.workflow.pairs_pattern.is_some();
                            DOMAIN_TOKENS.contains(&token.as_str())
                                && (!pair_token || pair_active)
                                && !output_pattern.contains(token.as_str())
                        })
                        .collect();
                    if !unbound.is_empty() {
                        return Err(OxoFlowError::Validation {
                            message: format!(
                                "rule '{}' references {} but no sample/pair domain produced any \
                                 instance (the declared source is empty or matched \
                                 no files) — an empty domain must not silently leave the \
                                 placeholder(s) unbound",
                                rule.name,
                                unbound.join(", ")
                            ),
                            rule: Some(rule.name.clone()),
                            suggestion: Some(
                                "declare a non-empty [[sample_groups]] samples list, a \
                                 sample_pattern that matches files, non-empty [[pairs]] \
                                 entries or a pairs_pattern that matches files; or remove \
                                 the placeholder"
                                    .to_string(),
                            ),
                        });
                    }
                }
                let mut expanded = rule.clone();
                if rule.scatter.is_none() {
                    self.apply_instance_meta_guarded(
                        &mut expanded,
                        &crate::wildcard::WildcardValues::new(),
                    );
                }
                if !seen_names.insert(rule.name.clone()) {
                    return Err(OxoFlowError::DuplicateRule {
                        name: rule.name.clone(),
                    });
                }
                expanded_rules.push(expanded);
            }
        }

        // Aggregated pair-orphan report (issue #639): one warn naming every
        // rule whose pair fan-out source vanished (dropped by `--samples`
        // filtering, excluded by pair-level `when`, or no [[pairs]] left at
        // all). Without it the rule executes as an unexpanded template and
        // the runtime residual-wildcard gate reports advice that does not
        // match the cause.
        if !pair_orphan_rules.is_empty() {
            pair_orphan_rules.sort();
            tracing::warn!(
                rules = pair_orphan_rules.len(),
                "{} reference a pair wildcard ({{pair_id}}/{{experiment}}/{{control}}, …) but no [[pairs]] entries remain after filtering — they will execute as unexpanded templates and fail the execution-time wildcard check: {rules}",
                crate::plural(pair_orphan_rules.len(), "rule", "rules"),
                rules = pair_orphan_rules.join(", ")
            );
        }

        // Aggregated `{meta.<column>}` typo report (issue #375 §1): one
        // warn per missing column, naming the referencing rules so the fix
        // is attributable even when dozens of rules share the typo.
        let mut missing_columns: Vec<&String> = missing_meta_columns.keys().collect();
        missing_columns.sort();
        for column in missing_columns {
            let refs = &missing_meta_columns[column];
            tracing::warn!(
                column = %column,
                rules = refs.len(),
                "no metadata row defines a column '{column}' but {} reference '{{meta.{column}}}' — the placeholder will render empty on every instance: {refs}",
                crate::plural(refs.len(), "rule", "rules"),
                refs = refs.join(", ")
            );
        }

        // Resolve depends_on references: replace template names with expanded names
        if !name_map.is_empty() {
            for rule in &mut expanded_rules {
                if rule.depends_on.is_empty() {
                    continue;
                }
                let mut resolved_deps = Vec::new();
                for dep in &rule.depends_on {
                    if let Some(expanded_names) = name_map.get(dep.as_str()) {
                        resolved_deps.extend(expanded_names.clone());
                    } else {
                        resolved_deps.push(dep.clone());
                    }
                }
                rule.depends_on = resolved_deps;
            }
        }

        let mut final_rules = Vec::new();
        let mut gather_injections: HashMap<String, Vec<String>> = HashMap::new();

        for rule in expanded_rules {
            if let Some(ref scatter) = rule.scatter {
                // Issue #1153 WF-02: `variable = ""` leaves the domain with
                // no binding name — instances would fan out without binding
                // any placeholder. Fail closed instead of planning them.
                if scatter.variable.trim().is_empty() {
                    return Err(OxoFlowError::Validation {
                        message: format!(
                            "scatter rule '{}' declares an empty scatter variable — the \
                             value domain has no binding name",
                            rule.name
                        ),
                        rule: Some(rule.name.clone()),
                        suggestion: Some(
                            "set scatter.variable to the placeholder name to bind (e.g. \
                             variable = \"chunk\")"
                                .to_string(),
                        ),
                    });
                }
                let mut values = scatter.values.clone();
                if values.is_empty()
                    && let Some(ref v_from) = scatter.values_from
                    && let Some(resolved) = self.resolve_config_list(v_from)
                {
                    values = resolved;
                }
                if values.is_empty() {
                    return Err(OxoFlowError::Validation {
                        message: format!(
                            "scatter rule '{}' has an empty value domain for '{}'",
                            rule.name, scatter.variable
                        ),
                        rule: Some(rule.name.clone()),
                        suggestion: Some(
                            "define at least one value in scatter.values or ensure \
                             scatter.values_from resolves to a non-empty list; an empty domain \
                             would silently remove this analysis branch"
                                .to_string(),
                        ),
                    });
                }

                let mut scatter_outputs = Vec::new();

                for val in &values {
                    let mut combo = HashMap::new();
                    combo.insert(scatter.variable.clone(), val.clone());

                    let mut scattered_rule = rule.clone();
                    scattered_rule.name = format!("{}_{}", rule.name, val);
                    scattered_rule.scatter = None; // remove scatter from generated rule

                    scattered_rule.input = match scattered_rule.input {
                        FilePatterns::List(ref v) => FilePatterns::List(
                            v.iter()
                                .map(|p| {
                                    expand_pattern(p, &combo).unwrap_or_else(|_| p.to_string())
                                })
                                .collect(),
                        ),
                        FilePatterns::Map(ref m) => FilePatterns::Map(
                            m.iter()
                                .map(|(k, v)| {
                                    (
                                        k.clone(),
                                        expand_pattern(v, &combo).unwrap_or_else(|_| v.to_string()),
                                    )
                                })
                                .collect(),
                        ),
                        FilePatterns::Dir {
                            ref path,
                            ref pattern,
                        } => FilePatterns::Dir {
                            path: expand_pattern(path, &combo).unwrap_or_else(|_| path.clone()),
                            pattern: pattern.clone(),
                        },
                    };
                    scattered_rule.output = match scattered_rule.output {
                        FilePatterns::List(ref v) => FilePatterns::List(
                            v.iter()
                                .map(|p| {
                                    expand_pattern(p, &combo).unwrap_or_else(|_| p.to_string())
                                })
                                .collect(),
                        ),
                        FilePatterns::Map(ref m) => FilePatterns::Map(
                            m.iter()
                                .map(|(k, v)| {
                                    (
                                        k.clone(),
                                        expand_pattern(v, &combo).unwrap_or_else(|_| v.to_string()),
                                    )
                                })
                                .collect(),
                        ),
                        FilePatterns::Dir {
                            ref path,
                            ref pattern,
                        } => FilePatterns::Dir {
                            path: expand_pattern(path, &combo).unwrap_or_else(|_| path.clone()),
                            pattern: pattern.clone(),
                        },
                    };
                    if let Some(ref shell) = scattered_rule.shell {
                        scattered_rule.shell = Some(expand_shell_pattern(shell, &combo));
                    }
                    if let Some(ref log) = scattered_rule.log {
                        scattered_rule.log = Some(expand_shell_pattern(log, &combo));
                    }
                    // output_pattern (issue #227 item 5): the scatter
                    // variable joins the bound vocabulary baked into each
                    // scattered instance's pattern.
                    if let Some(ref op) = scattered_rule.output_pattern {
                        scattered_rule.output_pattern = Some(expand_shell_pattern(op, &combo));
                    }
                    // Script and hooks take the same substitution (issue #98):
                    // a script whose path or content depends on the scatter
                    // variable must resolve per instance (live: the pca rule
                    // had to be split into three explicit rules).
                    expand_command_text_fields(&mut scattered_rule, &rule, |text| {
                        expand_shell_pattern(text, &combo)
                    });
                    // `{meta.<column>}` resolves against the scatter binding
                    // when the scatter variable is a metadata lookup key
                    // (`sample`, `pair_id`, `experiment`, `control`); a
                    // single-row table is an unambiguous constant read.
                    // Otherwise leave the token literal for the execution
                    // gate — substituting empty would silently pass an empty
                    // argument (issue #1078 H1).
                    self.apply_instance_meta_guarded(&mut scattered_rule, &combo);

                    // Carry the pre-scatter [[values]] bindings over to the
                    // scattered name and add the scatter variable, so
                    // expand_inputs patterns referencing {assembler} (etc.)
                    // still resolve per instance after the rename.
                    let mut scatter_bindings = self
                        .expansion_values
                        .get(&rule.name)
                        .cloned()
                        .unwrap_or_default();
                    scatter_bindings.insert(scatter.variable.clone(), val.clone());
                    self.expansion_values
                        .insert(scattered_rule.name.clone(), scatter_bindings);
                    // The pair/group combo the pre-scatter fan-out recorded
                    // (`expansion_pairs`, metadata columns included) must
                    // survive the rename too: `instance_bindings` — the
                    // values ∪ pairs union the executor's substitution and
                    // the E024 shadow check share — reads it, so dropping it
                    // left a scattered instance's envvars/parameter values
                    // with literal `{meta…}`-style tokens (issue #1463 final
                    // delta review).
                    if let Some(pair_bindings) = self.expansion_pairs.get(&rule.name).cloned() {
                        self.expansion_pairs
                            .insert(scattered_rule.name.clone(), pair_bindings);
                    }
                    self.expansion_templates
                        .insert(scattered_rule.name.clone(), rule.name.clone());

                    scatter_outputs.extend(scattered_rule.output.to_vec());
                    final_rules.push(scattered_rule);
                }

                if let Some(ref gather_rule) = scatter.gather {
                    gather_injections
                        .entry(gather_rule.clone())
                        .or_default()
                        .extend(scatter_outputs);
                }
            } else if let Some(ref transform) = rule.transform {
                // Handle transform operator: split -> map -> combine
                // Issue #1153 WF-02: an empty split variable has no name to
                // substitute, so every generated map rule would carry
                // literal/index-only placeholders. Fail closed at plan time.
                if transform.split.by.trim().is_empty() {
                    return Err(OxoFlowError::Validation {
                        message: format!(
                            "transform rule '{}' declares an empty split.by — the split \
                             variable has no name, so generated map/combine rules cannot \
                             bind any {{placeholder}}",
                            rule.name
                        ),
                        rule: Some(rule.name.clone()),
                        suggestion: Some(
                            "set split.by to the variable name to substitute (e.g. \
                             by = \"chr\") and reference it as {chr} in transform.map"
                                .to_string(),
                        ),
                    });
                }
                let split_values = self.resolve_split_values(&rule.name, &transform.split)?;

                // Validate that split values are not empty
                if split_values.is_empty() {
                    return Err(OxoFlowError::Validation {
                        message: format!("transform rule '{}' has no split values", rule.name),
                        rule: Some(rule.name.clone()),
                        suggestion: Some(
                            "provide values, values_from, n, or glob in split config".to_string(),
                        ),
                    });
                }

                let split_var = &transform.split.by;
                let mut all_chunk_outputs: Vec<String> = Vec::new();

                // Generate map rules for each split value
                for value in &split_values {
                    // Determine chunk output path
                    let chunk_output = if rule.output.is_empty() {
                        format!(
                            "{}/{split_var}/{value}.out",
                            crate::executor::checkpoint::ENGINE_CHUNKS_PREFIX
                        )
                    } else if rule
                        .output
                        .get_index(0)
                        .map(|o| o.contains(&format!("{{{split_var}}}")))
                        .unwrap_or(false)
                    {
                        // Replace only {split_var} in output
                        rule.output
                            .get_index(0)
                            .expect("the condition above confirmed the first output exists")
                            .replace(&format!("{{{split_var}}}"), value)
                    } else {
                        let base = rule
                            .output
                            .get_index(0)
                            .expect("output non-empty: guarded by is_empty() check");
                        // Keep the full multi-part extension (e.g. "vcf.gz", not
                        // just "gz") so tools can infer the format from the name.
                        let file_part = base.rsplit('/').next().unwrap_or(base);
                        let ext = file_part.split_once('.').map(|(_, e)| e).unwrap_or("out");
                        format!(
                            "{}/{split_var}/{value}.{ext}",
                            crate::executor::checkpoint::ENGINE_CHUNKS_PREFIX
                        )
                    };

                    all_chunk_outputs.push(chunk_output.clone());

                    let map_rule_name = format!("{}_{}", rule.name, value);
                    // Replace only {split_var} in map shell, keep other
                    // placeholders for execution. The authored map text is
                    // shell text, so mask `${...}` first: a default such as
                    // `${q:-{chr}}` must keep its braces while a bare
                    // `{chr}` still bakes to this chunk's value (round-4 Q2).
                    let map_shell = crate::executor::placeholder_gate::map_shell_parameters(
                        &transform.map,
                        |masked| masked.replace(&format!("{{{split_var}}}"), value),
                    );
                    // The declared input is shared by every chunk, so a
                    // `{split_var}` reference in it must bake per value too
                    // — cloning it verbatim left the braces in the input
                    // (and, through `{input}`, in the rendered command)
                    // for the documented `n`-chunking form. Other
                    // placeholders stay untouched, exactly like the shell.
                    let subst = |p: &String| p.replace(&format!("{{{split_var}}}"), value);
                    let map_input = match &rule.input {
                        FilePatterns::List(v) => FilePatterns::List(v.iter().map(subst).collect()),
                        FilePatterns::Map(m) => FilePatterns::Map(
                            m.iter().map(|(k, v)| (k.clone(), subst(v))).collect(),
                        ),
                        FilePatterns::Dir { path, pattern } => FilePatterns::Dir {
                            path: subst(path),
                            pattern: pattern.clone(),
                        },
                    };

                    // Clone the authored rule and override only generated
                    // identity and I/O/command fields. Reconstructing from
                    // Rule::default silently dropped env_group, hooks,
                    // localrule, staging, benchmark/report settings, tags,
                    // groups, and other execution semantics.
                    let mut map_rule = rule.clone();
                    map_rule.name = map_rule_name;
                    map_rule.input = map_input;
                    map_rule.output = vec![chunk_output].into();
                    map_rule.shell = Some(map_shell);
                    map_rule.transform = None;
                    map_rule.scatter = None;
                    map_rule.output_pattern = None;
                    map_rule.cleanup_chunks = false;
                    // The fan-out pass baked the authored rule's own fields
                    // but never `transform.map`, so a metadata token such as
                    // `{log}` stays literal in the map shell; carry the
                    // parent combo so the executor's substitution and the
                    // E024 shadow model bind it (issue #1470).
                    self.carry_instance_bindings(&rule.name, &map_rule.name);

                    final_rules.push(map_rule);
                }

                // Generate combine rule if specified
                if let Some(ref combine) = transform.combine {
                    // The combine stage is ONE rule writing ONE merged
                    // output, so the split variable has no per-value
                    // meaning there. Cloning the declared output verbatim
                    // would carry a literal `{split_var}` token the
                    // executor can never resolve — the run aborts late
                    // with an unhelpful placeholder error. Fail at plan
                    // time instead.
                    if rule
                        .output
                        .iter()
                        .any(|o| o.contains(&format!("{{{split_var}}}")))
                    {
                        return Err(OxoFlowError::Validation {
                            message: format!(
                                "transform rule '{}' declares a combine stage but its output \
                                 still contains '{{{split_var}}}' (the split variable)",
                                rule.name
                            ),
                            rule: Some(rule.name.clone()),
                            suggestion: Some(format!(
                                "the combine stage writes one merged output — drop \
                                 '{{{split_var}}}' from output (e.g. a single path) or remove \
                                 [rules.transform.combine]"
                            )),
                        });
                    }
                    let combine_rule_name = format!("{}_combine", rule.name);
                    let combine_shell = if let Some(ref shell) = combine.shell {
                        let chunks_str = all_chunk_outputs.join(" ");
                        // Round-4 Q2: these three substitutions are shell
                        // text too; mask `${...}` so `${q:-{chunks}}` keeps
                        // its braces while bare {chunks}/{input}/{output}
                        // still bind.
                        crate::executor::placeholder_gate::map_shell_parameters(shell, |masked| {
                            masked
                                .replace("{chunks}", &chunks_str)
                                .replace("{input}", &chunks_str)
                                .replace("{output}", &rule.output.join(" "))
                        })
                    } else if combine.aggregate {
                        let method = combine.method.as_deref().unwrap_or("concat");
                        let chunks_str = all_chunk_outputs.join(" ");
                        let output_str = rule.output.join(" ");

                        match method {
                            "concat" => {
                                let header = combine
                                    .header
                                    .as_deref()
                                    .map(|h| format!("echo '{}' && ", h))
                                    .unwrap_or_default();
                                format!("{}cat {} > {}", header, chunks_str, output_str)
                            }
                            "json_merge" => {
                                format!("jq -s 'add' {} > {}", chunks_str, output_str)
                            }
                            _ => {
                                return Err(OxoFlowError::Validation {
                                    message: format!("unknown aggregation method: {}", method),
                                    rule: Some(rule.name.clone()),
                                    suggestion: Some("use 'concat' or 'json_merge'".to_string()),
                                });
                            }
                        }
                    } else {
                        return Err(OxoFlowError::Validation {
                            message: format!(
                                "transform rule '{}' has combine but no shell or aggregate method",
                                rule.name
                            ),
                            rule: Some(rule.name.clone()),
                            suggestion: Some(
                                "specify combine.shell or combine.aggregate".to_string(),
                            ),
                        });
                    };

                    let mut combine_rule = rule.clone();
                    combine_rule.name = combine_rule_name;
                    combine_rule.input = FilePatterns::List(all_chunk_outputs.clone());
                    combine_rule.output = rule.output.clone();
                    combine_rule.shell = Some(combine_shell);
                    combine_rule.transform = None;
                    combine_rule.scatter = None;
                    combine_rule.output_pattern = None;
                    combine_rule.cleanup_chunks = transform.cleanup;
                    // The combine rule's real inputs are the per-chunk outputs
                    // of the generated map rules, whose type is the transform's
                    // chunk-OUTPUT type (issue #1299). The map rule mirrors the
                    // authored rule's `types` verbatim, so its output annotation
                    // is `rule.types.outputs`. Cloning the authored rule left
                    // `types.inputs` as the PRE-transform declared input, so
                    // whenever a scatter rule's input type differed from its
                    // output type the generated map -> combine edge was a
                    // guaranteed TYPE-001 mismatch. Reset the input annotation
                    // to that same chunk-output type, reusing the map rule's
                    // own source (`rule.types.outputs`) rather than a hand-copy.
                    if let Some(ref mut types) = combine_rule.types {
                        types.inputs = types.outputs.clone();
                    }
                    // Same carry as the map stage (issue #1470): the
                    // combine shell is built from the authored text, so a
                    // residual metadata token must resolve from the parent
                    // combo at execution.
                    self.carry_instance_bindings(&rule.name, &combine_rule.name);

                    final_rules.push(combine_rule);
                }
            } else {
                final_rules.push(rule);
            }
        }

        // ── input_groups fan-out (issue #227 item 3, the groupTuple
        // pattern) ────────────────────────────────────────────────────────
        // Runs AFTER scatter/transform expansion so group enumeration sees
        // every materialized producer's literal outputs — the
        // plan-time-known paths that make exact-match DAG edges work even
        // for files that only come into existence mid-run. The producer
        // pool grows as instances materialize, so input_groups chains
        // (lanemerge → library_merge → seqtype_merge) resolve in
        // declaration order. Producers declared AFTER their input_groups
        // consumer are not yet in the pool when the consumer processes
        // (v1: declare in topological order; a zero-match consumer then
        // warns and instantiates nothing, per the skip semantics).
        // Generated instances append after the regular rules — DAG edges,
        // not list order, drive scheduling.
        if !pending_input_groups.is_empty() {
            // Literal (wildcard-free, `{config.x}`-expanded) outputs of
            // every rule materialized so far — the enumeration source for
            // files the workflow itself will produce.
            let mut producer_outputs: Vec<String> = Vec::new();
            for rule in &final_rules {
                producer_outputs.extend(
                    rule.output
                        .to_vec()
                        .into_iter()
                        .map(|o| expand_config_vars_in_path(&o, &self.config)),
                );
            }
            for rule in pending_input_groups {
                let instances = self.expand_input_groups_rule(
                    &rule,
                    &producer_outputs,
                    &config_values,
                    &when_pending_outputs,
                    &producer_index,
                )?;
                let mut expanded_names = Vec::new();
                for instance in instances {
                    if !seen_names.insert(instance.name.clone()) {
                        return Err(OxoFlowError::DuplicateRule {
                            name: instance.name.clone(),
                        });
                    }
                    expanded_names.push(instance.name.clone());
                    producer_outputs.extend(
                        instance
                            .output
                            .to_vec()
                            .into_iter()
                            .map(|o| expand_config_vars_in_path(&o, &self.config)),
                    );
                    final_rules.push(instance);
                }
                name_map.insert(rule.name.clone(), expanded_names);
            }

            // The input_groups instances joined the rule set after the
            // depends_on pass above ran on expanded_rules — re-resolve on
            // the final set so `depends_on = ["lanemerge"]` reaches every
            // instance (idempotent: already-expanded names are not keys).
            if !name_map.is_empty() {
                for rule in &mut final_rules {
                    if rule.depends_on.is_empty() {
                        continue;
                    }
                    let mut resolved_deps = Vec::new();
                    for dep in &rule.depends_on {
                        if let Some(expanded_names) = name_map.get(dep.as_str()) {
                            resolved_deps.extend(expanded_names.clone());
                        } else {
                            resolved_deps.push(dep.clone());
                        }
                    }
                    rule.depends_on = resolved_deps;
                }
            }
        }

        // Apply gather injections and expand_inputs
        // Live-producer outputs from the COMPLETE final rule set (issue
        // #931): a recorded when-skipped output only drops from a
        // consumer's expand_inputs when no instance anywhere in the DAG
        // declares the same path — complementary when-gated twins make
        // path equality the norm, not the exception.
        let live_producer_outputs: std::collections::HashSet<String> = final_rules
            .iter()
            .flat_map(|rule| rule.output.to_vec())
            .map(|o| expand_config_vars_in_path(&o, &self.config))
            .collect();
        for rule in &mut final_rules {
            if let Some(injected) = gather_injections.get(&rule.name) {
                let mut current_input = rule.input.to_vec();
                current_input.extend(injected.clone());
                rule.input = FilePatterns::List(current_input);
            }
            self.materialize_expand_inputs(rule, &live_producer_outputs)?;
        }

        self.rules = final_rules;
        self.rebuild_rule_index();
        // Expansion completed: from here on the recorded per-instance
        // bindings — not the declared-source prediction — are the binding
        // truth the E024 shadow model must read (issue #1470 review).
        self.expanded = true;
        Ok(())
    }

    /// Compile every `[wildcard_constraints]` regex once. Shared by the
    /// plan-time fan-out and the runtime output_pattern-consumer
    /// projection, so the per-consumer loop never recompiles them
    /// (#268 perf family). Compilation itself routes through
    /// `wildcard::compile_wildcard_constraint_map` — the same helper the
    /// validate-time E020 diagnostic uses, so the two never drift.
    pub(crate) fn compiled_wildcard_constraints(&self) -> Result<HashMap<String, regex::Regex>> {
        crate::wildcard::compile_wildcard_constraint_map(&self.wildcard_constraints)
    }

    /// Materialize one rule's `expand_inputs` patterns into concrete
    /// `input` entries, in place. Variables resolve from the config lists
    /// the pattern declares, then from this instance's own
    /// `[[values]]`/`[[pairs]]` bindings — the spades instance never sees
    /// the megahit files.
    ///
    /// Shared by the plan-time post-loop above and the runtime
    /// output_pattern-consumer instantiation, whose deferred templates
    /// never pass through the plan-time pass.
    ///
    /// `live_producer_outputs` lists every output path a rule instance in
    /// the final DAG declares (config-expanded) — including the consumer's
    /// own about-to-be-instantiated instance. A recorded when-skipped
    /// output is only a dead literal when NO live instance produces the
    /// same path (issue #931: complementary when-gated twins may declare
    /// identical outputs; the vetoed twin's record must not drop entries
    /// its live twin will fulfill).
    ///
    /// Fails planning when the rule declared `expand_inputs` but ends up
    /// with zero concrete inputs (issue #931 Expected #3): executing with
    /// empty args is never the right outcome — the consumer's shell would
    /// immediately fail at runtime with a confusing downstream error.
    fn materialize_expand_inputs(
        &self,
        rule: &mut Rule,
        live_producer_outputs: &std::collections::HashSet<String>,
    ) -> Result<()> {
        // Issue #1070: a consumer whose own `when` is already DECIDED-false
        // at plan time never executes — its dropped expand_inputs entries
        // are dead because the consumer is dead, not because planning
        // failed. The shared probe treats only a context-free decided-false
        // as disabled (a wildcard/meta-dependent `when` may be satisfied by
        // the expanded instances), mirroring the term gate the fanned
        // branches use before recording when-skips.
        let config_values: HashMap<String, toml::Value> = self
            .config
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let consumer_gate_off = rule.when.as_deref().is_some_and(|when| {
            crate::executor::process::condition_statically_disabled(
                when,
                &config_values,
                self.base_dir.as_deref(),
            )
        });
        for exp in &rule.expand_inputs {
            // `{meta.<column>}` inside an expand_inputs pattern is never
            // resolved: per-instance metadata substitution has already run
            // on the rule's own fields by the time this pass executes, and
            // `variables` can never bind the dotted token either. Warn so
            // the author moves the reference into `input` (per-instance
            // substitution applies there) or input_groups.
            let meta_pattern = exp.pattern.contains("{meta.");
            if meta_pattern {
                tracing::warn!(
                    rule = %rule.name,
                    pattern = %exp.pattern,
                    "expand_inputs pattern references '{{meta.<column>}}' but per-instance metadata substitution ran BEFORE this pass — the token is never resolved (put the pattern in `input` for substitution, or use input_groups)"
                );
            }
            let variables = self.expand_pattern_variables(exp, &rule.name);
            let mut expanded = crate::wildcard::cartesian_expand(&exp.pattern, &variables)?;
            // A pattern WITH wildcards that contributes zero inputs
            // means every wildcard lacked a provided value — usually
            // an author oversight (config key left empty), never a
            // silent success. Name the pattern so the author can see
            // which input quietly disappeared (#254 family guard).
            if expanded.is_empty()
                && !meta_pattern
                && !crate::wildcard::extract_wildcards(&exp.pattern).is_empty()
            {
                tracing::warn!(
                    rule = %rule.name,
                    pattern = %exp.pattern,
                    "expand_inputs pattern contributed zero inputs — none of its wildcards had provided values (config list empty or key missing?)"
                );
            }
            // Resolve the `{values.name}` namespace form per instance.
            if let Some(bindings) = self.expansion_values.get(&rule.name) {
                for path in &mut expanded {
                    *path = crate::wildcard::expand_values_namespace(path, bindings);
                }
            }
            // Baked entries are provenance literals for the input manifest
            // (issue #757): checkpoint compares them against
            // config-EXPANDED input patterns (`expand_config_in_path`), so
            // `{config.*}` tokens must resolve here — `cartesian_expand`
            // leaves dotted names raw (WILDCARD_RE never matches them).
            for path in &mut expanded {
                *path = expand_config_vars_in_path(path, &self.config);
            }
            let mut current_input = rule.input.to_vec();
            // Provenance for the baked literals (issue #757): the input
            // manifest tolerates a baked path absent by design (an
            // aligner-gated producer skipped under the active config)
            // instead of letting it poison the whole snapshot. Entries are
            // config-expanded above so the manifest comparisons match.
            rule.expand_inputs_baked.extend(expanded.iter().cloned());
            // When-gated producer instances skipped during expansion
            // (#882/#883): their outputs never enter the DAG, so baking
            // them into `input` leaves a dead literal the shell trips
            // over. Drop those entries with a warning — the full list
            // stays in `expand_inputs_baked` as provenance. The recorded
            // entries keep `{config.*}` tokens raw (`expand_rule_patterns`
            // never matches dotted names), so the set is expanded at
            // compare time on both sides — the baked/consumer paths are
            // config-expanded above (mirrors the missing-source gate,
            // issue #915 review).
            let skipped_expanded: std::collections::HashSet<String> = self
                .when_skipped_outputs
                .iter()
                .map(|recorded| expand_config_vars_in_path(recorded, &self.config))
                .collect();
            let mut dropped = Vec::new();
            expanded.retain(|path| {
                // #882/#883 drop, gated by #931 live-producer awareness: an
                // entry survives when any final-DAG instance declares the
                // same path — only a path with NO producer anywhere is a
                // dead literal worth dropping.
                if skipped_expanded.contains(path) && !live_producer_outputs.contains(path) {
                    dropped.push(path.clone());
                    false
                } else {
                    true
                }
            });
            // Warn only when the consumer itself is live (issue #1070):
            // a decided-false consumer drops its entries because it is
            // dead — warning about that would be noise.
            if !dropped.is_empty() && !consumer_gate_off {
                tracing::warn!(
                    rule = %rule.name,
                    dropped = %dropped.join(", "),
                    "expand_inputs entries dropped: no live producer instance declares these paths (when-skipped and absent from the DAG)"
                );
            }
            current_input.extend(expanded);
            rule.input = FilePatterns::List(current_input);
        }
        // Issue #931 Expected #3: a consumer that declared expand_inputs
        // but kept NOTHING after the live-producer drop filter would
        // execute with empty args — fail planning instead. Issue #1070:
        // unless the consumer's own `when` is decided-false at plan time
        // — it never executes, so planning must succeed with the inputs
        // wired as-is (execution-time gating handles the rest).
        if !consumer_gate_off && !rule.expand_inputs.is_empty() && rule.input.to_vec().is_empty() {
            return Err(OxoFlowError::Validation {
                message: format!(
                    "rule '{}' declares expand_inputs but has zero concrete inputs — every expanded entry was dropped or never expanded because no live producer instance declares the paths",
                    rule.name
                ),
                rule: Some(rule.name.clone()),
                suggestion: Some(
                    "check the when-conditions of the producer rules this consumer expands over: either a producer instance should be live under the active config (fix its when-condition/config), or the consumer should declare a fallback input"
                        .to_string(),
                ),
            });
        }
        Ok(())
    }

    /// Resolve one `expand_inputs` pattern's variable table: config
    /// references, inline `[a, b]` lists, literal values — then this
    /// instance's own `[[values]]`/`[[pairs]]` bindings so `{assembler}`
    /// resolves per instance (the spades instance never sees the megahit
    /// files). Explicit variable declarations win over instance bindings.
    fn expand_pattern_variables(
        &self,
        exp: &crate::rule::ExpandConfig,
        rule_name: &str,
    ) -> HashMap<String, Vec<String>> {
        let mut variables = HashMap::new();
        for (var_name, var_ref) in &exp.variables {
            if let Some(vals) = self.resolve_config_list(var_ref) {
                variables.insert(var_name.clone(), vals);
            } else if var_ref.starts_with('[') && var_ref.ends_with(']') {
                let inner = &var_ref[1..var_ref.len() - 1];
                let vals = inner
                    .split(',')
                    .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                variables.insert(var_name.clone(), vals);
            } else {
                variables.insert(var_name.clone(), vec![var_ref.clone()]);
            }
        }
        // Pair wildcards follow the same per-instance rule: `{pair_id}`
        // inside an expand pattern resolves to THIS instance's pair, so a
        // per-pair gather rule picks up its own pair's files only
        // (snakemake-style; the cohort-level
        // `pair_id = "config.pairs_list"` variable form above still wins).
        for bindings in [
            self.expansion_values.get(rule_name),
            self.expansion_pairs.get(rule_name),
        ]
        .into_iter()
        .flatten()
        {
            for (name, value) in bindings {
                variables
                    .entry(name.clone())
                    .or_insert_with(|| vec![value.clone()]);
            }
        }
        variables
    }

    /// Carry a rule's recorded per-instance fan-out bindings to an
    /// instance generated from it by the transform operator (its map and
    /// combine clones — issue #1470).
    ///
    /// [`Self::instance_bindings`] — the `expansion_values` ∪
    /// `expansion_pairs` union the executor's substitution floor and the
    /// E024 shadow check share — is keyed by instance name, so a rename
    /// that drops the entries silently loses the values baked by the
    /// pre-rename fan-out (`[[values]]` combos,
    /// `[[sample_groups]]`/`[[pairs]]` metadata columns). The maps are
    /// cloned, never shared or mutated in place.
    fn carry_instance_bindings(&mut self, source: &str, instance: &str) {
        if let Some(bindings) = self.expansion_values.get(source).cloned() {
            self.expansion_values.insert(instance.to_string(), bindings);
        }
        if let Some(bindings) = self.expansion_pairs.get(source).cloned() {
            self.expansion_pairs.insert(instance.to_string(), bindings);
        }
    }

    /// Guarded `{meta.*}` substitution for branches that have no
    /// sample-like binding (values-only, one-shot, scatter).
    ///
    /// A row is used when the combo resolves one; a one-row table is an
    /// unambiguous constant read; otherwise the command tokens stay
    /// LITERAL so the execution-time placeholder gate rejects the rule
    /// instead of silently passing an empty argument (issue #1078 H1/R3).
    /// A meta `when` gate is still baked to a closed verdict.
    fn apply_instance_meta_guarded(
        &self,
        expanded: &mut Rule,
        combo: &crate::wildcard::WildcardValues,
    ) {
        let mut effective = combo.clone();
        if crate::wildcard::metadata_row_for(&effective, &self.metadata).is_none()
            && self.metadata.len() == 1
            && let Some(key) = self.metadata.keys().next()
        {
            effective.insert("sample".to_string(), key.clone());
        }
        if crate::wildcard::metadata_row_for(&effective, &self.metadata).is_some() {
            self.apply_instance_meta(expanded, &effective);
        } else if let Some(when) = expanded.when.as_deref()
            && when.contains("{meta.")
        {
            expanded.when = Some(Self::bake_meta_when(
                when,
                &self.metadata,
                &crate::wildcard::WildcardValues::new(),
            ));
        }
    }

    /// Apply the per-instance `{meta.<column>}` substitution (issue #227
    /// item 2) to every text field of an expanded rule — inputs, outputs,
    /// shell, log, `when`, script, the hooks, and `output_pattern` — the
    /// same field set that already carries per-instance substitutions.
    ///
    /// The instance's sample-like binding (from `combo`) selects the
    /// metadata row; a missing row OR column renders empty, so
    /// `when = "config.single_end_mode || {meta.endedness} == 'SE'"`-style
    /// predicates evaluate false for samples without the data (the gate is
    /// closed, never a literal token). Rules without any `{meta.`
    /// reference are untouched.
    fn apply_instance_meta(&self, expanded: &mut Rule, combo: &crate::wildcard::WildcardValues) {
        let refers = expanded.input.iter().any(|p| p.contains("{meta."))
            || expanded.output.iter().any(|p| p.contains("{meta."))
            || expanded
                .shell
                .as_deref()
                .is_some_and(|s| s.contains("{meta."))
            || expanded
                .log
                .as_deref()
                .is_some_and(|s| s.contains("{meta."))
            || expanded
                .benchmark
                .as_deref()
                .is_some_and(|s| s.contains("{meta."))
            || expanded
                .when
                .as_deref()
                .is_some_and(|s| s.contains("{meta."))
            || expanded
                .output_pattern
                .as_deref()
                .is_some_and(|s| s.contains("{meta."))
            || expanded
                .script
                .as_deref()
                .is_some_and(|s| s.contains("{meta."))
            || expanded
                .pre_exec
                .as_deref()
                .is_some_and(|s| s.contains("{meta."))
            || expanded
                .on_success
                .as_deref()
                .is_some_and(|s| s.contains("{meta."))
            || expanded
                .on_failure
                .as_deref()
                .is_some_and(|s| s.contains("{meta."));
        if !refers {
            return;
        }
        let expand = |text: &str| {
            // `{meta.*}` inside `${...}` is shell text, not engine syntax
            // (round-3 R1): mask before the textual substitution.
            crate::executor::placeholder_gate::map_shell_parameters(text, |masked| {
                crate::wildcard::expand_meta_namespace(masked, &self.metadata, combo)
            })
        };
        let meta_expand_patterns = |patterns: &FilePatterns| -> FilePatterns {
            match patterns {
                FilePatterns::List(v) => FilePatterns::List(v.iter().map(|p| expand(p)).collect()),
                FilePatterns::Map(m) => {
                    FilePatterns::Map(m.iter().map(|(k, v)| (k.clone(), expand(v))).collect())
                }
                FilePatterns::Dir { path, pattern } => FilePatterns::Dir {
                    path: expand(path),
                    pattern: pattern.clone(),
                },
            }
        };
        expanded.input = meta_expand_patterns(&expanded.input);
        expanded.output = meta_expand_patterns(&expanded.output);
        expanded.shell = expanded.shell.as_deref().map(expand);
        expanded.log = expanded.log.as_deref().map(expand);
        expanded.benchmark = expanded.benchmark.as_deref().map(expand);
        // `when` gets the bake treatment (quoted literals in comparisons,
        // true/false in truthiness positions) so the execution-time re-check
        // re-evaluates this same verdict — plain substitution would leave
        // unquoted values that the evaluator's default-true fallback runs.
        expanded.when = expanded
            .when
            .as_deref()
            .map(|w| Self::bake_meta_when(w, &self.metadata, combo));
        // `output_pattern` must resolve `{meta.<column>}` BEFORE discovery
        // scans the tree — a literal token matches no file and the producer
        // silently contributes an empty domain.
        expanded.output_pattern = expanded.output_pattern.as_deref().map(expand);
        expanded.script = expanded.script.as_deref().map(expand);
        expanded.pre_exec = expanded.pre_exec.as_deref().map(expand);
        expanded.on_success = expanded.on_success.as_deref().map(expand);
        expanded.on_failure = expanded.on_failure.as_deref().map(expand);
    }

    /// Expand one `input_groups` rule into its per-group instances (issue
    /// #227 item 3).
    ///
    /// Group candidates come from TWO plan-time-known sources, deduplicated
    /// by path:
    /// 1. files already on disk under the workflow root (the same
    ///    filesystem walk as `sample_pattern` discovery), and
    /// 2. literal outputs already materialized by producers (the files the
    ///    workflow itself will produce — matching a producer's expanded
    ///    output against the pattern extracts the same wildcard values, so
    ///    exact-match DAG edges to those producers work).
    ///
    /// Files are grouped by the `group_by` wildcard: one instance per key
    /// with `{input}` = the group's files (sorted), the instance wildcard
    /// map = group key + first occurrence of every `keep`-listed wildcard,
    /// and `{input_group.<wildcard>}` = space-joined per-group value lists.
    /// Issue #425: split an absolute expanded pattern into (scan root,
    /// relative tail). The root is the longest literal directory prefix —
    /// everything before the first component that carries a `{wildcard}`
    /// or `*` — so the tree walkers scan a concrete directory and match
    /// the wildcard-bearing tail against relative paths.
    ///
    /// `/data/reads/{sample}_R1.fastq.gz` roots at `/data/reads` with tail
    /// `{sample}_R1.fastq.gz`; `/data/{run}/{sample}.fq` roots at `/data`.
    fn split_absolute_pattern(pattern: &str) -> (std::path::PathBuf, String) {
        let components: Vec<&str> = pattern.split('/').filter(|c| !c.is_empty()).collect();
        let mut root = std::path::PathBuf::from("/");
        let mut tail_start = components.len();
        for (idx, component) in components.iter().enumerate() {
            if component.contains('{') || component.contains('*') {
                tail_start = idx;
                break;
            }
            root.push(component);
        }
        (root, components[tail_start..].join("/"))
    }

    fn expand_input_groups_rule(
        &mut self,
        rule: &Rule,
        producer_outputs: &[String],
        config_values: &HashMap<String, toml::Value>,
        when_pending_outputs: &[String],
        producer_index: &ProducerIndex,
    ) -> Result<Vec<Rule>> {
        if rule.input_groups.len() > 1 {
            return Err(OxoFlowError::Validation {
                message: format!(
                    "rule '{}' declares {} input_groups entries — v1 supports at most one",
                    rule.name,
                    rule.input_groups.len()
                ),
                rule: Some(rule.name.clone()),
                suggestion: Some("split the rule into one rule per pattern".to_string()),
            });
        }
        let decl = &rule.input_groups[0];
        let pattern_wildcards = crate::wildcard::extract_wildcards(&decl.pattern);
        if pattern_wildcards.is_empty() {
            return Err(OxoFlowError::Validation {
                message: format!(
                    "input_groups pattern '{}' of rule '{}' has no {{wildcard}} placeholders",
                    decl.pattern, rule.name
                ),
                rule: Some(rule.name.clone()),
                suggestion: Some(
                    "add a {wildcard} (e.g. {sample}) to the pattern so files can be grouped"
                        .to_string(),
                ),
            });
        }
        // `group_by = "meta.<column>"` (issue #227 item 4): the group key
        // comes from the per-sample metadata table instead of a pattern
        // wildcard. The instance map binds the COLUMN name (e.g.
        // `{antibody}`); pattern wildcards are never bound — the group's
        // value lists are reachable as `{input_group.<wildcard>}` — so
        // `keep` is meaningless for metadata grouping and rejected.
        let meta_group_by: Option<&str> = decl
            .group_by
            .strip_prefix("meta.")
            .filter(|column| !column.is_empty());
        if let Some(column) = meta_group_by {
            let known = crate::wildcard::metadata_columns(&self.metadata);
            if !known.contains(column) {
                return Err(OxoFlowError::Validation {
                    message: format!(
                        "input_groups group_by '{}' of rule '{}' references metadata column '{}' that no metadata row defines",
                        decl.group_by, rule.name, column
                    ),
                    rule: Some(rule.name.clone()),
                    suggestion: Some(
                        "check the metadata_file columns, or use a pattern wildcard as group_by"
                            .to_string(),
                    ),
                });
            }
            if decl.keep.is_some() {
                return Err(OxoFlowError::Validation {
                    message: format!(
                        "input_groups keep of rule '{}' is not supported with group_by = '{}': \
                         metadata-grouped instances bind only the group key ('{{{column}}}')",
                        rule.name, decl.group_by
                    ),
                    rule: Some(rule.name.clone()),
                    suggestion: Some(
                        "use {input_group.<wildcard>} to reference the group's value lists"
                            .to_string(),
                    ),
                });
            }
        } else if !pattern_wildcards.contains(&decl.group_by) {
            return Err(OxoFlowError::Validation {
                message: format!(
                    "input_groups group_by '{}' of rule '{}' is not a wildcard in pattern '{}'",
                    decl.group_by, rule.name, decl.pattern
                ),
                rule: Some(rule.name.clone()),
                suggestion: Some(format!(
                    "use one of the pattern wildcards: {}",
                    pattern_wildcards.join(", ")
                )),
            });
        }
        let others: Vec<String> = pattern_wildcards
            .iter()
            .filter(|w| w.as_str() != decl.group_by)
            .cloned()
            .collect();
        let keep: Vec<String> = if meta_group_by.is_some() {
            // Metadata grouping binds only the column name; no pattern
            // wildcard is bound (validation above rejects `keep`).
            Vec::new()
        } else {
            match &decl.keep {
                Some(names) => {
                    for name in names {
                        if !others.contains(name) {
                            return Err(OxoFlowError::Validation {
                                message: format!(
                                    "input_groups keep of rule '{}' names '{}' which is not a \
                                     pattern wildcard (other than group_by '{}')",
                                    rule.name, name, decl.group_by
                                ),
                                rule: Some(rule.name.clone()),
                                suggestion: Some(format!(
                                    "keep may only list: {}",
                                    others.join(", ")
                                )),
                            });
                        }
                    }
                    names.clone()
                }
                None => others.clone(),
            }
        };

        // `{config.x}` placeholders resolve against the workflow config
        // before matching, exactly like every other path in the engine.
        let workflow_base = self
            .base_dir
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        let expanded_pattern = expand_config_vars_in_path(&decl.pattern, &self.config);
        // Issue #425: a config override can make the expanded pattern
        // ABSOLUTE (`reads_dir=/abs/reads`). The tree walkers below match
        // paths RELATIVE to their scan root against a `^`-anchored regex,
        // so an absolute pattern never matches and the rule silently
        // drops with "matched no files". Split the literal directory
        // prefix off — the walk root is everything before the first
        // wildcard/star-bearing component — and match the relative tail.
        // Matched files are emitted as ABSOLUTE paths into `{input}`:
        // rule shells run with cwd = workdir (issue #427), so an absolute
        // path is the one representation valid from the execution cwd
        // regardless of --workdir.
        let pattern_is_absolute = std::path::Path::new(&expanded_pattern).is_absolute();
        let (base, pattern, absolute_emit) = if pattern_is_absolute {
            let (root, tail) = Self::split_absolute_pattern(&expanded_pattern);
            (root, tail, true)
        } else if self
            .runtime_workdir
            .as_deref()
            .is_some_and(|wd| Some(wd) != self.base_dir.as_deref())
        {
            // Issue #427: with a run workdir distinct from the workflow
            // directory, rule shells execute with cwd = workdir, so a
            // workflow-relative disk-scan path emitted raw would not
            // resolve from there. Scan the workflow directory as usual
            // but EMIT workflow-absolute paths — the one representation
            // valid from the execution cwd, mirroring #425's absolute
            // emission. Producer outputs (Source 2 below) stay raw:
            // they are workdir-relative artifacts of this run.
            (workflow_base.clone(), expanded_pattern, true)
        } else {
            (workflow_base.clone(), expanded_pattern, false)
        };
        // Literal scan-root string, for probing producer outputs (#425).
        let root_prefix = base.to_string_lossy().to_string();
        // Glob face (issue #246): a bare `*` outside `{wildcard}` spans
        // matches within a path segment — `raw/{sample}_*.fq` groups every
        // fq of a sample, the CAT_FASTQ shape. Star-free patterns compile
        // to exactly the strict matcher, so nothing else changes.
        //
        // `**` (issue #1013 O4) recurses across segments in the same glob
        // face: `raw/{sample}/**.fq` groups every fq of a sample at any
        // depth; `**/` also matches zero directories. Inside a `**`
        // pattern `{wildcard}` spans stay pinned to one segment so the
        // recursive star — not the group key — absorbs the extra segments.
        // Routing a `**` pattern to the strict matcher instead would
        // escape the stars into a literal `**` and report a misleading
        // "matched no files".
        let has_glob_star = pattern.contains('*');
        let pattern_re = if has_glob_star {
            crate::wildcard::pattern_to_regex_glob(&pattern)?
        } else {
            crate::wildcard::pattern_to_regex(&pattern)?
        };

        // Star capture names in pattern order, for glob round-trips.
        let star_names: Vec<String> = if has_glob_star {
            pattern_re
                .capture_names()
                .flatten()
                .filter(|n| n.starts_with("__star"))
                .map(String::from)
                .collect()
        } else {
            Vec::new()
        };
        let round_trip_ok = |captures: &regex::Captures,
                             combo: &crate::wildcard::WildcardValues,
                             output: &str|
         -> bool {
            if has_glob_star {
                let stars: Vec<String> = star_names
                    .iter()
                    .filter_map(|n| captures.name(n).map(|m| m.as_str().to_string()))
                    .collect();
                crate::wildcard::expand_pattern_with_glob(&pattern, combo, &stars)
                    .is_ok_and(|expanded| expanded == output)
            } else {
                crate::wildcard::expand_pattern(&pattern, combo)
                    .is_ok_and(|expanded| expanded.as_str() == output)
            }
        };

        // Source 1: files already on disk under the scan root. For a
        // relative pattern that root is the workflow directory (#425: for
        // an absolute pattern it is the pattern's own literal directory
        // prefix, so the override's tree is scanned directly).
        let mut candidates: Vec<(String, crate::wildcard::WildcardValues)> = Vec::new();
        if has_glob_star {
            // Glob face: the walker returns each matched file's concrete
            // relative path (the star text is unbound — it cannot be
            // re-rendered from the combo).
            for (mut path, combo) in
                crate::wildcard::discover_wildcards_from_pattern_tree_glob(&base, &pattern)?
            {
                if absolute_emit {
                    path = format!("{}/{}", root_prefix, path);
                }
                candidates.push((path, combo));
            }
        } else {
            for combo in crate::wildcard::discover_wildcards_from_pattern_tree(&base, &pattern)? {
                let mut path = crate::wildcard::expand_pattern(&pattern, &combo)
                    .unwrap_or_else(|_| pattern.clone());
                if absolute_emit {
                    path = format!("{}/{}", root_prefix, path);
                }
                candidates.push((path, combo));
            }
        }

        // Source 2: literal outputs of producers already materialized —
        // the files this workflow itself will create. Matching the
        // config-expanded output string against the pattern regex
        // extracts the same wildcard values a disk scan would. The match
        // runs in the REGEX's own frame: for an absolute pattern (#425)
        // that frame is relative to the split scan root, so an absolute
        // producer output sharing the root prefix (the common shape —
        // both sides config-expand the same absolute `out_dir`, issue
        // #1675) is probed after stripping it, and a workflow-relative
        // output is probed directly; the emitted candidate stays the
        // absolute form Source 1 produces. For a relative pattern the
        // frame is the raw output string, exactly as before.
        for output in producer_outputs {
            let (matched_output, emitted) = if pattern_is_absolute {
                if let Some(tail) = output.strip_prefix(&format!("{}/", root_prefix)) {
                    (tail.to_string(), output.clone())
                } else if !output.starts_with('/') {
                    // A workflow-relative producer output under the same
                    // scan root: probe the relative tail, emit absolute.
                    (output.clone(), format!("{}/{}", root_prefix, output))
                } else {
                    // An absolute output outside the pattern's scan root
                    // can never be this pattern's input.
                    continue;
                }
            } else {
                // The candidate path as the pattern sees it (#427): a
                // workflow-relative producer output is probed in its
                // scan-root-joined form, which is also the emitted path.
                let matched = if absolute_emit && !output.starts_with('/') {
                    format!("{}/{}", root_prefix, output)
                } else {
                    output.clone()
                };
                (matched.clone(), matched)
            };
            let Some(captures) = pattern_re.captures(&matched_output) else {
                continue;
            };
            let mut combo = crate::wildcard::WildcardValues::new();
            let mut any = false;
            for name in &pattern_wildcards {
                if let Some(m) = captures.name(name) {
                    combo.insert(name.clone(), m.as_str().to_string());
                    any = true;
                }
            }
            if !any {
                continue;
            }
            // Round-trip guard against phantom combos, mirroring the
            // disk-scan walkers: with a repeated wildcard the anonymous
            // regex groups may capture a value different from the named
            // one, so a combo that re-expands to a path other than the
            // matched output can only come from such a mismatch.
            if !round_trip_ok(&captures, &combo, &matched_output) {
                continue;
            }
            candidates.push((emitted, combo));
        }

        if candidates.is_empty() {
            tracing::warn!(
                rule = %rule.name,
                "input_groups pattern '{}' matched no files (disk or producer outputs) — the rule is not instantiated (nothing to run)",
                decl.pattern
            );
            return Ok(Vec::new());
        }

        // The group key of a candidate: the `group_by` wildcard value, or —
        // for `group_by = "meta.<column>"` — the metadata row's column
        // value resolved from the combo's sample-like binding. A missing
        // metadata row or an empty cell yields no key: the file is skipped
        // (empty-column rows are never grouped).
        let group_key_of = |combo: &crate::wildcard::WildcardValues| -> Option<String> {
            match meta_group_by {
                Some(column) => crate::wildcard::metadata_row_for(combo, &self.metadata)
                    .and_then(|row| row.get(column))
                    .filter(|value| !value.is_empty())
                    .cloned(),
                None => combo.get(&decl.group_by).cloned(),
            }
        };

        // Group the (file, combo) pairs by the group key. Determinism
        // matters: keys sort by BTreeMap, files sort within a group, and
        // the "first occurrence" wildcard bindings come from the FIRST
        // SORTED file — never from readdir order.
        let mut grouped: std::collections::BTreeMap<
            String,
            Vec<(String, crate::wildcard::WildcardValues)>,
        > = std::collections::BTreeMap::new();
        for (path, combo) in candidates {
            let Some(key) = group_key_of(&combo) else {
                continue;
            };
            if key.is_empty() {
                continue;
            }
            grouped.entry(key).or_default().push((path, combo));
        }
        if grouped.is_empty() {
            tracing::warn!(
                rule = %rule.name,
                group_by = %decl.group_by,
                "input_groups pattern matched files but none had a group key — the rule is not instantiated (nothing to run)"
            );
            return Ok(Vec::new());
        }

        // Declared-sample-set intersection (#246): when the workflow
        // declares a sample domain — sample_groups (explicit or
        // sample_pattern auto-discovered) or pairs — group keys for the
        // SAMPLE dimension must live in that domain. Filesystem
        // discovery alone instantiates orphan rules for stale files of
        // undeclared samples (prior-run leftovers), which then execute
        // with zero DAG consumers. Keys outside the domain are pruned at
        // plan time with a warning naming them. The intersection applies
        // ONLY to `group_by = "sample"` — other key dimensions
        // (`meta.antibody` etc.) are orthogonal to the sample set, and
        // workflows with no declared domain keep the filesystem as the
        // source of truth.
        //
        // Severity split (#375 §2): a key that matches no DECLARED sample
        // is an advisory prune (stale leftovers are normal) — but when a
        // declared sample's key produced ZERO instances, the user asked
        // for a run this plan cannot deliver and the downstream graph is
        // silently broken: that is an error-level report (non-fatal only
        // because producers may materialize later in v1's declaration
        // order; see the fan-out comment above).
        if decl.group_by == "sample" {
            let declared: std::collections::HashSet<&str> = self
                .sample_groups
                .iter()
                .flat_map(|g| g.samples.iter().map(String::as_str))
                .chain(
                    self.pairs
                        .iter()
                        .flat_map(|p| std::iter::once(p.experiment.as_str()))
                        .chain(self.pairs.iter().filter_map(|p| p.control.as_deref())),
                )
                .collect();
            if !declared.is_empty() {
                // Replicate-suffix accommodation: the upstream groupTuple
                // convention (`meta.id - ~/_REP\d+$/`) names replicate
                // samples `<base>_REP<n>` and groups them by the BASE id —
                // the group key (`S1`) is intentionally not a declared
                // sample (`S1_REP1` is). A key is kept when some declared
                // sample is that key plus an `_REP<n>` suffix.
                let key_in_domain = |key: &str| -> bool {
                    declared.contains(key)
                        || declared.iter().any(|sample| {
                            sample
                                .strip_prefix(key)
                                .and_then(|rest| rest.strip_prefix("_REP"))
                                .is_some_and(|digits| {
                                    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
                                })
                        })
                };
                let stale: Vec<String> = grouped
                    .keys()
                    .filter(|key| !key_in_domain(key))
                    .cloned()
                    .collect();
                for key in &stale {
                    tracing::warn!(
                        rule = %rule.name,
                        key,
                        "input_groups discovered files for '{}' but no declared sample set (sample_groups/pairs/sample_pattern) names it — the instance is pruned (declare the sample to include it)",
                        key
                    );
                    grouped.remove(key);
                }
                // Every declared sample missing from the grouped keys:
                // error-level report with the remediation up front. One
                // line per missing sample keeps `declare the sample`
                // advice attributable.
                let missing: Vec<String> = declared
                    .iter()
                    .copied()
                    .filter(|sample| !grouped.contains_key(*sample))
                    .map(String::from)
                    .collect();
                if !missing.is_empty() {
                    tracing::error!(
                        rule = %rule.name,
                        pattern = %decl.pattern,
                        missing = ?missing,
                        "input_groups rule '{}' produced NO instances for declared sample{} {:?} — pattern '{}' matched no files for them; downstream consumers of this rule have no producers and the run will fail on those paths (check the pattern, or the producer declaration order — v1 requires producers declared BEFORE their input_groups consumer)",
                        rule.name,
                        if missing.len() == 1 { "" } else { "s" },
                        missing,
                        decl.pattern
                    );
                }
                if grouped.is_empty() {
                    return Ok(Vec::new());
                }
            }
        }

        let mut out = Vec::with_capacity(grouped.len());
        for (key, mut entries) in grouped {
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            entries.dedup_by(|a, b| a.0 == b.0);
            let mut files = Vec::with_capacity(entries.len());
            let mut value_lists: HashMap<String, Vec<String>> = HashMap::new();
            for (path, combo) in &entries {
                files.push(path.clone());
                for name in &pattern_wildcards {
                    if let Some(v) = combo.get(name)
                        && !value_lists
                            .get(name)
                            .is_some_and(|list: &Vec<String>| list.contains(v))
                    {
                        value_lists.entry(name.clone()).or_default().push(v.clone());
                    }
                }
            }
            // The instance wildcard map: the group key + the first
            // occurrence of every kept wildcard (for `{output}` etc.).
            // Metadata grouping binds the group key under the COLUMN name
            // (`group_by = "meta.antibody"` → `{antibody}`) and never
            // binds pattern wildcards (`keep` is rejected above).
            let mut instance_map = crate::wildcard::WildcardValues::new();
            let key_name = meta_group_by.unwrap_or(decl.group_by.as_str());
            instance_map.insert(key_name.to_string(), key.clone());
            for name in &keep {
                if let Some(v) = entries[0].1.get(name) {
                    instance_map.insert(name.clone(), v.clone());
                }
            }
            // Space-joined per-group value lists for `{input_group.<name>}`.
            // The distinct sample values are kept for readiness attribution.
            let mut group_lists = HashMap::new();
            let mut group_samples: Vec<String> = Vec::new();
            for (name, values) in value_lists {
                if name == "sample" {
                    group_samples = values.clone();
                }
                group_lists.insert(name, values.join(" "));
            }

            // ── Build the instance ──────────────────────────────────────
            let orig_name = rule.name.clone();
            let new_name = format!(
                "{}_{}",
                rule.name,
                crate::wildcard::sanitize_instance_value(&key)
            );
            let mut expanded = rule.clone();
            expanded.name = new_name;
            // Instances never re-expand: the declaration is consumed by
            // this fan-out.
            expanded.input_groups.clear();

            // Group files come FIRST (sorted, stable order), the declared
            // `input` entries append after — both resolved against the
            // instance map and `{input_group.*}` lists.
            let mut inputs = files;
            inputs.extend(
                rule.input
                    .to_vec()
                    .into_iter()
                    .map(|p| expand_group_text(&p, &instance_map, &group_lists)),
            );
            expanded.input = FilePatterns::List(inputs);
            expanded.output = match &rule.output {
                FilePatterns::List(v) => FilePatterns::List(
                    v.iter()
                        .map(|p| expand_group_text(p, &instance_map, &group_lists))
                        .collect(),
                ),
                FilePatterns::Map(m) => FilePatterns::Map(
                    m.iter()
                        .map(|(k, v)| {
                            (k.clone(), expand_group_text(v, &instance_map, &group_lists))
                        })
                        .collect(),
                ),
                FilePatterns::Dir { path, pattern } => FilePatterns::Dir {
                    path: expand_group_text(path, &instance_map, &group_lists),
                    pattern: pattern.clone(),
                },
            };
            if let Some(ref shell) = rule.shell {
                expanded.shell = Some(expand_group_text(shell, &instance_map, &group_lists));
            }
            if let Some(ref log) = rule.log {
                expanded.log = Some(expand_group_text(log, &instance_map, &group_lists));
            }
            // Script and hooks take the same per-instance substitution
            // (issue #98) — same class as shell/log.
            expand_command_text_fields(&mut expanded, rule, |s| {
                expand_group_text(s, &instance_map, &group_lists)
            });
            // Per-instance `when` filtering (snakemake-style DAG morphing):
            // wildcard references bake like the pair/group branches; bare
            // `{sample}`-style instance placeholders bake as quoted literals
            // (comparison / `len(...)` operand) or `true`/`false`
            // (truthiness) BEFORE the generic group text expansion, which
            // would otherwise splice them unquoted; `{input_group.*}` still
            // resolves here for known names, and an unknown
            // `{input_group.<name>}` survives to the residual check below.
            if let Some(ref when) = rule.when {
                let baked = if when.contains("wildcard.") {
                    Self::bake_wildcard_when(when, &instance_map)
                } else {
                    when.clone()
                };
                let baked = Self::bake_instance_placeholders_when(&baked, &instance_map);
                expanded.when = Some(expand_group_text(&baked, &instance_map, &group_lists));
            }
            // Per-instance `{meta.<column>}` substitution (issue #227 item
            // 2): a plain group binds `{sample}` so the row lookup works;
            // a metadata-grouped instance binds only the column name, so no
            // row resolves and `{meta.*}` renders empty (the instance has
            // no single sample — an ambiguous lookup must not pick one).
            self.apply_instance_meta(&mut expanded, &instance_map);

            // Metadata-grouped instances have no single pattern-wildcard
            // binding — `{sample}` in an output is an authoring error (the
            // instance's one binding is the column name, e.g. `{antibody}`).
            // Fail the plan instead of running a literal token. The column
            // name itself is exempt (a pattern may legitimately carry the
            // same wildcard as the metadata column).
            if let Some(column) = meta_group_by
                && let Some(wild) = pattern_wildcards.iter().find(|w| {
                    w.as_str() != column
                        && expanded
                            .output
                            .iter()
                            .any(|out| out.contains(&format!("{{{w}}}")))
                })
            {
                return Err(OxoFlowError::Validation {
                    message: format!(
                        "outputs of input_groups rule '{}' use '{{{wild}}}' but metadata-grouped \
                         instances have no single '{{{wild}}}' binding — the group key \
                         ('{{{column}}}') is the instance's only binding",
                        expanded.name
                    ),
                    rule: Some(rule.name.clone()),
                    suggestion: Some(format!(
                        "use '{{{column}}}' for the group key or '{{{{input_group.{wild}}}}}' for the group's values"
                    )),
                });
            }

            // A leftover `{input_group.<name>}` means the author referenced
            // a wildcard this pattern never captures — fail the plan
            // instead of running a literal token.
            let mut known: Vec<String> = group_lists.keys().cloned().collect();
            known.sort_unstable();
            let mut residual: Vec<String> = expanded
                .input
                .iter()
                .cloned()
                .chain(expanded.output.iter().cloned())
                .collect();
            if let Some(ref shell) = expanded.shell {
                residual.push(shell.clone());
            }
            if let Some(ref log) = expanded.log {
                residual.push(log.clone());
            }
            if let Some(ref script) = expanded.script {
                residual.push(script.clone());
            }
            if let Some(ref w) = expanded.when {
                residual.push(w.clone());
            }
            if let Some(bad) = residual.iter().find(|t| t.contains("{input_group.")) {
                return Err(OxoFlowError::Validation {
                    message: format!(
                        "rule '{}' references unknown `{{{{input_group.<wildcard>}}}}` \
                         placeholder in '{}' — input_groups exposes: {}",
                        expanded.name,
                        bad,
                        known.join(", ")
                    ),
                    rule: Some(rule.name.clone()),
                    suggestion: Some(
                        "fix the wildcard name, or add it to the input_groups pattern".to_string(),
                    ),
                });
            }

            // Per-instance `when` gate (snakemake-style DAG morphing) — the
            // same contract as the pair/group/values branches: an instance
            // whose baked condition is decided false at plan time never
            // enters the DAG. Gated on the authored condition referencing
            // THIS instance's bindings (`wildcard.*`, `{meta.*}`, or a bare
            // `{<name>}` bound in the instance map) so a pure config gate
            // keeps the execution-time flow, exactly like the shared
            // `instance_when_decision` predicate does for the other fan-out
            // branches.
            let per_instance_when = rule.when.as_deref().is_some_and(|when| {
                when.contains("wildcard.")
                    || when.contains("{meta.")
                    || INSTANCE_PLACEHOLDER_RE
                        .captures_iter(when)
                        .any(|cap| instance_map.contains_key(&cap[1]))
            });
            if per_instance_when && let Some(ref when) = expanded.when {
                let when_context = Self::expansion_when_context(&instance_map);
                // Resolve relative runtime-reader paths against the run
                // workdir when known, falling back to the workflow root
                // (mirrors `instance_when_decision`).
                let eval_workdir = self.when_workdir.as_deref().or(self.base_dir.as_deref());
                let survives = crate::executor::process::evaluate_condition_with_wildcards_and_base_dir_deferring(
                    when,
                    config_values,
                    &when_context,
                    eval_workdir,
                    self.base_dir.as_deref(),
                    None,
                );
                if !survives {
                    // Record the dropped instance's would-be outputs so a
                    // consumer's `expand_inputs` does not bake dead literals
                    // (#882): expanded exactly like the instance's own
                    // `output` (instance map + `{input_group.*}` lists), so
                    // the dropped path matches the consumer's baked literal.
                    let skipped: Vec<String> = rule
                        .output
                        .to_vec()
                        .into_iter()
                        .map(|p| expand_group_text(&p, &instance_map, &group_lists))
                        .collect();
                    self.when_skipped_outputs.extend(skipped);
                    let runtime_paths =
                        crate::executor::process::plan_time_runtime_file_dependencies_detailed(
                            when,
                            config_values,
                            &when_context,
                            eval_workdir,
                            self.base_dir.as_deref(),
                            when_pending_outputs,
                            None,
                        )
                        .unwrap_or_default();
                    if !runtime_paths.is_empty() && self.plan_warnings.len() < MAX_PLAN_WARNINGS {
                        let warning = self.build_instance_when_warning(
                            rule,
                            &instance_map,
                            &runtime_paths,
                            WarningPhase::Plan,
                            producer_index,
                        );
                        emit_plan_warning(
                            &mut self.plan_warnings,
                            &mut self.plan_warning_seen,
                            warning,
                        );
                    }
                    continue;
                }
            }

            // Readiness attribution (issue #63): the group key is the
            // sample in the common case; metadata-grouped instances
            // attribute their group's sample values instead.
            if meta_group_by.is_some() {
                self.expansion_samples
                    .insert(expanded.name.clone(), group_samples);
            } else {
                self.expansion_samples
                    .insert(expanded.name.clone(), vec![key]);
            }
            // Per-instance bindings so expand_inputs patterns referencing
            // `{sample}` / kept wildcards resolve per instance (same
            // contract as the pair/group branches).
            self.expansion_values
                .insert(expanded.name.clone(), instance_map);
            self.expansion_templates
                .insert(expanded.name.clone(), orig_name);

            out.push(expanded);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------
    // Runtime-discovered output fan-out (issue #227 item 5)
    // -----------------------------------------------------------------------

    /// The `[[values]]` tables this rule references — its fan-out
    /// dimension set, in declaration order. The trigger text is the
    /// rule's consumer fields plus its own `output_pattern` (issue #296):
    /// the pattern is a production-domain declaration exactly as it
    /// already is for pair/group triggers, so a pattern-only reference
    /// fans out per value instead of baking a literal `{name}` token.
    /// Scoped to this scan only — the fresh-wildcard consumer-deferral
    /// scan keeps the pattern excluded, otherwise every producer would
    /// defer on its OWN fresh wildcard (its pattern declares it).
    ///
    /// The authored transform stages (`transform.map`,
    /// `transform.combine.shell`) are trigger texts too (issue #1477):
    /// the generated map/combine rules are built from them, so a values
    /// table referenced only there must fan out exactly as a
    /// shell/input/output reference does — otherwise `{values.lane}` and
    /// bare `{lane}` survive into the generated commands. Two bare
    /// spellings are excluded because the transform operator owns them:
    /// the rule's own `split.by` variable (its map-stage per-chunk
    /// binding) and the combine shell's `{chunks}` (the generated chunk
    /// list). A table sharing either name is still reachable through the
    /// explicit `{values.<name>}` spelling.
    ///
    /// Returns owned clones so the caller can hold the set across
    /// `&mut self` bookkeeping while expanding a rule borrowed from
    /// `self.rules`.
    pub(crate) fn active_value_tables_for_rule(&self, rule: &Rule) -> Vec<ValueGroup> {
        let mut texts: Vec<&str> = rule.input.iter().map(String::as_str).collect();
        texts.extend(rule.output.iter().map(String::as_str));
        if let Some(ref shell) = rule.shell {
            texts.push(shell);
        }
        if let Some(ref when) = rule.when {
            texts.push(when);
        }
        texts.extend(rule.expand_inputs.iter().map(|e| e.pattern.as_str()));
        if let Some(ref op) = rule.output_pattern {
            texts.push(op);
        }
        let transform = rule.transform.as_ref();
        let split_by = transform
            .map(|transform| transform.split.by.as_str())
            .filter(|by| !by.trim().is_empty());
        let map_shell = transform.map(|transform| transform.map.as_str());
        let combine_shell = transform
            .and_then(|transform| transform.combine.as_ref())
            .and_then(|combine| combine.shell.as_deref());
        self.values
            .iter()
            .filter(|table| {
                texts.iter().any(|t| {
                    t.contains(&format!("{{{}}}", table.name))
                        || t.contains(&format!("{{values.{}}}", table.name))
                }) || map_shell.is_some_and(|shell| {
                    stage_text_names_values_table(shell, &table.name, split_by, false)
                }) || combine_shell.is_some_and(|shell| {
                    stage_text_names_values_table(
                        shell,
                        &table.name,
                        split_by,
                        table.name == "chunks",
                    )
                })
            })
            .cloned()
            .collect()
    }

    /// Cartesian product of the active tables, deterministic: the last
    /// referenced table varies fastest, mirroring declaration order. No
    /// tables yields a single empty combo — the identity element, so
    /// downstream loops run exactly as before.
    pub(crate) fn cartesian_value_combos(
        &self,
        active_value_tables: &[&ValueGroup],
    ) -> Result<Vec<crate::wildcard::WildcardValues>> {
        let mut value_combos: Vec<crate::wildcard::WildcardValues> =
            vec![crate::wildcard::WildcardValues::new()];
        for table in active_value_tables {
            // values_from resolves the fan-out from a config key at
            // expansion time (issue #18 wave) — CLI --arg / profile
            // driven dimensions. Falls back to the static `values`.
            let effective: Vec<String> = match &table.values_from {
                Some(from) => {
                    self.resolve_config_list(from)
                        .ok_or_else(|| OxoFlowError::Validation {
                            message: format!(
                                "[[values]] table '{}' values_from '{}' cannot be resolved",
                                table.name, from
                            ),
                            rule: None,
                            suggestion: Some(format!(
                                "define '{from}' in [config] as a comma string or array"
                            )),
                        })?
                }
                None => table.values.clone(),
            };
            let mut next = Vec::with_capacity(value_combos.len() * effective.len());
            // Same ceiling `cartesian_expand` enforces (H-8): the
            // [[values]] table product is another pre-DAG expansion path —
            // refuse the order of magnitude with a diagnostic instead of
            // exhausting memory.
            let projected = value_combos.len().saturating_mul(effective.len().max(1));
            if projected > crate::wildcard::MAX_COMBINATIONS {
                return Err(OxoFlowError::Validation {
                    message: format!(
                        "[[values]] fan-out would produce {projected} combinations \
                         (limit {})",
                        crate::wildcard::MAX_COMBINATIONS
                    ),
                    rule: None,
                    suggestion: Some(
                        "reduce the [[values]] tables' sizes or split the workflow".to_string(),
                    ),
                });
            }
            for combo in &value_combos {
                for value in &effective {
                    let mut c = combo.clone();
                    c.insert(table.name.clone(), value.clone());
                    next.push(c);
                }
            }
            value_combos = next;
        }
        Ok(value_combos)
    }

    /// Whether a producer instance's baked output_pattern still carries a
    /// placeholder for the runtime discovery pass to enumerate (issue
    /// #296). A fully-bound pattern — every wildcard consumed by plan-time
    /// fan-out, e.g. a `[[values]]`-only reference — is a static contract:
    /// the plan-time instances already ARE the domain and plan-time
    /// consumers hold their DAG edges, so running discovery on it can only
    /// emit the spurious "matched no files" warning. Any residual brace
    /// token (including dotted `{values.x}` / `{config.x}` / `{meta.x}`
    /// forms the wildcard extractor does not see) keeps discovery on so
    /// the scan — or at minimum its zero-match warning — stays loud.
    pub fn output_pattern_needs_discovery(&self, instance: &Rule) -> bool {
        instance
            .output_pattern
            .as_deref()
            .is_some_and(|p| p.contains('{'))
    }

    /// Scan the filesystem for the files this producer instance has just
    /// created. The instance's BAKED `output_pattern` (bound wildcards
    /// already resolved, `{config.x}` expanded from the workflow config)
    /// is matched against the tree rooted at `root`; every discovered
    /// combo is merged with the instance's own bindings (`[[values]]` /
    /// `[[pairs]]`) so the FULL wildcard map is reconstructed — the
    /// per-sample union source for downstream consumers.
    pub fn discover_output_pattern_files(
        &self,
        instance: &Rule,
        root: &std::path::Path,
    ) -> Result<Vec<crate::wildcard::WildcardValues>> {
        let Some(ref pattern) = instance.output_pattern else {
            return Ok(Vec::new());
        };
        let pattern = expand_config_vars_in_path(pattern, &self.config);
        let combos = if pattern.contains('/') {
            crate::wildcard::discover_wildcards_from_pattern_tree(root, &pattern)?
        } else {
            crate::wildcard::discover_wildcards_from_pattern(root, &pattern)?
        };
        let bindings = self.instance_bindings(&instance.name);
        let mut full = Vec::with_capacity(combos.len());
        for mut combo in combos {
            for (k, v) in &bindings {
                combo.entry(k.clone()).or_insert_with(|| v.clone());
            }
            full.push(combo);
        }
        Ok(full)
    }

    /// Contribute a producer instance's discovered combos to the template's
    /// accumulated domain — the UNION across producer instances, deduped
    /// by sorted key=value. Returns the number of NEW combos added.
    pub fn contribute_output_pattern_domain(
        &mut self,
        producer_template: &str,
        combos: Vec<crate::wildcard::WildcardValues>,
    ) -> usize {
        let entry = self
            .discovered_output_patterns
            .entry(producer_template.to_string())
            .or_default();
        let mut added = 0;
        for combo in combos {
            let key = wildcard_combo_key(&combo);
            if !entry
                .iter()
                .any(|existing| wildcard_combo_key(existing) == key)
            {
                entry.push(combo);
                added += 1;
            }
        }
        added
    }

    /// The producer TEMPLATE name a rule belongs to, when the rule is an
    /// output_pattern producer instance (or an unexpanded producer
    /// itself). `None` for every other rule.
    pub fn output_pattern_template_of(&self, name: &str) -> Option<String> {
        let rule = self.get_rule(name)?;
        rule.output_pattern.as_ref()?;
        Some(
            self.expansion_templates
                .get(name)
                .cloned()
                .unwrap_or_else(|| name.to_string()),
        )
    }

    /// Instantiate every pending consumer whose producer's discovered
    /// domain is non-empty: one instance per combo, named from the
    /// consumer template plus the producer-pattern wildcard values in
    /// pattern order (deterministic across runs and resume). The
    /// consumer's own `[[values]]` dimension — skipped at plan time by the
    /// deferral — projects here as an extra Cartesian axis (issue #296
    /// follow-up), and its `expand_inputs` patterns materialize into the
    /// instance's input. Idempotent: instantiated consumers leave the
    /// pending set; a re-expansion rebuilds the pending set from templates
    /// and re-instantiates the same names.
    pub fn expand_output_pattern_consumers(&mut self) -> Result<Vec<String>> {
        // Resolve each consumer's producer BEFORE draining the pending set
        // — `output_pattern_producer_of` consults it too.
        let producers: Vec<Option<String>> = self
            .pending_output_pattern
            .iter()
            .map(|c| self.output_pattern_producer_of(&c.name))
            .collect();
        let pending = std::mem::take(&mut self.pending_output_pattern);
        let mut queue: std::collections::VecDeque<(Rule, Option<String>)> =
            pending.into_iter().zip(producers).collect();
        let mut new_names = Vec::new();
        let mut still_pending = Vec::new();
        // Loop-invariant across every consumer below: the compiled
        // constraint regexes and the config snapshot (mirrors
        // `self.config`, which this method never mutates). A failure here
        // must put the pending set back intact so a failed producer's
        // deferred consumers remain attributable (`pending_output_pattern_consumers_of`).
        let compiled_constraints = match self.compiled_wildcard_constraints() {
            Ok(c) => c,
            Err(e) => {
                self.pending_output_pattern = queue.into_iter().map(|(c, _)| c).collect();
                return Err(e);
            }
        };
        let config_values: HashMap<String, toml::Value> = self
            .config
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // Issue #1625 review: concrete outputs of the current rule vector
        // (no raw templates) feed the deferred consumer's pending set and
        // producer attribution, matching the plan-time semantics; skip when
        // no queued consumer condition can emit W047.
        let needs_pending = queue.iter().any(|(consumer, _)| {
            consumer
                .when
                .as_deref()
                .is_some_and(crate::executor::process::condition_has_runtime_file_atom)
        });
        let (when_pending_outputs, producer_index) = if needs_pending {
            let concrete_outputs = self.concrete_rule_outputs();
            let when_pending_outputs: Vec<String> = concrete_outputs
                .iter()
                .map(|output| output.path.clone())
                .collect();
            (
                when_pending_outputs,
                ProducerIndex::from_outputs(&concrete_outputs),
            )
        } else {
            (Vec::new(), ProducerIndex::from_outputs(&[]))
        };
        while let Some((consumer, producer)) = queue.pop_front() {
            let Some(producer) = producer else {
                // Not attached to any producer (defensive): keep pending.
                still_pending.push(consumer);
                continue;
            };
            // The producer TEMPLATE's pattern wildcards drive instance
            // naming — stable even when the producer fanned out over
            // bound wildcards ({sample}, …).
            let pattern_wildcards: Vec<String> = self
                .rule_templates
                .iter()
                .find(|r| r.name == producer)
                .and_then(|r| r.output_pattern.as_deref())
                .map(crate::wildcard::extract_wildcards)
                .unwrap_or_default();
            if pattern_wildcards.is_empty() {
                still_pending.push(consumer);
                continue;
            }
            let Some(domain) = self.discovered_output_patterns.get(&producer) else {
                still_pending.push(consumer);
                continue;
            };
            if domain.is_empty() {
                still_pending.push(consumer);
                continue;
            }
            // The caller gates on ALL producer instances having completed,
            // so the domain is final when this pass runs. Sort it by the
            // pattern wildcard values so instantiation order (and the
            // reported names) is deterministic across runs and resume —
            // the discovery walkers see filesystem order, which is not.
            // Cloned owned so the `discovered_output_patterns` borrow ends
            // here: the instantiation helper takes `&mut self` across the
            // loop below.
            let mut sorted: Vec<crate::wildcard::WildcardValues> = domain.to_vec();
            sorted.sort_by(|a, b| {
                let key = |combo: &crate::wildcard::WildcardValues| {
                    pattern_wildcards
                        .iter()
                        .map(|w| combo.get(w).cloned().unwrap_or_default())
                        .collect::<Vec<String>>()
                };
                key(a).cmp(&key(b))
            });
            // The consumer's OWN `[[values]]` dimension (issue #296
            // follow-up): a deferred template skips plan-time fan-out, so
            // project its tables here, mirroring the plan-time branches —
            // constraints filtered, per-instance `when` gates evaluated.
            // Tables the producer's PATTERN declares are excluded: their
            // wildcards ride the pattern suffixes and arrive bound in
            // every combo.
            let own_tables: Vec<ValueGroup> = self
                .active_value_tables_for_rule(&consumer)
                .into_iter()
                .filter(|table| !pattern_wildcards.iter().any(|w| w == &table.name))
                .collect();
            let own_table_refs: Vec<&ValueGroup> = own_tables.iter().collect();
            // Plan-time parity: constraint-filter the projected combos
            // exactly as the values fan-out branches do.
            let own_combos: Vec<crate::wildcard::WildcardValues> =
                match self.cartesian_value_combos(&own_table_refs) {
                    Ok(combos) => combos
                        .into_iter()
                        .filter(|combo| {
                            crate::wildcard::validate_wildcard_constraints_compiled(
                                combo,
                                &compiled_constraints,
                            )
                            .is_ok()
                        })
                        .collect(),
                    Err(e) => {
                        self.restore_pending_output_pattern_consumers(
                            still_pending,
                            queue,
                            Some(consumer),
                        );
                        return Err(e);
                    }
                };
            // Values-major nesting mirrors the plan-time fan-out branches.
            for own in &own_combos {
                for combo in &sorted {
                    // Per-combo projection: keys the producer combo already
                    // binds come from the combo itself, so a table covered
                    // by only SOME producer instances still projects for
                    // the uncovered slice instead of vanishing.
                    let mut merged = combo.clone();
                    merged.extend(
                        own.iter()
                            .filter(|(k, _)| !combo.contains_key(*k))
                            .map(|(k, v)| (k.clone(), v.clone())),
                    );
                    // Plan-time parity: evaluate the per-instance `when`
                    // gate (both namespaces baked first) — non-matching
                    // combos never become instances; survivors carry the
                    // baked verdict for the execution-time re-check.
                    let mut baked_when = consumer.when.clone();
                    match self.instance_when_decision(
                        &consumer,
                        &merged,
                        &config_values,
                        &when_pending_outputs,
                    ) {
                        InstanceWhenDecision::Drop { runtime_paths } => {
                            // Runtime veto records its would-be outputs
                            // (plan-time parity): the deferred consumer's
                            // expand_inputs drop filter reads this set, so a
                            // genuinely absent instance must not leave dead
                            // literals behind. Live-producer awareness lives
                            // in the filter itself (issue #931).
                            let skipped = expand_rule_patterns(&consumer.output, &merged);
                            self.when_skipped_outputs.extend(skipped.to_vec());
                            if !runtime_paths.is_empty()
                                && self.plan_warnings.len() < MAX_PLAN_WARNINGS
                            {
                                let warning = self.build_instance_when_warning(
                                    &consumer,
                                    &merged,
                                    &runtime_paths,
                                    WarningPhase::Runtime,
                                    &producer_index,
                                );
                                self.emit_plan_warning(warning);
                            }
                            continue;
                        }
                        InstanceWhenDecision::Keep { baked } => {
                            if let Some(baked) = baked {
                                baked_when = Some(baked);
                            }
                        }
                    }
                    // Naming suffix from the EFFECTIVE bindings: a table
                    // carried by the producer combo names the instance with
                    // the combo's value, a projected one with its own.
                    let own_suffix = value_instance_suffix(&merged, &own_table_refs);
                    match self.instantiate_output_pattern_consumer(
                        &consumer,
                        &merged,
                        &own_suffix,
                        &pattern_wildcards,
                        baked_when,
                    ) {
                        Ok(Some(name)) => new_names.push(name),
                        Ok(None) => {}
                        Err(e) => {
                            self.restore_pending_output_pattern_consumers(
                                still_pending,
                                queue,
                                Some(consumer),
                            );
                            return Err(e);
                        }
                    }
                }
            }
        }
        self.pending_output_pattern = still_pending;
        // `instantiate_output_pattern_consumer` pushed each new instance
        // onto `self.rules` (the only push this pass performs); refresh the
        // OPT-09 name index unconditionally at pass end — the `new_names`
        // emptiness gate was an insufficient proxy: a mid-pass `?` error
        // (later combos) leaves the vector grown with an empty `new_names`
        // on a retry, which would skip the rebuild and pin a stale length
        // (correct answers — the len gate routes to the scan — but O(N)
        // lookups for the config's remaining life). The rebuild is O(N),
        // noise against this pass's O(P×N×I).
        self.rebuild_rule_index();
        Ok(new_names)
    }

    /// Restore pending consumers after a failed expansion pass so a
    /// producer's deferred consumers stay attributable. Preserves original
    /// order: previously kept entries, the current consumer, then the
    /// unprocessed tail; refreshes the name index because the pass may
    /// already have pushed partially expanded instances.
    fn restore_pending_output_pattern_consumers(
        &mut self,
        still_pending: Vec<Rule>,
        queue: std::collections::VecDeque<(Rule, Option<String>)>,
        current: Option<Rule>,
    ) {
        let mut restored = still_pending;
        if let Some(consumer) = current {
            restored.push(consumer);
        }
        restored.extend(queue.into_iter().map(|(consumer, _)| consumer));
        self.pending_output_pattern = restored;
        self.rebuild_rule_index();
    }

    /// The instance name for one (own-values × producer-domain) combo:
    /// consumer template, own-values suffix, then the producer-pattern
    /// wildcard values in pattern order. `Ok(None)` signals an idempotent
    /// no-op — a re-expansion (checkpoint re-entry) re-producing the SAME
    /// combo this consumer already instantiated. A name collision with a
    /// DIFFERENT combo is a genuine naming conflict: the sanitizer maps
    /// distinct values onto one name (`A-1` and `A_1` both render `A_1`),
    /// so treating it as idempotent would silently drop a whole domain
    /// value while the run still reported success.
    fn consumer_instance_name(
        &self,
        consumer: &Rule,
        combo: &crate::wildcard::WildcardValues,
        own_suffix: &str,
        pattern_wildcards: &[String],
    ) -> Result<Option<String>> {
        let mut name = consumer.name.clone();
        name.push_str(own_suffix);
        for w in pattern_wildcards {
            name.push('_');
            name.push_str(&crate::wildcard::sanitize_instance_value(
                combo.get(w).map(String::as_str).unwrap_or_default(),
            ));
        }
        let key = Self::consumer_combo_key(consumer, combo, own_suffix, pattern_wildcards);
        if self.rules.iter().any(|r| r.name == name) {
            if self
                .expansion_instance_combos
                .get(&name)
                .is_some_and(|k| k == &key)
            {
                return Ok(None);
            }
            let previous = self
                .expansion_instance_combos
                .get(&name)
                .cloned()
                .unwrap_or_else(|| "(unknown)".to_string());
            return Err(OxoFlowError::Validation {
                message: format!(
                    "output_pattern consumer '{}' instantiated '{name}' twice from different \
                     wildcard values: this combo {key} collides with {previous} — sanitizing \
                     non-alphanumerics to '_' maps distinct values onto one instance name",
                    consumer.name,
                ),
                rule: Some(consumer.name.clone()),
                suggestion: Some(
                    "rename one of the producer's wildcard values so the sanitized instance \
                     names differ (values differing only in punctuation, e.g. 'A-1' vs 'A_1', \
                     are indistinguishable after sanitization)"
                        .to_string(),
                ),
            });
        }
        Ok(Some(name))
    }

    /// The canonical binding key of one `output_pattern` consumer combo —
    /// template + own-values suffix + the producer-pattern wildcard values
    /// in pattern order. Two combos are the SAME instantiation iff their
    /// keys match; the sanitized instance NAME is deliberately not part of
    /// the key (that is the collision this guards).
    fn consumer_combo_key(
        consumer: &Rule,
        combo: &crate::wildcard::WildcardValues,
        own_suffix: &str,
        pattern_wildcards: &[String],
    ) -> String {
        let values: Vec<&str> = pattern_wildcards
            .iter()
            .map(|w| combo.get(w).map(String::as_str).unwrap_or_default())
            .collect();
        // `{:?}` escapes quotes, backslashes and control characters, so the
        // tuple rendering is injective — no value can forge a separator and
        // alias a different combo (which would silently drop it again).
        format!("{:?}", (consumer.name.as_str(), own_suffix, values))
    }

    /// Build, register, and file one deferred-consumer instance from a
    /// merged binding combo (producer domain ⊕ own values). `baked_when`
    /// carries the caller's evaluated-and-baked `when` verdict. Returns
    /// the instance name, or `None` for the idempotent no-op case (see
    /// [`Self::consumer_instance_name`]).
    fn instantiate_output_pattern_consumer(
        &mut self,
        consumer: &Rule,
        merged: &crate::wildcard::WildcardValues,
        own_suffix: &str,
        pattern_wildcards: &[String],
        baked_when: Option<String>,
    ) -> Result<Option<String>> {
        let Some(name) =
            self.consumer_instance_name(consumer, merged, own_suffix, pattern_wildcards)?
        else {
            return Ok(None);
        };
        let mut instance = consumer.clone();
        instance.name = name.clone();
        instance.input = expand_rule_patterns(&consumer.input, merged);
        instance.output = expand_rule_patterns(&consumer.output, merged);
        if let Some(ref shell) = consumer.shell {
            instance.shell = Some(expand_rule_shell(shell, merged));
        }
        if let Some(ref log) = consumer.log {
            instance.log = Some(expand_rule_shell(log, merged));
        }
        if let Some(ref op) = consumer.output_pattern {
            instance.output_pattern = Some(expand_rule_shell(op, merged));
        }
        instance.when = baked_when;
        expand_command_text_fields(&mut instance, consumer, |s| expand_rule_shell(s, merged));
        self.apply_instance_meta(&mut instance, merged);
        // Record the FULL binding set BEFORE materializing: the
        // expand_inputs pass resolves unbound pattern keys from it
        // (declared `variables` still win), and downstream chains reading
        // `instance_bindings` see the same bindings the instance text was
        // baked from.
        self.expansion_values.insert(name.clone(), merged.clone());
        // Live-producer outputs for the drop filter (issue #931): every
        // rule already in the runtime set plus THIS instance (pushed
        // below, after materialization). Config-expanded for path
        // equality against the consumer's baked literals.
        let mut live_producer_outputs: std::collections::HashSet<String> = self
            .rules
            .iter()
            .flat_map(|rule| rule.output.to_vec())
            .map(|o| expand_config_vars_in_path(&o, &self.config))
            .collect();
        live_producer_outputs.extend(
            instance
                .output
                .to_vec()
                .into_iter()
                .map(|o| expand_config_vars_in_path(&o, &self.config)),
        );
        self.materialize_expand_inputs(&mut instance, &live_producer_outputs)?;
        // Readiness attribution (issue #63): the producer-pattern
        // wildcard bindings of this instance.
        let samples: Vec<String> = pattern_wildcards
            .iter()
            .filter_map(|w| merged.get(w).cloned())
            .collect();
        if !samples.is_empty() {
            self.expansion_samples.insert(name.clone(), samples);
        }
        self.expansion_templates
            .insert(name.clone(), consumer.name.clone());
        self.expansion_instance_combos.insert(
            name.clone(),
            Self::consumer_combo_key(consumer, merged, own_suffix, pattern_wildcards),
        );
        self.rules.push(instance);
        Ok(Some(name))
    }

    /// Classify `transform.split.n` against the loaded `[config]`
    /// (issue #1153 WF-02).
    ///
    /// One shared classification feeds BOTH the `validate` gate (E023, via
    /// [`crate::format::validate_format`]) and the plan-time resolver
    /// ([`Self::resolve_split_values`]), so the two gates can never
    /// disagree about which `n` values are degenerate.
    ///
    /// `UnresolvedConfig` is deliberately not `Invalid`: `n =
    /// "config.chunks"` may be satisfied by a CLI `--arg` override or a
    /// parent include, so `validate` tolerates it while expansion (where
    /// the final config is known) rejects it.
    pub(crate) fn classify_split_n(&self, raw: &str) -> SplitNResolution {
        let trimmed = raw.trim();
        // The documented config-reference form resolves first; a bare
        // numeric string never names a config key in practice.
        if let Some(values) = self.resolve_config_list(trimmed) {
            let Some(first) = values.first() else {
                return SplitNResolution::Invalid {
                    reason: "resolves to an empty config list".to_string(),
                };
            };
            return Self::classify_split_n_literal(first);
        }
        if trimmed.starts_with("config.") {
            return SplitNResolution::UnresolvedConfig;
        }
        Self::classify_split_n_literal(trimmed)
    }

    /// Literal half of [`Self::classify_split_n`].
    fn classify_split_n_literal(value: &str) -> SplitNResolution {
        // A negative literal gets its own reason; it can never be a count.
        if let Ok(n) = value.trim().parse::<i64>()
            && n < 0
        {
            return SplitNResolution::Invalid {
                reason: "is negative — the split count must be a positive integer".to_string(),
            };
        }
        match value.trim().parse::<usize>() {
            Ok(0) => SplitNResolution::Invalid {
                reason: "must be greater than zero".to_string(),
            },
            // The same ceiling wildcard/value fan-out enforces (H-8): naive
            // `0..n` expansion of an absurd count exhausts memory, so a
            // degenerate plan must refuse it instead of grinding.
            Ok(n) if n > crate::wildcard::MAX_COMBINATIONS => SplitNResolution::Invalid {
                reason: format!(
                    "exceeds the {}-instance expansion cap — reduce the chunk count or \
                     split the workflow",
                    crate::wildcard::MAX_COMBINATIONS
                ),
            },
            Ok(n) => SplitNResolution::Count(n),
            Err(_) => SplitNResolution::Invalid {
                reason: "is neither a positive integer nor a numeric config value".to_string(),
            },
        }
    }

    /// Resolve split values from SplitConfig for `rule`.
    pub(crate) fn resolve_split_values(
        &self,
        rule: &str,
        split: &crate::rule::SplitConfig,
    ) -> Result<Vec<String>> {
        // Priority: values > values_from > n > glob
        if !split.values.is_empty() {
            return Ok(split.values.clone());
        }

        if let Some(ref values_from) = split.values_from {
            if let Some(vals) = self.resolve_config_list(values_from) {
                return Ok(vals);
            }
            return Err(OxoFlowError::Validation {
                message: format!(
                    "transform rule '{rule}' cannot resolve split.values_from: {values_from}"
                ),
                rule: Some(rule.to_string()),
                suggestion: Some("ensure config variable exists and is an array".to_string()),
            });
        }

        if let Some(ref n_str) = split.n {
            // Resolve n from config (config.<key> or bare <key>) or parse as
            // a number. A value that parses to nothing must not silently
            // become one chunk — that collapses the whole scatter and
            // wrong-shapes every downstream per-chunk output (issue #740).
            // The classification is shared with validate E023 (issue #1153
            // WF-02), so both gates agree on what counts as degenerate.
            return match self.classify_split_n(n_str) {
                SplitNResolution::Count(n) => {
                    // Generate chunk indices: 0, 1, 2, ..., n-1
                    Ok((0..n).map(|i| i.to_string()).collect())
                }
                SplitNResolution::Invalid { reason, .. } => Err(OxoFlowError::Validation {
                    message: format!("transform rule '{rule}' split.n '{n_str}' {reason}"),
                    rule: Some(rule.to_string()),
                    suggestion: Some(
                        "use a positive integer within the instance cap, or provide \
                         split.values/split.values_from"
                            .to_string(),
                    ),
                }),
                SplitNResolution::UnresolvedConfig => Err(OxoFlowError::Validation {
                    message: format!(
                        "transform rule '{rule}' split.n '{n_str}' is neither a positive integer \
                         nor a numeric config value"
                    ),
                    rule: Some(rule.to_string()),
                    suggestion: Some(
                        "set split.n to an integer or a config key that resolves to one; \
                         a fallback would silently change the analysis fan-out"
                            .to_string(),
                    ),
                }),
            };
        }

        if let Some(ref glob) = split.glob {
            // Glob expansion - find matching files
            let glob_path = std::path::Path::new(glob);
            let search_pattern = if glob_path.is_absolute() {
                glob_path.to_path_buf()
            } else if let Some(base_dir) = self.base_dir.as_deref() {
                base_dir.join(glob_path)
            } else {
                glob_path.to_path_buf()
            };
            let search_pattern = search_pattern.to_string_lossy();
            let matches: Vec<String> = glob::glob(&search_pattern)
                .map_err(|e| OxoFlowError::Validation {
                    message: format!("invalid glob pattern: {}", e),
                    rule: None,
                    suggestion: None,
                })?
                .filter_map(|p| p.ok())
                .map(|p| {
                    if !glob_path.is_absolute()
                        && let Some(base_dir) = self.base_dir.as_deref()
                    {
                        return crate::strip_prefix_normalized(&p, base_dir)
                            .unwrap_or(p)
                            .to_string_lossy()
                            .to_string();
                    }
                    p.to_string_lossy().to_string()
                })
                .collect();
            if matches.is_empty() {
                return Err(OxoFlowError::Validation {
                    message: format!("glob pattern '{}' matched no files", glob),
                    rule: None,
                    suggestion: Some("check the glob path and ensure files exist".to_string()),
                });
            }
            return Ok(matches);
        }

        Ok(Vec::new())
    }

    /// Resolve a config variable (e.g., "config.samples") into a list of strings.
    ///
    /// Accepts both the `config.<key>` form and a bare `<key>` reference.
    ///
    /// String values are split on commas (trimmed, empties dropped) so
    /// engine-injected comma-joined lists like `config.samples_list`,
    /// `config.pairs_list`, and `config.samples_<group>` expand per value.
    /// A string without commas
    /// still resolves to a single value; use a single-element array
    /// (e.g. `["a,b"]`) to force a comma-containing string to stay whole.
    pub fn resolve_config_list(&self, var: &str) -> Option<Vec<String>> {
        let key = var.strip_prefix("config.").unwrap_or(var);
        let val = self.config.get(key)?;
        if let Some(arr) = val.as_array() {
            return Some(
                arr.iter()
                    .map(|v| match v {
                        toml::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .collect(),
            );
        } else if let Some(s) = val.as_str() {
            return Some(
                s.split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
                    .collect(),
            );
        }
        None
    }

    /// Resolve environment for a rule, checking env_group first.
    ///
    /// Returns the environment spec from the following sources (in order):
    /// 1. `env_groups[group_name]` if `rule.env_group` is set
    /// 2. `rule.environment` if not empty
    /// 3. `defaults.environment` as fallback
    ///
    /// Delegates to `super::effective_rule_environment` — the same
    /// precedence [`Self::apply_defaults`] folds onto rules for the run
    /// path (issue #1210), so `env list`/`env check` and execution share one
    /// semantics instead of two.
    pub fn resolve_environment(&self, rule: &Rule) -> Option<EnvironmentSpec> {
        effective_rule_environment(
            &self.env_groups,
            self.defaults.environment.as_ref(),
            rule,
            &self.config,
        )
    }
}

/// Whether an authored transform stage text references the `[[values]]`
/// table `name` (issue #1477).
///
/// The namespaced `{values.<name>}` form always counts. The bare
/// `{<name>}` form does not count when the token belongs to the transform
/// operator instead: the rule's own `split.by` variable (substituted per
/// chunk AFTER this discovery pass) and, in the combine shell, `{chunks}`
/// (replaced by the generated chunk list). Without these exclusions a
/// declared values table named like the split variable would be activated
/// by the transform's own placeholder, the values combo would be baked
/// first, and the split substitution would silently no-op — both chunks of
/// an outer instance would carry one split value and the combines would
/// race on one output.
fn stage_text_names_values_table(
    text: &str,
    name: &str,
    split_by: Option<&str>,
    bare_is_engine_injected: bool,
) -> bool {
    if text.contains(&format!("{{values.{name}}}")) {
        return true;
    }
    !bare_is_engine_injected && split_by != Some(name) && text.contains(&format!("{{{name}}}"))
}

/// `expand_pattern` for shell text: mask `${...}` before the regex pass,
/// like every other shell-text expansion (round-3 R1). The scatter path
/// shares this helper so it cannot drift from `expand_rule_shell`.
fn expand_shell_pattern(text: &str, combo: &crate::wildcard::WildcardValues) -> String {
    crate::executor::placeholder_gate::map_shell_parameters(text, |masked| {
        crate::wildcard::expand_pattern(masked, combo).unwrap_or_else(|_| masked.to_string())
    })
}

/// Expand a rule text field with an input_groups instance: bake the bare
/// wildcard bindings (`{sample}`, kept wildcards) and then the
/// space-joined `{input_group.<wildcard>}` lists. `{input}` and the other
/// execution-time placeholders never match the `\w+` placeholder regex
/// and pass through untouched.
fn expand_group_text(
    text: &str,
    combo: &crate::wildcard::WildcardValues,
    lists: &HashMap<String, String>,
) -> String {
    // `{input_group.*}` is replaced textually AFTER `expand_rule_shell`;
    // masking must therefore span both passes so a `${...}` group spanning
    // either substitution stays shell-owned (round-3 R1).
    crate::executor::placeholder_gate::map_shell_parameters(text, |masked| {
        let mut out = expand_rule_shell(masked, combo);
        for (name, joined) in lists {
            out = out.replace(&format!("{{input_group.{name}}}"), joined);
        }
        out
    })
}

/// Compact dedup key for a wildcard combo: sorted `key=value` parts joined
/// by commas — the same canonical form the discovery walkers use, so a
/// rediscovered combo can never double-contribute (issue #227 item 5).
fn wildcard_combo_key(combo: &crate::wildcard::WildcardValues) -> String {
    crate::wildcard::wildcard_combo_key(combo)
}
#[test]
fn bake_when_escapes_values_containing_both_quote_types() {
    // #537: a sample id like `it's "x"` used to be double-quoted with
    // its inner quote raw — the baked predicate no longer parsed, and
    // plan-time vs execution-time verdicts could diverge. The wrapper
    // quote is now doubled, which the evaluator's strip_quotes undoes.
    let mut combo = std::collections::HashMap::new();
    combo.insert("sample".to_string(), "it's \"x\"".to_string());
    let baked = WorkflowConfig::bake_wildcard_when("wildcard.sample != ''", &combo);
    // The wrapper quote is doubled, not raw.
    assert!(
        baked.contains("\"\""),
        "inner quote must be doubled: {baked}"
    );
    // Round-trip: the execution-time evaluator must read back the
    // original value and decide TRUE.
    assert!(
        crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
            &baked,
            &std::collections::HashMap::new(),
            &combo,
            None,
        ),
        "baked predicate must evaluate true: {baked}"
    );
    // And the false direction.
    let combo2 = std::collections::HashMap::new();
    let baked2 = WorkflowConfig::bake_wildcard_when("wildcard.sample != ''", &combo2);
    assert!(
        !crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
            &baked2,
            &std::collections::HashMap::new(),
            &combo2,
            None,
        )
    );
}

#[test]
fn materialize_expand_inputs_drops_when_skipped_outputs() {
    // #882/#883: a pair-level `when` gate skipped the P2 instance during
    // expansion, but the cohort consumer's `expand_inputs` still baked the
    // P2 path into `rule.input` — the run died on the dead literal. The
    // baked entry must be dropped (with the full list kept in
    // `expand_inputs_baked` as provenance). `from_file` is required: the
    // `config.pairs_list` injection happens in the file-load path.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("wf.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
[workflow]
name = "t"
version = "1.0.0"

[[pairs]]
pair_id = "P1"
experiment = "T1"
control = "N1"

[[pairs]]
pair_id = "P2"
experiment = "T2"

[[rules]]
name = "fit_purity"
input = ["raw/{pair_id}.txt"]
output = ["ascat/{pair_id}/purity.tsv"]
when = "wildcard.control != ''"
shell = "cp {input} {output}"

[[rules]]
name = "cohort"
input = []
expand_inputs = [
  { pattern = "ascat/{pair_id}/purity.tsv", variables = { pair_id = "config.pairs_list" } },
]
output = ["cohort/summary.tsv"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();

    let cohort = config
        .rules
        .iter()
        .find(|r| r.name == "cohort")
        .expect("cohort rule must exist");
    // Only the surviving P1 instance's output survives baking; the P2
    // literal (would-be output of the when-skipped instance) is dropped.
    assert!(
        !cohort
            .input
            .to_vec()
            .contains(&"ascat/P2/purity.tsv".to_string()),
        "when-skipped producer output must be dropped from input: {:?}",
        cohort.input.to_vec()
    );
    assert!(
        cohort
            .input
            .to_vec()
            .contains(&"ascat/P1/purity.tsv".to_string()),
        "surviving producer output must stay: {:?}",
        cohort.input.to_vec()
    );
    // Full provenance list keeps both entries (#757 snapshot machinery).
    assert!(cohort.expand_inputs_baked.contains("ascat/P1/purity.tsv"));
    assert!(cohort.expand_inputs_baked.contains("ascat/P2/purity.tsv"));
}

#[test]
fn materialize_expand_inputs_drop_filter_expands_config_tokens() {
    // Issue #915 review follow-up: `expand_rule_patterns` records
    // when-skipped outputs with `{config.*}` tokens RAW (the dotted name
    // never matches `WILDCARD_RE`), while the consumer's baked paths are
    // config-expanded. The drop filter must expand the recorded entries at
    // compare time, or the raw entry survives into `input` as a dead
    // literal.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("wf.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
[config]
genome = "hg38"

[workflow]
name = "t"
version = "1.0.0"

[[pairs]]
pair_id = "P1"
experiment = "T1"

[[rules]]
name = "index_ref"
input = ["raw/{genome}.fa"]
output = ["ref_{config.genome}.fai"]
when = "wildcard.experiment == 'never'"
shell = "touch {output}"

[[rules]]
name = "live_producer"
input = ["x.txt"]
output = ["live/out.tsv"]
shell = "touch {output}"

[[rules]]
name = "cohort"
input = []
expand_inputs = [
  { pattern = "ref_{config.genome}.fai", variables = { pair_id = "config.pairs_list" } },
  { pattern = "live/out.tsv" },
]
output = ["cohort/summary.tsv"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();

    // Precondition: the only producer instance was vetoed, and the record
    // keeps the raw token (this is the shape the drop filter must handle).
    assert!(
        config
            .when_skipped_outputs
            .contains("ref_{config.genome}.fai"),
        "raw config-token entry must be recorded: {:?}",
        config.when_skipped_outputs
    );

    let cohort = config
        .rules
        .iter()
        .find(|r| r.name == "cohort")
        .expect("cohort rule must exist");
    // The baked path (config-expanded) matches the recorded entry only
    // after compare-time expansion — it must be dropped from `input`
    // (the live_producer entry keeps the rule from zero inputs, so
    // planning succeeds).
    assert!(
        !cohort.input.to_vec().contains(&"ref_hg38.fai".to_string()),
        "config-token when-skipped output must be dropped from input: {:?}",
        cohort.input.to_vec()
    );
    assert!(cohort.input.to_vec().contains(&"live/out.tsv".to_string()));
    // Provenance list still keeps it (#757).
    assert!(cohort.expand_inputs_baked.contains("ref_hg38.fai"));
}

#[test]
fn materialize_expand_inputs_keeps_entries_with_live_producer() {
    // Issue #931: complementary when-gated producer rules may declare the
    // SAME output paths — the paired twin is vetoed at expansion (its
    // `when` carries a wildcard term, so the veto records its outputs)
    // while the tumor-only twin's instances ARE in the final DAG,
    // producing exactly those paths. The drop filter matched by path
    // equality against the vetoed union alone, so the consumer's
    // expand_inputs entries were dropped and the aggregator ran with
    // empty INPUT. An entry may only be dropped when NO final rule
    // instance declares it as an output.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("wf.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
[workflow]
name = "t"
version = "1.0.0"

[config]
tumor_only = "true"

[[pairs]]
pair_id = "P1"
experiment = "T1"
control = "N1"

[[pairs]]
pair_id = "P2"
experiment = "T2"
control = "N2"

[[rules]]
name = "call_paired"
input = ["raw/{pair_id}/{experiment}.bam", "raw/{pair_id}/{control}.bam"]
output = ["vcf.raw/{pair_id}/calls.vcf.gz"]
when = "config.tumor_only != 'true' && wildcard.control != ''"
shell = "cp {input} {output}"

[[rules]]
name = "call_tumoronly"
input = ["raw/{pair_id}/{experiment}.bam"]
output = ["vcf.raw/{pair_id}/calls.vcf.gz"]
when = "config.tumor_only == 'true'"
shell = "cp {input} {output}"

[[rules]]
name = "gather"
input = []
expand_inputs = [
  { pattern = "vcf.raw/{pair_id}/calls.vcf.gz", variables = { pair_id = "config.pairs_list" } },
]
output = ["cohort/calls.vcf.gz"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();

    // Precondition: the vetoed paired twin recorded its outputs (the
    // shape that previously dropped the entries unconditionally).
    assert!(
        config
            .when_skipped_outputs
            .contains("vcf.raw/P1/calls.vcf.gz"),
        "vetoed paired twin must record its outputs: {:?}",
        config.when_skipped_outputs
    );

    let gather = config
        .rules
        .iter()
        .find(|r| r.name == "gather")
        .expect("gather rule must exist");
    // The live tumor-only instances produce the same paths — the entries
    // must SURVIVE into `input` (the consumer schedules after them).
    assert!(
        gather
            .input
            .to_vec()
            .contains(&"vcf.raw/P1/calls.vcf.gz".to_string()),
        "entry with a live producer must stay in input: {:?}",
        gather.input.to_vec()
    );
    assert!(
        gather
            .input
            .to_vec()
            .contains(&"vcf.raw/P2/calls.vcf.gz".to_string()),
        "entry with a live producer must stay in input: {:?}",
        gather.input.to_vec()
    );
    // Provenance keeps everything it ever baked (#757).
    assert!(
        gather
            .expand_inputs_baked
            .contains("vcf.raw/P1/calls.vcf.gz")
    );
}

#[test]
fn materialize_expand_inputs_zero_surviving_inputs_fails_planning() {
    // Issue #931 Expected #3: when EVERY expand_inputs entry is dropped
    // (no live producer declares the paths), the consumer would execute
    // with empty args — planning must fail with a Validation error naming
    // the rule instead.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("wf.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
[workflow]
name = "t"
version = "1.0.0"

[[pairs]]
pair_id = "P1"
experiment = "T1"

[[rules]]
name = "fit_purity"
input = ["raw/{pair_id}.txt"]
output = ["ascat/{pair_id}/purity.tsv"]
when = "wildcard.control != ''"
shell = "cp {input} {output}"

[[rules]]
name = "cohort"
input = []
expand_inputs = [
  { pattern = "ascat/{pair_id}/purity.tsv", variables = { pair_id = "config.pairs_list" } },
]
output = ["cohort/summary.tsv"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    // The only producer instance is vetoed (the pair has no `control`), so
    // the consumer's sole expand_inputs entry is dropped — the rule would
    // run with zero inputs. Planning must fail here, not at shell time.
    let err = config
        .expand_wildcards()
        .expect_err("zero-input expand_inputs consumer must fail planning");
    let msg = err.to_string();
    assert!(
        msg.contains("cohort") && msg.contains("zero concrete inputs"),
        "error must name the rule and the zero-input condition: {msg}"
    );
}

#[test]
fn expand_inputs_zero_guard_skipped_when_consumer_when_false() {
    // Issue #1070: the consumer's own `when` is DECIDED-false at plan time
    // (config-only `when`, config decides it off) — the rule never
    // executes, so dropping its expand_inputs entries (vetoed producer)
    // must NOT fail planning. 0.24.0 semantics keep the consumer in the
    // plan; execution-time gating removes it later.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("wf.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
[workflow]
name = "t"
version = "1.0.0"

[config]
tumor_only = "true"
pairs_list = ["GC01", "GC02"]

[[pairs]]
pair_id = "GC01"
experiment = "T1"

[[pairs]]
pair_id = "GC02"
experiment = "T2"

[[rules]]
name = "ascat_paired"
input = ["raw/{pair_id}/{experiment}.bam"]
output = ["ascat/{pair_id}/purity_ploidy.tsv"]
when = "wildcard.control != ''"
shell = "cp {input} {output}"

[[rules]]
name = "ascat_cohort"
input = []
expand_inputs = [
  { pattern = "ascat/{pair_id}/purity_ploidy.tsv", variables = { pair_id = "config.pairs_list" } },
]
output = ["ascat/cohort.tsv"]
when = "config.tumor_only != 'true'"
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    // Precondition: the producer instance is vetoed and recorded — the
    // shape that previously drove the zero-input guard to a false error.
    config.expand_wildcards().unwrap();
    assert!(
        config
            .when_skipped_outputs
            .contains("ascat/GC01/purity_ploidy.tsv"),
        "vetoed producer must record its outputs: {:?}",
        config.when_skipped_outputs
    );
    // The consumer stays in the plan (composition) with its inputs wired
    // as-is — the dead entries are dead because the consumer is dead.
    let consumer = config
        .rules
        .iter()
        .find(|r| r.name == "ascat_cohort")
        .expect("ascat_cohort rule must stay in the final rule set");
    assert!(
        !config
            .rules
            .iter()
            .any(|r| r.name.starts_with("ascat_paired")),
        "every producer instance is vetoed (no control) — nothing live declares the paths: {:?}",
        config.rules.iter().map(|r| &r.name).collect::<Vec<_>>()
    );
    assert!(
        !consumer
            .input
            .to_vec()
            .contains(&"ascat/GC01/purity_ploidy.tsv".to_string()),
        "dead entry must be dropped from input (consumer is off): {:?}",
        consumer.input.to_vec()
    );
    assert!(
        consumer
            .expand_inputs_baked
            .contains("ascat/GC01/purity_ploidy.tsv"),
        "provenance keeps everything it ever baked (#757)"
    );
}

#[test]
fn expand_inputs_zero_guard_still_fires_when_consumer_when_true() {
    // Issue #1070 complement: the consumer's when is decided-TRUE here —
    // it WILL execute, so zero surviving inputs must still fail planning
    // (its twin producer is vetoed and nothing declares the paths).
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("wf.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
[workflow]
name = "t"
version = "1.0.0"

[config]
tumor_only = "false"
pairs_list = ["GC01", "GC02"]

[[pairs]]
pair_id = "GC01"
experiment = "T1"

[[pairs]]
pair_id = "GC02"
experiment = "T2"

[[rules]]
name = "ascat_paired"
input = ["raw/{pair_id}/{experiment}.bam"]
output = ["ascat/{pair_id}/purity_ploidy.tsv"]
when = "wildcard.control != ''"
shell = "cp {input} {output}"

[[rules]]
name = "ascat_cohort"
input = []
expand_inputs = [
  { pattern = "ascat/{pair_id}/purity_ploidy.tsv", variables = { pair_id = "config.pairs_list" } },
]
output = ["ascat/cohort.tsv"]
when = "config.tumor_only != 'true'"
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config
        .expand_wildcards()
        .expect_err("live consumer with zero inputs must fail planning");
    let msg = err.to_string();
    assert!(
        msg.contains("ascat_cohort") && msg.contains("zero concrete inputs"),
        "error must name the rule and the zero-input condition: {msg}"
    );
}

#[test]
fn expand_inputs_zero_guard_not_skipped_for_wildcard_when() {
    // Issue #1070 term gate: a wildcard `when` reads false with absent
    // keys but is NOT decided (per-instance fan-out decides it later) —
    // the zero-input guard must still fire, guarding the skip path
    // against widening from config-only to wildcard-term whens. The key
    // is a NON-fanout wildcard (`lane`): a pair wildcard here would fan
    // the consumer out per combo and veto its instances before this pass.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("wf.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
[workflow]
name = "t"
version = "1.0.0"

[config]
pairs_list = ["GC01", "GC02"]

[[pairs]]
pair_id = "GC01"
experiment = "T1"

[[rules]]
name = "ascat_paired"
input = ["raw/{pair_id}/{experiment}.bam"]
output = ["ascat/{pair_id}/purity_ploidy.tsv"]
when = "wildcard.control != ''"
shell = "cp {input} {output}"

[[rules]]
name = "ascat_cohort"
input = []
expand_inputs = [
  { pattern = "ascat/{pair_id}/purity_ploidy.tsv", variables = { pair_id = "config.pairs_list" } },
]
output = ["ascat/cohort.tsv"]
when = "wildcard.lane != ''"
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config
        .expand_wildcards()
        .expect_err("wildcard-when consumer is undecided, guard must fire");
    let msg = err.to_string();
    assert!(
        msg.contains("ascat_cohort") && msg.contains("zero concrete inputs"),
        "error must name the rule and the zero-input condition: {msg}"
    );
}
