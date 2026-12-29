#![allow(deprecated)]
//! DAG (Directed Acyclic Graph) engine for workflow execution.
//!
//! Constructs a DAG from workflow rules by matching rule outputs to downstream
//! rule inputs. Provides topological sorting, cycle detection, and DOT format
//! export for visualization.

use crate::error::{OxoFlowError, Result};
use crate::rule::{FilePatterns, OptionalMode, Rule};
use petgraph::algo::{kosaraju_scc, toposort};
use petgraph::dot::{Config, Dot};
use petgraph::graph::{DiGraph, NodeIndex};
use petgraph::visit::NodeRef;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

/// A node in the workflow DAG, representing a single rule.
#[derive(Debug, Clone)]
pub struct DagNode {
    /// The rule name.
    pub name: String,

    /// Index into the original rule list.
    pub rule_index: usize,

    /// The rule's `optional` mode — dead-node propagation must mirror the
    /// executor's runtime semantics for `optional = "any"` (see the
    /// fixpoint in
    /// [`WorkflowDag::execution_order_for_targets_skipping_with_source_check`]).
    pub optional: OptionalMode,
}

impl std::fmt::Display for DagNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

/// The workflow DAG, built from rules and their input/output dependencies.
#[derive(Debug)]
pub struct WorkflowDag {
    /// The underlying directed graph.
    graph: DiGraph<DagNode, ()>,

    /// Map from rule name to node index.
    name_to_node: HashMap<String, NodeIndex>,

    /// Map from output file pattern to EVERY rule that produces it — two
    /// rules may declare the same output string (shared staging/bins
    /// directories, multi-tool fan-ins). Collapsing to one producer
    /// silently dropped the other's exact-match edges.
    output_to_node: HashMap<String, Vec<NodeIndex>>,

    /// Map from a declared `output` string to its producers only.
    /// `output_to_node` also carries `output_pattern` claims for dependency
    /// inference; target resolution must use this narrower map so a raw
    /// pattern template is never mistaken for a concrete artifact.
    exact_output_to_node: HashMap<String, Vec<NodeIndex>>,

    /// Per-rule `protected_output` declarations, tagged by origin. Those
    /// entries are also registered in `output_to_node` for exact matching and
    /// inference, but only they may act as shell-glob patterns when matching
    /// concrete inputs; ordinary `output` strings stay literal file paths
    /// even when they contain glob metacharacters (issue #1668).
    protected_output_claims: HashMap<NodeIndex, HashSet<String>>,

    /// Consumer rule name → (expanded input path → producer rule names).
    /// Records which producers satisfy each input group so dead-node
    /// propagation can apply OR-per-output semantics (issue #340): an
    /// input is satisfiable when ANY of its producers survives, while
    /// `depends_on`-only edges never gate a consumer's dataflow at all.
    input_producers: HashMap<String, HashMap<String, HashSet<String>>>,

    /// Consumer rule name → the expanded paths it declared in the HARD
    /// `input` list. `input_producers` also records `expand_inputs`
    /// template patterns (they are real dataflow edges), but those are
    /// GATHER declarations: a pattern that matches nothing (or whose only
    /// producer is when-gated false, e.g. an unselected aligner's log
    /// channel) expands to an empty set at run time and must never prune
    /// the consumer (issue #1378). Only these hard groups gate dead-node
    /// propagation.
    hard_inputs: HashMap<String, HashSet<String>>,
}

impl WorkflowDag {
    /// Build a DAG from a list of rules.
    ///
    /// Edges are created by matching rule outputs to downstream rule inputs.
    /// Returns an error if a cycle is detected or if duplicate rule names exist.
    #[must_use = "building a DAG returns a Result that must be used"]
    pub fn from_rules(rules: &[Rule]) -> Result<Self> {
        Self::from_rules_with_config(rules, &HashMap::new())
    }

    /// Build a DAG from a list of rules, expanding `{config.x}` placeholders
    /// in input/output paths against the provided config values before edge
    /// matching.
    ///
    /// Rules frequently express the same logical path through different
    /// config keys (`{config.umap_n_neighbors}` vs `{config.leiden_n_neighbors}`),
    /// or the same key at different nesting — without expansion those inputs
    /// never match any producer and the edge is silently lost (live evidence:
    /// the unsupervised workflow scheduled every leiden rule before its
    /// umap_graph producer).
    #[must_use = "building a DAG returns a Result that must be used"]
    pub fn from_rules_with_config(
        rules: &[Rule],
        config_values: &HashMap<String, String>,
    ) -> Result<Self> {
        Self::from_rules_with_config_and_protected(rules, config_values, None)
    }

    /// Build a DAG from an expanded [`WorkflowConfig`](crate::config::WorkflowConfig):
    /// `{config.*}` placeholders expand and each rule's `protected_output`
    /// side effects are concretized with its recorded fan-out bindings
    /// exactly like [`crate::readiness::produced_paths_by_rule`] (issue
    /// #1667). Protected outputs register as producer claims for dependency
    /// inference — a consumer of a producer's `protected_output` gets a real
    /// DAG edge, so run/dry-run/validate order the producer first regardless
    /// of rule names or dispatch priority.
    #[must_use = "building a DAG returns a Result that must be used"]
    pub fn from_config(config: &crate::config::WorkflowConfig) -> Result<Self> {
        let protected = crate::readiness::protected_outputs_by_rule(config);
        Self::from_rules_with_config_and_protected(
            &config.rules,
            &config.config_placeholder_values(),
            Some(&protected),
        )
    }

    fn from_rules_with_config_and_protected(
        rules: &[Rule],
        config_values: &HashMap<String, String>,
        protected_by_rule: Option<&HashMap<String, HashSet<String>>>,
    ) -> Result<Self> {
        let expand = |path: &str| {
            crate::executor::expand_to_fixed_point(path, config_values, |value| value.to_owned())
        };
        let mut graph = DiGraph::new();
        let mut name_to_node = HashMap::new();
        let mut output_to_node: HashMap<String, Vec<NodeIndex>> = HashMap::new();
        let mut exact_output_to_node: HashMap<String, Vec<NodeIndex>> = HashMap::new();
        let mut protected_output_claims: HashMap<NodeIndex, HashSet<String>> = HashMap::new();
        // Consumer name → expanded input → producer names (see
        // `input_producers`). Populated during edge inference below.
        let mut input_producers: HashMap<String, HashMap<String, HashSet<String>>> = HashMap::new();
        // Hard `input` declarations only (see `WorkflowDag::hard_inputs`).
        let mut hard_inputs: HashMap<String, HashSet<String>> = HashMap::new();

        // Helper closure: record that `consumer_name` reads `input_path`
        // (config-expanded) from `producer_name`. OR-per-output semantics
        // in dead-node propagation need this per-input provenance — graph
        // edges carry no input identity (issue #340).
        let record_producer =
            |consumer_name: &str,
             input_path: &str,
             producer_name: &str,
             map: &mut HashMap<String, HashMap<String, HashSet<String>>>| {
                map.entry(consumer_name.to_string())
                    .or_default()
                    .entry(input_path.to_string())
                    .or_default()
                    .insert(producer_name.to_string());
            };

        // Strings claimed via `output_pattern` (issue #296), keyed by the
        // declaring rule. They register producer-side for exact matching, but
        // the CLAIMING producer's entry is excluded from the template
        // matchers below: a raw pattern like `refs/{build}/bt2.gz`
        // regex-matches arbitrary concrete inputs (`refs/legacy/bt2.gz`)
        // that no dataflow connects, and the fabricated edges can serialize
        // unrelated rules or fabricate cycles. The key is the rule, not the
        // string: another rule declaring the same string as a plain `output`
        // keeps its own matcher (audit finding).
        let mut pattern_claims: HashMap<NodeIndex, HashSet<String>> = HashMap::new();

        // Step 1: Add all rules as nodes
        for (idx, rule) in rules.iter().enumerate() {
            if name_to_node.contains_key(&rule.name) {
                return Err(OxoFlowError::DuplicateRule {
                    name: rule.name.clone(),
                });
            }

            let node = graph.add_node(DagNode {
                name: rule.name.clone(),
                rule_index: idx,
                optional: rule.optional,
            });
            name_to_node.insert(rule.name.clone(), node);

            // Register outputs — every producer, not just the last (a
            // shared output string must link ALL of its producers),
            // config-expanded so inputs referencing the same path through
            // a different config key still match.
            for output in &rule.output {
                let expanded = expand(output);
                output_to_node
                    .entry(expanded.clone())
                    .or_default()
                    .push(node);
                exact_output_to_node.entry(expanded).or_default().push(node);
            }
            // Issue #296: an output_pattern is a producer-side declaration
            // too. Registering it lets pattern-only producers (no `output`
            // entries) link their consumers: exact matches at template
            // level, and the expand_inputs pass below matches consumer
            // patterns against the baked instance patterns.
            if let Some(ref op) = rule.output_pattern {
                let claimed = expand(op);
                pattern_claims
                    .entry(node)
                    .or_default()
                    .insert(claimed.clone());
                output_to_node.entry(claimed).or_default().push(node);
            }
            // `protected_output` side effects are producer-side claims too
            // (issue #1667): a consumer reading a path only the producer
            // declares there gets the same dependency edge as an `output`
            // consumer. With an expanded config, use the readiness
            // concretization (fan-out bindings + `{config.*}`); without one,
            // fall back to config-expanded raw declarations so template
            // matching below still links them best-effort.
            let mut protected_entries: Vec<String> = Vec::new();
            let concrete_protected = protected_by_rule.and_then(|map| map.get(&rule.name));
            if let Some(paths) = concrete_protected.filter(|paths| !paths.is_empty()) {
                protected_entries.extend(paths.iter().cloned());
                // Shell-glob declarations are omitted from readiness's
                // finite-path set; register them for exact/glob-input
                // inference just like a glob-shaped `output`.
                for pattern in &rule.protected_output {
                    let expanded = expand(pattern);
                    if !expanded.is_empty()
                        && !expanded.contains('{')
                        && crate::executor::checkpoint::is_glob_pattern(&expanded)
                        && !protected_entries.contains(&expanded)
                    {
                        protected_entries.push(expanded);
                    }
                }
            } else {
                for pattern in &rule.protected_output {
                    let expanded = expand(pattern);
                    if !expanded.is_empty() {
                        protected_entries.push(expanded);
                    }
                }
            }
            for protected in protected_entries {
                let entry = output_to_node.entry(protected.clone()).or_default();
                if !entry.contains(&node) {
                    entry.push(node);
                }
                // Every protected declaration is origin-tagged; only the
                // glob-shaped ones get pattern matchers below.
                protected_output_claims
                    .entry(node)
                    .or_default()
                    .insert(protected);
            }
        }

        // Step 2: Add edges based on input/output matching.
        //
        // Beyond exact template-level string matching, real workflows (wave-2
        // community ports) contain inputs that only resolve to producer
        // outputs after expansion:
        // - `expand_inputs` materializes concrete paths at build time, but
        //   producer outputs may still be template-level
        //   (`variants/NA12878.g.vcf.gz` vs `variants/{sample}.g.vcf.gz`);
        // - glob inputs (`mapped/*.bam`) never exact-match concrete outputs;
        // - directory inputs (`data`, `data/`) depend on every producer
        //   writing anywhere under the directory.
        //
        // All inference below is string-based (the DAG has no workdir) and
        // strictly best-effort: anything that cannot be resolved keeps the
        // legacy behavior (no edge), never an error.
        let producer_outputs: Vec<(String, NodeIndex)> = output_to_node
            .iter()
            .flat_map(|(output, nodes)| nodes.iter().map(|&n| (output.clone(), n)))
            .collect();
        // Pre-compile one matcher per (producer, template-level output) pair
        // (e.g. `variants/{sample}.g.vcf.gz` →
        // `^variants/(?P<sample>\S+)\.g\.vcf\.gz$`). Outputs referencing
        // `{config.x}` cannot compile a valid regex group name — those are
        // skipped (None) and simply never match. Carrying the producer node
        // (rather than looking it up by output string) keeps a producer that
        // only CLAIMED the string as an `output_pattern` out of the template
        // matching, while a rule that declares the same string as a plain
        // `output` keeps its matcher (see `pattern_claims`).
        let template_matchers: Vec<(NodeIndex, Option<Regex>)> = producer_outputs
            .iter()
            .filter(|(output, node)| {
                !pattern_claims
                    .get(node)
                    .is_some_and(|claims| claims.contains(output))
            })
            .map(|(output, node)| {
                let protected_glob =
                    is_protected_glob_claim(&protected_output_claims, *node, output);
                let matcher = if output.contains('{') {
                    crate::wildcard::pattern_to_regex(output).ok()
                } else if protected_glob {
                    glob_pattern_to_regex(output)
                } else {
                    None
                };
                (*node, matcher)
            })
            .collect();
        // Positional canonicalization (issue #863): a consumer may name its
        // wildcards differently from the producer at the same positions
        // (`bqsr/{experiment}/{experiment}.bqsr.bam` vs
        // `bqsr/{sample}/{sample}.bqsr.bam`) — the same path family, but the
        // template-level regex in `template_matchers` cannot match across
        // the name difference. Precompute the canonical form of every
        // `{...}`-bearing producer output (all placeholders → `{}`) once;
        // the final fallback branch below compares canonical forms so the
        // edge still connects (mirrors lint W031/W033 semantics).
        let canonical_producers: Vec<(String, NodeIndex)> = producer_outputs
            .iter()
            .filter(|(output, node)| {
                output.contains('{')
                    && !pattern_claims
                        .get(node)
                        .is_some_and(|claims| claims.contains(output))
            })
            .map(|(output, node)| (crate::wildcard::canonical_template(output), *node))
            .collect();

        for rule in rules {
            let consumer_node = name_to_node[&rule.name];

            // Declared directory inputs (`FilePatterns::Dir`) — the input
            // iterator yields the directory path; match it against every
            // producer output with the shared directory matcher below.
            let declared_dir: Option<DirectoryInputMatcher> = match &rule.input {
                FilePatterns::Dir { path, pattern } => {
                    let expanded_path = expand(path);
                    let expanded_filter = pattern.as_deref().map(&expand);
                    Some(DirectoryInputMatcher::new(
                        &expanded_path,
                        expanded_filter.as_deref(),
                    ))
                }
                _ => None,
            };

            // String-based inference for one input path. All steps are
            // strictly best-effort: anything unresolvable keeps the legacy
            // behavior (no edge), never an error. Every producer the
            // inference connects for this input is recorded in
            // `input_producers` — dead-node propagation needs the
            // per-input provenance (OR-per-output semantics, issue #340);
            // `depends_on` edges below deliberately record nothing.
            let mut infer =
                |input: &str,
                 graph: &mut DiGraph<DagNode, ()>,
                 declared_dir: Option<&DirectoryInputMatcher>| {
                    // Config placeholders are expanded before matching so the
                    // same logical path expressed through different config keys
                    // still connects (see from_rules_with_config).
                    let input = expand(input);
                    // An empty config-optional input contributes no edge and
                    // is not a workdir-root directory (issue #1668 tenth
                    // review).
                    if input.is_empty() {
                        return;
                    }
                    // A malformed declared directory filter is unresolvable:
                    // it matches nothing, not even an exact same-string output
                    // (issue #1668).
                    if declared_dir.is_some_and(|matcher| !matcher.is_resolvable()) {
                        return;
                    }
                    let input_is_glob = declared_dir.is_none() && plain_input_is_glob(&input);
                    // 1. Exact template-level match (legacy behavior, kept first).
                    //    Every producer declaring the same output string links —
                    //    shared-directory outputs must order ALL writers before
                    //    any consumer of the directory. Plain glob-shaped inputs
                    //    skip this shortcut: their shell-glob semantics must
                    //    agree with the executor (`data[1].txt` matches
                    //    `data1.txt`, never the literal `data[1].txt`).
                    if !input_is_glob && let Some(producers) = output_to_node.get(&input) {
                        for &producer_node in producers {
                            add_edge_dedup(graph, producer_node, consumer_node);
                            record_producer(
                                &rule.name,
                                &input,
                                &graph[producer_node].name,
                                &mut input_producers,
                            );
                        }
                    }

                    if let Some(matcher) = declared_dir {
                        // 2. Declared directory: any output under the directory is
                        //    a dependency. Multiple producers → all edges
                        //    (conservative correctness). Protected glob claims
                        //    match the directory/filter by pattern overlap.
                        for (output, producer_node) in &producer_outputs {
                            let protected_glob = is_protected_glob_claim(
                                &protected_output_claims,
                                *producer_node,
                                output,
                            );
                            if matcher.matches(output, protected_glob) {
                                add_edge_dedup(graph, *producer_node, consumer_node);
                                record_producer(
                                    &rule.name,
                                    &input,
                                    &graph[*producer_node].name,
                                    &mut input_producers,
                                );
                            }
                        }
                    } else if has_glob_chars(&input) && !input.ends_with('/') {
                        // 3. Glob input (`mapped/*.bam`): ordinary outputs are
                        //    literal target strings matched by the input glob;
                        //    protected glob claims match by pattern overlap.
                        //    Invalid input globs match nothing.
                        let glob_re = glob_pattern_to_regex(&input);
                        // Reuse the validated input pattern across protected
                        // outputs instead of recompiling it per output
                        // (issue #1670).
                        let input_shell_glob =
                            glob_re.as_ref().map(|_| normalize_glob_pattern(&input));
                        for (output, producer_node) in &producer_outputs {
                            let protected_glob = is_protected_glob_claim(
                                &protected_output_claims,
                                *producer_node,
                                output,
                            );
                            let matches = if protected_glob {
                                input_shell_glob.as_deref().is_some_and(|input_glob| {
                                    normalized_shell_glob(output).is_some_and(|output_glob| {
                                        shell_globs_overlap_normalized(&output_glob, input_glob)
                                    })
                                })
                            } else {
                                glob_re.as_ref().is_some_and(|re| re.is_match(output))
                            };
                            if matches {
                                add_edge_dedup(graph, *producer_node, consumer_node);
                                record_producer(
                                    &rule.name,
                                    &input,
                                    &graph[*producer_node].name,
                                    &mut input_producers,
                                );
                            }
                        }
                    } else if !input.contains('{') {
                        // 4. Concrete path (no engine wildcards): try
                        //    template-level producer outputs first
                        //    (`variants/{sample}.g.vcf.gz` covers
                        //    `variants/NA12878.g.vcf.gz`), then the directory
                        //    heuristic for extension-less inputs.
                        for (producer_node, matcher) in &template_matchers {
                            if let Some(re) = matcher
                                && re.is_match(&input)
                            {
                                add_edge_dedup(graph, *producer_node, consumer_node);
                                record_producer(
                                    &rule.name,
                                    &input,
                                    &graph[*producer_node].name,
                                    &mut input_producers,
                                );
                            }
                        }
                        if looks_like_directory(&input) {
                            let matcher = DirectoryInputMatcher::new(&input, None);
                            for (output, producer_node) in &producer_outputs {
                                let protected_glob = is_protected_glob_claim(
                                    &protected_output_claims,
                                    *producer_node,
                                    output,
                                );
                                if matcher.matches(output, protected_glob) {
                                    add_edge_dedup(graph, *producer_node, consumer_node);
                                    record_producer(
                                        &rule.name,
                                        &input,
                                        &graph[*producer_node].name,
                                        &mut input_producers,
                                    );
                                }
                            }
                        }
                    } else {
                        // 5. Wildcard-bearing input that missed the exact
                        //    match (issue #863): the consumer may name its
                        //    wildcards differently from the producer at the
                        //    same positions. Compare canonical forms (every
                        //    `{...}` → `{}`) so positional templates still
                        //    unify — the same semantics lint W031/W033 use.
                        let canonical_input = crate::wildcard::canonical_template(&input);
                        for (canonical_output, producer_node) in &canonical_producers {
                            if *canonical_output == canonical_input {
                                add_edge_dedup(graph, *producer_node, consumer_node);
                                record_producer(
                                    &rule.name,
                                    &input,
                                    &graph[*producer_node].name,
                                    &mut input_producers,
                                );
                            }
                        }
                    }
                    // If no producer found, the input is assumed to be a source file
                };

            for input in rule.input.iter() {
                infer(input, &mut graph, declared_dir.as_ref());
                // Record the HARD requirement in the config-expanded form
                // `input_producers` keys use. Baked `expand_inputs` literals
                // injected at plan time are gathers, not hard inputs: their
                // producer may be a when-skipped variant whose twin keeps the
                // path "live" in another instance, and the consumer is still
                // expected to run with an empty channel (issue #1378).
                let expanded = expand(input);
                if expanded.is_empty() {
                    continue;
                }
                if !rule
                    .expand_inputs_baked
                    .iter()
                    .any(|baked| baked == &expanded)
                {
                    hard_inputs
                        .entry(rule.name.clone())
                        .or_default()
                        .insert(expanded);
                }
            }

            // expand_inputs patterns declare dataflow that only materializes
            // after wildcard expansion — the runtime path injects the
            // resolved paths into rule.input and the edges above catch them,
            // but the TEMPLATE-level graph (`graph -f dot`, the catalog's
            // source) never runs expansion. Without this pass every
            // expand_inputs dependency is invisible and multiqc-style
            // aggregators look disconnected from their contributors.
            // Patterns are matched RAW (wildcards preserved), which lines up
            // exactly with producer template outputs; patterns that only
            // match after variable substitution fall through to the
            // template-matcher in step 4 (best-effort).
            for exp_input in &rule.expand_inputs {
                infer(&exp_input.pattern, &mut graph, None);
            }

            // Step 2b: Add edges for explicit depends_on (deduplicated
            // against edges already inferred from input/output matching).
            for dep_name in &rule.depends_on {
                if let Some(&dep_node) = name_to_node.get(dep_name) {
                    add_edge_dedup(&mut graph, dep_node, consumer_node);
                }
                // Unknown depends_on targets are validated separately
            }
        }

        let dag = Self {
            graph,
            name_to_node,
            output_to_node,
            exact_output_to_node,
            protected_output_claims,
            input_producers,
            hard_inputs,
        };

        // Step 3: Verify it's actually a DAG (no cycles)
        dag.validate()?;

        Ok(dag)
    }

    /// Validate that the graph is a valid DAG (no cycles).
    #[must_use = "validation returns a Result that must be checked"]
    pub fn validate(&self) -> Result<()> {
        match toposort(&self.graph, None) {
            Ok(_) => Ok(()),
            Err(cycle) => {
                let cycle_path = self.find_cycle_path(cycle.node_id());
                let path_str = cycle_path.join(" → ");
                Err(OxoFlowError::CycleDetected { details: path_str })
            }
        }
    }

    /// Find the actual cycle path starting from a node known to be in a cycle.
    fn find_cycle_path(&self, start: NodeIndex) -> Vec<String> {
        let mut visited = HashSet::new();
        let mut stack = Vec::new();
        let mut on_stack = HashSet::new();

        if let Some(cycle) = self.dfs_find_cycle(start, &mut visited, &mut stack, &mut on_stack) {
            cycle
        } else {
            // Fallback: just return the start node
            vec![self.graph[start].name.clone()]
        }
    }

    fn dfs_find_cycle(
        &self,
        node: NodeIndex,
        visited: &mut HashSet<NodeIndex>,
        stack: &mut Vec<NodeIndex>,
        on_stack: &mut HashSet<NodeIndex>,
    ) -> Option<Vec<String>> {
        // Iterative DFS (M-4): the recursion depth grew with the longest
        // chain, so a deep generated workflow overflowed the stack — a
        // crash where the contract is a cycle diagnostic. The explicit
        // worklist visits in the same order (neighbors are pushed
        // reversed so `pop` yields the first edge first).
        visited.insert(node);
        stack.push(node);
        on_stack.insert(node);
        let mut frames: Vec<(NodeIndex, Vec<NodeIndex>)> = vec![(
            node,
            self.graph
                .neighbors_directed(node, petgraph::Direction::Outgoing)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect(),
        )];
        while let Some(&(current, _)) = frames.last() {
            let neighbors = &mut frames.last_mut().expect("frame just peeked").1;
            match neighbors.pop() {
                Some(neighbor) => {
                    if !visited.contains(&neighbor) {
                        visited.insert(neighbor);
                        stack.push(neighbor);
                        on_stack.insert(neighbor);
                        frames.push((
                            neighbor,
                            self.graph
                                .neighbors_directed(neighbor, petgraph::Direction::Outgoing)
                                .collect::<Vec<_>>()
                                .into_iter()
                                .rev()
                                .collect(),
                        ));
                    } else if on_stack.contains(&neighbor) {
                        // Found a cycle - extract it
                        let cycle_start = stack.iter().position(|&n| n == neighbor).unwrap_or(0);
                        let mut cycle: Vec<String> = stack[cycle_start..]
                            .iter()
                            .map(|&n| self.graph[n].name.clone())
                            .collect();
                        cycle.push(self.graph[neighbor].name.clone()); // Close the cycle
                        return Some(cycle);
                    }
                }
                None => {
                    frames.pop();
                    stack.pop();
                    on_stack.remove(&current);
                }
            }
        }
        None
    }

    /// Returns the rules in topological order (respecting dependencies).
    #[must_use = "topological ordering returns a Result that must be used"]
    pub fn topological_order(&self) -> Result<Vec<&DagNode>> {
        match toposort(&self.graph, None) {
            Ok(indices) => Ok(indices.iter().map(|&idx| &self.graph[idx]).collect()),
            Err(cycle) => {
                let cycle_path = self.find_cycle_path(cycle.node_id());
                let path_str = cycle_path.join(" → ");
                Err(OxoFlowError::CycleDetected { details: path_str })
            }
        }
    }

    /// Returns rule names in topological order.
    /// Validate target names with exact match first, then prefix matching for
    /// convenience. Shared by every target-filtered ordering method so the
    /// resolution semantics (and the `RuleNotFound` diagnostics listing the
    /// available base names) cannot drift between them.
    fn resolve_targets(&self, targets: &[&str]) -> Result<Vec<String>> {
        let mut resolved_targets: Vec<String> = Vec::new();
        for &target in targets {
            if self.name_to_node.contains_key(target) {
                resolved_targets.push(target.to_string());
                continue;
            }
            let producers = self.producers_of(target);
            // Reverse (output -> input) resolution (issue #1562): a
            // target may name a declared output artifact instead of a
            // rule. Resolving it to the producing rule lets
            // `--target results/x.txt` run that rule and its upstream
            // closure, matching design principle 4. Exact declared
            // outputs only; wildcard templates are not reverse-matched.
            // A shared output with several producers is ambiguous: picking
            // one silently runs the wrong subset, so fail closed.
            match producers.as_slice() {
                [producer] => {
                    resolved_targets.push((*producer).to_string());
                    continue;
                }
                [] => {}
                _ => {
                    return Err(OxoFlowError::AmbiguousTarget {
                        target: target.to_string(),
                        producers: producers.iter().map(|p| (*p).to_string()).collect(),
                    });
                }
            }
            // Try prefix matching: find all rules whose names start with the target
            let matches: Vec<&String> = self
                .name_to_node
                .keys()
                .filter(|name| name.starts_with(target))
                .collect();
            if matches.is_empty() {
                // Collect available rule base names (before _expansion suffix)
                let base_names: Vec<&str> = self.name_to_node.keys().map(|s| s.as_str()).collect();
                return Err(OxoFlowError::RuleNotFound {
                    name: target.to_string(),
                    available_rules: base_names.into_iter().map(String::from).collect(),
                });
            }
            for m in matches {
                resolved_targets.push(m.clone());
            }
        }
        Ok(resolved_targets)
    }

    #[must_use = "execution ordering returns a Result that must be used"]
    pub fn execution_order(&self) -> Result<Vec<String>> {
        Ok(self
            .topological_order()?
            .into_iter()
            .map(|n| n.name.clone())
            .collect())
    }

    /// Returns rule names in topological order for a subset of target rules and
    /// all of their transitive dependencies.
    ///
    /// This enables running only part of a workflow — similar to `make <target>`
    /// or `just <recipe>`. The returned list always includes the specified
    /// targets **and every upstream rule they transitively depend on**, in a
    /// valid execution order.
    ///
    /// If `targets` is empty the full execution order is returned (same as
    /// [`Self::execution_order`]).
    ///
    /// # Errors
    ///
    /// Returns [`OxoFlowError::RuleNotFound`] if any target name does not exist
    /// in the DAG.
    #[must_use = "execution ordering returns a Result that must be used"]
    /// Returns the topological execution order for a subset of target rules.
    ///
    /// This includes the targets themselves and all their transitive upstream
    /// dependencies.
    pub fn execution_order_for_targets(&self, targets: &[&str]) -> Result<Vec<String>> {
        if targets.is_empty() {
            return self.execution_order();
        }

        let resolved_targets = self.resolve_targets(targets)?;

        // Transitive dependency collection using BFS/DFS
        let mut included: HashSet<NodeIndex> = HashSet::new();
        let mut stack: Vec<NodeIndex> = resolved_targets
            .iter()
            .map(|t| {
                self.name_to_node
                    .get(t.as_str())
                    .copied()
                    .expect("resolve_targets only returns names present in name_to_node")
            })
            .collect();

        while let Some(node) = stack.pop() {
            if included.insert(node) {
                for dep in self
                    .graph
                    .neighbors_directed(node, petgraph::Direction::Incoming)
                {
                    if !included.contains(&dep) {
                        stack.push(dep);
                    }
                }
            }
        }

        // Optimization: Use a cached or pre-calculated topological order if possible.
        // For now, we still calculate it, but we filter it efficiently.
        let full_order = self.topological_order()?;

        Ok(full_order
            .into_iter()
            .filter(|n| {
                self.name_to_node
                    .get(&n.name)
                    .map(|&idx| included.contains(&idx))
                    .unwrap_or(false)
            })
            .map(|n| n.name.clone())
            .collect())
    }

    /// [`Self::execution_order_for_targets`] with a `skip` set: the
    /// closure traverses the INSTANTIATED DAG (issue #247) — nodes whose
    /// `when` evaluated false never enter the execution set, and the
    /// closure does not expand through them (their upstream exists only
    /// to feed them).
    ///
    /// Dead-node propagation (issue #340): a node is pruned only when one of
    /// its recorded input groups has **no surviving producer** — the
    /// executor would fail it on the missing file. Producers are recorded
    /// per input path, so several rules declaring the same output are
    /// alternatives (any survivor keeps the consumer alive), while
    /// `depends_on` edges record nothing and therefore never gate a
    /// consumer's dataflow. Propagation runs to a fixpoint.
    ///
    /// Pre-built inputs (existence-aware propagation): an input group whose
    /// concrete path already exists on disk at plan time is satisfiable
    /// without any surviving producer — the executor would find the file.
    /// Without this, a when-false reference-build variant that happens to
    /// declare the same output paths as the pre-built files consumes
    /// (exact-template match makes it the sole recorded producer) killed
    /// every downstream rule under `-t`, even though the run itself would
    /// succeed reading the pre-built files (live evidence: atacseq's
    /// `ref::bwa_index` vs `bwa_mem`). `source_exists` receives the
    /// config-expanded input path; the DAG is deliberately workdir-free, so
    /// callers anchor the check in their own run workdir.
    ///
    /// - A when-false node that is also an explicit target is REPORTED via
    ///   the returned `Vec` of skipped target names (the caller warns) and
    ///   excluded from the order: `-t <name>` on a never-executing variant
    ///   must say so, not silently plan a run that cannot produce output.
    /// - A when-false non-target producer is silently pruned together with
    ///   its upstream — the mutual-exclusion variant that did not match
    ///   contributes nothing.
    ///
    /// Prefix matching resolves entries exactly like the unfiltered method;
    /// the filter applies AFTER resolution, so an entry that matches only
    /// pruned variants reports every pruned match by instance name.
    pub fn execution_order_for_targets_skipping(
        &self,
        targets: &[&str],
        skip: &HashSet<String>,
    ) -> Result<(Vec<String>, Vec<String>)> {
        // The plain constructor and most tests have no workdir to anchor an
        // existence check in; keep the historic semantics (pure producer
        // propagation) and only the workdir-anchored callers pass a real
        // predicate.
        self.execution_order_for_targets_skipping_with_source_check(targets, skip, &|_| false)
    }

    /// [`Self::execution_order_for_targets_skipping`] with an
    /// existence predicate: an input group whose concrete path satisfies
    /// `source_exists` (already on disk at plan time) is considered
    /// satisfiable regardless of producer survival — see the base method's
    /// "Pre-built inputs" note.
    pub fn execution_order_for_targets_skipping_with_source_check(
        &self,
        targets: &[&str],
        skip: &HashSet<String>,
        source_exists: &dyn Fn(&str) -> bool,
    ) -> Result<(Vec<String>, Vec<String>)> {
        if targets.is_empty() {
            // Full run (#882/#883): no target closure to intersect with, so
            // the when-gated `skip` seeds must still propagate death to
            // their consumers — otherwise a consumer with baked
            // `expand_inputs` literals of pruned producers runs and fails
            // on the absent file. Same fixpoint, but the surviving plan is
            // every node minus the NEWLY-pruned consumers (not just target
            // ancestors). The seeds themselves stay in the order — the
            // executor evaluates their `when` and counts the skip exactly
            // once.
            let mut pruned: HashSet<String> = skip.clone();
            loop {
                let mut grew = false;
                for idx in self.graph.node_indices() {
                    let name = &self.graph[idx].name;
                    if pruned.contains(name) {
                        continue;
                    }
                    if let Some(groups) = self.input_producers.get(name) {
                        // `optional = "any"` stays executor-owned — see the
                        // base method's note before touching this gate.
                        let optional_any = self.graph[idx].optional.is_any();
                        // Only HARD `input` groups gate: `expand_inputs`
                        // patterns are gathers whose empty expansion is
                        // legitimate (issue #1378 — an unselected
                        // aligner's log channel killed multiqc).
                        let hard = self.hard_inputs.get(name);
                        let is_unrunnable = groups.iter().any(|(input_path, producers)| {
                            if !hard.is_some_and(|h| h.contains(input_path)) {
                                return false;
                            }
                            if source_exists(input_path) {
                                return false;
                            }
                            !producers.is_empty() && producers.iter().all(|p| pruned.contains(p))
                        });
                        if is_unrunnable && !optional_any && pruned.insert(name.clone()) {
                            grew = true;
                        }
                    }
                }
                if !grew {
                    break;
                }
            }
            let full_order = self.topological_order()?;
            // Seeds (`skip`) STAY in the order: the executor evaluates their
            // `when` and counts the skip exactly once (the historic
            // "count skips once" contract). Only newly-propagated dead
            // consumers — unrunnable because every producer of some input
            // group died — leave the plan; pruning the seeds themselves
            // would zero the executor's skipped count. The second element
            // carries the newly-pruned names so callers can narrate the
            // plan change ("unreachable" note); skipped TARGETS are
            // meaningless here — the user selected nothing.
            let newly_pruned: HashSet<String> = pruned.difference(skip).cloned().collect();
            let (order, pruned_names): (Vec<String>, Vec<String>) = full_order
                .into_iter()
                .map(|n| n.name.clone())
                .partition(|name| !newly_pruned.contains(name.as_str()));
            return Ok((order, pruned_names));
        }

        let resolved_targets = self.resolve_targets(targets)?;

        // Dead-node propagation to a fixpoint under OR-per-output
        // semantics (issue #340): a node is un-runnable only when one of
        // its recorded input groups has NO surviving producer — the
        // executor would fail it on the missing file. Nodes without
        // recorded groups (source-file inputs) never propagate death,
        // and `depends_on` records nothing: a pruned depends_on parent
        // does not gate the consumer's dataflow.
        let mut pruned: HashSet<String> = skip.clone();
        loop {
            let mut grew = false;
            for idx in self.graph.node_indices() {
                let name = &self.graph[idx].name;
                if pruned.contains(name) {
                    continue;
                }
                if let Some(groups) = self.input_producers.get(name) {
                    // `optional = "any"` rules must NOT be plan-pruned here.
                    // The executor — not the planner — decides their fate at
                    // runtime: it runs the rule when at least one declared
                    // input exists and skips it otherwise ("optional inputs
                    // missing", process.rs). Pruning them at plan time turns
                    // every downstream consumer into a dead node and silently
                    // removes entire workflow arms (live evidence: the
                    // varlociraptor port's calling arm vanished because
                    // filter_group_regions_expanded, an optional="any" rule,
                    // sat behind a when-false sole producer of
                    // target_regions.bed).
                    let optional_any = self.graph[idx].optional.is_any();
                    let hard = self.hard_inputs.get(name);
                    let is_unrunnable = groups.iter().any(|(input_path, producers)| {
                        // Gather (expand_inputs) groups never gate (issue #1378).
                        if !hard.is_some_and(|h| h.contains(input_path)) {
                            return false;
                        }
                        // Pre-built input: the file is already on disk — the
                        // group is satisfiable even with every producer
                        // pruned (existence-aware propagation).
                        if source_exists(input_path) {
                            return false;
                        }
                        !producers.is_empty() && producers.iter().all(|p| pruned.contains(p))
                    });
                    if is_unrunnable && !optional_any && pruned.insert(name.clone()) {
                        grew = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }

        let skipped_targets: Vec<String> = resolved_targets
            .iter()
            .filter(|t| pruned.contains(*t))
            .cloned()
            .collect();

        // Closure over SURVIVING nodes only: start from the non-pruned
        // targets, expand incoming edges but do not include or traverse
        // through pruned nodes.
        let mut included: HashSet<NodeIndex> = HashSet::new();
        let mut stack: Vec<NodeIndex> = resolved_targets
            .iter()
            .filter(|t| !pruned.contains(*t))
            .map(|t| {
                self.name_to_node
                    .get(t.as_str())
                    .copied()
                    .expect("resolve_targets only returns names present in name_to_node")
            })
            .collect();

        while let Some(node) = stack.pop() {
            let name = self.graph[node].name.clone();
            if pruned.contains(&name) {
                continue;
            }
            if included.insert(node) {
                for dep in self
                    .graph
                    .neighbors_directed(node, petgraph::Direction::Incoming)
                {
                    if !included.contains(&dep) {
                        stack.push(dep);
                    }
                }
            }
        }

        let full_order = self.topological_order()?;
        let order = full_order
            .into_iter()
            .filter(|n| {
                self.name_to_node
                    .get(&n.name)
                    .map(|&idx| included.contains(&idx))
                    .unwrap_or(false)
            })
            .map(|n| n.name.clone())
            .collect();
        Ok((order, skipped_targets))
    }

    /// Returns the direct dependencies (upstream rules) for a given rule.
    #[must_use = "querying dependencies returns a Result that must be used"]
    pub fn dependencies(&self, rule_name: &str) -> Result<Vec<String>> {
        let node = self.name_to_node.get(rule_name).ok_or_else(|| {
            // `ok_or_else`, NOT `ok_or`: the error variant clones every rule
            // name, and this function sits on the scheduler's per-round hot
            // path (`ready_rules` calls it once per pending rule). Eager
            // construction made every SUCCESSFUL query pay an O(rules)
            // allocation — the measured quadratic engine cost on large
            // workflows (issue #1520 OPT-03 step 0: ~30 ms/round at N=1000,
            // decaying with the pending count, dominated by malloc churn).
            OxoFlowError::RuleNotFound {
                name: rule_name.to_string(),
                available_rules: self.name_to_node.keys().cloned().collect(),
            }
        })?;

        Ok(self
            .graph
            .neighbors_directed(*node, petgraph::Direction::Incoming)
            .map(|n| self.graph[n].name.clone())
            .collect())
    }

    /// Returns the direct dependents (downstream rules) for a given rule.
    #[must_use = "querying dependents returns a Result that must be used"]
    pub fn dependents(&self, rule_name: &str) -> Result<Vec<String>> {
        let node = self
            .name_to_node
            .get(rule_name)
            .ok_or_else(|| OxoFlowError::RuleNotFound {
                name: rule_name.to_string(),
                available_rules: self.name_to_node.keys().cloned().collect(),
            })?;

        Ok(self
            .graph
            .neighbors_directed(*node, petgraph::Direction::Outgoing)
            .map(|n| self.graph[n].name.clone())
            .collect())
    }

    /// Returns the names of all rules that transitively depend on `rule_name`
    /// (i.e. the full downstream closure, not just direct dependents).
    ///
    /// The returned list excludes `rule_name` itself and is in topological
    /// order (a rule always appears after its dependencies).
    ///
    /// # Errors
    ///
    /// Returns [`OxoFlowError::RuleNotFound`] if `rule_name` does not exist
    /// in the DAG.
    pub fn transitive_dependents(&self, rule_name: &str) -> Result<Vec<String>> {
        let node = self
            .name_to_node
            .get(rule_name)
            .ok_or_else(|| OxoFlowError::RuleNotFound {
                name: rule_name.to_string(),
                available_rules: self.name_to_node.keys().cloned().collect(),
            })?;

        let mut included: HashSet<NodeIndex> = HashSet::new();
        let mut stack: Vec<NodeIndex> = vec![*node];

        while let Some(n) = stack.pop() {
            for dep in self
                .graph
                .neighbors_directed(n, petgraph::Direction::Outgoing)
            {
                if included.insert(dep) {
                    stack.push(dep);
                }
            }
        }

        let full_order = self.topological_order()?;
        Ok(full_order
            .into_iter()
            .filter(|n| included.contains(&self.name_to_node[&n.name]))
            .map(|n| n.name.clone())
            .collect())
    }

    /// Exact membership test for a rule name.
    ///
    /// Deliberately exact, unlike [`Self::execution_order_for_targets`]'s
    /// prefix resolution: a surface forwarding a user-supplied rule name
    /// (web retry `from_rule`) must reject a typo instead of silently
    /// expanding a prefix into an unintended rule set.
    #[must_use]
    pub fn contains_rule(&self, rule_name: &str) -> bool {
        self.name_to_node.contains_key(rule_name)
    }

    /// Returns the number of rules in the DAG.
    pub fn node_count(&self) -> usize {
        self.graph.node_count()
    }

    /// Returns the number of dependency edges in the DAG.
    pub fn edge_count(&self) -> usize {
        self.graph.edge_count()
    }

    /// Returns rules that have no dependencies (entry points).
    #[must_use]
    pub fn root_rules(&self) -> Vec<String> {
        self.graph
            .node_indices()
            .filter(|&n| {
                self.graph
                    .neighbors_directed(n, petgraph::Direction::Incoming)
                    .next()
                    .is_none()
            })
            .map(|n| self.graph[n].name.clone())
            .collect()
    }

    /// Returns rules that have no dependents (leaf/target rules).
    #[must_use]
    pub fn leaf_rules(&self) -> Vec<String> {
        self.graph
            .node_indices()
            .filter(|&n| {
                self.graph
                    .neighbors_directed(n, petgraph::Direction::Outgoing)
                    .next()
                    .is_none()
            })
            .map(|n| self.graph[n].name.clone())
            .collect()
    }

    /// Export the DAG in DOT format for visualization with Graphviz.
    ///
    /// Nodes are labelled with the rule name only (not the internal Rust
    /// `DagNode` struct representation), making the output suitable for direct
    /// use with `dot`, `neato`, etc.
    pub fn to_dot(&self) -> String {
        format!(
            "{:?}",
            Dot::with_attr_getters(
                &self.graph,
                &[Config::EdgeNoLabel, Config::NodeNoLabel],
                &|_, _| String::new(),
                &|_, nr| format!("label = {:?}", nr.weight().name),
            )
        )
    }

    /// Export the DAG as a plain Mermaid `graph LR` definition.
    ///
    /// Unlike [`Self::to_metro`], this emits standard Mermaid only (no
    /// `%%metro` directives), so it renders directly on GitHub, in VS Code,
    /// and in any Mermaid-compatible renderer without nf-metro.
    pub fn to_mermaid(&self) -> String {
        let mut out = String::from("graph LR\n");
        for node in self.nodes_by_rule_index() {
            out.push_str(&format!(
                "    n{}[\"{}\"]\n",
                node.index(),
                sanitize_mermaid_label(&self.graph[node].name)
            ));
        }
        for (src, dst) in self.sorted_edges() {
            out.push_str(&format!("    n{} --> n{}\n", src.index(), dst.index()));
        }
        out
    }
}

/// Station granularity for [`WorkflowDag::to_metro`] metro-map exports.
///
/// `Rule` (the default) gives every rule its own station. `Process` collapses
/// chains of rules that share a section and are driven by the same known tool
/// (via the shell/script keyword table in [`crate::stage`]) into one station
/// named after the tool — the nf-core transit-map idiom where `samtools
/// sort`, `samtools index`, … are a single "SAMtools" stop. Only
/// chain-connected rules merge (union-find over intra-group edges):
/// independent uses of the same tool (raw- vs trimmed-read FastQC) keep
/// separate stops, numbered `FastQC (2)` onward when labels repeat within a
/// section. The coarser granularity keeps dense ported workflows (live:
/// community rnaseq, 135 rules) within the ~40-60-station scale of the
/// published nf-core maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MetroGranularity {
    #[default]
    Rule,
    Process,
    /// One station per section (the workflow's module namespaces, SCCs
    /// contracted): the publication/overview tier. A compact module-level
    /// transit map whose stations are the sections themselves, ordered by
    /// the section DAG and colored by each section's dominant stage line.
    /// Dense ported DAGs (live: community mag, 642 stations at rule
    /// granularity) land in the ~10-20-station scale of published nf-core
    /// maps without hand curation.
    Module,
}

/// Resolve which `[[include]]` module owns `name`, given a flattened
/// `(member, module)` list. Exact member match wins; otherwise the longest
/// member that prefixes the name at a `_` boundary claims it — a
/// wildcard-expanded instance `fastqc_S1` of member `fastqc` stays in its
/// module. Returns `None` for rules no member matches (host rules the
/// caller groups by its own fallback: metro uses the rule's stage, run
/// output a "Main workflow" bucket).
///
/// Known limitation (documented at the to_metro call site): a main-file
/// rule whose name extends a member (`fastp` member, `fastp_extra` host
/// rule) takes the prefix path and lands in that module. Exact member
/// matches always win, so the cost is a misattributed group label only —
/// no edges are lost.
pub fn owning_module<'a>(name: &str, module_members: &[(&'a str, &'a str)]) -> Option<&'a str> {
    let mut best: Option<(&str, &'a str)> = None;
    for &(member, module) in module_members {
        if name == member {
            return Some(module);
        }
        let is_instance_prefix = name
            .as_bytes()
            .get(member.len())
            .is_some_and(|b| *b == b'_')
            && name.starts_with(member);
        if is_instance_prefix && best.is_none_or(|(bm, _)| member.len() > bm.len()) {
            best = Some((member, module));
        }
    }
    best.map(|(_, module)| module)
}

impl WorkflowDag {
    /// Export the DAG as an nf-metro "metro map" definition.
    ///
    /// Output is a Mermaid `graph LR` subset extended with `%%metro`
    /// directives (colored lines and stage sections), renderable to a
    /// transit-map-style SVG by
    /// [`nf-metro`](https://github.com/seqeralabs/nf-metro):
    ///
    /// ```text
    /// oxo-flow graph workflow.oxoflow -f metro -o workflow.mmd
    /// nf-metro render workflow.mmd -o workflow.svg
    /// ```
    ///
    /// Each station's label is the rule name with its `module::` prefix
    /// stripped (the section already names the group); each dependency
    /// becomes an edge carrying the *source* station's stage line. Stages
    /// are inferred per rule (see [`crate::stage`]) and become colored
    /// lines that flow through multiple sections — the nf-core
    /// transit-map structure — while sections group the workflow's module
    /// namespaces, emitted in topological order with mutually-referencing
    /// modules contracted into one merged section.
    ///
    /// `granularity` controls station collapsing: see [`MetroGranularity`].
    /// Grouped rules keep the first member's stage for the line color and
    /// never cross sections, so section placement is identical for both
    /// granularities.
    ///
    /// `modules` maps a module name to its member rule names (the
    /// `[[include]]` file stem by default) and places prefixless rules
    /// into their workflow module. Without it, prefixless rules fall
    /// back to their stage, which can merge distinct modules into one
    /// section and make the section graph cyclic (live: community mag,
    /// stage fallback aligned↔analysis).
    pub fn to_metro(
        &self,
        rules: &[Rule],
        modules: Option<&HashMap<String, Vec<String>>>,
        granularity: MetroGranularity,
    ) -> Result<String> {
        let nodes = self.nodes_by_rule_index();
        let edges = self.sorted_edges();

        // Rule name → owning module, for includes without an explicit
        // `namespace = "..."` (their rules keep unprefixed names). The
        // module lists hold PARSE-TIME names; wildcard expansion does not
        // rewrite them, so an expanded instance `fastqc_S1` is resolved by
        // exact match first, then by the longest member prefix (`module_rules`
        // members are original names — see expand.rs instance naming).
        // Shared with the run output grouping — see [`owning_module`].
        let module_members: Vec<(&str, &str)> = modules
            .into_iter()
            .flat_map(|map| map.iter())
            .flat_map(|(module, members)| {
                members
                    .iter()
                    .map(move |member| (member.as_str(), module.as_str()))
            })
            .collect();
        let find_module = |name: &str| -> Option<&str> { owning_module(name, &module_members) };

        // Two orthogonal groupings, mirroring nf-core's transit maps:
        // - the LINE is the rule's stage (tags → module prefix → shell
        //   keywords → generic) — the colored track an edge flows along;
        // - the SECTION is the workflow's own module namespace
        //   (`module::rule`, or the owning `[[include]]` module for
        //   prefixless rules), falling back to the stage only for rules
        //   defined directly in the main file. Real workflows cycle
        //   between modules (live: community ampliseq — dada2 quality
        //   checks sit in the qc module while dada2 results feed qc
        //   plots), so the export contracts cyclic module groups into one
        //   merged section rather than assuming an acyclic section graph.
        let mut node_stage: HashMap<NodeIndex, String> = HashMap::new();
        let mut node_section: HashMap<NodeIndex, String> = HashMap::new();
        let mut node_section_is_module: HashMap<NodeIndex, bool> = HashMap::new();
        for node in &nodes {
            let stage = rules
                .get(self.graph[*node].rule_index)
                .map(crate::stage::detect_stage)
                .unwrap_or_else(|| "generic".to_string());
            let name = &self.graph[*node].name;
            let (section, is_module) = match name.split_once("::") {
                Some((prefix, _)) => (prefix.to_string(), true),
                None => match find_module(name.as_str()) {
                    Some(module) => (module.to_string(), true),
                    None => (stage.clone(), false),
                },
            };
            node_stage.insert(*node, stage);
            node_section.insert(*node, section);
            node_section_is_module.insert(*node, is_module);
        }

        // Station collapsing: `Rule` keeps every rule as its own station;
        // `Process` merges chains of same-section rules driven by the same
        // known tool (union-find over intra-section edges) into one station
        // named after the tool — see [`MetroGranularity`]. Merging never
        // crosses sections, so every group lives in one section and section
        // placement is identical for both granularities; a group's
        // representative is its earliest rule (file order), keeping the
        // output deterministic.
        let station_of: HashMap<NodeIndex, NodeIndex> = match granularity {
            // The module tier groups by section afterward, so no station
            // collapsing happens here.
            MetroGranularity::Rule | MetroGranularity::Module => {
                nodes.iter().map(|&node| (node, node)).collect()
            }
            MetroGranularity::Process => {
                let mut parent: HashMap<NodeIndex, NodeIndex> =
                    nodes.iter().map(|&node| (node, node)).collect();
                let tool_of = |node: NodeIndex| {
                    rules
                        .get(self.graph[node].rule_index)
                        .and_then(crate::stage::detect_tool)
                };
                let find = |mut node: NodeIndex, parent: &HashMap<NodeIndex, NodeIndex>| {
                    while parent[&node] != node {
                        node = parent[&node];
                    }
                    node
                };
                // Cycle-safe union: an acyclic rule DAG can still fold into
                // a cyclic station graph when cross-connected same-tool
                // pairs merge (live: clindet's `recal_link` symlink rule
                // carries data from a GATK rule into another GATK rule, so
                // the two GATK stations on either side would close a ring;
                // nf-metro hard-aborts on any cycle). A union is applied
                // only while the destination station stays unreachable from
                // the source station once the direct station edge is
                // removed — skipped unions keep both stations separate,
                // which the duplicate-label numbering below renders as
                // `GATK (2)` onward.
                for &(src, dst) in &edges {
                    if node_section[&src] != node_section[&dst] {
                        continue;
                    }
                    if let (Some(a), Some(b)) = (tool_of(src), tool_of(dst))
                        && a == b
                    {
                        let (root_src, root_dst) = (find(src, &parent), find(dst, &parent));
                        if root_src == root_dst {
                            continue;
                        }
                        // Station-level adjacency under the current
                        // partition, with the direct station edge removed.
                        let mut adjacent: HashMap<NodeIndex, Vec<NodeIndex>> = HashMap::new();
                        for &(u, v) in &edges {
                            let (ru, rv) = (find(u, &parent), find(v, &parent));
                            if ru != rv && !(ru == root_src && rv == root_dst) {
                                adjacent.entry(ru).or_default().push(rv);
                            }
                        }
                        let mut visited: HashSet<NodeIndex> = HashSet::from([root_src]);
                        let mut queue: VecDeque<NodeIndex> = VecDeque::from([root_src]);
                        let mut reaches = false;
                        while let Some(node) = queue.pop_front() {
                            for &next in adjacent.get(&node).into_iter().flatten() {
                                if next == root_dst {
                                    reaches = true;
                                    break;
                                }
                                if visited.insert(next) {
                                    queue.push_back(next);
                                }
                            }
                            if reaches {
                                break;
                            }
                        }
                        if !reaches {
                            parent.insert(root_src, root_dst);
                        }
                    }
                }
                // Each group's representative is its earliest rule in file
                // order (`nodes` is rule-index ordered).
                let mut rep_of_root: HashMap<NodeIndex, NodeIndex> = HashMap::new();
                for &node in &nodes {
                    let mut root = node;
                    while parent[&root] != root {
                        root = parent[&root];
                    }
                    rep_of_root.entry(root).or_insert(node);
                }
                nodes
                    .iter()
                    .map(|&node| {
                        let mut root = node;
                        while parent[&root] != root {
                            root = parent[&root];
                        }
                        (node, rep_of_root[&root])
                    })
                    .collect()
            }
        };
        // Stations in file order (a representative is its own station), and
        // station-level edges: remapped through the collapse, with chain
        // self-loops and parallel duplicates removed — nf-metro routes one
        // edge per station pair.
        let station_nodes: Vec<NodeIndex> = nodes
            .iter()
            .copied()
            .filter(|&node| station_of[&node] == node)
            .collect();
        let mut seen_edges: HashSet<(NodeIndex, NodeIndex)> = HashSet::new();
        let station_edges: Vec<(NodeIndex, NodeIndex)> = edges
            .iter()
            .filter_map(|&(src, dst)| {
                let (src, dst) = (station_of[&src], station_of[&dst]);
                (src != dst && seen_edges.insert((src, dst))).then_some((src, dst))
            })
            .collect();

        // Sections in first-appearance order with their display names —
        // module sections use the module's curated title, stage sections
        // the stage display.
        let mut section_order: Vec<String> = Vec::new();
        let mut section_display: Vec<String> = Vec::new();
        for node in &station_nodes {
            let section = &node_section[node];
            if section_order.iter().any(|s| s == section) {
                continue;
            }
            let display = if node_section_is_module[node] {
                crate::stage::module_display(section)
            } else {
                crate::stage::stage_display(&node_stage[node])
            };
            section_order.push(section.clone());
            section_display.push(display);
        }
        let section_rank: HashMap<&str, usize> = section_order
            .iter()
            .enumerate()
            .map(|(i, section)| (section.as_str(), i))
            .collect();
        let mut section_graph = DiGraph::new();
        let section_nodes: Vec<NodeIndex> = section_order
            .iter()
            .map(|_| section_graph.add_node(()))
            .collect();
        let mut seen_section_edges: HashSet<(usize, usize)> = HashSet::new();
        for &(src, dst) in &station_edges {
            let (a, b) = (
                section_rank[node_section[&src].as_str()],
                section_rank[node_section[&dst].as_str()],
            );
            if a != b && seen_section_edges.insert((a, b)) {
                section_graph.add_edge(section_nodes[a], section_nodes[b], ());
            }
        }

        // Cyclic section groups (live: community ampliseq — dada2 quality
        // checks sit in the qc module while dada2 results feed qc plots)
        // have no acyclic subgraph order for nf-metro to lay out. Contract
        // each strongly connected group into one merged section — the id
        // joins the member ids, the display joins their titles with " + " —
        // and remap its stations before labels and sections are built.
        let mut section_of_scc: HashMap<usize, usize> = HashMap::new();
        let mut merged_ids: Vec<String> = Vec::new();
        let mut merged_displays: Vec<String> = Vec::new();
        let mut taken_ids: HashSet<String> = section_order
            .iter()
            .map(|section| sanitize_metro_id(section))
            .collect();
        for scc in kosaraju_scc(&section_graph) {
            if scc.len() < 2 {
                continue;
            }
            // SCC members ascending = first-appearance order (section
            // graph nodes were added in that order).
            let mut members: Vec<usize> = scc.iter().map(|n| n.index()).collect();
            members.sort_unstable();
            let base_id = sanitize_metro_id(
                &members
                    .iter()
                    .map(|&i| section_order[i].as_str())
                    .collect::<Vec<_>>()
                    .join("_"),
            );
            let mut merged_id = base_id.clone();
            let mut suffix = 2;
            while taken_ids.contains(&merged_id) {
                merged_id = format!("{base_id}_{suffix}");
                suffix += 1;
            }
            taken_ids.insert(merged_id.clone());
            let slot = merged_ids.len();
            for &member in &members {
                section_of_scc.insert(member, slot);
            }
            merged_ids.push(merged_id);
            // Two-line merged display: the group's DOMINANT stage reads
            // first (what the section DOES — "Analysis") and the member
            // module short-names after ("Read · Dada2 · …"). A 34-char
            // one-liner ("Read QC + dada2 + Analysis + its", live:
            // ampliseq) obscured reading in every consumer; the literal
            // `\n` survives label sanitizing and wraps in nf-metro.
            let member_sections: Vec<&str> =
                members.iter().map(|&i| section_order[i].as_str()).collect();
            let mut stage_counts: HashMap<&str, usize> = HashMap::new();
            let mut best_stage: Option<(usize, &str)> = None;
            for node in station_nodes.iter() {
                let sec = node_section[node].as_str();
                if !member_sections.contains(&sec) {
                    continue;
                }
                let stage = node_stage[node].as_str();
                let count = stage_counts.entry(stage).or_insert(0);
                *count += 1;
                if best_stage.is_none_or(|(bc, _)| *count > bc) {
                    best_stage = Some((*count, stage));
                }
            }
            let dominant = best_stage.map(|(_, s)| s).unwrap_or("generic");
            let dominant_display = crate::stage::stage_display(dominant);
            // Second line lists the member modules by their FULL display
            // names (first words only read as cryptic fragments — live:
            // "Read · Branches" / "Pe · …" at atacseq/ampliseq). Kept
            // order-preserving-unique, and a member whose name equals the
            // dominant stage label is dropped so "Read QC\nRead QC · X"
            // never repeats itself (the stage line already names it).
            let mut short_names: Vec<String> = Vec::new();
            for i in &members {
                let raw = section_order[*i].as_str();
                // Stage-based sections fall back to the RAW stage tag
                // ("its", "rename") when the stage is not canonical — the
                // members line then reads "its" all-lowercase. Normalize
                // such raw values through the module title-case rules
                // (its → ITS, rename → Rename) when the section display
                // was the raw fallback itself.
                let display = if section_display[*i] == raw {
                    crate::stage::module_display(raw)
                } else {
                    section_display[*i].clone()
                };
                let display = display.trim();
                if display.is_empty() || display == dominant_display {
                    continue;
                }
                if !short_names.iter().any(|n| n == display) {
                    short_names.push(display.to_string());
                }
            }
            // A member that is a strict prefix of another (live:
            // varlociraptor's "Mapping" next to "Mapping Bwa") carries no
            // extra information — the longer name wins.
            let mut kept: Vec<String> = Vec::new();
            for name in &short_names {
                let is_prefix = short_names
                    .iter()
                    .any(|other| other.len() > name.len() && other.starts_with(name.as_str()));
                if !is_prefix {
                    kept.push(name.clone());
                }
            }
            short_names = kept;
            // The members line: up to 3 names + an explicit "+N" counter
            // when more (a "…" reads as elision; "+N" keeps the count —
            // the missing members are listed in the page/module layer).
            if short_names.len() > 3 {
                let extra = short_names.len() - 3;
                short_names.truncate(3);
                short_names.push(format!("+{extra}"));
            }
            if short_names.is_empty() {
                short_names.push(dominant_display.to_string());
            }
            // Single line — nf-metro 1.1.0 renders a literal `\n` inside
            // station labels inconsistently (glued or shown verbatim,
            // live: community ampliseq rules map showed "dada2\nRead QC…");
            // the stage/title pair is joined with " · " instead.
            merged_displays.push(format!(
                "{} · {}",
                dominant_display,
                short_names.join(" · ")
            ));
        }
        for node in &station_nodes {
            if let Some(&slot) = section_of_scc.get(&section_rank[node_section[node].as_str()]) {
                let merged = merged_ids[slot].clone();
                node_section.insert(*node, merged);
            }
        }
        let merged_display_by_id: HashMap<String, String> =
            merged_ids.into_iter().zip(merged_displays).collect();

        // Station labels: process-level stations carry the curated tool name
        // (nf-core idiom — `samtools index` renders as "SAMtools"); rule
        // names remain for tools outside the keyword table. Repeated labels
        // within a section are numbered ` (2)`, ` (3)`, … onward.
        let mut station_label: HashMap<NodeIndex, String> = HashMap::new();
        let mut label_counts: HashMap<(String, String), usize> = HashMap::new();
        for &rep in &station_nodes {
            let base = match granularity {
                // Unused at module granularity (the early-returned module
                // tier labels sections, not stations).
                MetroGranularity::Rule | MetroGranularity::Module => {
                    metro_station_label(&self.graph[rep].name).to_string()
                }
                MetroGranularity::Process => rules
                    .get(self.graph[rep].rule_index)
                    .and_then(crate::stage::detect_tool)
                    .map_or_else(
                        || metro_station_label(&self.graph[rep].name).to_string(),
                        str::to_string,
                    ),
            };
            let count = label_counts
                .entry((node_section[&rep].clone(), base.clone()))
                .or_insert(0);
            *count += 1;
            let label = if *count == 1 {
                base
            } else {
                format!("{base} ({count})")
            };
            station_label.insert(rep, label);
        }

        // Sections in dataflow order and stages in first-appearance order
        // (both deterministic). A section's display comes from the module
        // it groups, from its contracted SCC merge, or from the stage
        // itself for prefixless rules (custom stages keep their sanitized
        // raw name).
        let mut sections_first: Vec<(String, String)> = Vec::new();
        for node in &station_nodes {
            let section = &node_section[node];
            if sections_first.iter().any(|(s, _)| s == section) {
                continue;
            }
            let display = match merged_display_by_id.get(section) {
                Some(display) => display.clone(),
                None if node_section_is_module[node] => crate::stage::module_display(section),
                None => crate::stage::stage_display(&node_stage[node]),
            };
            sections_first.push((section.clone(), display));
        }
        let final_rank: HashMap<&str, usize> = sections_first
            .iter()
            .enumerate()
            .map(|(i, (section, _))| (section.as_str(), i))
            .collect();
        // Topological order over the contracted section graph (Kahn's,
        // ties by first appearance): upstream modules sit left of their
        // consumers regardless of rule file order (live: community
        // ampliseq's reporting section collects from every earlier module
        // yet first appears right after trim).
        let mut in_degree: HashMap<usize, usize> = HashMap::new();
        let mut successors: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut seen_final_edges: HashSet<(usize, usize)> = HashSet::new();
        for &(src, dst) in &station_edges {
            let (a, b) = (
                final_rank[node_section[&src].as_str()],
                final_rank[node_section[&dst].as_str()],
            );
            if a != b && seen_final_edges.insert((a, b)) {
                *in_degree.entry(b).or_insert(0) += 1;
                successors.entry(a).or_default().push(b);
            }
        }
        let mut ready: BTreeSet<usize> = (0..sections_first.len())
            .filter(|rank| !in_degree.contains_key(rank))
            .collect();
        let mut ordered: Vec<usize> = Vec::with_capacity(sections_first.len());
        while let Some(&rank) = ready.first() {
            ready.remove(&rank);
            ordered.push(rank);
            for &succ in successors.get(&rank).into_iter().flatten() {
                let count = in_degree
                    .get_mut(&succ)
                    .expect("every successor edge inserted an in_degree entry");
                *count -= 1;
                if *count == 0 {
                    ready.insert(succ);
                }
            }
        }
        debug_assert_eq!(ordered.len(), sections_first.len());
        let sections: Vec<(String, String)> = ordered
            .into_iter()
            .map(|rank| sections_first[rank].clone())
            .collect();
        // Topological station order within each section (Kahn over
        // intra-section station edges, ties by file order): a left-to-right
        // transit map needs producers left of consumers INSIDE a section —
        // file order can violate dataflow (ported workflows group rules by
        // module, live: community eager's kraken_merge precedes
        // kraken_parse), and nf-metro rejects backward intra-section edges
        // as collinear/bundle-order routing defects. Stations are acyclic
        // (the collapse above is cycle-safe), but a residual cycle appends
        // its members in file order rather than dropping any.
        let mut intra_succ: HashMap<NodeIndex, Vec<NodeIndex>> = HashMap::new();
        let mut intra_in_degree: HashMap<NodeIndex, usize> = HashMap::new();
        for &(src, dst) in &station_edges {
            if node_section[&src] == node_section[&dst] {
                *intra_in_degree.entry(dst).or_insert(0) += 1;
                intra_succ.entry(src).or_default().push(dst);
            }
        }
        let section_station_order: HashMap<String, Vec<NodeIndex>> = sections
            .iter()
            .map(|(section, _)| {
                let members: Vec<NodeIndex> = station_nodes
                    .iter()
                    .copied()
                    .filter(|n| &node_section[n] == section)
                    .collect();
                let rank: HashMap<NodeIndex, usize> =
                    members.iter().enumerate().map(|(i, &n)| (n, i)).collect();
                let mut ready: BTreeSet<(usize, NodeIndex)> = members
                    .iter()
                    .filter(|n| !intra_in_degree.contains_key(n))
                    .map(|&n| (rank[&n], n))
                    .collect();
                let mut ordered: Vec<NodeIndex> = Vec::with_capacity(members.len());
                while let Some(&(_, node)) = ready.first() {
                    ready.remove(&(rank[&node], node));
                    ordered.push(node);
                    for &succ in intra_succ.get(&node).into_iter().flatten() {
                        let count = intra_in_degree.get_mut(&succ).expect(
                            "every intra-section successor edge inserted an intra_in_degree entry",
                        );
                        *count -= 1;
                        if *count == 0 {
                            ready.insert((rank[&succ], succ));
                        }
                    }
                }
                if ordered.len() < members.len() {
                    let leftover: Vec<NodeIndex> = members
                        .into_iter()
                        .filter(|n| !ordered.contains(n))
                        .collect();
                    ordered.extend(leftover);
                }
                (section.clone(), ordered)
            })
            .collect();

        if granularity == MetroGranularity::Module {
            // Publication/overview tier: one station per contracted section,
            // flat graph (the section IS the station — no nesting), edges
            // are the deduplicated inter-section dataflow edges, and each
            // station rides its section's dominant stage line (most member
            // stations, ties by file order). Dense ported DAGs land in the
            // ~10-20-station scale of published nf-core maps without any
            // hand curation.
            let rank: HashMap<&str, usize> = sections
                .iter()
                .enumerate()
                .map(|(i, (section, _))| (section.as_str(), i))
                .collect();
            let mut dominant: HashMap<String, String> = HashMap::new();
            for (section, _) in &sections {
                let mut counts: HashMap<&str, usize> = HashMap::new();
                // File order — station_nodes is rule-index ordered — so a
                // count tie picks the FIRST stage (matching the tie
                // convention elsewhere in the exporter; std's max_by_key
                // would pick the last).
                let mut best: Option<(usize, &str)> = None;
                for node in station_nodes.iter().filter(|n| &node_section[n] == section) {
                    let stage = node_stage[node].as_str();
                    let count = counts.entry(stage).or_insert(0);
                    *count += 1;
                    let count = *count;
                    if best.is_none_or(|(bc, _)| count > bc) {
                        best = Some((count, stage));
                    }
                }
                let best_stage = best.map(|(_, stage)| stage).unwrap_or("generic");
                dominant.insert(section.clone(), best_stage.to_string());
            }
            let mut seen: HashSet<(usize, usize)> = HashSet::new();
            let mut module_edges: Vec<(usize, usize)> = Vec::new();
            for &(src, dst) in &station_edges {
                let (a, b) = (
                    rank[node_section[&src].as_str()],
                    rank[node_section[&dst].as_str()],
                );
                if a != b && seen.insert((a, b)) {
                    module_edges.push((a, b));
                }
            }
            let mut degree: HashMap<usize, usize> = HashMap::new();
            for &(a, b) in &module_edges {
                *degree.entry(a).or_default() += 1;
                *degree.entry(b).or_default() += 1;
            }
            let isolated: Vec<String> = (0..sections.len())
                .filter(|i| !degree.contains_key(i))
                .map(|i| format!("n{i}"))
                .collect();
            let mut lines: Vec<String> = Vec::new();
            for (section, _) in &sections {
                let stage = &dominant[section];
                if !lines.iter().any(|s| s == stage) {
                    lines.push(stage.clone());
                }
            }
            let mut used_colors: HashSet<&'static str> = HashSet::new();
            let mut taken_line_ids: HashSet<String> = HashSet::new();
            let mut out = String::new();
            let line_ids =
                emit_metro_line_defs(&mut out, &lines, &mut used_colors, &mut taken_line_ids);
            if !isolated.is_empty() && isolated.len() < sections.len() {
                out.push_str(&format!("%%metro off_track: {}\n", isolated.join(", ")));
            }
            out.push('\n');
            out.push_str("graph LR\n");
            for (i, (_, display)) in sections.iter().enumerate() {
                out.push_str(&format!(
                    "    n{i}[\"{}\"]\n",
                    sanitize_mermaid_label(display)
                ));
            }
            for &(a, b) in &module_edges {
                let stage = &dominant[&sections[a].0];
                out.push_str(&format!(
                    "    n{a} -->|{}| n{b}\n",
                    line_ids[stage.as_str()]
                ));
            }
            return Ok(out);
        }

        let mut stages: Vec<String> = Vec::new();
        for node in &station_nodes {
            let stage = &node_stage[node];
            if !stages.iter().any(|s| s == stage) {
                stages.push(stage.clone());
            }
        }

        // Line definitions (colors + ids shared with the module tier via
        // emit_metro_line_defs).
        let mut used_colors: HashSet<&'static str> = HashSet::new();
        let mut taken_line_ids: HashSet<String> = HashSet::new();
        let mut out = String::new();
        let line_ids =
            emit_metro_line_defs(&mut out, &stages, &mut used_colors, &mut taken_line_ids);
        // Stations with no dataflow edges (terminal exports, side outputs)
        // are auxiliary to the main flow — nf-metro's off-track stops
        // render them without routing pressure, keeping the trunk wide
        // instead of stacking tall (live: 7-station community mixscape
        // went from portrait 0.62 to landscape 4.2 with 4 off-track).
        let mut degree: HashMap<NodeIndex, usize> = HashMap::new();
        for &(src, dst) in &station_edges {
            *degree.entry(src).or_default() += 1;
            *degree.entry(dst).or_default() += 1;
        }
        let isolated: Vec<String> = station_nodes
            .iter()
            .filter(|node| !degree.contains_key(node))
            .map(|node| format!("n{}", node.index()))
            .collect();
        if !isolated.is_empty() && isolated.len() < station_nodes.len() {
            out.push_str(&format!("%%metro off_track: {}\n", isolated.join(", ")));
        }
        out.push('\n');
        out.push_str("graph LR\n");

        let multi_section = sections.len() > 1;
        let inner_indent = if multi_section { "        " } else { "    " };

        // Stations grouped into flow-ordered sections; intra-section edges
        // inside their section, inter-section edges after every `end`
        // (nf-metro rule).
        let mut inter_section_edges: Vec<(NodeIndex, NodeIndex)> = Vec::new();
        let mut taken_section_ids: HashSet<String> = HashSet::new();

        for (section, display) in &sections {
            if multi_section {
                let section_id =
                    unique_metro_id(&sanitize_metro_id(section), &mut taken_section_ids);
                out.push_str(&format!(
                    "    subgraph {} [{}]\n",
                    section_id,
                    metro_section_title(display, &section_id)
                ));
            }

            for node in &section_station_order[section] {
                out.push_str(&format!(
                    "{inner_indent}n{}[\"{}\"]\n",
                    node.index(),
                    sanitize_mermaid_label(&station_label[node])
                ));
            }

            for &(src, dst) in &station_edges {
                if node_section[&src] != *section {
                    continue;
                }
                if node_section[&dst] == *section {
                    // Intra-section edge — inside this section.
                    out.push_str(&format!(
                        "{inner_indent}n{} -->|{}| n{}\n",
                        src.index(),
                        line_ids[node_stage[&src].as_str()],
                        dst.index()
                    ));
                } else {
                    // Edge leaving this section — emit after all sections.
                    inter_section_edges.push((src, dst));
                }
            }

            if multi_section {
                out.push_str("    end\n");
            }
        }

        // Inter-section edges. nf-metro paints a station with the line of
        // its incident edges: a TERMINAL station (no outgoing edge) whose
        // own section line differs from the source's would be painted on
        // the source line while its own line stays empty (live: fetchngs
        // reporting — legend promised a yellow Reporting line, the map
        // drew only gray and the Reporting station gray). An edge that
        // ends a line belongs to the DESTINATION station's line.
        let station_sources: HashSet<NodeIndex> =
            station_edges.iter().map(|&(src, _)| src).collect();
        for (src, dst) in inter_section_edges {
            let line = if station_sources.contains(&dst) {
                &line_ids[node_stage[&src].as_str()]
            } else {
                &line_ids[node_stage[&dst].as_str()]
            };
            out.push_str(&format!(
                "    n{} -->|{}| n{}\n",
                src.index(),
                line,
                dst.index()
            ));
        }

        Ok(out)
    }

    /// Node indices ordered by the rule's position in the workflow file —
    /// deterministic output for tests and diffs.
    fn nodes_by_rule_index(&self) -> Vec<NodeIndex> {
        let mut nodes: Vec<NodeIndex> = self.graph.node_indices().collect();
        nodes.sort_by_key(|&n| self.graph[n].rule_index);
        nodes
    }

    /// Edge endpoints ordered by `(source rule index, target rule index)`.
    fn sorted_edges(&self) -> Vec<(NodeIndex, NodeIndex)> {
        let mut edges: Vec<(NodeIndex, NodeIndex)> = self
            .graph
            .edge_indices()
            .map(|e| self.graph.edge_endpoints(e).expect("edge endpoints exist"))
            .collect();
        edges.sort_by_key(|&(s, d)| (self.graph[s].rule_index, self.graph[d].rule_index));
        edges
    }

    /// Returns every rule name that declares `output` in its exact `output`
    /// list, sorted and deduplicated.
    ///
    /// This is the target-resolution view: `output_pattern` claims are
    /// producer-side declarations for dependency inference, not concrete
    /// artifacts a user can name. Use [`Self::producer_of`] for the
    /// pattern-aware inference view.
    #[must_use]
    pub fn producers_of(&self, output: &str) -> Vec<&str> {
        self.producer_names(&self.exact_output_to_node, output)
    }

    fn producer_names<'a>(
        &'a self,
        map: &'a HashMap<String, Vec<NodeIndex>>,
        output: &str,
    ) -> Vec<&'a str> {
        let mut producers: Vec<&str> = map
            .get(output)
            .into_iter()
            .flatten()
            .map(|&node| self.graph[node].name.as_str())
            .collect();
        producers.sort_unstable();
        producers.dedup();
        producers
    }

    /// Returns the name of the first rule producing an output pattern, if
    /// any, including `output_pattern` claims used for dependency inference.
    /// Shared output strings may have several producers — callers that
    /// resolve a user target must use [`Self::producers_of`] and reject the
    /// ambiguity instead of silently picking this first entry.
    #[must_use]
    pub fn producer_of(&self, output: &str) -> Option<&str> {
        self.producer_names(&self.output_to_node, output)
            .into_iter()
            .next()
    }

    /// Returns every rule name declaring an output that satisfies `input`,
    /// sorted and deduplicated.
    ///
    /// Matching is the shared producer lookup used by the missing-source,
    /// readiness, validate, and reconciliation checks: exact output matches
    /// count, and a directory input (a declared [`FilePatterns::Dir`] input,
    /// or a plain path `looks_like_directory` recognizes) is also satisfied
    /// by every producer writing under the directory — the same semantics DAG
    /// edge inference applies.
    ///
    /// Pass `consumer = Some(&rule.name)` to exclude the consuming rule's own
    /// outputs from directory matches: a rule that reads `qc/` and writes
    /// `qc/report.txt` must not satisfy its own directory input. Exact output
    /// matches retain the historical membership semantics (a rule declaring
    /// the same exact path is still reported).
    #[must_use]
    pub fn producers_for_input(
        &self,
        input: &str,
        kind: InputPathKind,
        consumer: Option<&str>,
    ) -> Vec<&str> {
        let compiled = CompiledInput::new(input, &kind);
        if !compiled.filter_valid {
            return Vec::new();
        }
        if compiled.is_exact_path() && self.protected_output_claims.is_empty() {
            // Only the output spelled exactly like the input can match, so a
            // lookup replaces the scan over every output of the workflow.
            let names: BTreeSet<&str> = self
                .output_to_node
                .get(input)
                .into_iter()
                .flatten()
                .map(|&node| self.graph[node].name.as_str())
                .collect();
            return names.into_iter().collect();
        }
        let input_is_glob = compiled.input_is_glob;
        let mut producers: BTreeSet<&str> = BTreeSet::new();
        for (output, nodes) in &self.output_to_node {
            let exact = !input_is_glob && output == input;
            for &node in nodes {
                let name = self.graph[node].name.as_str();
                // Exact self-output membership stays historical; glob and
                // directory matches exclude the consumer's own write-back.
                if !exact && consumer == Some(name) {
                    continue;
                }
                if !exact {
                    let protected_glob =
                        is_protected_glob_claim(&self.protected_output_claims, node, output);
                    if !compiled.matches(output, protected_glob) {
                        continue;
                    }
                }
                producers.insert(name);
            }
        }
        producers.into_iter().collect()
    }

    /// Whether any rule declares an output satisfying `input` under the
    /// shared directory/glob-aware producer semantics (see
    /// [`Self::producers_for_input`]). `consumer = Some(&rule.name)` excludes
    /// that rule's own outputs from non-exact matches (self write-back guard).
    #[must_use]
    pub fn input_has_producer(
        &self,
        input: &str,
        kind: InputPathKind,
        consumer: Option<&str>,
    ) -> bool {
        !self.producers_for_input(input, kind, consumer).is_empty()
    }

    /// Returns groups of rule names that can execute in parallel.
    ///
    /// Each group contains rules whose dependencies have all been satisfied
    /// by rules in previous groups. This is computed by assigning each node
    /// a "depth" equal to the length of the longest path from any root node.
    #[must_use = "computing parallel groups returns a Result that must be used"]
    pub fn parallel_groups(&self) -> Result<Vec<Vec<String>>> {
        let order = self.topological_order()?;
        let mut depth: HashMap<NodeIndex, usize> = HashMap::new();

        // Compute depth for each node
        for node_data in &order {
            let node_idx = self.name_to_node[&node_data.name];
            let max_parent_depth = self
                .graph
                .neighbors_directed(node_idx, petgraph::Direction::Incoming)
                .map(|parent| depth.get(&parent).copied().unwrap_or(0))
                .max()
                .map(|d| d + 1)
                .unwrap_or(0);
            depth.insert(node_idx, max_parent_depth);
        }

        // Group nodes by depth
        let max_depth = depth.values().copied().max().unwrap_or(0);
        let mut groups: Vec<Vec<String>> = vec![Vec::new(); max_depth + 1];
        for (&node_idx, &d) in &depth {
            groups[d].push(self.graph[node_idx].name.clone());
        }

        // Sort each group for deterministic output
        for group in &mut groups {
            group.sort();
        }

        Ok(groups)
    }
}

/// Add a producer → consumer edge unless one already exists.
///
/// Input matching can reach the same producer through several paths (exact
/// match, glob, directory prefix, template pattern, `depends_on`) — parallel
/// edges would corrupt edge counts and metrics. A rule never depends on
/// itself: write-back-into-input-directory patterns (e.g. a quast/multiqc
/// summary that reads a directory and writes its report into it) make the
/// directory-prefix inference match the rule's own output — self-edges are
/// dropped rather than reported as cycles (live evidence: mag's
/// `concat_quast` reads `QC/` and writes `QC/quast_bin_summary.tsv`).
fn add_edge_dedup(graph: &mut DiGraph<DagNode, ()>, from: NodeIndex, to: NodeIndex) {
    if from != to && graph.find_edge(from, to).is_none() {
        graph.add_edge(from, to, ());
    }
}

/// Literal glob characters — distinct from `{engine}` wildcards
/// (`crate::wildcard::has_wildcards` only matches braces).
fn has_glob_chars(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?') || pattern.contains('[')
}

/// Whether a plain (non-Dir) input string is a shell-glob pattern. Escaped
/// globs (e.g. `data[[]1].txt`) are still patterns; trailing-slash directory
/// paths and unresolved `{engine}` templates keep their existing semantics.
fn plain_input_is_glob(input: &str) -> bool {
    has_glob_chars(input) && !input.ends_with('/') && !input.contains('{')
}

/// One parsed glob bracket class, shared by the regex compiler and the
/// glob-overlap matcher (issue #1668).
struct ParsedGlobClass {
    negated: bool,
    specs_start: usize,
    specs_end: usize,
    next: usize,
}

fn parse_glob_class(chars: &[char], i: usize) -> Option<ParsedGlobClass> {
    let len = chars.len();
    if i + 4 <= len && chars[i + 1] == '!' {
        if let Some(j) = chars[i + 3..].iter().position(|c| *c == ']') {
            return Some(ParsedGlobClass {
                negated: true,
                specs_start: i + 2,
                specs_end: i + 3 + j,
                next: i + j + 4,
            });
        }
    } else if i + 3 <= len
        && chars[i + 1] != '!'
        && let Some(j) = chars[i + 2..].iter().position(|c| *c == ']')
    {
        return Some(ParsedGlobClass {
            negated: false,
            specs_start: i + 1,
            specs_end: i + 2 + j,
            next: i + j + 3,
        });
    }
    None
}

/// Whether `pattern` has the same glob syntax `glob::glob` accepts: the whole
/// pattern parses, and every `/`-separated component parses on its own
/// (issue #1668 eighth review). `glob_with` splits patterns into components
/// before compiling each one, so classes containing `/` (for example
/// `ref/[/]` or `ref/[a/b]`) are invalid even when the full string parses as
/// one pattern. The DAG matcher, filesystem walker, static checks, and web
/// validator share this predicate.
fn glob_syntax_is_valid(pattern: &str) -> bool {
    glob::Pattern::new(pattern).is_ok()
        && pattern
            .split('/')
            .all(|component| glob::Pattern::new(component).is_ok())
}

/// Shared path-spelling normalizer for directory inputs, literal outputs,
/// and protected paths (issue #1668 ninth review): drop empty and `.`
/// components while preserving a leading `/`, a trailing `/` on non-root
/// paths, `..`, and literal glob metacharacters. Raw empty stays empty,
/// distinct from relative root spellings (`.`, `./`, `./.`), which normalize
/// to `.`/`./` (issue #1668 tenth review).
pub(crate) fn normalize_path_spelling(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let absolute = path.starts_with('/');
    let trailing_slash = path.ends_with('/');
    let components: Vec<&str> = path
        .split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .collect();
    if components.is_empty() {
        if absolute {
            return "/".to_string();
        }
        return if trailing_slash {
            "./".to_string()
        } else {
            ".".to_string()
        };
    }
    let mut normalized = if absolute {
        format!("/{}", components.join("/"))
    } else {
        components.join("/")
    };
    if trailing_slash {
        normalized.push('/');
    }
    normalized
}

/// Normalize a glob pattern the way `glob::glob` does before matching:
/// drop empty and `.` path components, preserve a leading root and a trailing
/// separator (issue #1668 eighth review). `..` stays a literal component.
pub(crate) fn normalize_glob_pattern(pattern: &str) -> String {
    let normalized = normalize_path_spelling(pattern);
    if normalized.is_empty() {
        return ".".to_string();
    }
    normalized
}

/// Unescape a glob component to its literal string when every token is a
/// literal character (including single-character bracket classes such as
/// `[[]`, `[*]`, `[.]`, `[.][.]`), without rejecting `.`/`..`.
fn literal_glob_component_raw(component: &str) -> Option<String> {
    let chars: Vec<char> = component.chars().collect();
    let mut literal = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' | '?' => return None,
            '[' => {
                let parsed = parse_glob_class(&chars, i)?;
                if parsed.negated {
                    return None;
                }
                let mut matched: Vec<char> = Vec::new();
                let mut spec = parsed.specs_start;
                while spec < parsed.specs_end {
                    if spec + 3 <= parsed.specs_end && chars[spec + 1] == '-' {
                        let start = chars[spec];
                        let end = chars[spec + 2];
                        if start != end {
                            return None;
                        }
                        if !matched.contains(&start) {
                            matched.push(start);
                        }
                        spec += 3;
                    } else {
                        let c = chars[spec];
                        if !matched.contains(&c) {
                            matched.push(c);
                        }
                        spec += 1;
                    }
                }
                if matched.len() != 1 || matched[0] == '/' {
                    return None;
                }
                literal.push(matched[0]);
                i = parsed.next;
            }
            c => {
                literal.push(c);
                i += 1;
            }
        }
    }
    Some(literal)
}

/// Return the literal path component a glob component matches when it has no
/// wildcard semantics, accounting for bracket escapes such as `[[]`, `[*]`,
/// `[?]`, and `[]]` (issue #1668 ninth review). A component with `*`, `?`, a
/// negated class, a multi-character class/range, or an invalid class yields
/// `None` (it is a real glob component and cannot be used as a literal walk
/// prefix). `glob::Pattern` treats backslashes literally on Unix, so only
/// bracket escapes are unescaped here, matching the shared validator and
/// regex compiler.
pub(crate) fn literal_glob_component(component: &str) -> Option<String> {
    let literal = literal_glob_component_raw(component)?;
    if literal.is_empty() || literal == "." {
        return None;
    }
    // Only a raw explicit `..` component may traverse to the parent
    // directory; escaped spellings such as `[.][.]`, `[.].`, or `.[.]`
    // must not turn into parent traversal (issue #1668 tenth review).
    if literal == ".." && component != ".." {
        return None;
    }
    Some(literal)
}

/// Whether a glob path component resolves exclusively to the parent component
/// (`..`), including bracket-escaped spellings such as `[.][.]`, `[.].`, and
/// `.[.]` (issue #1668 eleventh/twelfth reviews). Root-dot equivalents
/// (`[.]`) are handled by [`normalize_protected_overlap_pattern`] instead.
/// Broad wildcard components (`*`, `**`, `[ab]`) and ordinary names such as
/// `..foo` return false.
pub(crate) fn glob_component_is_parent(component: &str) -> bool {
    if component == ".." {
        return true;
    }
    literal_glob_component_raw(component).is_some_and(|literal| literal == "..")
}

/// Normalize a protected-output glob for containment overlap: drop root-dot
/// components in any spelling, including bracket-escaped `[.]` (equivalent
/// to the allowed `./` spelling), while preserving parent components so the
/// caller can reject them (issue #1668 twelfth review).
fn normalize_protected_overlap_pattern(pattern: &str) -> String {
    let normalized = normalize_glob_pattern(pattern);
    let absolute = normalized.starts_with('/');
    let trailing_slash = normalized.ends_with('/');
    let components: Vec<&str> = normalized
        .split('/')
        .filter(|component| {
            !component.is_empty()
                && !literal_glob_component_raw(component).is_some_and(|literal| literal == ".")
        })
        .collect();
    if components.is_empty() {
        return if absolute {
            "/".to_string()
        } else {
            ".".to_string()
        };
    }
    let mut result = if absolute {
        format!("/{}", components.join("/"))
    } else {
        components.join("/")
    };
    if trailing_slash && !result.ends_with('/') {
        result.push('/');
    }
    result
}

/// Shared glob validator used by static checks, the walker, and the DAG
/// matchers (issue #1668 eighth review). Mirrors `glob::glob`'s component
/// validation and requires the recursive regex compilation to succeed.
///
/// Validation and regex compilation are one step (`glob_pattern_to_regex`
/// already runs [`glob_syntax_is_valid`]); validating first used to compile
/// the pattern twice (issue #1670).
#[must_use]
pub(crate) fn glob_pattern_is_valid(pattern: &str) -> bool {
    glob_pattern_to_regex(pattern).is_some()
}

// Test-only count of [`glob_pattern_to_regex`] invocations on the current
// thread, used to pin single-compilation producer matching (issue #1670).
#[cfg(test)]
thread_local! {
    static GLOB_COMPILE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_glob_compile_calls() {
    GLOB_COMPILE_CALLS.with(|calls| calls.set(0));
}

#[cfg(test)]
pub(crate) fn glob_compile_call_count() -> usize {
    GLOB_COMPILE_CALLS.with(std::cell::Cell::get)
}

/// Convert a filesystem glob (`mapped/*.bam`, `reads/S?.fq`, `**/*.bam`) into
/// a regex.
///
/// `*` and `?` never cross `/` (glob semantics). `**` is a recursive path
/// component — `**/` matches zero or more directories, matching `glob::glob`
/// (issue #1668); a trailing `/**` requires at least one component, like
/// [`path_tokens`] (issue #1668 eighth review). `.` matches newlines too, so
/// filename bytes that are newlines behave like `[^/]*` / `glob::glob`.
/// Character classes `[...]` pass through with the glob `!` negation
/// translated to regex `^`. Returns `None` for malformed patterns (including
/// a `**` that is not a whole path component, or a class containing `/`,
/// which `glob` also rejects) — callers then keep the legacy behavior (no
/// edge).
pub(crate) fn glob_pattern_to_regex(pattern: &str) -> Option<Regex> {
    #[cfg(test)]
    GLOB_COMPILE_CALLS.with(|calls| calls.set(calls.get() + 1));
    if !glob_syntax_is_valid(pattern) {
        return None;
    }
    let pattern = normalize_glob_pattern(pattern);
    let mut re = String::with_capacity(pattern.len() + 8);
    re.push('^');
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' if i + 1 < chars.len() && chars[i + 1] == '*' => {
                let prev_sep = i == 0 || chars[i - 1] == '/';
                let after = i + 2;
                let next_sep = after == chars.len() || chars[after] == '/';
                if !prev_sep || !next_sep {
                    return None; // `**` must be a whole path component
                }
                if after < chars.len() && chars[after] == '/' {
                    re.push_str("(?:[\\s\\S]*/)?");
                    i = after + 1;
                } else if i == 0 {
                    re.push_str("[\\s\\S]*");
                    i = after;
                } else {
                    // Trailing `/**` after a literal component is OneOrMore
                    // (path_tokens), so it never matches the prefix directory
                    // itself.
                    re.push_str("[\\s\\S]+");
                    i = after;
                }
            }
            '*' => {
                re.push_str("[^/]*");
                i += 1;
            }
            '?' => {
                re.push_str("[^/]");
                i += 1;
            }
            '[' => {
                // Mirror `glob::Pattern` bracket parsing: `[!...]` negates,
                // a `]` immediately after `[`/`[!` is a literal member, an
                // unclosed/invalid class is a compile error, and a class
                // never matches a path separator.
                let parsed = parse_glob_class(&chars, i)?;
                let body = glob_class_body(&chars[parsed.specs_start..parsed.specs_end]);
                if body.is_empty() {
                    if parsed.negated {
                        re.push_str("[^/]");
                    } else {
                        // Class contains only `/` or reversed ranges: glob
                        // never matches a separator and reversed ranges match
                        // nothing, so the whole class matches nothing.
                        re.push_str("[^\\x{0}-\\x{10ffff}]");
                    }
                } else if parsed.negated {
                    re.push_str(&format!("[^/{body}]"));
                } else {
                    re.push_str(&format!("[{body}]"));
                }
                i = parsed.next;
            }
            c => {
                re.push_str(&regex::escape(&c.to_string()));
                i += 1;
            }
        }
    }
    re.push('$');
    Regex::new(&re).ok()
}

fn push_regex_class_char(body: &mut String, c: char) {
    body.push_str(&format!("\\x{{{:x}}}", c as u32));
}

/// Push one glob range into a regex character class body; glob classes never
/// match `/`, so a range crossing the separator is split around it. A
/// reversed range matches nothing (glob-crate behavior) and contributes no
/// characters.
fn push_regex_class_range(body: &mut String, start: char, end: char) {
    if start > end {
        return;
    }
    let push_seg = |body: &mut String, a: char, b: char| {
        if a == b {
            push_regex_class_char(body, a);
        } else {
            body.push_str(&format!("\\x{{{:x}}}-\\x{{{:x}}}", a as u32, b as u32));
        }
    };
    if start == '/' && end == '/' {
        return;
    }
    if start == '/' {
        if end >= '0' {
            push_seg(body, '0', end);
        }
        return;
    }
    if end == '/' {
        if start <= '.' {
            push_seg(body, start, '.');
        }
        return;
    }
    if start < '/' && end > '/' {
        if start <= '.' {
            push_seg(body, start, '.');
        }
        if end >= '0' {
            push_seg(body, '0', end);
        }
        return;
    }
    push_seg(body, start, end);
}

/// Translate one glob character-class body (ranges + singles, glob-crate
/// rules) into regex class content using `\x{..}` escapes.
fn glob_class_body(specs: &[char]) -> String {
    let mut body = String::new();
    let mut i = 0;
    while i < specs.len() {
        if i + 3 <= specs.len() && specs[i + 1] == '-' {
            push_regex_class_range(&mut body, specs[i], specs[i + 2]);
            i += 3;
        } else {
            let c = specs[i];
            if c != '/' {
                push_regex_class_char(&mut body, c);
            }
            i += 1;
        }
    }
    body
}

const UNICODE_SCALAR_DOMAINS: [(u32, u32); 2] = [(0, 0xD7FF), (0xE000, 0x10FFFF)];
const SLASH_CODEPOINT: u32 = '/' as u32;

fn normalize_codepoint_ranges(mut ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    ranges.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (start, end) in ranges {
        if start > end {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && start <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(end);
            continue;
        }
        merged.push((start, end));
    }
    merged
}

fn exclude_slash_from_ranges(ranges: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for &(start, end) in ranges {
        if end < SLASH_CODEPOINT || start > SLASH_CODEPOINT {
            out.push((start, end));
        } else {
            if start < SLASH_CODEPOINT {
                out.push((start, SLASH_CODEPOINT - 1));
            }
            if end > SLASH_CODEPOINT {
                out.push((SLASH_CODEPOINT + 1, end));
            }
        }
    }
    out
}

fn complement_scalar_ranges(ranges: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for (lo, hi) in UNICODE_SCALAR_DOMAINS {
        let mut cur = lo;
        for &(start, end) in ranges {
            if end < cur {
                continue;
            }
            if start > hi {
                break;
            }
            if start > cur {
                out.push((cur, start - 1));
            }
            cur = cur.max(end.saturating_add(1));
            if cur > hi {
                break;
            }
        }
        if cur <= hi {
            out.push((cur, hi));
        }
    }
    out
}

fn ranges_contain(ranges: &[(u32, u32)], value: u32) -> bool {
    ranges
        .iter()
        .any(|&(start, end)| start <= value && value <= end)
}

fn ranges_intersect(a: &[(u32, u32)], b: &[(u32, u32)]) -> bool {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (a_start, a_end) = a[i];
        let (b_start, b_end) = b[j];
        if a_end < b_start {
            i += 1;
        } else if b_end < a_start {
            j += 1;
        } else {
            return true;
        }
    }
    false
}

/// Inclusive Unicode scalar ranges matched by one glob character class.
/// Classes never match `/`; a reversed range contributes nothing and a
/// negated class complements over valid scalar values (issue #1668).
fn glob_class_codepoint_ranges(specs: &[char], negated: bool) -> Vec<(u32, u32)> {
    let mut positive = Vec::new();
    let mut i = 0;
    while i < specs.len() {
        if i + 3 <= specs.len() && specs[i + 1] == '-' {
            let start = specs[i] as u32;
            let end = specs[i + 2] as u32;
            if start <= end {
                positive.push((start, end));
            }
            i += 3;
        } else {
            let c = specs[i];
            if c != '/' {
                positive.push((c as u32, c as u32));
            }
            i += 1;
        }
    }
    let positive = exclude_slash_from_ranges(&normalize_codepoint_ranges(positive));
    if negated {
        exclude_slash_from_ranges(&complement_scalar_ranges(&positive))
    } else {
        positive
    }
}

#[derive(Debug, Clone)]
enum GlobToken {
    Literal(char),
    AnyChar,
    Star,
    Class(Vec<(u32, u32)>),
}

fn compile_component_tokens(pattern: &str) -> Option<Vec<GlobToken>> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                tokens.push(GlobToken::Star);
                i += 1;
            }
            '?' => {
                tokens.push(GlobToken::AnyChar);
                i += 1;
            }
            '[' => {
                let parsed = parse_glob_class(&chars, i)?;
                let ranges = glob_class_codepoint_ranges(
                    &chars[parsed.specs_start..parsed.specs_end],
                    parsed.negated,
                );
                tokens.push(GlobToken::Class(ranges));
                i = parsed.next;
            }
            c => {
                tokens.push(GlobToken::Literal(c));
                i += 1;
            }
        }
    }
    Some(tokens)
}

fn glob_tokens_intersect(a: &GlobToken, b: &GlobToken) -> bool {
    match (a, b) {
        (GlobToken::Literal(x), GlobToken::Literal(y)) => x == y && *x != '/',
        (GlobToken::Literal(x), GlobToken::AnyChar | GlobToken::Star)
        | (GlobToken::AnyChar | GlobToken::Star, GlobToken::Literal(x)) => *x != '/',
        (GlobToken::Literal(x), GlobToken::Class(ranges))
        | (GlobToken::Class(ranges), GlobToken::Literal(x)) => {
            *x != '/' && ranges_contain(ranges, *x as u32)
        }
        (GlobToken::AnyChar | GlobToken::Star, GlobToken::AnyChar | GlobToken::Star) => true,
        (GlobToken::AnyChar | GlobToken::Star, GlobToken::Class(ranges))
        | (GlobToken::Class(ranges), GlobToken::AnyChar | GlobToken::Star) => !ranges.is_empty(),
        (GlobToken::Class(x), GlobToken::Class(y)) => ranges_intersect(x, y),
    }
}

/// Whether two single path-component globs can match a common string
/// (issue #1668). Implemented as a product search over the two token NFAs;
/// `*` loops in place, `?`/classes consume one non-slash character.
fn component_patterns_overlap(a: &str, b: &str) -> bool {
    let Some(ta) = compile_component_tokens(a) else {
        return false;
    };
    let Some(tb) = compile_component_tokens(b) else {
        return false;
    };
    let mut seen = vec![false; (ta.len() + 1) * (tb.len() + 1)];
    let width = tb.len() + 1;
    let mut stack = vec![(0_usize, 0_usize)];
    while let Some((i, j)) = stack.pop() {
        let key = i * width + j;
        if seen[key] {
            continue;
        }
        seen[key] = true;
        if i == ta.len() && j == tb.len() {
            return true;
        }
        if i < ta.len() && matches!(ta[i], GlobToken::Star) {
            stack.push((i + 1, j));
        }
        if j < tb.len() && matches!(tb[j], GlobToken::Star) {
            stack.push((i, j + 1));
        }
        if let (Some(tok_a), Some(tok_b)) = (ta.get(i), tb.get(j))
            && glob_tokens_intersect(tok_a, tok_b)
        {
            let next_i = if matches!(tok_a, GlobToken::Star) {
                i
            } else {
                i + 1
            };
            let next_j = if matches!(tok_b, GlobToken::Star) {
                j
            } else {
                j + 1
            };
            if next_i != i || next_j != j {
                stack.push((next_i, next_j));
            }
        }
    }
    false
}

#[derive(Debug, Clone, Copy)]
enum PathToken<'a> {
    Normal(&'a str),
    ZeroOrMore,
    OneOrMore,
}

fn path_tokens(pattern: &str) -> Vec<PathToken<'_>> {
    let components: Vec<&str> = pattern.split('/').collect();
    let last = components.len().saturating_sub(1);
    components
        .into_iter()
        .enumerate()
        .map(|(idx, component)| {
            if component == "**" {
                if idx > 0 && idx == last {
                    PathToken::OneOrMore
                } else {
                    PathToken::ZeroOrMore
                }
            } else {
                PathToken::Normal(component)
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PathState {
    token: usize,
    consumed_one: bool,
}

impl PathState {
    fn start() -> Self {
        Self {
            token: 0,
            consumed_one: false,
        }
    }
}

fn path_epsilon(tokens: &[PathToken<'_>], state: PathState) -> Option<PathState> {
    match tokens.get(state.token) {
        Some(PathToken::ZeroOrMore) => Some(PathState {
            token: state.token + 1,
            consumed_one: false,
        }),
        Some(PathToken::OneOrMore) if state.consumed_one => Some(PathState {
            token: state.token + 1,
            consumed_one: false,
        }),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy)]
enum PathConsume<'a> {
    Normal(&'a str),
    Any,
}

fn path_consumers<'a>(
    tokens: &'a [PathToken<'a>],
    state: PathState,
) -> Vec<(PathConsume<'a>, PathState)> {
    match tokens.get(state.token) {
        None => Vec::new(),
        Some(PathToken::Normal(component)) => vec![(
            PathConsume::Normal(component),
            PathState {
                token: state.token + 1,
                consumed_one: false,
            },
        )],
        Some(PathToken::ZeroOrMore) => vec![(
            PathConsume::Any,
            PathState {
                token: state.token,
                consumed_one: false,
            },
        )],
        Some(PathToken::OneOrMore) => vec![(
            PathConsume::Any,
            PathState {
                token: state.token,
                consumed_one: true,
            },
        )],
    }
}

fn path_consumers_intersect(a: PathConsume<'_>, b: PathConsume<'_>) -> bool {
    match (a, b) {
        (PathConsume::Normal(x), PathConsume::Normal(y)) => component_patterns_overlap(x, y),
        (PathConsume::Normal(x), PathConsume::Any) | (PathConsume::Any, PathConsume::Normal(x)) => {
            !x.is_empty() && component_patterns_overlap(x, "*")
        }
        (PathConsume::Any, PathConsume::Any) => true,
    }
}

/// Validate a shell glob and return its normalized spelling, or `None` when
/// malformed. Lets callers compiling an input pattern once reuse the
/// validation/normalization across every produced output (issue #1670).
fn normalized_shell_glob(pattern: &str) -> Option<String> {
    glob_pattern_to_regex(pattern)?;
    Some(normalize_glob_pattern(pattern))
}

/// Whether two shell glob patterns can match at least one common path
/// (issue #1668). Path components are matched via [`component_patterns_overlap`];
/// `**` is recursive (`**/` matches zero or more directories, a trailing `/**`
/// requires at least one component). Invalid patterns never overlap.
fn shell_globs_overlap(a: &str, b: &str) -> bool {
    let Some(normalized_a) = normalized_shell_glob(a) else {
        return false;
    };
    let Some(normalized_b) = normalized_shell_glob(b) else {
        return false;
    };
    shell_globs_overlap_normalized(&normalized_a, &normalized_b)
}

/// [`shell_globs_overlap`] over already validated and normalized patterns.
fn shell_globs_overlap_normalized(normalized_a: &str, normalized_b: &str) -> bool {
    let ta = path_tokens(normalized_a);
    let tb = path_tokens(normalized_b);
    let mut seen: HashSet<(usize, bool, usize, bool)> = HashSet::new();
    let mut stack = vec![(PathState::start(), PathState::start())];
    while let Some((sa, sb)) = stack.pop() {
        if !seen.insert((sa.token, sa.consumed_one, sb.token, sb.consumed_one)) {
            continue;
        }
        if sa.token == ta.len() && sb.token == tb.len() {
            return true;
        }
        if let Some(next_a) = path_epsilon(&ta, sa) {
            stack.push((next_a, sb));
        }
        if let Some(next_b) = path_epsilon(&tb, sb) {
            stack.push((sa, next_b));
        }
        for (consume_a, next_a) in path_consumers(&ta, sa) {
            for (consume_b, next_b) in path_consumers(&tb, sb) {
                if path_consumers_intersect(consume_a, consume_b)
                    && ((next_a.token != sa.token || next_a.consumed_one != sa.consumed_one)
                        || (next_b.token != sb.token || next_b.consumed_one != sb.consumed_one))
                {
                    stack.push((next_a, next_b));
                }
            }
        }
    }
    false
}

/// Whether a protected shell-glob output pattern can produce a path under a
/// declared directory input, matching its optional relative filter by glob
/// overlap rather than applying the filter regex to the raw pattern string
/// (issue #1668). The fixed directory path is matched literally.
fn protected_glob_matches_directory(
    output_pattern: &str,
    dir_path: &str,
    filter: Option<&str>,
) -> bool {
    if !has_glob_chars(output_pattern) {
        return false;
    }
    let normalized_pattern = normalize_protected_overlap_pattern(output_pattern);
    let trimmed = normalized_pattern.trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed == "."
        || normalized_pattern.split('/').any(glob_component_is_parent)
    {
        // Parent components (raw or bracket-escaped) cannot satisfy a
        // directory containment claim (issue #1668 eleventh/twelfth reviews).
        return false;
    }
    let base = dir_path.trim_end_matches('/');
    let relative_filter = filter.unwrap_or("**");
    let target = if base.is_empty() {
        if dir_path.starts_with('/') {
            format!("/{relative_filter}")
        } else {
            relative_filter.to_string()
        }
    } else {
        let escaped = glob::Pattern::escape(base);
        format!("{escaped}/{relative_filter}")
    };
    if normalized_pattern.starts_with('/') != target.starts_with('/') {
        // Containment is relative to the target directory: absolute and
        // relative spellings cannot overlap.
        return false;
    }
    shell_globs_overlap(&normalized_pattern, &target)
}

/// File extensions that mark a concrete input path as a file, not a
/// directory. Anything else — no extension at all, or an unknown one — is
/// treated as a directory candidate so that directory inputs form edges to
/// every producer writing under them. Missing an edge causes a race; an
/// extra conservative edge only serializes execution slightly.
const KNOWN_FILE_EXTENSIONS: &[&str] = &[
    "fa", "fasta", "fq", "fastq", "txt", "tsv", "csv", "json", "yaml", "yml", "toml", "bam", "sam",
    "cram", "vcf", "bcf", "bed", "gff", "gff3", "gtf", "gbff", "dict", "bai", "fai", "tbi", "csi",
    "png", "pdf", "html", "htm", "log", "md", "rst", "zip", "tar", "gz", "bz2", "xz", "zst",
];

/// Heuristic: does this concrete input path refer to a directory?
///
/// A declared [`FilePatterns::Dir`] input is always a directory; plain
/// strings fall back to this check: an explicit trailing slash, a trailing
/// `/.` directory spelling, or a last path component without a known file
/// extension (unknown extensions are conservative directory candidates).
#[must_use]
pub fn looks_like_directory(path: &str) -> bool {
    // A raw empty config-optional input contributes nothing — do not turn it
    // into the workdir root (issue #1668 tenth review).
    if path.is_empty() {
        return false;
    }
    if path.ends_with('/') {
        return true;
    }
    // `file.txt/.` can only denote a directory even though the `.txt`
    // component would otherwise look like a known file extension (issue
    // #1668 eleventh review).
    if path.trim_end_matches('/').ends_with("/.") {
        return true;
    }
    // Normalize path spelling first (`./ref`, `ref/.`, `./.`) so directory
    // candidates are classified by their effective path (issue #1668 ninth
    // review). The relative root `.` is a directory; `..` keeps the legacy
    // non-directory handling here (E009 rejects traversal paths separately).
    let normalized = normalize_path_spelling(path);
    if normalized == "." || normalized == "./" {
        return true;
    }
    let trimmed = normalized.trim_end_matches('/');
    let basename = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if basename == ".." {
        return false;
    }
    match basename.rfind('.') {
        None => true, // no extension at all → directory candidate
        Some(pos) => {
            let ext = &basename[pos + 1..];
            !KNOWN_FILE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
        }
    }
}

/// How an input expression names a path, for producer matching.
///
/// One definition shared by DAG edge inference and the missing-source /
/// readiness / validate / lint checks, so every surface agrees that a
/// directory input is satisfied by any producer writing under it. The
/// declared `FilePatterns::Dir` filter is owned and already config-expanded
/// when built with [`Self::of_with_config`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputPathKind {
    /// A plain `input = [...]` / map entry: a directory only when
    /// `looks_like_directory` recognizes the path.
    Plain,
    /// A declared `input = { path = ..., pattern = ... }` input: always a
    /// directory, optionally restricted by a glob relative to it.
    Dir {
        /// Optional glob filter (`FilePatterns::Dir::pattern`, config-expanded
        /// by [`Self::of_with_config`]).
        filter: Option<String>,
    },
}

impl InputPathKind {
    /// Classify a rule by its raw `input` declaration (no config expansion).
    #[must_use]
    pub fn of(rule: &Rule) -> Self {
        match &rule.input {
            FilePatterns::Dir { pattern, .. } => Self::Dir {
                filter: pattern.clone(),
            },
            _ => Self::Plain,
        }
    }

    /// Classify a rule with its `FilePatterns::Dir` filter expanded through
    /// `config_values` (`{config.*}` placeholders), matching the DAG's
    /// expanded directory matcher (issue #1668). Use this in every consumer
    /// that has the config placeholder map.
    #[must_use]
    pub fn of_with_config(rule: &Rule, config_values: &HashMap<String, String>) -> Self {
        match &rule.input {
            FilePatterns::Dir { pattern, .. } => Self::Dir {
                filter: pattern
                    .as_ref()
                    .map(|p| crate::executor::checkpoint::expand_config_in_path(p, config_values)),
            },
            _ => Self::Plain,
        }
    }

    /// Whether a declared `FilePatterns::Dir` filter (if any) compiles as a
    /// glob. Plain inputs and filter-less directories are always valid;
    /// malformed filters (`[abc`, `a**b`) are unresolvable and match nothing
    /// across the DAG, planner, readiness, and executor (issue #1668).
    #[must_use]
    pub fn dir_filter_is_valid(&self) -> bool {
        match self {
            Self::Plain => true,
            Self::Dir { filter: None } => true,
            Self::Dir {
                filter: Some(filter),
            } => glob_pattern_is_valid(filter),
        }
    }

    /// Whether a declared directory input's path exists with a matching entry
    /// under `dir`: a filter-less directory requires a present directory root
    /// (real readable directory or stat-able symlink to a directory), while a
    /// patterned directory requires that root plus at least one entry matching
    /// the filter (a valid filter with zero matches or an invalid filter is
    /// missing). `None` for plain inputs, whose existence is the caller's
    /// concern.
    #[must_use]
    pub fn dir_path_matches(&self, dir: &std::path::Path) -> Option<bool> {
        let mut cache = InputPresenceCache::default();
        self.dir_path_matches_cached(dir, &mut cache)
    }

    /// [`Self::dir_path_matches`] using a per-pass [`InputPresenceCache`] so
    /// rules sharing the same directory/filter do not re-walk it.
    pub fn dir_path_matches_cached(
        &self,
        dir: &std::path::Path,
        cache: &mut InputPresenceCache,
    ) -> Option<bool> {
        match self {
            Self::Plain => None,
            Self::Dir {
                filter: Some(filter),
            } => Some(cache.directory_present(dir) && cache.glob_matches_under(dir, filter)),
            Self::Dir { filter: None } => Some(cache.directory_present(dir)),
        }
    }
}

/// Per-pass memo of directory-root presence and `(base_dir, pattern)` glob
/// resolution results.
///
/// Validate/readiness/dry-run check the same shared directory input once per
/// rule; without a cache every rule re-walks the tree through
/// [`InputPathKind::dir_path_matches`] / `glob_matches_under` (issue #1670).
/// Scope one cache to a single command/pass so filesystem changes between
/// commands are always observed.
///
/// Keys use the exact raw OS path spelling rather than `PathBuf`'s
/// component-normalized equality/hashing: `link` (a bare symlink resolved
/// with stat-only directory semantics), `link/`, `link//`, and `link/.`
/// (trailing-slash/dot spellings that require a listable root) can have
/// different presence results for the same target and must not share a cache
/// entry (issue #1670 review).
#[derive(Debug, Default)]
pub struct InputPresenceCache {
    glob_matches: HashMap<(std::ffi::OsString, String), bool>,
    directory_present: HashMap<std::ffi::OsString, bool>,
}

impl InputPresenceCache {
    /// [`crate::executor::checkpoint::glob_matches_under`] memoized by the
    /// raw `(base_dir, pattern)` spelling.
    pub fn glob_matches_under(&mut self, base_dir: &std::path::Path, pattern: &str) -> bool {
        let key = (base_dir.as_os_str().to_os_string(), pattern.to_string());
        if let Some(hit) = self.glob_matches.get(&key) {
            return *hit;
        }
        let result = crate::executor::checkpoint::glob_matches_under(base_dir, pattern);
        self.glob_matches.insert(key, result);
        result
    }

    fn directory_present(&mut self, dir: &std::path::Path) -> bool {
        let key = dir.as_os_str().to_os_string();
        if let Some(hit) = self.directory_present.get(&key) {
            return *hit;
        }
        let result = directory_input_present(dir);
        self.directory_present.insert(key, result);
        result
    }
}

/// Shared directory-root presence check aligned with the snapshot branch
/// semantics (issue #1668 eleventh/twelfth reviews): a symlink to a
/// directory is a single recorded entry and needs only stat-able target
/// metadata (it is not traversed); a real directory must have a listable
/// root; a regular file is not a directory input.
pub(crate) fn directory_input_present(dir: &std::path::Path) -> bool {
    let Ok(smd) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if smd.file_type().is_symlink() {
        return std::fs::metadata(dir).is_ok_and(|md| md.is_dir());
    }
    if !smd.file_type().is_dir() {
        return false;
    }
    std::fs::read_dir(dir).is_ok()
}

/// Shared concrete-input existence probe used by validate/W020, readiness,
/// SourceView, and optional gates. Declared directory inputs use
/// [`InputPathKind::dir_path_matches`]. Plain directory-shaped inputs follow
/// the snapshot branches: symlinks need only stat-able metadata, real
/// directories need a listable root, and ordinary files (including
/// extensionless files) keep plain existence (issue #1668 twelfth review).
#[must_use]
pub fn input_path_present(kind: &InputPathKind, input: &str, path: &std::path::Path) -> bool {
    let mut cache = InputPresenceCache::default();
    input_path_present_cached(kind, input, path, &mut cache)
}

/// [`input_path_present`] using a per-pass [`InputPresenceCache`].
#[must_use]
pub fn input_path_present_cached(
    kind: &InputPathKind,
    input: &str,
    path: &std::path::Path,
    cache: &mut InputPresenceCache,
) -> bool {
    if input.is_empty() {
        return false;
    }
    match kind {
        InputPathKind::Dir { .. } => kind.dir_path_matches_cached(path, cache).unwrap_or(false),
        InputPathKind::Plain => {
            if looks_like_directory(input) {
                match std::fs::symlink_metadata(path) {
                    Ok(smd) if smd.file_type().is_symlink() => std::fs::metadata(path).is_ok(),
                    Ok(smd) if smd.file_type().is_dir() => cache.directory_present(path),
                    _ => path.exists(),
                }
            } else {
                path.exists()
            }
        }
    }
}

/// Matches producer outputs strictly under a directory input path,
/// optionally filtered by a glob on the path relative to the directory.
///
/// The single matcher behind DAG directory-edge inference and the
/// directory-aware producer lookups below. Outputs equal to the directory
/// path without its trailing slash (`qc` for an input `qc/`) are deliberately
/// excluded: a producer declaring the same string satisfies the input through
/// the exact-match path instead, and a file output `qc` must not satisfy a
/// directory input `qc/`. The directory path itself is matched literally — a
/// directory named `qc[1]` is not treated as a character class.
struct DirectoryInputMatcher {
    dir_path: String,
    prefix: String,
    raw_filter: Option<String>,
    filter: DirectoryFilter,
    empty_path: bool,
}

/// A declared directory input's optional filter. An absent filter matches
/// every entry under the directory; a malformed filter (`[abc`, `a**b`) is
/// explicitly unresolvable and matches nothing, matching the executor's
/// `glob_matches_under` (issue #1668).
enum DirectoryFilter {
    Any,
    Pattern(Regex),
    Invalid,
}

impl DirectoryInputMatcher {
    fn new(dir_path: &str, filter: Option<&str>) -> Self {
        // Normalize path spelling so `.`, `./`, `./ref`, `ref/.`, rewritten
        // slashes, and literal metacharacter names all name the same literal
        // directory; relative root spellings normalize to the empty prefix
        // (issue #1668 ninth review). Raw empty stays invalid rather than
        // becoming the workdir root (issue #1668 tenth review).
        let normalized = normalize_path_spelling(dir_path);
        let empty_path = normalized.is_empty();
        let root_spelling = normalized == "." || normalized == "./";
        let base = if normalized == "/" {
            "/".to_string()
        } else if empty_path || root_spelling {
            String::new()
        } else {
            normalized.trim_end_matches('/').to_string()
        };
        let prefix = if base.is_empty() {
            String::new()
        } else if base == "/" {
            "/".to_string()
        } else {
            format!("{base}/")
        };
        let raw_filter = filter.map(str::to_string);
        // `glob_pattern_to_regex` performs the shared validation itself —
        // compile once instead of validating then compiling again (issue
        // #1670).
        let filter = match filter {
            None => DirectoryFilter::Any,
            Some(pattern) => match glob_pattern_to_regex(pattern) {
                Some(regex) => DirectoryFilter::Pattern(regex),
                None => DirectoryFilter::Invalid,
            },
        };
        Self {
            dir_path: base,
            prefix,
            raw_filter,
            filter,
            empty_path,
        }
    }

    fn matches(&self, output: &str, output_is_glob_pattern: bool) -> bool {
        if self.empty_path {
            return false;
        }
        if output_is_glob_pattern && has_glob_chars(output) {
            return protected_glob_matches_directory(
                output,
                &self.dir_path,
                self.raw_filter.as_deref(),
            );
        }
        self.matches_literal(output)
    }

    fn matches_literal(&self, output: &str) -> bool {
        if self.empty_path {
            return false;
        }
        let normalized_output = normalize_path_spelling(output);
        if normalized_output
            .split('/')
            .any(|component| component == "..")
        {
            // Literal outputs may never escape through a parent component,
            // including for absolute bases (issue #1668 eleventh review).
            return false;
        }
        if !self.dir_path.starts_with('/') && normalized_output.starts_with('/') {
            // Relative directory inputs only match relative outputs (issue
            // #1668 tenth review).
            return false;
        }
        if self.dir_path.is_empty() {
            // Relative root must still match a real path strictly below it;
            // empty/`.` outputs are the root itself, not an entry under it.
            let trimmed = normalized_output.trim_end_matches('/');
            if trimmed.is_empty() || trimmed == "." {
                return false;
            }
        }
        normalized_output
            .strip_prefix(&self.prefix)
            .is_some_and(|suffix| match &self.filter {
                DirectoryFilter::Any => true,
                DirectoryFilter::Pattern(regex) => regex.is_match(suffix),
                DirectoryFilter::Invalid => false,
            })
    }

    fn is_resolvable(&self) -> bool {
        !self.empty_path && !matches!(self.filter, DirectoryFilter::Invalid)
    }
}

fn is_protected_glob_claim(
    claims: &HashMap<NodeIndex, HashSet<String>>,
    node: NodeIndex,
    output: &str,
) -> bool {
    has_glob_chars(output)
        && claims
            .get(&node)
            .is_some_and(|node_claims| node_claims.contains(output))
}

/// One consumer input expression `(input, kind)` compiled once for matching
/// against every produced output.
///
/// `output_matches_input` used to compile the directory filter / input glob
/// regex once per produced output, making producer lookups over N rules × M
/// outputs O(N·M) regex compilations (issue #1670). The compilation and
/// semantics are identical to the old per-output function; only the lifetime
/// of the compiled matcher changed.
struct CompiledInput<'a> {
    input: &'a str,
    kind: &'a InputPathKind,
    empty: bool,
    /// Whether a declared `Dir` filter compiles (invalid filters match
    /// nothing across the DAG).
    filter_valid: bool,
    input_is_glob: bool,
    relative_root_input: bool,
    /// Regex compiled from `input`, matched against produced outputs
    /// (`input_is_glob` branch and the plain glob-shaped input branch).
    input_regex: Option<Regex>,
    /// Normalized spelling of a valid `input_is_glob` pattern, reused by
    /// protected-glob overlap checks instead of recompiling `input` per
    /// output.
    normalized_shell_glob: Option<String>,
    /// Trailing-slash concrete directory, `Dir` filter, or directory-shaped
    /// plain input, compiled once.
    directory_matcher: Option<DirectoryInputMatcher>,
}

impl<'a> CompiledInput<'a> {
    fn new(input: &'a str, kind: &'a InputPathKind) -> Self {
        let empty = input.is_empty();
        let input_is_glob = matches!(kind, InputPathKind::Plain) && plain_input_is_glob(input);
        let (filter_valid, directory_matcher) = match kind {
            InputPathKind::Dir { filter } => {
                let matcher = DirectoryInputMatcher::new(input, filter.as_deref());
                let valid = !matches!(matcher.filter, DirectoryFilter::Invalid);
                (valid, Some(matcher))
            }
            InputPathKind::Plain => {
                let matcher =
                    if !input_is_glob && (input.ends_with('/') || looks_like_directory(input)) {
                        Some(DirectoryInputMatcher::new(input, None))
                    } else {
                        None
                    };
                (true, matcher)
            }
        };
        let input_regex = if matches!(kind, InputPathKind::Plain)
            && !input.ends_with('/')
            && has_glob_chars(input)
        {
            glob_pattern_to_regex(input)
        } else {
            None
        };
        let normalized_shell_glob = if input_is_glob && input_regex.is_some() {
            Some(normalize_glob_pattern(input))
        } else {
            None
        };
        let relative_root_input = if input_is_glob {
            false
        } else {
            let normalized_input = normalize_path_spelling(input);
            (normalized_input == "." || normalized_input == "./")
                && (matches!(kind, InputPathKind::Dir { .. }) || looks_like_directory(input))
        };
        Self {
            input,
            kind,
            empty,
            filter_valid,
            input_is_glob,
            relative_root_input,
            input_regex,
            normalized_shell_glob,
            directory_matcher,
        }
    }

    /// Whether this input is an ordinary file path: no glob, no directory
    /// candidate. A literal output then satisfies it only by the same
    /// spelling, so callers may look the path up instead of testing every
    /// output. Protected glob claims can still match it.
    fn is_exact_path(&self) -> bool {
        matches!(self.kind, InputPathKind::Plain)
            && !self.empty
            && !self.input_is_glob
            && !self.relative_root_input
            && self.input_regex.is_none()
            && self.directory_matcher.is_none()
    }

    /// Whether one declared producer output satisfies this input expression.
    ///
    /// `output_is_glob_pattern` is true only for origin-tagged
    /// `protected_output` declarations: ordinary `output` strings are literal
    /// file paths even when they contain glob metacharacters, so they never
    /// match a different concrete input. Plain inputs containing glob
    /// metacharacters are shell-glob patterns: `data[1].txt` matches
    /// `data1.txt` and `data[[]1].txt` matches the literal `data[1].txt`
    /// (issue #1668). Protected-glob claims and directory/glob filters match
    /// by pattern overlap.
    fn matches(&self, output: &str, output_is_glob_pattern: bool) -> bool {
        if self.empty || !self.filter_valid {
            return false;
        }
        if self.input_is_glob {
            if output_is_glob_pattern && has_glob_chars(output) {
                let Some(normalized_input) = self.normalized_shell_glob.as_deref() else {
                    return false;
                };
                return normalized_shell_glob(output).is_some_and(|normalized_output| {
                    shell_globs_overlap_normalized(&normalized_output, normalized_input)
                });
            }
            return self
                .input_regex
                .as_ref()
                .is_some_and(|re| re.is_match(output));
        }
        if output == self.input && !self.relative_root_input {
            return true;
        }
        match self.kind {
            InputPathKind::Dir { .. } => self
                .directory_matcher
                .as_ref()
                .is_some_and(|matcher| matcher.matches(output, output_is_glob_pattern)),
            InputPathKind::Plain => {
                // A trailing-slash input is a literal directory path; do not
                // interpret metacharacters inside the fixed directory name.
                if self.input.ends_with('/') {
                    return self
                        .directory_matcher
                        .as_ref()
                        .is_some_and(|matcher| matcher.matches(output, output_is_glob_pattern));
                }
                if output_is_glob_pattern
                    && has_glob_chars(output)
                    && glob_pattern_to_regex(output).is_some_and(|re| re.is_match(self.input))
                {
                    return true;
                }
                // The input may itself be a glob; match it against the
                // literal produced path string (ordinary outputs are not
                // interpreted as patterns here).
                if self
                    .input_regex
                    .as_ref()
                    .is_some_and(|re| re.is_match(output))
                {
                    return true;
                }
                self.directory_matcher
                    .as_ref()
                    .is_some_and(|matcher| matcher.matches(output, output_is_glob_pattern))
            }
        }
    }
}

/// Declared producer paths with origin-tagged shell-glob claims (issue #1668).
///
/// Ordinary `output` entries are literal file paths, even when the filename
/// contains glob metacharacters (`data?.txt`, `data[1].txt`). Only
/// `protected_output` declarations opt into shell-glob semantics; those glob
/// patterns are recorded in [`Self::glob_patterns`] separately from the
/// literal paths in [`Self::paths`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProducedPaths {
    /// Every declared path/pattern string verbatim (config-expanded).
    pub paths: HashSet<String>,
    /// Subset of [`Self::paths`] that comes from glob-shaped
    /// `protected_output` declarations and may match other paths as a shell
    /// glob.
    pub glob_patterns: HashSet<String>,
}

impl ProducedPaths {
    /// Insert an ordinary literal output path.
    pub fn insert_literal(&mut self, path: String) {
        self.paths.insert(path);
    }

    /// Insert a `protected_output` declaration, tagging it as a glob pattern
    /// only when it contains glob metacharacters.
    pub fn insert_protected(&mut self, path: String) {
        if has_glob_chars(&path) {
            self.glob_patterns.insert(path.clone());
        }
        self.paths.insert(path);
    }

    /// Merge another produced set into this one.
    pub fn extend(&mut self, other: &Self) {
        self.paths.extend(other.paths.iter().cloned());
        self.glob_patterns
            .extend(other.glob_patterns.iter().cloned());
    }

    /// Whether the set declares no paths.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
}

/// Whether any path in `produced` satisfies the concrete `input`.
///
/// Exact path matches always count. A glob input (`mapped/*.bam`) is matched
/// against produced paths with the DAG's own glob matcher (issue #1667);
/// ordinary produced paths are always literal strings. A directory input — a
/// declared [`FilePatterns::Dir`] input, or a plain path
/// `looks_like_directory` recognizes (trailing `/`, extensionless, …) — is
/// also satisfied by any produced path strictly under the directory, matching
/// the declared filter when present (an invalid filter matches nothing). This
/// is the same matcher the DAG uses to infer edges, so a produced directory is
/// never reported as a missing source and a truly unproduced one still is.
///
/// This raw-string entry point cannot tell a `protected_output` shell glob
/// from a literal filename containing glob characters; it treats every entry
/// literally. Use [`input_is_produced_paths`] with a [`ProducedPaths`] set to
/// honor protected glob claims.
#[must_use]
pub fn input_is_produced(produced: &HashSet<String>, input: &str, kind: InputPathKind) -> bool {
    input_is_produced_excluding(produced, input, kind, None)
}

/// [`input_is_produced`] with the consuming rule's producer-exclusive own
/// produced paths excluded from directory matches.
///
/// Exact path membership keeps the historical semantics (self-output exact
/// matches still count), while a directory input is not satisfied by the
/// consumer's own outputs under it: a write-back rule reading `qc/` and
/// writing `qc/report.txt` must not look like it is produced by an upstream
/// rule. `excluded_outputs` must contain only outputs that NO other producer
/// declares (see [`crate::readiness::exclusive_outputs_by_producer`]): when
/// an upstream rule emits the same path, the shared output must remain in
/// `produced` and satisfy the directory input. Pass `None` when no rule
/// context exists.
///
/// As with [`input_is_produced`], every entry is a literal path; use
/// [`input_is_produced_excluding_paths`] to include protected glob claims.
#[must_use]
pub fn input_is_produced_excluding(
    produced: &HashSet<String>,
    input: &str,
    kind: InputPathKind,
    excluded_outputs: Option<&HashSet<String>>,
) -> bool {
    input_is_produced_excluding_impl(produced, None, input, kind, excluded_outputs)
}

/// Whether any declared path in `produced` satisfies `input`, honoring
/// origin-tagged `protected_output` shell globs (issue #1668). Ordinary
/// output paths with glob metacharacters remain literal.
#[must_use]
pub fn input_is_produced_paths(produced: &ProducedPaths, input: &str, kind: InputPathKind) -> bool {
    input_is_produced_excluding_paths(produced, input, kind, None)
}

/// [`input_is_produced_paths`] with the consuming rule's producer-exclusive
/// own produced paths excluded from non-exact matches.
#[must_use]
pub fn input_is_produced_excluding_paths(
    produced: &ProducedPaths,
    input: &str,
    kind: InputPathKind,
    excluded_outputs: Option<&HashSet<String>>,
) -> bool {
    input_is_produced_excluding_impl(
        &produced.paths,
        Some(&produced.glob_patterns),
        input,
        kind,
        excluded_outputs,
    )
}

/// Raw-set variant for callers that track declared paths and protected glob
/// claims separately; ordinary paths stay literal unless they are in
/// `glob_patterns`.
#[must_use]
pub fn input_is_produced_excluding_claims(
    produced: &HashSet<String>,
    glob_patterns: &HashSet<String>,
    input: &str,
    kind: InputPathKind,
    excluded_outputs: Option<&HashSet<String>>,
) -> bool {
    input_is_produced_excluding_impl(produced, Some(glob_patterns), input, kind, excluded_outputs)
}

fn input_is_produced_excluding_impl(
    produced: &HashSet<String>,
    glob_patterns: Option<&HashSet<String>>,
    input: &str,
    kind: InputPathKind,
    excluded_outputs: Option<&HashSet<String>>,
) -> bool {
    let compiled = CompiledInput::new(input, &kind);
    if compiled.empty || !compiled.filter_valid {
        return false;
    }
    if !compiled.input_is_glob && !compiled.relative_root_input && produced.contains(input) {
        return true;
    }
    if compiled.is_exact_path() && glob_patterns.is_none_or(HashSet::is_empty) {
        // The exact path was looked up above and nothing else can match.
        return false;
    }
    produced.iter().any(|output| {
        !excluded_outputs.is_some_and(|excluded| excluded.contains(output))
            && compiled.matches(
                output,
                glob_patterns.is_some_and(|patterns| patterns.contains(output)),
            )
    })
}

/// Sanitize a stage name into a safe nf-metro/Mermaid identifier (line ID or
/// section ID): non-alphanumeric characters become underscores.
/// Make a metro id unique within one export.
///
/// [`sanitize_metro_id`] is not injective — `de-analysis` and
/// `de_analysis` both map to `de_analysis` — and nf-metro keeps the first
/// declaration of an id, silently dropping the rest. Suffix collisions
/// `_2`, `_3`, … so no line or section is lost (custom stage tags make
/// punctuation-pair collisions reachable).
fn unique_metro_id(base: &str, taken: &mut HashSet<String>) -> String {
    let mut id = base.to_string();
    let mut k = 2;
    while !taken.insert(id.clone()) {
        id = format!("{base}_{k}");
        k += 1;
    }
    id
}

/// Emit one `%%metro line:` definition per stage, in order.
///
/// Shared by both metro tiers (their colour and id assignment must never
/// diverge): colours go through [`crate::stage::metro_line_color`] so
/// custom lanes never share a colour on one map; ids deduplicate as
/// [`unique_metro_id`]. The returned `stage → id` map lets edge labels
/// reuse exactly the declared ids.
fn emit_metro_line_defs<'a>(
    out: &mut String,
    stages: &'a [String],
    used_colors: &mut HashSet<&'static str>,
    taken_ids: &mut HashSet<String>,
) -> HashMap<&'a str, String> {
    // Custom lanes avoid the canonical palette hues on this map: a custom
    // "rename" line next to canonical "Reporting" yellow was near
    // indistinguishable (live: community ampliseq).
    let avoid: HashSet<&'static str> = stages
        .iter()
        .filter(|s| crate::stage::is_canonical_stage(s))
        .map(|s| crate::stage::stage_color(s))
        .chain(crate::stage::EXTRA_NEAR_CANONICAL.iter().copied())
        .collect();
    let mut line_ids: HashMap<&str, String> = HashMap::new();
    for stage in stages {
        let color = crate::stage::metro_line_color(stage, used_colors, &avoid);
        let id = unique_metro_id(&sanitize_metro_id(stage), taken_ids);
        line_ids.insert(stage, id.clone());
        out.push_str(&format!(
            "%%metro line: {} | {} | {}\n",
            id,
            sanitize_mermaid_text(&crate::stage::stage_display(stage)),
            color,
        ));
    }
    line_ids
}

/// Mermaid keywords that cannot be used as a `subgraph` id — `subgraph end
/// [...]` terminates the diagram at that line, the others collide with
/// declaration syntax.
const MERMAID_RESERVED_IDS: [&str; 10] = [
    "end",
    "graph",
    "subgraph",
    "flowchart",
    "direction",
    "click",
    "style",
    "class",
    "classdef",
    "linkstyle",
];

fn sanitize_metro_id(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    // Mermaid ids must not start with a digit (module file stems like
    // "01_preprocessing" do), be empty (a section with no usable
    // characters), or collide with a Mermaid keyword (a section named
    // `end` closes the subgraph it was meant to open).
    if out.is_empty() {
        out = "stage".to_string();
    } else if out.chars().next().is_some_and(|c| c.is_ascii_digit())
        || MERMAID_RESERVED_IDS.contains(&out.as_str())
    {
        out = format!("s_{out}");
    }
    out
}

/// Section title for a `subgraph <id> [<title>]` line: never empty — an
/// empty title emits `subgraph stage []`, which Mermaid rejects — and
/// meta-characters go through [`sanitize_mermaid_text`].
fn metro_section_title(display: &str, id: &str) -> String {
    let sanitized = sanitize_mermaid_text(display);
    if sanitized.trim().is_empty() {
        id.to_string()
    } else {
        sanitized
    }
}

/// Sanitize text that appears inside a Mermaid quoted node label
/// (`["text"]`). Replaces syntax meta-characters with safe, readable
/// alternatives so output renders reliably in both standard Mermaid and
/// nf-metro (which does not unescape HTML entities).
fn sanitize_mermaid_label(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '"' => '\'',
            '[' => '(',
            ']' => ')',
            '|' => '/',
            '\n' | '\r' => ' ',
            c => c,
        })
        .collect()
}

/// Station label for the metro map: strip the `module::` namespace prefix —
/// the section already names the group, so "alignment::star_align" reads
/// "star_align" (nf-core transit-map labels are short process names).
fn metro_station_label(name: &str) -> &str {
    name.split_once("::").map_or(name, |(_, rest)| rest)
}

/// Sanitize text that appears in metro `%%metro line` directives or
/// `subgraph` titles. Brackets are stripped to spaces because subgraph
/// titles do not tolerate parentheses, while pipes are replaced with
/// slashes so the field separators stay intact.
fn sanitize_mermaid_text(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '"' => '\'',
            '[' | ']' => ' ',
            '|' => '/',
            '\n' | '\r' => ' ',
            c => c,
        })
        .collect()
}

/// Complexity metrics for a workflow DAG.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DagMetrics {
    /// Total number of rules (nodes).
    pub node_count: usize,
    /// Total number of dependencies (edges).
    pub edge_count: usize,
    /// Maximum depth of the DAG (longest path from root to leaf).
    pub max_depth: usize,
    /// Maximum width (max rules at any single depth level).
    pub max_width: usize,
    /// Length of the critical path (longest chain of dependencies).
    pub critical_path_length: usize,
    /// Number of independent parallel groups.
    pub parallel_group_count: usize,
}

impl std::fmt::Display for DagMetrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "DAG metrics: depth={}, width={}, critical_path={}",
            self.max_depth, self.max_width, self.critical_path_length
        )
    }
}

impl WorkflowDag {
    /// Compute complexity metrics for the DAG.
    #[must_use = "computing metrics returns a Result that must be used"]
    pub fn metrics(&self) -> Result<DagMetrics> {
        let groups = self.parallel_groups()?;
        let max_width = groups.iter().map(|g| g.len()).max().unwrap_or(0);
        let max_depth = groups.len();

        // Critical path = longest chain = max_depth (in a DAG grouped by levels)
        let critical_path_length = max_depth;

        Ok(DagMetrics {
            node_count: self.node_count(),
            edge_count: self.edge_count(),
            max_depth,
            max_width,
            critical_path_length,
            parallel_group_count: groups.len(),
        })
    }

    /// Export the DAG in enhanced DOT format with parallel execution groups
    /// shown as ranked subgraph clusters.
    ///
    /// This produces more visually informative output than [`Self::to_dot()`], with:
    /// - Nodes grouped by execution level (parallel groups)
    /// - Styled nodes with shape and color
    /// - Edge labels omitted for cleanliness
    pub fn to_dot_clustered(&self) -> Result<String> {
        let groups = self.parallel_groups()?;
        let mut dot = String::from("digraph workflow {\n");
        dot.push_str("  rankdir=TB;\n");
        dot.push_str("  node [shape=box, style=\"rounded,filled\", fillcolor=\"#e8f0fe\", fontname=\"Helvetica\"];\n");
        dot.push_str("  edge [color=\"#666666\"];\n\n");

        for (i, group) in groups.iter().enumerate() {
            dot.push_str(&format!("  subgraph cluster_{} {{\n", i));
            dot.push_str(&format!("    label = \"Level {}\";\n", i));
            dot.push_str("    style = dashed;\n");
            dot.push_str("    color = \"#cccccc\";\n");
            for name in group {
                // `{:?}` escapes quotes and backslashes the way `to_dot`
                // does — `--expanded` names concatenate arbitrary scatter
                // values, so a raw `"` would end the DOT string early.
                dot.push_str(&format!("    {:?};\n", name));
            }
            dot.push_str("  }\n\n");
        }

        // Add edges
        for edge in self.graph.edge_indices() {
            if let Some((src, dst)) = self.graph.edge_endpoints(edge) {
                dot.push_str(&format!(
                    "  {:?} -> {:?};\n",
                    self.graph[src].name, self.graph[dst].name
                ));
            }
        }

        dot.push_str("}\n");
        Ok(dot)
    }

    /// Returns the critical path — the longest chain of sequential dependencies.
    ///
    /// Every edge is weighted as one step, so this is a structural
    /// dependency-depth metric, not a wall-clock estimate: it identifies the
    /// longest rule chain, not the rules that determine total execution time.
    #[must_use = "computing critical path returns a Result that must be used"]
    pub fn critical_path(&self) -> Result<Vec<String>> {
        let order = self.topological_order()?;
        let mut depth: HashMap<NodeIndex, usize> = HashMap::new();
        let mut predecessor: HashMap<NodeIndex, Option<NodeIndex>> = HashMap::new();

        for node_data in &order {
            let node_idx = self.name_to_node[&node_data.name];
            let mut best_parent: Option<NodeIndex> = None;
            let mut best_depth: usize = 0;

            for parent in self
                .graph
                .neighbors_directed(node_idx, petgraph::Direction::Incoming)
            {
                let parent_d = depth.get(&parent).copied().unwrap_or(0) + 1;
                let parent_name = &self.graph[parent].name;
                match parent_d.cmp(&best_depth) {
                    std::cmp::Ordering::Greater => {
                        best_depth = parent_d;
                        best_parent = Some(parent);
                    }
                    std::cmp::Ordering::Equal => {
                        // Deterministic tiebreaker: prefer alphabetically first name.
                        if let Some(ref current_best) = best_parent
                            && parent_name < &self.graph[*current_best].name
                        {
                            best_parent = Some(parent);
                        }
                    }
                    std::cmp::Ordering::Less => {}
                }
            }

            depth.insert(node_idx, best_depth);
            predecessor.insert(node_idx, best_parent);
        }

        // Find the node with maximum depth. `depth` is a HashMap, so a bare
        // `max_by_key` picks an arbitrary member of a tied set per process —
        // the tiebreak is the same one the parent choice above uses
        // (alphabetically first name wins).
        let end_node = depth
            .iter()
            .map(|(&node, &node_depth)| (node_depth, node))
            .max_by(|(a_depth, a_node), (b_depth, b_node)| {
                a_depth
                    .cmp(b_depth)
                    .then_with(|| self.graph[*b_node].name.cmp(&self.graph[*a_node].name))
            })
            .map(|(_, node)| node);

        let Some(mut current) = end_node else {
            return Ok(vec![]);
        };

        // Trace back to build the critical path
        let mut path = vec![self.graph[current].name.clone()];
        while let Some(Some(prev)) = predecessor.get(&current) {
            path.push(self.graph[*prev].name.clone());
            current = *prev;
        }
        path.reverse();
        Ok(path)
    }

    /// Generate an ASCII/terminal visualization of the DAG.
    ///
    /// Produces a simple, readable graph showing:
    /// - Execution levels (parallel groups)
    /// - Dependency arrows between rules
    /// - Summary statistics
    ///
    /// This output is suitable for terminal display without requiring Graphviz.
    #[must_use = "generating ASCII graph returns a Result that must be used"]
    pub fn to_ascii(&self, color: bool) -> Result<String> {
        let groups = self.parallel_groups()?;
        let metrics = self.metrics()?;

        let mut output = String::new();

        // ANSI color codes for terminal output. Empty when the caller's
        // colour policy is off (`--no-color`, `NO_COLOR`, or a redirected
        // stdout) — the escapes used to be hardcoded, so `-o file` and pipes
        // carried raw escape bytes (audit finding).
        let (cyan, green, yellow, bold, reset) = if color {
            ("\x1b[36m", "\x1b[32m", "\x1b[33m", "\x1b[1m", "\x1b[0m")
        } else {
            ("", "", "", "", "")
        };

        // Calculate content widths for proper alignment
        let line1 = format!(
            "Workflow DAG: {}, {}",
            crate::plural(self.node_count(), "rule", "rules"),
            crate::plural(self.edge_count(), "dependency", "dependencies")
        );
        let line2 = format!(
            "Depth: {}, Width: {}, Critical path: {}",
            metrics.max_depth,
            metrics.max_width,
            crate::plural(metrics.critical_path_length, "step", "steps")
        );
        let max_content_width = std::cmp::max(line1.len(), line2.len());
        let box_width = max_content_width + 4; // 2 spaces on each side

        // Header with metrics (properly aligned)
        output.push_str(&format!(
            "{}\n",
            "┌".to_string() + &"─".repeat(box_width) + "┐"
        ));
        output.push_str(&format!(
            "│  {}{}{}{}{}  │\n",
            bold,
            cyan,
            line1,
            reset,
            " ".repeat(box_width - line1.len() - 4)
        ));
        output.push_str(&format!(
            "│  {}{}{}{}{}  │\n",
            bold,
            yellow,
            line2,
            reset,
            " ".repeat(box_width - line2.len() - 4)
        ));
        output.push_str(&format!(
            "{}\n\n",
            "└".to_string() + &"─".repeat(box_width) + "┘"
        ));

        // Draw execution levels
        for (level, rules) in groups.iter().enumerate() {
            // Level header with color
            output.push_str(&format!("{}Level {}{} ", bold, level, reset));

            // Indicate parallelism
            if rules.len() > 1 {
                output.push_str(&format!(
                    "{}(parallel: {} rules){}\n",
                    green,
                    rules.len(),
                    reset
                ));
            } else {
                output.push_str(&format!("{}(sequential){}\n", yellow, reset));
            }

            // Draw rules in this level
            for (i, rule) in rules.iter().enumerate() {
                if rules.len() > 1 && i == 0 {
                    output.push_str("┌─── ");
                } else if rules.len() > 1 && i == rules.len() - 1 {
                    output.push_str("└─── ");
                } else if rules.len() > 1 {
                    output.push_str("│─── ");
                } else {
                    output.push_str("     ");
                }

                // Get dependencies for this rule (deduplicated).
                let mut deps = self.dependencies(rule)?;
                deps.sort();
                deps.dedup();
                if deps.is_empty() {
                    output.push_str(&format!("{}{}{}\n", cyan, rule, reset));
                } else {
                    output.push_str(&format!(
                        "{}{}{} {}[depends: {}]\n",
                        cyan,
                        rule,
                        reset,
                        yellow,
                        deps.join(", ")
                    ));
                }
            }

            // Add arrow to next level if exists
            if level < groups.len() - 1 {
                output.push_str("     │\n");
                output.push_str(&format!("     {}▼{}\n", green, reset));
            }
        }

        // Footer with critical path
        let critical = self.critical_path()?;
        if critical.len() > 1 {
            output.push_str(&format!(
                "\n{}Critical path:{} {}{}{}\n",
                bold,
                reset,
                cyan,
                critical.join(&format!(" {}→{} ", green, reset)),
                reset
            ));
        }

        Ok(output)
    }

    /// Generate an indented dependency tree: one lineage per root rule,
    /// branching into its dependents, with repeated nodes marked after
    /// their first appearance so a diamond DAG stays readable.
    ///
    /// The flat numbered list this used to emit (one line per rule plus a
    /// `↓ downstream` line) was not a tree despite the format's name and
    /// help text (journey-power P9). Roots and siblings follow execution
    /// order, so the same workflow always renders identically.
    #[must_use = "generating compact ASCII graph returns a Result that must be used"]
    pub fn to_ascii_tree(&self) -> Result<String> {
        let order = self.execution_order()?;
        let rank: HashMap<String, usize> = order
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        let roots: Vec<&String> = order
            .iter()
            .filter(|name| self.dependencies(name).is_ok_and(|deps| deps.is_empty()))
            .collect();
        let mut renderer = AsciiTreeRenderer {
            dag: self,
            rank,
            expanded: HashSet::new(),
            output: String::new(),
        };
        renderer
            .output
            .push_str("Workflow Graph (dependency tree)\n");
        renderer.output.push_str(&format!(
            "{} rules, {} edges\n\n",
            self.node_count(),
            self.edge_count()
        ));
        for (i, root) in roots.iter().enumerate() {
            if i > 0 {
                renderer.output.push('\n');
            }
            renderer.render_node(root, "", true, true)?;
        }
        Ok(renderer.output)
    }
}

/// Mutable state for the recursive [`WorkflowDag::to_ascii_tree`] renderer.
struct AsciiTreeRenderer<'a> {
    dag: &'a WorkflowDag,
    /// Execution-order position per rule — the deterministic sibling order.
    rank: HashMap<String, usize>,
    /// Rules already expanded once; repeats are marked, never re-expanded.
    expanded: HashSet<String>,
    output: String,
}

impl AsciiTreeRenderer<'_> {
    fn render_node(
        &mut self,
        name: &str,
        prefix: &str,
        is_root: bool,
        is_last: bool,
    ) -> Result<()> {
        let connector = if is_root {
            ""
        } else if is_last {
            "└── "
        } else {
            "├── "
        };
        let line_prefix = if is_root { "" } else { prefix };
        if !self.expanded.insert(name.to_string()) {
            self.output
                .push_str(&format!("{line_prefix}{connector}{name} (already shown)\n"));
            return Ok(());
        }
        self.output
            .push_str(&format!("{line_prefix}{connector}{name}\n"));
        let mut children = self.dag.dependents(name)?;
        children.sort_by_key(|child| self.rank.get(child).copied().unwrap_or(usize::MAX));
        children.dedup();
        let child_prefix = if is_root {
            String::new()
        } else if is_last {
            format!("{prefix}    ")
        } else {
            format!("{prefix}│   ")
        };
        for (i, child) in children.iter().enumerate() {
            self.render_node(child, &child_prefix, false, i + 1 == children.len())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::{EnvironmentSpec, Resources};
    use std::collections::HashMap;

    fn make_rule(name: &str, inputs: Vec<&str>, outputs: Vec<&str>) -> Rule {
        Rule {
            name: name.to_string(),
            input: inputs.into_iter().map(String::from).collect(),
            output: outputs.into_iter().map(String::from).collect(),
            shell: Some(format!("echo {name}")),
            script: None,
            threads: None,
            memory: None,
            resources: Resources::default(),
            environment: EnvironmentSpec::default(),
            log: None,
            benchmark: None,
            params: HashMap::new(),
            priority: 0,
            target: false,
            group: None,
            description: None,
            ..Default::default()
        }
    }

    fn make_rule_with_depends_on(
        name: &str,
        inputs: Vec<&str>,
        outputs: Vec<&str>,
        depends_on: Vec<&str>,
    ) -> Rule {
        Rule {
            depends_on: depends_on.into_iter().map(String::from).collect(),
            ..make_rule(name, inputs, outputs)
        }
    }

    #[test]
    fn owning_module_exact_beats_prefix() {
        let members = [("fastqc", "qc"), ("fastp", "qc2"), ("trim", "trim")];
        // Exact member match wins even when another member would prefix it.
        let extended = [("fastp", "qc"), ("fastp_extra", "other")];
        assert_eq!(owning_module("fastqc", &members), Some("qc"));
        assert_eq!(owning_module("fastp", &extended), Some("qc"));
        assert_eq!(owning_module("fastp_extra", &extended), Some("other"));
    }

    #[test]
    fn owning_module_wildcard_instance_prefix() {
        let members = [("fastqc", "qc")];
        // Wildcard-expanded instances resolve through the longest `_`-boundary prefix.
        assert_eq!(owning_module("fastqc_S1", &members), Some("qc"));
        assert_eq!(owning_module("fastqc_S1_trimmed", &members), Some("qc"));
    }

    #[test]
    fn owning_module_longest_member_wins() {
        // Two members prefix the name; the longer one claims it.
        let members = [("align", "a"), ("align_stats", "b")];
        assert_eq!(owning_module("align_stats_S1", &members), Some("b"));
        assert_eq!(owning_module("align_S1", &members), Some("a"));
    }

    #[test]
    fn owning_module_no_partial_prefix_without_boundary() {
        let members = [("fastq", "qc")];
        // `fastqc` extends `fastq` without a `_` boundary — not an instance.
        assert_eq!(owning_module("fastqc", &members), None);
        // Unrelated and empty-member lists yield None.
        assert_eq!(owning_module("other", &members), None);
        assert_eq!(owning_module("anything", &[]), None);
    }

    #[test]
    fn linear_dag() {
        let rules = vec![
            make_rule("step1", vec!["input.txt"], vec!["mid.txt"]),
            make_rule("step2", vec!["mid.txt"], vec!["output.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        assert_eq!(dag.node_count(), 2);
        assert_eq!(dag.edge_count(), 1);

        let order = dag.execution_order().unwrap();
        assert_eq!(order, vec!["step1", "step2"]);
    }

    #[test]
    fn diamond_dag() {
        let rules = vec![
            make_rule("source", vec!["raw.txt"], vec!["a.txt", "b.txt"]),
            make_rule("left", vec!["a.txt"], vec!["left.txt"]),
            make_rule("right", vec!["b.txt"], vec!["right.txt"]),
            make_rule("merge", vec!["left.txt", "right.txt"], vec!["final.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        assert_eq!(dag.node_count(), 4);
        assert_eq!(dag.edge_count(), 4);

        let order = dag.execution_order().unwrap();
        // source must come first, merge must come last
        assert_eq!(order[0], "source");
        assert_eq!(order[3], "merge");
    }

    #[test]
    fn independent_rules() {
        let rules = vec![
            make_rule("a", vec!["x.txt"], vec!["a.txt"]),
            make_rule("b", vec!["y.txt"], vec!["b.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        assert_eq!(dag.node_count(), 2);
        assert_eq!(dag.edge_count(), 0);
    }

    #[test]
    fn duplicate_rule_name() {
        let rules = vec![
            make_rule("step", vec![], vec!["a.txt"]),
            make_rule("step", vec![], vec!["b.txt"]),
        ];

        let result = WorkflowDag::from_rules(&rules);
        assert!(result.is_err());
    }

    #[test]
    fn root_and_leaf_rules() {
        let rules = vec![
            make_rule("source", vec!["raw.txt"], vec!["mid.txt"]),
            make_rule("sink", vec!["mid.txt"], vec!["out.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        assert_eq!(dag.root_rules(), vec!["source"]);
        assert_eq!(dag.leaf_rules(), vec!["sink"]);
    }

    #[test]
    fn dependencies_and_dependents() {
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid.txt"]),
            make_rule("b", vec!["mid.txt"], vec!["out.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        assert_eq!(dag.dependencies("b").unwrap(), vec!["a"]);
        assert_eq!(dag.dependents("a").unwrap(), vec!["b"]);
        assert!(dag.dependencies("a").unwrap().is_empty());
        assert!(dag.dependents("b").unwrap().is_empty());
    }

    #[test]
    fn execution_order_for_targets_leaf_only() {
        // a -> b -> c; targeting "c" should return all three.
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid1.txt"]),
            make_rule("b", vec!["mid1.txt"], vec!["mid2.txt"]),
            make_rule("c", vec!["mid2.txt"], vec!["out.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let order = dag.execution_order_for_targets(&["c"]).unwrap();
        assert_eq!(order, vec!["a", "b", "c"]);
    }

    #[test]
    fn execution_order_for_targets_mid_rule() {
        // a -> b -> c; targeting "b" should return only ["a", "b"].
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid1.txt"]),
            make_rule("b", vec!["mid1.txt"], vec!["mid2.txt"]),
            make_rule("c", vec!["mid2.txt"], vec!["out.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let order = dag.execution_order_for_targets(&["b"]).unwrap();
        assert_eq!(order, vec!["a", "b"]);
    }

    #[test]
    fn execution_order_for_targets_resolves_a_declared_output_artifact() {
        // Issue #1562 / design principle 4: `--target results/x.txt` names
        // the artifact, not the rule. It must resolve to the producing rule
        // and its upstream closure — never pull in downstream consumers.
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid1.txt"]),
            make_rule("b", vec!["mid1.txt"], vec!["results/x.txt"]),
            make_rule("c", vec!["results/x.txt"], vec!["final.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let order = dag.execution_order_for_targets(&["results/x.txt"]).unwrap();
        assert_eq!(order, vec!["a", "b"]);
    }

    #[test]
    fn execution_order_for_targets_rejects_an_ambiguous_shared_output() {
        // Two rules declaring the same output make the artifact target
        // ambiguous. Returning the first producer would silently run only
        // half the work; the resolver must fail closed and name both rules.
        let rules = vec![
            make_rule("p1", vec!["in1.txt"], vec!["out/shared.txt"]),
            make_rule("p2", vec!["in2.txt"], vec!["out/shared.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        assert_eq!(dag.producers_of("out/shared.txt"), vec!["p1", "p2"]);

        let err = dag
            .execution_order_for_targets(&["out/shared.txt"])
            .expect_err("a shared output target must be ambiguous");
        match err {
            OxoFlowError::AmbiguousTarget { target, producers } => {
                assert_eq!(target, "out/shared.txt");
                assert_eq!(producers, vec!["p1", "p2"]);
            }
            other => panic!("expected AmbiguousTarget, got {other:?}"),
        }
    }

    #[test]
    fn output_pattern_template_is_not_a_concrete_target() {
        // `producer_of` keeps the pattern-aware inference view, but a raw
        // `output_pattern` template is not a declared `output` artifact and
        // must not resolve as a user-visible `--target`.
        let mut split = make_rule("split", vec![], vec![]);
        split.output_pattern = Some("results/chunks/{i}.txt".to_string());
        let dag = WorkflowDag::from_rules(&[split]).unwrap();
        assert_eq!(
            dag.producer_of("results/chunks/{i}.txt"),
            Some("split"),
            "dependency inference must still see the pattern claim"
        );
        let err = dag
            .execution_order_for_targets(&["results/chunks/{i}.txt"])
            .expect_err("a raw output_pattern template must not be a target");
        assert!(
            matches!(err, OxoFlowError::RuleNotFound { .. }),
            "expected RuleNotFound, got {err:?}"
        );
    }

    #[test]
    fn execution_order_for_targets_multiple() {
        // Diamond: source -> left, source -> right -> merge
        // Targeting ["left", "right"] should include source + left + right (not merge).
        let rules = vec![
            make_rule("source", vec!["raw.txt"], vec!["a.txt", "b.txt"]),
            make_rule("left", vec!["a.txt"], vec!["left.txt"]),
            make_rule("right", vec!["b.txt"], vec!["right.txt"]),
            make_rule("merge", vec!["left.txt", "right.txt"], vec!["final.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let order = dag.execution_order_for_targets(&["left", "right"]).unwrap();
        assert!(order.contains(&"source".to_string()));
        assert!(order.contains(&"left".to_string()));
        assert!(order.contains(&"right".to_string()));
        assert!(!order.contains(&"merge".to_string()));
        // source must come before left and right
        let source_pos = order.iter().position(|s| s == "source").unwrap();
        let left_pos = order.iter().position(|s| s == "left").unwrap();
        let right_pos = order.iter().position(|s| s == "right").unwrap();
        assert!(source_pos < left_pos);
        assert!(source_pos < right_pos);
    }

    #[test]
    fn execution_order_for_targets_empty_returns_all() {
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid.txt"]),
            make_rule("b", vec!["mid.txt"], vec!["out.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let full = dag.execution_order().unwrap();
        let targeted = dag.execution_order_for_targets(&[]).unwrap();
        assert_eq!(full, targeted);
    }

    #[test]
    fn execution_order_for_targets_unknown_target() {
        let rules = vec![make_rule("a", vec![], vec!["out.txt"])];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let result = dag.execution_order_for_targets(&["nonexistent"]);
        assert!(result.is_err());
    }

    #[test]
    fn execution_order_for_targets_skipping_prunes_when_false_producers() {
        // Issue #247: the closure traverses the INSTANTIATED DAG — a
        // when-false producer is pruned, its upstream (which only feeds
        // it) is not pulled in, and consumers of the pruned variant's
        // output are dead too (their input can never exist).
        //
        // raw -> source -> a.txt -> trim_star (when-false) -.
        //                \-> b.txt -> trim_hisat (when-true) --> merge
        let rules = vec![
            make_rule("raw", vec!["in.txt"], vec!["src.txt"]),
            make_rule("source", vec!["src.txt"], vec!["a.txt", "b.txt"]),
            make_rule("trim_star", vec!["a.txt"], vec!["ts.txt"]),
            make_rule("trim_hisat", vec!["b.txt"], vec!["th.txt"]),
            make_rule("merge", vec!["ts.txt", "th.txt"], vec!["final.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mut skip = std::collections::HashSet::new();
        skip.insert("trim_star".to_string());

        // Targeting the surviving variant's chain: raw -> source ->
        // trim_hisat, nothing from the dead branch.
        let (order, skipped_targets) = dag
            .execution_order_for_targets_skipping(&["trim_hisat"], &skip)
            .unwrap();
        assert!(skipped_targets.is_empty());
        assert!(!order.contains(&"trim_star".to_string()), "{order:?}");
        assert!(order.contains(&"trim_hisat".to_string()), "{order:?}");
        assert!(order.contains(&"source".to_string()), "{order:?}");
        assert!(order.contains(&"raw".to_string()), "{order:?}");

        // Targeting merge (reads BOTH variants' outputs): the star branch
        // is dead, so merge can never receive its ts.txt input — it is
        // dead-propagated and reported as a skipped target.
        let (order, skipped_targets) = dag
            .execution_order_for_targets_skipping(&["merge"], &skip)
            .unwrap();
        assert_eq!(skipped_targets, vec!["merge".to_string()]);
        assert!(order.is_empty(), "merge cannot run without ts.txt");
    }

    #[test]
    fn execution_order_for_targets_skipping_reports_when_false_target() {
        // A target that names a never-executing variant is reported (not
        // silently planned) and excluded together with its upstream.
        let rules = vec![
            make_rule("raw", vec!["in.txt"], vec!["src.txt"]),
            make_rule("trim_star", vec!["src.txt"], vec!["ts.txt"]),
            make_rule("trim_hisat", vec!["src.txt"], vec!["th.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mut skip = std::collections::HashSet::new();
        skip.insert("trim_star".to_string());

        let (order, skipped_targets) = dag
            .execution_order_for_targets_skipping(&["trim_star"], &skip)
            .unwrap();
        assert_eq!(skipped_targets, vec!["trim_star".to_string()]);
        assert!(order.is_empty(), "only the skipped target was requested");

        // A prefix that matches both variants keeps only the survivor.
        let (order, skipped_targets) = dag
            .execution_order_for_targets_skipping(&["trim"], &skip)
            .unwrap();
        assert_eq!(skipped_targets, vec!["trim_star".to_string()]);
        assert!(order.contains(&"trim_hisat".to_string()));
        assert!(order.contains(&"raw".to_string()));
        assert!(!order.contains(&"trim_star".to_string()));
    }

    #[test]
    fn execution_order_for_targets_skipping_depends_on_union_does_not_kill_consumer() {
        // Issue #340: depends_on is a conservative union of mutually
        // exclusive variants (eager's `malt` lists all four
        // samtools_filter_* rules plus the optional complexity filter while
        // reading the unmapped FASTQs through expand_inputs). With one
        // mapper configured, the pruned variants are depends_on-only
        // parents — they never gate malt's dataflow, so malt must survive.
        let rules = vec![
            make_rule("bwa", vec!["reads"], vec!["unmapped.fq.gz"]),
            make_rule("bwa_variant", vec!["reads"], vec!["unmapped.fq.gz"]),
            make_rule("complexity", vec!["unmapped.fq.gz"], vec!["clean.fq.gz"]),
            make_rule_with_depends_on(
                "malt",
                vec!["unmapped.fq.gz"],
                vec!["malt.log"],
                vec!["bwa", "bwa_variant", "complexity"],
            ),
        ];
        // bwa is the configured mapper; the other three parents are
        // when-gated false under that configuration.
        let skip =
            std::collections::HashSet::from(["bwa_variant".to_string(), "complexity".to_string()]);
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        // A depends_on-only parent being pruned must not kill the consumer.
        let (order, skipped_targets) = dag
            .execution_order_for_targets_skipping(&["malt"], &skip)
            .unwrap();
        assert!(
            skipped_targets.is_empty(),
            "malt is reachable — its producer (bwa) is alive; got {skipped_targets:?}"
        );
        assert!(order.contains(&"malt".to_string()), "{order:?}");
        assert!(order.contains(&"bwa".to_string()), "{order:?}");
        assert!(!order.contains(&"bwa_variant".to_string()), "{order:?}");
        assert!(!order.contains(&"complexity".to_string()), "{order:?}");
    }

    #[test]
    fn execution_order_for_targets_skipping_multi_producer_or_semantics() {
        // Issue #340 (samtools_filter_bwaaln shape): two rules declare the
        // same output; the consumer's input is satisfied by ANY alive
        // producer. Pruning one must not dead-propagate through the shared
        // output when the other still runs.
        let rules = vec![
            make_rule("bwa_aln", vec!["reads"], vec!["mapped.bam"]),
            make_rule("indexinputbam", vec!["bam"], vec!["mapped.bam"]),
            make_rule("filter", vec!["mapped.bam"], vec!["filtered.bam"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let skip = std::collections::HashSet::from(["indexinputbam".to_string()]);
        let (order, skipped_targets) = dag
            .execution_order_for_targets_skipping(&["filter"], &skip)
            .unwrap();
        assert!(
            skipped_targets.is_empty(),
            "filter's input has a live producer (bwa_aln); got {skipped_targets:?}"
        );
        assert!(order.contains(&"bwa_aln".to_string()), "{order:?}");
        assert!(order.contains(&"filter".to_string()), "{order:?}");
    }

    #[test]
    fn execution_order_for_targets_skipping_prebuilt_inputs_survive_when_false_producer() {
        // Pre-built inputs (atacseq `ref::bwa_index` shape, live finding):
        // a when-false reference-build rule declares outputs
        // `{config.bwa_index}.amb/.ann/...` which config-expand to exactly
        // the paths of the pre-built index files bwa_mem reads. Exact-
        // template match records the when-false rule as the SOLE producer,
        // so the old propagation killed bwa_mem and everything downstream —
        // even though the run reads the pre-built files from disk and would
        // succeed. With an existence predicate anchored in the run workdir,
        // the group is satisfiable and the consumer survives.
        let config_values: HashMap<String, String> = HashMap::from([(
            "config.bwa_index".to_string(),
            "refs/genome/bwa/index".to_string(),
        )]);
        let rules = vec![
            make_rule(
                "bwa_index",
                vec![],
                vec![
                    "{config.bwa_index}.amb",
                    "{config.bwa_index}.ann",
                    "{config.bwa_index}.bwt",
                    "{config.bwa_index}.pac",
                    "{config.bwa_index}.sa",
                ],
            ),
            make_rule(
                "bwa_mem",
                vec![
                    "{config.bwa_index}.amb",
                    "{config.bwa_index}.ann",
                    "{config.bwa_index}.bwt",
                    "{config.bwa_index}.pac",
                    "{config.bwa_index}.sa",
                    "sample.r1.fq.gz",
                ],
                vec!["sample.bam"],
            ),
            make_rule("qcer", vec!["sample.r1.fq.gz"], vec!["qc.html"]),
        ];
        let dag = WorkflowDag::from_rules_with_config(&rules, &config_values).unwrap();

        let skip = std::collections::HashSet::from(["bwa_index".to_string()]);

        // Without an existence check (the plain method): bwa_mem is pruned —
        // the historic semantics are preserved.
        let (order, _) = dag
            .execution_order_for_targets_skipping(&["bwa_mem"], &skip)
            .unwrap();
        assert!(
            !order.contains(&"bwa_mem".to_string()),
            "plain method must keep the kill: {order:?}"
        );

        // With a workdir-anchored existence check: the index files exist on
        // disk, so the consumer stays in the plan. The pruned producer's own
        // upstream is not pulled in (bwa_index has none here anyway).
        let (order, skipped) = dag
            .execution_order_for_targets_skipping_with_source_check(&["bwa_mem"], &skip, &|path| {
                path.starts_with("refs/")
            })
            .unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        assert!(order.contains(&"bwa_mem".to_string()), "{order:?}");
        assert!(!order.contains(&"bwa_index".to_string()), "{order:?}");

        // Missing pre-built files: the kill returns (the executor would
        // indeed fail on the missing file).
        let (order, skipped) = dag
            .execution_order_for_targets_skipping_with_source_check(&["bwa_mem"], &skip, &|_| false)
            .unwrap();
        assert_eq!(skipped, vec!["bwa_mem".to_string()]);
        assert!(order.is_empty());
    }

    #[test]
    fn execution_order_for_targets_skipping_optional_any_survives_when_false_producer() {
        // `optional = "any"` rules (varlociraptor
        // regions::filter_group_regions_expanded shape, live finding): the
        // sole producer of one input is when-gated false, but the rule runs
        // as long as ANY declared input exists — the executor runtime-skips
        // it ("optional inputs missing") only when none do. Plan-time
        // pruning here killed the rule AND every downstream consumer,
        // silently dropping the whole calling arm from the execution set.
        let mut consumer = make_rule(
            "filter_regions",
            vec!["target_regions.bed", "sample.recal.bam"],
            vec!["filtered.bed"],
        );
        consumer.optional = crate::rule::OptionalMode::Any;
        let rules = vec![
            make_rule("gated_producer", vec![], vec!["target_regions.bed"]),
            make_rule("mapper", vec!["sample.r1.fq.gz"], vec!["sample.recal.bam"]),
            consumer,
            make_rule("reporter", vec!["filtered.bed"], vec!["report.html"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let skip = std::collections::HashSet::from(["gated_producer".to_string()]);

        // The any-mode consumer and its whole downstream stay scheduled; the
        // when-false producer stays pruned. The executor runs the consumer
        // (sample.recal.bam exists via mapper) or runtime-skips it if no
        // input exists — either way the decision belongs to the executor.
        let (order, skipped) = dag
            .execution_order_for_targets_skipping(&["reporter"], &skip)
            .unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        for expected in ["mapper", "filter_regions", "reporter"] {
            assert!(
                order.contains(&expected.to_string()),
                "missing {expected}: {order:?}"
            );
        }
        assert!(!order.contains(&"gated_producer".to_string()), "{order:?}");
    }

    #[test]
    fn baked_expand_inputs_literals_do_not_gate_pruning() {
        // The real #1378 shape: plan expansion bakes `expand_inputs` results
        // into `rule.input` (and records provenance in
        // `expand_inputs_baked`). One baked channel belongs to an unselected
        // aligner whose instances are when-skipped; the consumer must still
        // run with the remaining (possibly empty) channel.
        let mut consumer = make_rule(
            "multiqc",
            vec![
                "custom.tsv",
                "results/star/log/S1.bowtie2.log",
                "results/star/log/S2.bowtie2.log",
            ],
            vec!["report.html"],
        );
        consumer.expand_inputs_baked = std::collections::BTreeSet::from([
            "results/star/log/S1.bowtie2.log".to_string(),
            "results/star/log/S2.bowtie2.log".to_string(),
        ]);
        let rules = vec![
            make_rule("custom", vec!["assets.yml"], vec!["custom.tsv"]),
            make_rule(
                "bowtie2_s1",
                vec!["reads1.fq"],
                vec!["results/star/log/S1.bowtie2.log"],
            ),
            make_rule(
                "bowtie2_s2",
                vec!["reads2.fq"],
                vec!["results/star/log/S2.bowtie2.log"],
            ),
            consumer,
            make_rule("reporter", vec!["report.html"], vec!["report.pdf"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let skip =
            std::collections::HashSet::from(["bowtie2_s1".to_string(), "bowtie2_s2".to_string()]);

        let (order, pruned) = dag
            .execution_order_for_targets_skipping_with_source_check(&[], &skip, &|_| false)
            .unwrap();
        assert!(
            order.contains(&"multiqc".to_string()) && order.contains(&"reporter".to_string()),
            "baked gathers must not prune the consumer: order={order:?} pruned={pruned:?}"
        );

        // A genuinely HARD input with only pruned producers still prunes.
        let mut hard = make_rule(
            "hard_consumer",
            vec!["results/star/log/S1.bowtie2.log"],
            vec!["hard.txt"],
        );
        hard.expand_inputs_baked.clear();
        let rules = vec![
            make_rule(
                "bowtie2_s1",
                vec!["reads1.fq"],
                vec!["results/star/log/S1.bowtie2.log"],
            ),
            hard,
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let (order, pruned) = dag
            .execution_order_for_targets_skipping_with_source_check(
                &[],
                &std::collections::HashSet::from(["bowtie2_s1".to_string()]),
                &|_| false,
            )
            .unwrap();
        assert!(!order.contains(&"hard_consumer".to_string()), "{order:?}");
        assert!(pruned.contains(&"hard_consumer".to_string()), "{pruned:?}");
    }

    #[test]
    fn expand_inputs_channel_of_skipped_variant_never_prunes_consumer() {
        // Issue #1378 (oxo-flow-rnaseq regression): an aggregator lists an
        // unselected aligner's log channel in `expand_inputs`. That variant
        // is when-gated false, so its template pattern has no surviving
        // producer — but the pattern is a GATHER, and its empty expansion is
        // legitimate. Only the hard `input` list may gate the consumer.
        let mut consumer = make_rule(
            "multiqc",
            vec!["custom_content.tsv"],
            vec!["multiqc/report.html"],
        );
        consumer.expand_inputs.push(crate::rule::ExpandConfig {
            pattern: "{out}/bowtie2/log/{sample}.bowtie2.log".to_string(),
            variables: HashMap::new(),
        });
        let rules = vec![
            make_rule("custom", vec!["assets.yml"], vec!["custom_content.tsv"]),
            make_rule(
                "star",
                vec!["reads.fq"],
                vec!["{out}/star/log/s.Log.final.out"],
            ),
            make_rule(
                "bowtie2",
                vec!["reads.fq"],
                vec!["{out}/bowtie2/log/s.bowtie2.log"],
            ),
            consumer,
            make_rule("reporter", vec!["multiqc/report.html"], vec!["report.pdf"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let skip = std::collections::HashSet::from(["bowtie2".to_string()]);

        // Full run: the gated variant leaves the plan, the gather consumer
        // and its downstream stay.
        let (order, pruned) = dag
            .execution_order_for_targets_skipping_with_source_check(&[], &skip, &|_| false)
            .unwrap();
        for expected in ["custom", "star", "multiqc", "reporter"] {
            assert!(
                order.contains(&expected.to_string()),
                "missing {expected}: order={order:?} pruned={pruned:?}"
            );
        }
        assert!(!pruned.contains(&"multiqc".to_string()), "{pruned:?}");

        // Targeted run through the reporter keeps the same liveliness. `star`
        // is not an ancestor of the reporter (its output feeds no referenced
        // channel), so only the selected chain appears.
        let (order, pruned) = dag
            .execution_order_for_targets_skipping(&["reporter"], &skip)
            .unwrap();
        assert!(pruned.is_empty(), "{pruned:?}");
        for expected in ["custom", "multiqc", "reporter"] {
            assert!(
                order.contains(&expected.to_string()),
                "missing {expected}: {order:?}"
            );
        }
    }

    #[test]
    fn execution_order_full_run_prunes_dead_consumers_of_skipped_rules() {
        // Issue #882/#883, full-run branch: with NO targets the closure
        // would normally be "every node", so when-gated skips never
        // propagated. A consumer whose sole producer group is entirely
        // when-gated false (baked expand_inputs literals of pruned pair
        // instances) must be pruned from the full-run plan instead of
        // failing at runtime on the absent file.
        let rules = vec![
            make_rule(
                "fit_purity_P1",
                vec!["raw/P1.txt"],
                vec!["ascat/P1/purity.tsv"],
            ),
            make_rule(
                "fit_purity_P2",
                vec!["raw/P2.txt"],
                vec!["ascat/P2/purity.tsv"],
            ),
            make_rule(
                "ascat_cohort",
                vec!["ascat/P1/purity.tsv", "ascat/P2/purity.tsv"],
                vec!["cohort/summary.tsv"],
            ),
            make_rule("reporter", vec!["cohort/summary.tsv"], vec!["report.html"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let skip = std::collections::HashSet::from(["fit_purity_P2".to_string()]);

        // Full run (empty targets): P2's instance is when-gated false, so
        // ascat_cohort can never receive ascat/P2/purity.tsv — it and its
        // downstream reporter are dead and must leave the plan. The
        // when-false seed itself STAYS in the order: the executor
        // evaluates its `when` and counts the skip exactly once ("count
        // skips once" contract). The surviving producer instance stays.
        let (order, pruned_names) = dag
            .execution_order_for_targets_skipping_with_source_check(&[], &skip, &|_| false)
            .unwrap();
        assert!(order.contains(&"fit_purity_P1".to_string()), "{order:?}");
        assert!(order.contains(&"fit_purity_P2".to_string()), "{order:?}");
        assert!(!order.contains(&"ascat_cohort".to_string()), "{order:?}");
        assert!(!order.contains(&"reporter".to_string()), "{order:?}");
        // The second element carries the NEWLY-pruned consumers (not the
        // seeds) so callers narrate the plan change via the "unreachable"
        // note — the executor still owns the skip count for the seeds.
        assert_eq!(pruned_names, vec!["ascat_cohort", "reporter"]);
        assert!(!pruned_names.contains(&"fit_purity_P2".to_string()));

        // With the P2 output pre-built on disk the consumer is satisfiable
        // and must stay in the plan (same existence semantics as the
        // targeted branch); the seed still stays as an executor skip.
        let (order, pruned_names) = dag
            .execution_order_for_targets_skipping_with_source_check(&[], &skip, &|path| {
                path == "ascat/P2/purity.tsv"
            })
            .unwrap();
        assert!(order.contains(&"ascat_cohort".to_string()), "{order:?}");
        assert!(order.contains(&"reporter".to_string()), "{order:?}");
        assert!(order.contains(&"fit_purity_P2".to_string()), "{order:?}");
        // Satisfied by the pre-built file, no consumer died this time.
        assert!(pruned_names.is_empty(), "{pruned_names:?}");
    }

    #[test]
    fn dot_export() {
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid.txt"]),
            make_rule("b", vec!["mid.txt"], vec!["out.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let dot = dag.to_dot();
        assert!(dot.contains("digraph"));
        // Node labels should use the rule name, not the Rust Debug representation.
        assert!(dot.contains("\"a\"") || dot.contains("label = \"a\""));
        assert!(
            !dot.contains("DagNode"),
            "DOT output should not contain Rust struct names"
        );
        assert!(
            !dot.contains("rule_index"),
            "DOT output should not expose internal fields"
        );
    }

    #[test]
    fn rule_not_found() {
        let rules = vec![make_rule("a", vec![], vec!["out.txt"])];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        assert!(dag.dependencies("nonexistent").is_err());
    }

    #[test]
    fn rule_not_found_error_still_names_available_rules() {
        // The OPT-03 (issue #1520) hot-path fix made the `RuleNotFound`
        // variant construction lazy (`ok_or_else`): the scheduler's per-round
        // `ready_rules` query calls `dependencies()` once per pending rule,
        // and the eager form cloned EVERY rule name on every SUCCESSFUL call
        // (the measured quadratic engine cost). This pins the error path the
        // laziness must preserve: the diagnostic still lists the full rule
        // set when a query genuinely misses.
        let rules = vec![
            make_rule("alpha", vec![], vec!["a.txt"]),
            make_rule("beta", vec!["a.txt"], vec!["b.txt"]),
            make_rule("gamma", vec!["b.txt"], vec!["g.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        for query in ["dependencies", "dependents", "transitive_dependents"] {
            let err = match query {
                "dependencies" => dag.dependencies("missing"),
                "dependents" => dag.dependents("missing"),
                _ => dag.transitive_dependents("missing"),
            }
            .unwrap_err();
            let message = err.to_string();
            // The laziness must not degrade the diagnostic: the message must
            // still name the MISSING rule itself, not only the available set.
            assert!(
                message.contains("missing"),
                "{query} error must name the queried rule 'missing': {message}"
            );
            for name in ["alpha", "beta", "gamma"] {
                assert!(
                    message.contains(name),
                    "{query} error must list available rule '{name}': {message}"
                );
            }
        }
    }

    #[test]
    fn parallel_groups_linear() {
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid1.txt"]),
            make_rule("b", vec!["mid1.txt"], vec!["mid2.txt"]),
            make_rule("c", vec!["mid2.txt"], vec!["out.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let groups = dag.parallel_groups().unwrap();
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0], vec!["a"]);
        assert_eq!(groups[1], vec!["b"]);
        assert_eq!(groups[2], vec!["c"]);
    }

    #[test]
    fn parallel_groups_diamond() {
        let rules = vec![
            make_rule("source", vec!["raw.txt"], vec!["a.txt", "b.txt"]),
            make_rule("left", vec!["a.txt"], vec!["left.txt"]),
            make_rule("right", vec!["b.txt"], vec!["right.txt"]),
            make_rule("merge", vec!["left.txt", "right.txt"], vec!["final.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let groups = dag.parallel_groups().unwrap();
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0], vec!["source"]);
        assert_eq!(groups[1], vec!["left", "right"]);
        assert_eq!(groups[2], vec!["merge"]);
    }

    #[test]
    fn parallel_groups_independent() {
        let rules = vec![
            make_rule("a", vec!["x.txt"], vec!["a.txt"]),
            make_rule("b", vec!["y.txt"], vec!["b.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let groups = dag.parallel_groups().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0], vec!["a", "b"]);
    }

    #[test]
    fn dag_metrics_linear() {
        let rules = vec![
            make_rule("a", vec![], vec!["a.txt"]),
            make_rule("b", vec!["a.txt"], vec!["b.txt"]),
            make_rule("c", vec!["b.txt"], vec!["c.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let m = dag.metrics().unwrap();
        assert_eq!(m.node_count, 3);
        assert_eq!(m.max_depth, 3);
        assert_eq!(m.max_width, 1);
    }

    #[test]
    fn dag_metrics_wide() {
        let rules = vec![
            make_rule("a", vec![], vec!["a.txt"]),
            make_rule("b", vec![], vec!["b.txt"]),
            make_rule("c", vec![], vec!["c.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let m = dag.metrics().unwrap();
        assert_eq!(m.node_count, 3);
        assert_eq!(m.max_depth, 1);
        assert_eq!(m.max_width, 3);
    }

    #[test]
    fn parallel_groups_single_node() {
        let rules = vec![make_rule("only", vec!["in.txt"], vec!["out.txt"])];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let groups = dag.parallel_groups().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0], vec!["only"]);
    }

    #[test]
    fn stress_test_large_dag() {
        let rules: Vec<crate::rule::Rule> = (0..1000)
            .map(|i| {
                let input = if i == 0 {
                    vec!["input.txt".to_string()]
                } else {
                    vec![format!("step_{}.out", i - 1)]
                };
                crate::rule::Rule {
                    name: format!("step_{}", i),
                    input: crate::rule::FilePatterns::List(input),
                    output: vec![format!("step_{}.out", i)].into(),
                    shell: Some(format!("process step_{}", i)),
                    ..Default::default()
                }
            })
            .collect();
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        assert_eq!(dag.node_count(), 1000);
        let order = dag.execution_order().unwrap();
        assert_eq!(order.len(), 1000);
        assert_eq!(order[0], "step_0");
        assert_eq!(order[999], "step_999");
    }

    #[test]
    fn dag_metrics_display() {
        let metrics = DagMetrics {
            node_count: 10,
            edge_count: 12,
            max_depth: 5,
            max_width: 3,
            critical_path_length: 5,
            parallel_group_count: 3,
        };
        let s = metrics.to_string();
        assert!(s.contains("depth=5"));
        assert!(s.contains("width=3"));
    }

    // ---- Tests for depends_on edges -----------------------------------------

    #[test]
    fn depends_on_creates_edge() {
        let mut rule_a = make_rule("setup", vec![], vec![]);
        rule_a.shell = Some("echo setup".to_string());

        let mut rule_b = make_rule("align", vec!["input.fq"], vec!["output.bam"]);
        rule_b.depends_on = vec!["setup".to_string()];

        let dag = WorkflowDag::from_rules(&[rule_a, rule_b]).unwrap();
        assert_eq!(dag.edge_count(), 1);
        let order = dag.execution_order().unwrap();
        assert_eq!(order[0], "setup");
        assert_eq!(order[1], "align");
    }

    #[test]
    fn dag_with_file_and_depends_on_edges() {
        // step1 produces mid.txt, step2 consumes it (file edge)
        // step2 also explicitly depends_on init (explicit edge)
        let init = make_rule("init", vec![], vec![]);
        let step1 = make_rule("step1", vec!["input.txt"], vec!["mid.txt"]);
        let mut step2 = make_rule("step2", vec!["mid.txt"], vec!["output.txt"]);
        step2.depends_on = vec!["init".to_string()];

        let dag = WorkflowDag::from_rules(&[init, step1, step2]).unwrap();
        // 1 file-based edge (step1→step2) + 1 depends_on edge (init→step2)
        assert_eq!(dag.edge_count(), 2);
        let order = dag.execution_order().unwrap();
        // step2 must come last
        assert_eq!(order.last().unwrap(), "step2");
    }

    // ---- critical_path tests ------------------------------------------------

    #[test]
    fn critical_path_linear() {
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid1.txt"]),
            make_rule("b", vec!["mid1.txt"], vec!["mid2.txt"]),
            make_rule("c", vec!["mid2.txt"], vec!["out.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let path = dag.critical_path().unwrap();
        assert_eq!(path, vec!["a", "b", "c"]);
    }

    #[test]
    fn critical_path_diamond() {
        let rules = vec![
            make_rule("source", vec!["raw.txt"], vec!["a.txt", "b.txt"]),
            make_rule("left", vec!["a.txt"], vec!["left.txt"]),
            make_rule("right", vec!["b.txt"], vec!["right.txt"]),
            make_rule("merge", vec!["left.txt", "right.txt"], vec!["final.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let path = dag.critical_path().unwrap();
        // The critical path has 3 nodes: source → (left or right) → merge
        assert_eq!(path.len(), 3);
        assert_eq!(path[0], "source");
        assert_eq!(path[2], "merge");
    }

    #[test]
    fn critical_path_end_node_tiebreak_is_deterministic() {
        // Two equal-length chains tie on depth: the end node must be chosen
        // by name (alphabetically first), not by HashMap iteration order,
        // which varies per process — and the path must not depend on the
        // order the rules were declared in.
        let rules = vec![
            make_rule("z_start", vec!["in_z.txt"], vec!["mid_z.txt"]),
            make_rule("z_end", vec!["mid_z.txt"], vec!["out_z.txt"]),
            make_rule("a_start", vec!["in_a.txt"], vec!["mid_a.txt"]),
            make_rule("a_end", vec!["mid_a.txt"], vec!["out_a.txt"]),
        ];
        let forward = WorkflowDag::from_rules(&rules).unwrap();
        let mut reversed = rules.clone();
        reversed.reverse();
        let backward = WorkflowDag::from_rules(&reversed).unwrap();
        assert_eq!(forward.critical_path().unwrap(), vec!["a_start", "a_end"]);
        assert_eq!(
            backward.critical_path().unwrap(),
            forward.critical_path().unwrap(),
            "the critical path must not depend on declaration order"
        );
    }

    #[test]
    fn output_declaration_keeps_its_matcher_when_another_rule_claims_the_pattern() {
        // Rule A declares the string as a plain `output`; rule B claims the
        // same string via `output_pattern`. The claim filter is keyed by
        // declaring rule, so A keeps its template matcher (the old
        // string-keyed filter dropped it, losing A's edge).
        let a = make_rule("index_ref", vec![], vec!["refs/{build}/bt2.gz"]);
        let mut b = make_rule("pattern_ref", vec![], vec![]);
        b.output_pattern = Some("refs/{build}/bt2.gz".to_string());
        let consumer = make_rule("align", vec!["refs/hg38/bt2.gz"], vec!["aln.bam"]);
        let dag = WorkflowDag::from_rules(&[a, b, consumer]).unwrap();
        assert_eq!(dag.dependencies("align").unwrap(), vec!["index_ref"]);
    }

    #[test]
    fn critical_path_independent_rules() {
        let rules = vec![
            make_rule("a", vec!["x.txt"], vec!["a.txt"]),
            make_rule("b", vec!["y.txt"], vec!["b.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let path = dag.critical_path().unwrap();
        // No dependencies, so the critical path is a single node
        assert_eq!(path.len(), 1);
    }

    #[test]
    fn critical_path_single_node() {
        let rules = vec![make_rule("only", vec!["in.txt"], vec!["out.txt"])];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let path = dag.critical_path().unwrap();
        assert_eq!(path, vec!["only"]);
    }

    #[test]
    fn dot_clustered_output() {
        let rules = vec![
            make_rule("source", vec!["raw.txt"], vec!["a.txt", "b.txt"]),
            make_rule("left", vec!["a.txt"], vec!["left.txt"]),
            make_rule("right", vec!["b.txt"], vec!["right.txt"]),
            make_rule("merge", vec!["left.txt", "right.txt"], vec!["final.txt"]),
        ];

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let dot = dag.to_dot_clustered().unwrap();
        assert!(dot.contains("digraph workflow"));
        assert!(dot.contains("cluster_0"));
        assert!(dot.contains("cluster_1"));
        assert!(dot.contains("cluster_2"));
        assert!(dot.contains("Level 0"));
        assert!(dot.contains("\"source\""));
        assert!(dot.contains("\"merge\""));
    }

    #[test]
    fn cycle_detection_shows_path() {
        // Create a cycle: a -> b -> c -> a
        let rules = vec![
            make_rule("a", vec!["c.txt"], vec!["a.txt"]),
            make_rule("b", vec!["a.txt"], vec!["b.txt"]),
            make_rule("c", vec!["b.txt"], vec!["c.txt"]),
        ];

        let result = WorkflowDag::from_rules(&rules);
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        // Should show the cycle path with arrows
        assert!(
            err_msg.contains('→'),
            "error should show cycle path with arrows: {}",
            err_msg
        );
        // Should mention at least two of the cycle nodes
        let mentions_a = err_msg.contains("a");
        let mentions_b = err_msg.contains("b");
        let mentions_c = err_msg.contains("c");
        assert!(
            [mentions_a, mentions_b, mentions_c]
                .iter()
                .filter(|&&x| x)
                .count()
                >= 2,
            "error should mention multiple cycle nodes: {}",
            err_msg
        );
    }

    // ---- ASCII output tests --------------------------------------------------

    #[test]
    fn ascii_escapes_only_when_color_is_requested() {
        // Hardcoded ANSI made `-o file` and pipes carry raw escapes.
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid.txt"]),
            make_rule("b", vec!["mid.txt"], vec!["out.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let plain = dag.to_ascii(false).unwrap();
        assert!(
            !plain.contains('\x1b'),
            "plain output must carry no escape bytes"
        );
        let colored = dag.to_ascii(true).unwrap();
        assert!(
            colored.contains('\x1b'),
            "colored output must carry escape bytes"
        );
        let stripped = colored
            .replace("\x1b[36m", "")
            .replace("\x1b[32m", "")
            .replace("\x1b[33m", "")
            .replace("\x1b[1m", "")
            .replace("\x1b[0m", "");
        assert_eq!(stripped, plain, "colour must not change the text");
    }

    #[test]
    fn ascii_output_basic() {
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid.txt"]),
            make_rule("b", vec!["mid.txt"], vec!["out.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let ascii = dag.to_ascii(false).unwrap();
        assert!(ascii.contains("Workflow DAG"));
        assert!(ascii.contains("Level 0"));
        assert!(ascii.contains("a"));
        assert!(ascii.contains("b"));
        assert!(ascii.contains("Critical path"));
    }

    #[test]
    fn ascii_output_parallel() {
        let rules = vec![
            make_rule("source", vec!["raw.txt"], vec!["a.txt", "b.txt"]),
            make_rule("left", vec!["a.txt"], vec!["left.txt"]),
            make_rule("right", vec!["b.txt"], vec!["right.txt"]),
            make_rule("merge", vec!["left.txt", "right.txt"], vec!["final.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let ascii = dag.to_ascii(false).unwrap();
        assert!(ascii.contains("parallel"));
        assert!(ascii.contains("left"));
        assert!(ascii.contains("right"));
        assert!(ascii.contains("merge"));
    }

    #[test]
    fn ascii_tree_output() {
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid.txt"]),
            make_rule("b", vec!["mid.txt"], vec!["out.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let tree = dag.to_ascii_tree().unwrap();
        assert!(tree.contains("Workflow Graph (dependency tree)"), "{tree}");
        assert!(tree.contains("a\n└── b\n"), "{tree}");
    }

    #[test]
    fn ascii_tree_nests_branches_and_marks_repeats() {
        let rules = vec![
            make_rule("root", vec!["in.txt"], vec!["mid.txt"]),
            make_rule("left", vec!["mid.txt"], vec!["left.txt"]),
            make_rule("right", vec!["mid.txt"], vec!["right.txt"]),
            make_rule("join", vec!["left.txt", "right.txt"], vec!["out.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let tree = dag.to_ascii_tree().unwrap();
        assert!(
            tree.contains("root\n├── ") || tree.contains("root\n└── "),
            "children must be nested under the root: {tree}"
        );
        assert!(tree.contains("└── join"), "{tree}");
        assert!(
            tree.contains("(already shown)"),
            "a diamond's shared node must be marked on its second path: {tree}"
        );
        assert!(
            !tree.contains("1. "),
            "the tree must not be the old flat list: {tree}"
        );
    }

    #[test]
    fn glob_pattern_to_regex_character_classes_match_glob_crate() {
        let options = glob::MatchOptions {
            case_sensitive: true,
            require_literal_separator: true,
            require_literal_leading_dot: false,
        };
        let cases: &[(&str, &[(&str, bool)])] = &[
            (
                "data[1].txt",
                &[
                    ("data1.txt", true),
                    ("data[1].txt", false),
                    ("data2.txt", false),
                ],
            ),
            (
                "ref/[ab].secret",
                &[
                    ("ref/a.secret", true),
                    ("ref/b.secret", true),
                    ("ref/c.secret", false),
                ],
            ),
            (
                "qc/[a-z]*.bam",
                &[
                    ("qc/a1.bam", true),
                    ("qc/z.bam", true),
                    ("qc/A1.bam", false),
                ],
            ),
            (
                "x[!ab].txt",
                &[("xc.txt", true), ("xa.txt", false), ("x/.txt", false)],
            ),
            (
                "x[^a].txt",
                &[("x^.txt", true), ("xa.txt", true), ("xb.txt", false)],
            ),
            ("m[]].txt", &[("m].txt", true), ("m[.txt", false)]),
            ("n[!]].txt", &[("na.txt", true), ("n].txt", false)]),
            (
                "d[-a].txt",
                &[("d-.txt", true), ("da.txt", true), ("db.txt", false)],
            ),
            (
                "e[a-].txt",
                &[("ea.txt", true), ("e-.txt", true), ("eb.txt", false)],
            ),
            (
                "r[.-0].txt",
                &[("r..txt", true), ("r0.txt", true), ("r/.txt", false)],
            ),
            ("bad[abc.txt", &[("bad[abc.txt", false)]),
            ("bad[!].txt", &[("bad!.txt", false)]),
            ("rev[z-a].txt", &[("revz.txt", false), ("reva.txt", false)]),
            ("neg[!z-a].txt", &[("negq.txt", true), ("neg/.txt", false)]),
        ];
        for (pattern, candidates) in cases {
            let compiled = glob_pattern_to_regex(pattern);
            if pattern.starts_with("bad") {
                assert!(compiled.is_none(), "invalid class {pattern}");
                continue;
            }
            let compiled = compiled.unwrap_or_else(|| panic!("{pattern} must compile"));
            for (candidate, expected) in *candidates {
                let glob_match = glob::Pattern::new(pattern)
                    .map(|p| p.matches_with(candidate, options))
                    .unwrap_or(false);
                assert_eq!(glob_match, *expected, "glob crate {pattern} vs {candidate}");
                assert_eq!(
                    compiled.is_match(candidate),
                    *expected,
                    "regex {pattern} vs {candidate}"
                );
            }
        }
    }

    #[test]
    fn glob_pattern_to_regex_is_recursive_for_double_star() {
        let recursive = glob_pattern_to_regex("**/*.bam").expect("recursive glob compiles");
        assert!(recursive.is_match("a.bam"));
        assert!(recursive.is_match("qc/a.bam"));
        assert!(recursive.is_match("qc/sub/deep/a.bam"));
        assert!(!recursive.is_match("qc/sub/deep/a.txt"));
        let nested = glob_pattern_to_regex("qc/**/*.bam").expect("nested recursive glob");
        assert!(nested.is_match("qc/a.bam"));
        assert!(nested.is_match("qc/sub/deep/a.bam"));
        assert!(!nested.is_match("other/a.bam"));
        assert!(glob_pattern_to_regex("a**b").is_none());
        assert!(glob_pattern_to_regex("a/***/b").is_none());
    }

    #[test]
    fn literal_glob_component_unescapes_single_character_classes() {
        assert_eq!(literal_glob_component("qc[[]1]").as_deref(), Some("qc[1]"));
        assert_eq!(literal_glob_component("[*]").as_deref(), Some("*"));
        assert_eq!(literal_glob_component("[?]").as_deref(), Some("?"));
        assert_eq!(literal_glob_component("[]]").as_deref(), Some("]"));
        assert_eq!(literal_glob_component("plain").as_deref(), Some("plain"));
        assert_eq!(literal_glob_component("qc[ab]"), None);
        assert_eq!(literal_glob_component("qc[!a]"), None);
        assert_eq!(literal_glob_component("qc[!]]"), None);
        assert_eq!(literal_glob_component("qc[.]").as_deref(), Some("qc."));
        assert_eq!(literal_glob_component("[.]"), None);
        assert_eq!(literal_glob_component("**"), None);
        assert_eq!(literal_glob_component("qc*"), None);
    }

    #[test]
    fn directory_matcher_normalizes_path_spelling_for_literal_outputs() {
        let cases: &[(&str, Option<&str>, &str)] = &[
            (".", Some("data/**/*.txt"), "data/a.txt"),
            ("./", Some("ref/**/*.txt"), "ref/a.txt"),
            ("./ref", Some("**/*.txt"), "ref/a.txt"),
            ("ref/.", Some("**/*.txt"), "ref/a.txt"),
            ("ref//", Some("**/*.txt"), "ref/a.txt"),
            (".//ref", Some("**/*.txt"), "ref/a.txt"),
            (".", Some("data/**/*.txt"), "./data/./a.txt"),
        ];
        for (dir_path, filter, output) in cases {
            let kind = InputPathKind::Dir {
                filter: filter.map(str::to_string),
            };
            let produced: HashSet<String> = [(*output).to_string()].into_iter().collect();
            assert!(
                input_is_produced(&produced, dir_path, kind),
                "dir={dir_path} filter={filter:?} output={output}"
            );
            let mut consumer = make_rule("consumer", vec![], vec!["out.txt"]);
            consumer.input = FilePatterns::Dir {
                path: (*dir_path).to_string(),
                pattern: filter.map(str::to_string),
            };
            let producer = make_rule("producer", vec![], vec![*output]);
            let dag = WorkflowDag::from_rules(&[consumer, producer]).unwrap();
            assert_eq!(
                dag.dependencies("consumer").unwrap(),
                vec!["producer"],
                "dir={dir_path} filter={filter:?} output={output}"
            );
        }
        let literal_output: HashSet<String> = ["./data/./a.txt".to_string()].into_iter().collect();
        assert!(input_is_produced(
            &literal_output,
            ".",
            InputPathKind::Dir {
                filter: Some("data/**/*.txt".to_string())
            }
        ));
        let mut protected = ProducedPaths::default();
        protected.insert_protected("./data/*.txt".to_string());
        assert!(input_is_produced_paths(
            &protected,
            ".",
            InputPathKind::Dir {
                filter: Some("data/**/*.txt".to_string())
            }
        ));
        // Directory outputs ending in `/` still match their directory input.
        let dir_output: HashSet<String> = ["qc/".to_string()].into_iter().collect();
        assert!(input_is_produced(
            &dir_output,
            "qc",
            InputPathKind::Dir { filter: None }
        ));
        // A file output equal to the directory path without `/` stays excluded.
        let file_output: HashSet<String> = ["qc".to_string()].into_iter().collect();
        assert!(!input_is_produced(
            &file_output,
            "qc/",
            InputPathKind::Plain
        ));
    }

    #[test]
    fn empty_inputs_contribute_no_edges_or_root_matching() {
        assert!(!looks_like_directory(""));
        assert!(looks_like_directory("."));
        assert!(looks_like_directory("./"));

        let producer = make_rule("producer", vec![], vec!["a.txt"]);
        let consumer = make_rule("consumer", vec!["{config.extra}"], vec!["b.txt"]);
        let downstream = make_rule("downstream", vec!["b.txt"], vec!["c.txt"]);
        let values = HashMap::from([("config.extra".to_string(), String::new())]);
        let dag = WorkflowDag::from_rules_with_config(
            &[producer.clone(), consumer.clone(), downstream.clone()],
            &values,
        )
        .unwrap();
        assert!(
            dag.dependencies("consumer").unwrap().is_empty(),
            "empty config-optional input must add no producer edge"
        );
        assert_eq!(dag.dependencies("downstream").unwrap(), vec!["consumer"]);
        assert!(
            dag.execution_order().is_ok(),
            "empty input must not create a cycle"
        );

        let literal = make_rule("literal_consumer", vec![""], vec!["d.txt"]);
        let dag2 = WorkflowDag::from_rules(&[producer.clone(), literal]).unwrap();
        assert!(dag2.dependencies("literal_consumer").unwrap().is_empty());

        let mut dir_consumer = make_rule("dir_consumer", vec![], vec!["e.txt"]);
        dir_consumer.input = FilePatterns::Dir {
            path: String::new(),
            pattern: None,
        };
        let dag3 = WorkflowDag::from_rules(&[producer, dir_consumer]).unwrap();
        assert!(
            dag3.dependencies("dir_consumer").unwrap().is_empty(),
            "empty declared directory path must match no producer"
        );
        assert!(!input_is_produced(
            &HashSet::from(["a.txt".to_string()]),
            "",
            InputPathKind::Dir { filter: None }
        ));
        assert!(!DirectoryInputMatcher::new("", None).matches("a.txt", false));
    }

    #[test]
    fn relative_root_directory_matcher_rejects_absolute_and_parent_outputs() {
        let absolute: HashSet<String> = ["/tmp/abs.txt".to_string()].into_iter().collect();
        let parent: HashSet<String> = ["../outside.txt".to_string()].into_iter().collect();
        let root_self: HashSet<String> = [".".to_string()].into_iter().collect();
        let empty: HashSet<String> = ["".to_string()].into_iter().collect();
        let relative: HashSet<String> = ["a.txt".to_string()].into_iter().collect();
        for filter in [None, Some("**/*.txt".to_string())] {
            let kind = InputPathKind::Dir { filter };
            for produced in [&absolute, &parent, &root_self, &empty] {
                assert!(
                    !input_is_produced(produced, ".", kind.clone()),
                    "root matcher must reject {produced:?} for {kind:?}"
                );
            }
            assert!(input_is_produced(&relative, ".", kind));
        }
        assert!(!input_is_produced(&absolute, ".", InputPathKind::Plain));
        assert!(!input_is_produced(&parent, ".", InputPathKind::Plain));
    }

    #[test]
    fn protected_glob_parent_components_do_not_satisfy_directory_inputs() {
        let dir_filtered = InputPathKind::Dir {
            filter: Some("**/*.txt".to_string()),
        };
        for (pattern, dir_path, kind) in [
            ("ref/../*.txt", "ref", dir_filtered.clone()),
            ("ref/[.][.]/*.txt", "ref", dir_filtered.clone()),
            ("[.][.]/*.txt", ".", dir_filtered.clone()),
            ("/tmp/ref/../*.txt", "/tmp/ref", dir_filtered.clone()),
            ("ref/../*.txt", "ref", InputPathKind::Dir { filter: None }),
            ("/tmp/ref/*.txt", "ref", dir_filtered.clone()),
            ("ref/*.txt", "/tmp/ref", dir_filtered.clone()),
        ] {
            let mut produced = ProducedPaths::default();
            produced.insert_protected(pattern.to_string());
            assert!(
                !input_is_produced_paths(&produced, dir_path, kind.clone()),
                "pattern {pattern} must not satisfy dir {dir_path} ({kind:?})"
            );
        }

        for (pattern, dir_path, kind) in [
            ("*", ".", InputPathKind::Dir { filter: None }),
            ("..foo/*.txt", ".", dir_filtered.clone()),
            ("./ref/*.txt", "ref", dir_filtered.clone()),
            ("ref/./*.txt", "ref", dir_filtered.clone()),
            ("[.]/*.txt", ".", dir_filtered.clone()),
            ("ref/[.]/*.txt", "ref", dir_filtered.clone()),
            ("/[.]/tmp/ref/*.txt", "/tmp/ref", dir_filtered.clone()),
            ("/tmp/ref/*.txt", "/tmp/ref", dir_filtered),
        ] {
            let mut produced = ProducedPaths::default();
            produced.insert_protected(pattern.to_string());
            assert!(
                input_is_produced_paths(&produced, dir_path, kind.clone()),
                "legitimate pattern {pattern} must satisfy dir {dir_path} ({kind:?})"
            );
        }
        // Absolute literal outputs cannot escape their absolute directory.
        let escaped: HashSet<String> = ["/tmp/ref/../other.txt".to_string()].into_iter().collect();
        assert!(!input_is_produced(
            &escaped,
            "/tmp/ref",
            InputPathKind::Dir { filter: None }
        ));
    }

    #[test]
    fn directory_heuristic_handles_trailing_dot_and_unknown_extension() {
        assert!(looks_like_directory("missing_file.txt/."));
        assert!(looks_like_directory("missing_file.txt/.//"));
        assert!(!looks_like_directory("missing_file.txt"));
        assert!(looks_like_directory("missing.custom"));
        assert!(looks_like_directory("plain_dir"));
    }

    #[test]
    fn metachar_dir_path_and_config_filter_match_literally() {
        let producer = make_rule("prep", vec![], vec!["qc[1]/a.bam"]);
        let mut consumer = make_rule("consume", vec![], vec!["out.txt"]);
        consumer.input = FilePatterns::Dir {
            path: "qc[1]".to_string(),
            pattern: Some("{config.pat}".to_string()),
        };
        let values: HashMap<String, String> = [("config.pat".to_string(), "*.bam".to_string())]
            .into_iter()
            .collect();
        let kind = InputPathKind::of_with_config(&consumer, &values);
        assert_eq!(
            kind,
            InputPathKind::Dir {
                filter: Some("*.bam".to_string())
            }
        );
        let dag =
            WorkflowDag::from_rules_with_config(&[producer, consumer.clone()], &values).unwrap();
        assert_eq!(dag.dependencies("consume").unwrap(), vec!["prep"]);
        assert!(dag.input_has_producer("qc[1]", kind.clone(), Some("consume")));
        let produced: HashSet<String> = ["qc[1]/a.bam"].into_iter().map(str::to_string).collect();
        assert!(input_is_produced(&produced, "qc[1]", kind));
        let bam_only: HashSet<String> = ["qc1/a.bam"].into_iter().map(str::to_string).collect();
        assert!(!input_is_produced(
            &bam_only,
            "qc[1]",
            InputPathKind::of_with_config(&consumer, &values)
        ));
    }

    #[test]
    fn shell_glob_protected_output_matches_concrete_input() {
        let mut producer = make_rule("prep", vec![], vec!["out/z.txt"]);
        producer.protected_output = vec!["ref/*.secret".to_string()];
        let consumer = make_rule("use", vec!["ref/a.secret"], vec!["out/use.txt"]);
        let dag = WorkflowDag::from_rules(&[producer, consumer]).unwrap();
        assert_eq!(dag.dependencies("use").unwrap(), vec!["prep"]);
        assert!(dag.input_has_producer("ref/a.secret", InputPathKind::Plain, Some("use")));
        let mut produced = ProducedPaths::default();
        produced.insert_protected("ref/*.secret".to_string());
        assert!(input_is_produced_paths(
            &produced,
            "ref/a.secret",
            InputPathKind::Plain
        ));
        assert!(!input_is_produced_paths(
            &produced,
            "ref/sub/a.secret",
            InputPathKind::Plain
        ));
        // Raw-string sets carry no origin tag: a glob-shaped entry there is
        // literal, never a shell-glob claim.
        let raw: HashSet<String> = ["ref/*.secret"].into_iter().map(str::to_string).collect();
        assert!(!input_is_produced(
            &raw,
            "ref/a.secret",
            InputPathKind::Plain
        ));
    }

    #[test]
    fn ordinary_glob_metachar_output_matches_literally() {
        // Issue #1668 SHOULD: ordinary `output` entries are literal file
        // paths, so `data[1].txt` never claims `data1.txt`.
        let producer = make_rule("prep", vec![], vec!["data[1].txt"]);
        let consumer = make_rule("use", vec!["data1.txt"], vec!["out/use.txt"]);
        let dag = WorkflowDag::from_rules(&[producer, consumer]).unwrap();
        assert!(dag.dependencies("use").unwrap().is_empty());
        assert!(!dag.input_has_producer("data1.txt", InputPathKind::Plain, Some("use")));
        // A glob-shaped plain input is a shell-glob pattern: `data[1].txt`
        // matches `data1.txt`, not the literal filename `data[1].txt`; the
        // escaped form `data[[]1].txt` matches the literal file.
        assert!(!dag.input_has_producer("data[1].txt", InputPathKind::Plain, Some("use")));
        assert!(dag.input_has_producer("data[[]1].txt", InputPathKind::Plain, Some("use")));

        let mut literal = ProducedPaths::default();
        literal.insert_literal("data[1].txt".to_string());
        assert!(!input_is_produced_paths(
            &literal,
            "data1.txt",
            InputPathKind::Plain
        ));
        assert!(!input_is_produced_paths(
            &literal,
            "data[1].txt",
            InputPathKind::Plain
        ));
        assert!(input_is_produced_paths(
            &literal,
            "data[[]1].txt",
            InputPathKind::Plain
        ));

        let mut protected = ProducedPaths::default();
        protected.insert_protected("data[1].txt".to_string());
        assert!(input_is_produced_paths(
            &protected,
            "data1.txt",
            InputPathKind::Plain
        ));
    }

    #[test]
    fn invalid_dir_filter_matches_nothing_in_dag() {
        let producer = make_rule("prep", vec![], vec!["qc/a.bam"]);
        let cases: &[(Option<&str>, bool)] = &[
            (Some("[abc"), false),
            (Some("a**b"), false),
            (Some("*.bam"), true),
            (None, true),
        ];
        for (filter, matches) in cases {
            let mut consumer = make_rule("consume", vec![], vec!["out.txt"]);
            consumer.input = FilePatterns::Dir {
                path: "qc".to_string(),
                pattern: (*filter).map(str::to_string),
            };
            let kind = InputPathKind::of(&consumer);
            let dag = WorkflowDag::from_rules(&[producer.clone(), consumer]).unwrap();
            assert_eq!(
                dag.input_has_producer("qc", kind, Some("consume")),
                *matches,
                "filter {filter:?}"
            );
        }
    }

    #[test]
    fn glob_shape_inputs_follow_shell_pattern_semantics() {
        // Issue #1668 SHOULD 1: a plain input with glob metacharacters is a
        // shell-glob pattern, never an exact-string shortcut. Escaping `[`
        // (`data[[]1].txt`) matches the literal output name.
        let producer = make_rule("prep", vec![], vec!["data[1].txt"]);
        let consumer = make_rule("literal_input", vec!["data[1].txt"], vec!["out/a.txt"]);
        let dag = WorkflowDag::from_rules(&[producer.clone(), consumer]).unwrap();
        assert!(dag.dependencies("literal_input").unwrap().is_empty());
        assert!(!dag.input_has_producer(
            "data[1].txt",
            InputPathKind::Plain,
            Some("literal_input")
        ));
        let escaped = make_rule("escaped_input", vec!["data[[]1].txt"], vec!["out/a.txt"]);
        let dag = WorkflowDag::from_rules(&[producer, escaped]).unwrap();
        assert_eq!(dag.dependencies("escaped_input").unwrap(), vec!["prep"]);
        assert!(dag.input_has_producer(
            "data[[]1].txt",
            InputPathKind::Plain,
            Some("escaped_input")
        ));
    }

    #[test]
    fn shell_globs_overlap_cases() {
        let cases: &[(&str, &str, bool)] = &[
            ("ref/*.secret", "ref/a*", true),
            ("ref/*.secret", "ref/a*.secret", true),
            ("ref/*.secret", "ref/*.secret", true),
            ("ref/*.secret", "ref/*.bam", false),
            ("ref/[ab]*.secret", "ref/a*", true),
            ("ref/a*.secret", "ref/b*.secret", false),
            ("**/*.secret", "ref/a*", true),
            ("ref/**/*.secret", "ref/sub/*.secret", true),
            ("ref/**/*.secret", "ref/*.bam", false),
            ("ref/**", "ref", false),
            ("ref/**", "ref/a", true),
            ("ref*", "ref/a", false),
            ("ref/[!a].secret", "ref/a.secret", false),
            ("ref/[!a].secret", "ref/b.secret", true),
            ("ref/[abc", "ref/a", false),
        ];
        for (a, b, expected) in cases {
            assert_eq!(shell_globs_overlap(a, b), *expected, "overlap {a} vs {b}");
            assert_eq!(
                shell_globs_overlap(b, a),
                *expected,
                "overlap symmetric {b} vs {a}"
            );
        }
    }

    #[test]
    fn protected_glob_claim_matches_overlapping_dir_and_glob_filters() {
        let mut producer = make_rule("prep", vec![], vec!["out/z.txt"]);
        producer.protected_output = vec!["ref/*.secret".to_string()];
        for (filter, matches) in [("a*", true), ("*.secret", true), ("*.bam", false)] {
            let mut consumer = make_rule("consume", vec![], vec!["out/used.txt"]);
            consumer.input = FilePatterns::Dir {
                path: "ref".to_string(),
                pattern: Some(filter.to_string()),
            };
            let kind = InputPathKind::of(&consumer);
            let dag = WorkflowDag::from_rules(&[producer.clone(), consumer]).unwrap();
            assert_eq!(
                dag.dependencies("consume")
                    .unwrap()
                    .contains(&"prep".to_string()),
                matches,
                "Dir filter {filter}"
            );
            assert_eq!(
                dag.input_has_producer("ref", kind, Some("consume")),
                matches,
                "producer lookup for Dir filter {filter}"
            );
        }
        for (input, matches) in [
            ("ref/a*.secret", true),
            ("ref/*.secret", true),
            ("ref/*.bam", false),
        ] {
            let consumer = make_rule("consume_glob", vec![input], vec!["out/used.txt"]);
            let dag = WorkflowDag::from_rules(&[producer.clone(), consumer]).unwrap();
            assert_eq!(
                dag.dependencies("consume_glob")
                    .unwrap()
                    .contains(&"prep".to_string()),
                matches,
                "glob input {input}"
            );
        }
    }

    // ---- Post-expansion edge inference (wave 2-1) --------------------------

    #[test]
    fn protected_output_claims_create_dependency_edges() {
        // Issue #1667 finding 1: a consumer reading a producer's
        // protected_output gets a real edge (exact and per-instance
        // concretized fan-out), so execution orders the producer first.
        let mut prep = make_rule("z_prep", vec![], vec!["out/z.txt"]);
        prep.protected_output = vec!["ref/secret.bin".to_string()];
        let consumer = make_rule("a_opt", vec!["ref/secret.bin"], vec!["out/a.txt"]);
        let dag = WorkflowDag::from_rules(&[prep, consumer]).unwrap();
        assert_eq!(dag.dependencies("a_opt").unwrap(), vec!["z_prep"]);
        assert!(dag.input_has_producer("ref/secret.bin", InputPathKind::Plain, Some("a_opt")));

        let config = crate::config::WorkflowConfig::parse(
            r#"
            [workflow]
            name = "protected-fanout"
            version = "1.0.0"

            [[values]]
            name = "who"
            values = ["S1", "S2"]

            [[rules]]
            name = "prep"
            output = ["out/{who}.txt"]
            protected_output = ["ref/{who}.secret"]
            shell = "mkdir -p out ref && touch out/{who}.txt ref/{who}.secret"

            [[rules]]
            name = "consume"
            input = ["ref/S1.secret"]
            output = ["out/consumed.txt"]
            shell = "cp ref/S1.secret out/consumed.txt"
            "#,
        )
        .unwrap();
        let mut config = config;
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let s1 = config
            .rules
            .iter()
            .find(|rule| {
                rule.name.starts_with("prep")
                    && config
                        .expansion_values
                        .get(&rule.name)
                        .and_then(|values| values.get("who").map(String::as_str))
                        == Some("S1")
            })
            .expect("S1 prep instance")
            .name
            .clone();
        let dag = WorkflowDag::from_config(&config).unwrap();
        assert_eq!(dag.dependencies("consume").unwrap(), vec![s1]);
    }

    //
    // Producer outputs may be template-level (`variants/{sample}.g.vcf.gz`)
    // while consumer inputs are concrete — expand_inputs expands lists at
    // workflow-build time, before per-instance wildcard expansion — so exact
    // string matching alone misses the dependency. Glob and directory inputs
    // never matched at all. The rules below pin the inference semantics.

    #[test]
    fn expand_inputs_concrete_input_matches_template_output() {
        // Producer output stays template-level (no sample_groups declared;
        // expand_inputs is driven by a config list), consumer input is the
        // concrete path expand_inputs materialized.
        let producer = make_rule("call_gvcf", vec![], vec!["variants/{sample}.g.vcf.gz"]);
        let consumer = make_rule(
            "combine_gvcfs",
            vec!["variants/NA12878.g.vcf.gz"],
            vec!["variants/cohort.g.vcf.gz"],
        );
        let dag = WorkflowDag::from_rules(&[producer, consumer]).unwrap();
        assert_eq!(
            dag.dependencies("combine_gvcfs").unwrap(),
            vec!["call_gvcf"]
        );
    }

    #[test]
    fn deep_cycle_reports_a_diagnostic_instead_of_overflowing_the_stack() {
        // M-4: the recursive DFS grew one frame per node in the chain, so
        // a cycle at the end of a deep generated workflow overflowed the
        // stack — a crash where the contract is a cycle diagnostic. The
        // iterative walk must survive a 50k-rule chain with a back edge.
        let count = 50_000usize;
        let mut rules: Vec<Rule> = (0..count)
            .map(|i| {
                let input = if i == 0 {
                    format!("out{}.txt", count - 1)
                } else {
                    format!("out{}.txt", i - 1)
                };
                make_rule(
                    Box::leak(format!("rule{i}").into_boxed_str()),
                    vec![Box::leak(input.into_boxed_str())],
                    vec![Box::leak(format!("out{i}.txt").into_boxed_str())],
                )
            })
            .collect();
        rules.reverse();
        let result = WorkflowDag::from_rules(&rules);
        assert!(result.is_err(), "the back edge must close the cycle");
        let message = result.unwrap_err().to_string();
        assert!(message.contains('→'), "{message}");
    }

    #[test]
    fn shared_output_string_links_every_producer() {
        // Two rules declaring the SAME output path (shared bins/staging
        // directory) must BOTH order the consumer — collapsing to the last
        // producer silently dropped the other's edge (mag binning module).
        let p1 = make_rule("metabat2_spades", vec![], vec!["{config.out_dir}/bins"]);
        let p2 = make_rule("metabat2_megahit", vec![], vec!["{config.out_dir}/bins"]);
        let consumer = make_rule("seqkit", vec!["{config.out_dir}/bins"], vec!["stats.tsv"]);
        let dag = WorkflowDag::from_rules(&[p1, p2, consumer]).unwrap();
        let mut deps = dag.dependencies("seqkit").unwrap();
        deps.sort();
        assert_eq!(deps, vec!["metabat2_megahit", "metabat2_spades"]);
        // producer_of returns one of the two.
        assert!(
            dag.producer_of("{config.out_dir}/bins") == Some("metabat2_megahit")
                || dag.producer_of("{config.out_dir}/bins") == Some("metabat2_spades")
        );
    }

    #[test]
    fn expand_inputs_pattern_links_consumer_at_template_level() {
        // The catalog renders the TEMPLATE-level graph (no expansion), so
        // dataflow declared only via expand_inputs (multiqc-style
        // aggregators) must still form edges there. Patterns carry the same
        // wildcard literals as producer outputs, so raw-string matching
        // lines them up exactly.
        let producer = make_rule(
            "fastqc_raw",
            vec![],
            vec!["{config.out_dir}/fastqc/raw/{sample}_raw_1_fastqc.zip"],
        );
        let mut consumer = make_rule("multiqc", vec![], vec!["multiqc_report.html"]);
        consumer.expand_inputs.push(crate::rule::ExpandConfig {
            pattern: "{config.out_dir}/fastqc/raw/{sample}_raw_1_fastqc.zip".to_string(),
            variables: [("sample".to_string(), "config.samples_list".to_string())]
                .into_iter()
                .collect(),
        });
        let dag = WorkflowDag::from_rules(&[producer, consumer]).unwrap();
        assert_eq!(dag.dependencies("multiqc").unwrap(), vec!["fastqc_raw"]);
    }

    #[test]
    fn output_pattern_registers_producer_side_for_template_matching() {
        // Issue #296: the output_pattern itself is a producer-side
        // declaration. A consumer's raw expand_inputs pattern carrying the
        // same wildcard literals exact-matches it — this is the edge the
        // template-level graph (the catalog's source) must show for
        // pattern-only producers.
        let mut producer = make_rule("assemble", vec![], vec![]);
        producer.output_pattern = Some("results/{assembler}/part.txt".to_string());
        let mut consumer = make_rule("summarize", vec![], vec!["results/summary.txt"]);
        consumer.expand_inputs.push(crate::rule::ExpandConfig {
            pattern: "results/{assembler}/part.txt".to_string(),
            variables: HashMap::new(),
        });
        let dag = WorkflowDag::from_rules(&[producer, consumer]).unwrap();
        assert_eq!(dag.dependencies("summarize").unwrap(), vec!["assemble"]);
    }

    #[test]
    fn expand_inputs_consumer_matches_baked_output_pattern_precisely() {
        // Issue #296: a [[values]]-fanned output_pattern producer bakes its
        // pattern per instance, and the expansion pass materializes a
        // values consumer's expand_inputs pattern into ITS OWN concrete
        // paths (the spades instance never sees megahit files). The baked
        // producer pattern must be registered producer-side so the
        // concrete consumer input exact-matches it — and only it: the
        // per-value edge precision pinned by #268 item 1 holds.
        let mut p1 = make_rule("assemble_assembler_spades", vec![], vec![]);
        p1.output_pattern = Some("results/spades/part.txt".to_string());
        let mut p2 = make_rule("assemble_assembler_megahit", vec![], vec![]);
        p2.output_pattern = Some("results/megahit/part.txt".to_string());
        let consumer = make_rule(
            "summarize_assembler_spades",
            vec!["results/spades/part.txt"],
            vec!["results/summary_spades.txt"],
        );
        let dag = WorkflowDag::from_rules(&[p1, p2, consumer]).unwrap();
        assert_eq!(
            dag.dependencies("summarize_assembler_spades").unwrap(),
            vec!["assemble_assembler_spades"]
        );
        // producer_of attributes the produced file to its pattern owner.
        assert_eq!(
            dag.producer_of("results/spades/part.txt"),
            Some("assemble_assembler_spades")
        );
    }

    #[test]
    fn output_pattern_claims_never_template_match_concrete_inputs() {
        // Issue #296 review finding: a raw output_pattern registered
        // producer-side must exact-match only. It must NOT join the
        // template matchers — `refs/{build}/bt2.gz` regex-matches any
        // concrete `refs/<x>/bt2.gz` input, and the fabricated edge can
        // serialize unrelated rules or fabricate a cycle.
        let mut producer = make_rule("index_ref", vec![], vec![]);
        producer.output_pattern = Some("refs/{build}/bt2.gz".to_string());
        let consumer = make_rule("align_legacy", vec!["refs/legacy/bt2.gz"], vec!["aln.bam"]);
        let dag = WorkflowDag::from_rules(&[producer, consumer]).unwrap();
        assert!(
            dag.dependencies("align_legacy").unwrap().is_empty(),
            "a pattern claim must not claim a concrete input it does not produce"
        );
    }

    #[test]
    fn glob_input_links_all_matching_producers() {
        let p1 = make_rule("align_s1", vec![], vec!["mapped/S1.bam"]);
        let p2 = make_rule("align_s2", vec![], vec!["mapped/S2.bam"]);
        let consumer = make_rule("merge", vec!["mapped/*.bam"], vec!["merged.bam"]);
        let dag = WorkflowDag::from_rules(&[p1, p2, consumer]).unwrap();
        let mut deps = dag.dependencies("merge").unwrap();
        deps.sort();
        assert_eq!(deps, vec!["align_s1", "align_s2"]);
    }

    #[test]
    fn glob_input_question_mark_matches_single_char() {
        let p = make_rule("produce", vec![], vec!["reads/S1_R1.fastq.gz"]);
        let c = make_rule("consume", vec!["reads/S?_R1.fastq.gz"], vec!["out.txt"]);
        let dag = WorkflowDag::from_rules(&[p, c]).unwrap();
        assert_eq!(dag.dependencies("consume").unwrap(), vec!["produce"]);
    }

    #[test]
    fn directory_input_links_all_producers_under_dir() {
        let p1 = make_rule("prep_a", vec![], vec!["data/a.txt"]);
        let p2 = make_rule("prep_b", vec![], vec!["data/sub/b.txt"]);
        let consumer = make_rule("analyze", vec!["data"], vec!["out.txt"]);
        let dag = WorkflowDag::from_rules(&[p1, p2, consumer]).unwrap();
        let mut deps = dag.dependencies("analyze").unwrap();
        deps.sort();
        assert_eq!(deps, vec!["prep_a", "prep_b"]);
    }

    #[test]
    fn directory_input_trailing_slash_is_directory() {
        let p = make_rule("produce", vec![], vec!["out/x.txt"]);
        let c = make_rule("consume", vec!["out/"], vec!["final.txt"]);
        let dag = WorkflowDag::from_rules(&[p, c]).unwrap();
        assert_eq!(dag.dependencies("consume").unwrap(), vec!["produce"]);
    }

    #[test]
    fn producer_lookup_for_directory_input_matches_dag_inference() {
        // Shared lookup used by missing-source / readiness / validate:
        // directory inputs (`qc/`, bare `qc`) are satisfied by every producer
        // writing under them, including nested outputs; exact files and
        // truly absent directories are unaffected.
        let p1 = make_rule("qc_a", vec![], vec!["qc/a.txt"]);
        let p2 = make_rule("qc_b", vec![], vec!["qc/sub/b.txt"]);
        let dag = WorkflowDag::from_rules(&[p1, p2]).unwrap();

        assert_eq!(
            dag.producers_for_input("qc/", InputPathKind::Plain, None),
            vec!["qc_a", "qc_b"]
        );
        assert_eq!(
            dag.producers_for_input("qc", InputPathKind::Plain, None),
            vec!["qc_a", "qc_b"]
        );
        assert!(dag.input_has_producer("qc/", InputPathKind::Plain, None));
        assert!(dag.input_has_producer("qc/sub/", InputPathKind::Plain, None));
        assert!(dag.input_has_producer("qc/a.txt", InputPathKind::Plain, None));
        assert!(!dag.input_has_producer("missing/", InputPathKind::Plain, None));
        // A known-extension input is a file, never a directory: an output
        // merely starting with the same string does not satisfy it, while
        // the explicit trailing-slash directory form does.
        let p3 = make_rule("odd", vec![], vec!["qc/a.txt/child.txt"]);
        let dag = WorkflowDag::from_rules(&[p3]).unwrap();
        assert!(!dag.input_has_producer("qc/a.txt", InputPathKind::Plain, None));
        assert!(dag.input_has_producer("qc/a.txt/", InputPathKind::Plain, None));
    }

    #[test]
    fn directory_producer_lookup_excludes_consumer_self_write_back() {
        // Issue #1633 review: a rule reading `qc/` and writing `qc/report.txt`
        // must not satisfy its own directory input as if an upstream rule
        // produced it. Exact self-output membership stays unchanged.
        let self_write = make_rule("summary", vec!["qc/"], vec!["qc/report.txt"]);
        let dag = WorkflowDag::from_rules(&[self_write]).unwrap();
        assert_eq!(
            dag.producers_for_input("qc/", InputPathKind::Plain, None),
            vec!["summary"]
        );
        assert!(
            dag.producers_for_input("qc/", InputPathKind::Plain, Some("summary"))
                .is_empty()
        );
        assert!(dag.input_has_producer("qc/", InputPathKind::Plain, None));
        assert!(!dag.input_has_producer("qc/", InputPathKind::Plain, Some("summary")));

        let exact_self = make_rule("rewrite", vec!["x.txt"], vec!["x.txt"]);
        let dag = WorkflowDag::from_rules(&[exact_self]).unwrap();
        assert!(dag.input_has_producer("x.txt", InputPathKind::Plain, Some("rewrite")));

        let upstream = make_rule("prep", vec![], vec!["qc/a.txt"]);
        let consumer = make_rule("summary", vec!["qc/"], vec!["qc/report.txt"]);
        let dag = WorkflowDag::from_rules(&[upstream, consumer]).unwrap();
        assert_eq!(
            dag.producers_for_input("qc/", InputPathKind::Plain, Some("summary")),
            vec!["prep"]
        );
        assert!(dag.input_has_producer("qc/", InputPathKind::Plain, Some("summary")));

        // Shared output path: prep and summary both declare qc/a.txt. The
        // directory match must credit prep, not discard the path because
        // summary also declares it.
        let shared_prep = make_rule("prep", vec![], vec!["qc/a.txt"]);
        let shared_consumer = make_rule("summary", vec!["qc/"], vec!["qc/a.txt"]);
        let dag = WorkflowDag::from_rules(&[shared_prep, shared_consumer]).unwrap();
        assert_eq!(
            dag.producers_for_input("qc/", InputPathKind::Plain, Some("summary")),
            vec!["prep"]
        );
        assert!(dag.input_has_producer("qc/", InputPathKind::Plain, Some("summary")));
    }

    #[test]
    fn declared_directory_filter_restricts_producer_lookup() {
        use crate::rule::FilePatterns;
        let p1 = make_rule("prep_txt", vec![], vec!["data/a.txt"]);
        let p2 = make_rule("prep_bam", vec![], vec!["data/a.bam"]);
        let dag = WorkflowDag::from_rules(&[p1, p2]).unwrap();

        assert_eq!(
            dag.producers_for_input(
                "data",
                InputPathKind::Dir {
                    filter: Some("*.txt".to_string())
                },
                None
            ),
            vec!["prep_txt"]
        );
        assert!(dag.input_has_producer(
            "data",
            InputPathKind::Dir {
                filter: Some("*.txt".to_string())
            },
            None
        ));
        assert!(!dag.input_has_producer(
            "data",
            InputPathKind::Dir {
                filter: Some("*.csv".to_string())
            },
            None
        ));
        // `InputPathKind::of` reads the declared filter from the rule.
        let mut consumer = make_rule("consume", vec![], vec!["out.txt"]);
        consumer.input = FilePatterns::Dir {
            path: "data".to_string(),
            pattern: Some("*.bam".to_string()),
        };
        assert_eq!(
            dag.producers_for_input("data", InputPathKind::of(&consumer), Some("consume")),
            vec!["prep_bam"]
        );
    }

    /// An ordinary file path is looked up instead of being tested against
    /// every output. The lookup must keep all answers of the scan: shared
    /// outputs, the consumer's own exact output, misses, and protected glob
    /// claims, which can match a path that no rule spells out.
    #[test]
    fn exact_path_lookup_keeps_the_answers_of_the_scan() {
        let mut rules = vec![
            make_rule("a", vec![], vec!["shared.txt", "out/s1.bam"]),
            make_rule("b", vec![], vec!["shared.txt", "out/data[1].txt"]),
        ];
        let ask = |rules: &[Rule], input: &str, consumer: Option<&str>| -> Vec<String> {
            let dag = WorkflowDag::from_rules(rules).unwrap();
            dag.producers_for_input(input, InputPathKind::Plain, consumer)
                .into_iter()
                .map(str::to_string)
                .collect()
        };
        assert_eq!(ask(&rules, "shared.txt", None), ["a", "b"]);
        assert_eq!(ask(&rules, "shared.txt", Some("a")), ["a", "b"]);
        assert_eq!(ask(&rules, "out/s1.bam", None), ["a"]);
        assert!(ask(&rules, "out/s2.bam", None).is_empty());
        assert!(ask(&rules, "./out/s1.bam", None).is_empty());
        assert!(ask(&rules, "out/data1.txt", None).is_empty());

        rules[0].protected_output = vec!["logs/*.log".to_string()];
        assert_eq!(ask(&rules, "logs/x.log", None), ["a"]);
        assert_eq!(ask(&rules, "out/s1.bam", None), ["a"]);

        let mut produced = ProducedPaths::default();
        produced.insert_literal("out/s1.bam".to_string());
        let is = |p: &ProducedPaths, i: &str| input_is_produced_paths(p, i, InputPathKind::Plain);
        assert!(is(&produced, "out/s1.bam"));
        assert!(!is(&produced, "logs/x.log"));
        produced.insert_protected("logs/*.log".to_string());
        assert!(is(&produced, "logs/x.log"));
        assert!(!is(&produced, "out/s2.bam"));
    }

    #[test]
    fn filtered_dir_producer_lookup_compiles_filter_once_for_many_outputs() {
        use std::collections::HashSet;
        // Issue #1670: a filtered directory input must compile its filter
        // once per input check, not once per produced output (which made
        // 100-rule validate/dry-run O(N^2)).
        let produced: HashSet<String> = (0..100).map(|i| format!("data/r{i}.bam")).collect();
        let kind = InputPathKind::Dir {
            filter: Some("*.txt".to_string()),
        };
        reset_glob_compile_calls();
        assert!(!input_is_produced(&produced, "data", kind.clone()));
        assert_eq!(
            glob_compile_call_count(),
            1,
            "100 produced outputs must reuse one compiled filter"
        );

        // Same guarantee for the DAG's producer lookup (missing-source,
        // readiness, and reconciliation paths).
        let mut rules: Vec<Rule> = (0..100)
            .map(|i| {
                make_rule(
                    Box::leak(format!("producer{i}").into_boxed_str()),
                    vec![],
                    vec![Box::leak(format!("data/r{i}.bam").into_boxed_str())],
                )
            })
            .collect();
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        reset_glob_compile_calls();
        assert!(
            dag.producers_for_input("data", kind.clone(), None)
                .is_empty()
        );
        assert_eq!(
            glob_compile_call_count(),
            1,
            "producers_for_input must reuse one compiled filter across outputs"
        );

        rules.push(make_rule("report", vec![], vec!["data/summary.txt"]));
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        reset_glob_compile_calls();
        assert_eq!(dag.producers_for_input("data", kind, None), vec!["report"]);
        assert_eq!(glob_compile_call_count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn input_presence_cache_distinguishes_raw_path_spellings() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        let real = base.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o000)).unwrap();
        let link = base.path().join("link");
        std::os::unix::fs::symlink("real", &link).unwrap();
        let link_slash = base.path().join("link/");
        let link_double_slash = base.path().join("link//");
        let link_dot = base.path().join("link/.");

        let result = std::panic::catch_unwind(|| {
            let dir_bare = InputPathKind::Dir { filter: None };
            // Both orders: a cached bare-symlink (stat-only) true must not
            // poison trailing-slash/dot spellings (listable-root check), and
            // a cached false must not poison the bare symlink.
            for reverse in [false, true] {
                let mut cache = InputPresenceCache::default();
                if reverse {
                    assert_eq!(
                        dir_bare.dir_path_matches_cached(&link_slash, &mut cache),
                        Some(false)
                    );
                    assert_eq!(
                        dir_bare.dir_path_matches_cached(&link_double_slash, &mut cache),
                        Some(false)
                    );
                    assert_eq!(
                        dir_bare.dir_path_matches_cached(&link_dot, &mut cache),
                        Some(false)
                    );
                    assert_eq!(
                        dir_bare.dir_path_matches_cached(&link, &mut cache),
                        Some(true)
                    );
                } else {
                    assert_eq!(
                        dir_bare.dir_path_matches_cached(&link, &mut cache),
                        Some(true)
                    );
                    assert_eq!(
                        dir_bare.dir_path_matches_cached(&link_slash, &mut cache),
                        Some(false)
                    );
                    assert_eq!(
                        dir_bare.dir_path_matches_cached(&link_double_slash, &mut cache),
                        Some(false)
                    );
                    assert_eq!(
                        dir_bare.dir_path_matches_cached(&link_dot, &mut cache),
                        Some(false)
                    );
                }
                // Plain trailing-slash spellings share the cache map with Dir
                // rules; each still resolves its own semantics.
                assert!(!input_path_present_cached(
                    &InputPathKind::Plain,
                    "link/",
                    &link_slash,
                    &mut cache
                ));
                assert!(!input_path_present_cached(
                    &InputPathKind::Plain,
                    "link//",
                    &link_double_slash,
                    &mut cache
                ));
                assert!(!input_path_present_cached(
                    &InputPathKind::Plain,
                    "link/.",
                    &link_dot,
                    &mut cache
                ));
                assert!(input_path_present_cached(
                    &InputPathKind::Plain,
                    "link",
                    &link,
                    &mut cache
                ));
                assert_eq!(cache.directory_present.len(), 4);
                // Raw base_dir spellings get distinct glob cache entries.
                assert!(!cache.glob_matches_under(&link, "*.bam"));
                assert!(!cache.glob_matches_under(&link_slash, "*.bam"));
                assert_eq!(cache.glob_matches.len(), 2);
            }
        });
        let _ = std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755));
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }

    #[test]
    fn input_is_produced_shares_directory_matching_for_concrete_sets() {
        use std::collections::HashSet;
        let produced: HashSet<String> = ["qc/a.txt", "qc/sub/b.txt", "single.txt"]
            .into_iter()
            .map(str::to_string)
            .collect();

        assert!(input_is_produced(&produced, "qc/", InputPathKind::Plain));
        assert!(input_is_produced(&produced, "qc", InputPathKind::Plain));
        assert!(input_is_produced(
            &produced,
            "qc/",
            InputPathKind::Dir {
                filter: Some("*.txt".to_string())
            }
        ));
        assert!(!input_is_produced(
            &produced,
            "qc/",
            InputPathKind::Dir {
                filter: Some("*.bam".to_string())
            }
        ));
        assert!(input_is_produced(
            &produced,
            "single.txt",
            InputPathKind::Plain
        ));
        // Known-extension file input: a produced path under a directory with
        // the same name must not satisfy the file.
        let nested: HashSet<String> = ["qc/a.txt/child.txt"]
            .into_iter()
            .map(str::to_string)
            .collect();
        assert!(!input_is_produced(
            &nested,
            "qc/a.txt",
            InputPathKind::Plain
        ));
        assert!(!input_is_produced(
            &produced,
            "missing/",
            InputPathKind::Plain
        ));
        assert!(!input_is_produced(
            &produced,
            "qc/other.txt",
            InputPathKind::Plain
        ));
        // Excluding the consumer's own outputs removes directory satisfaction
        // from own write-back artifacts, while exact matches stay historical.
        let self_only: HashSet<String> =
            ["qc/report.txt"].into_iter().map(str::to_string).collect();
        let own: HashSet<String> = ["qc/report.txt"].into_iter().map(str::to_string).collect();
        assert!(input_is_produced(&self_only, "qc/", InputPathKind::Plain));
        assert!(!input_is_produced_excluding(
            &self_only,
            "qc/",
            InputPathKind::Plain,
            Some(&own)
        ));
        assert!(input_is_produced_excluding(
            &produced,
            "qc/",
            InputPathKind::Plain,
            Some(&own)
        ));
        assert!(input_is_produced_excluding(
            &self_only,
            "qc/report.txt",
            InputPathKind::Plain,
            Some(&own)
        ));
    }

    #[test]
    fn declared_dir_input_with_filter_links_only_matching_outputs() {
        use crate::rule::FilePatterns;
        let p1 = make_rule("prep_txt", vec![], vec!["data/a.txt"]);
        let p2 = make_rule("prep_bam", vec![], vec!["data/a.bam"]);
        let mut consumer = make_rule("analyze", vec![], vec!["out.txt"]);
        consumer.input = FilePatterns::Dir {
            path: "data".to_string(),
            pattern: Some("*.txt".to_string()),
        };
        let dag = WorkflowDag::from_rules(&[p1, p2, consumer]).unwrap();
        assert_eq!(dag.dependencies("analyze").unwrap(), vec!["prep_txt"]);
    }

    #[test]
    fn dir_input_toml_form_reaches_edge_inference() {
        // H-9: the documented-TOML `{ path = ..., pattern = ... }` form
        // used to deserialize as a named map, silently losing the
        // directory edges it was supposed to guarantee. End to end:
        // parse → DAG → edge to the producer writing under the directory.
        let config = crate::config::WorkflowConfig::parse(
            r#"
            [workflow]
            name = "dir-input-toml"
            version = "0.1.0"

            [[rules]]
            name = "produce"
            output = ["data/a.txt"]
            shell = "mkdir -p data && echo x > data/a.txt"

            [[rules]]
            name = "consume"
            input = { path = "data", pattern = "*.txt" }
            output = ["out.txt"]
            shell = "cat data/*.txt > out.txt"
            "#,
        )
        .unwrap();
        let dag =
            WorkflowDag::from_rules_with_config(&config.rules, &config.config_placeholder_values())
                .unwrap();
        assert_eq!(dag.dependencies("consume").unwrap(), vec!["produce"]);
    }

    #[test]
    fn template_level_edges_unaffected_by_new_inference() {
        let step1 = make_rule("step1", vec!["input.txt"], vec!["mid.txt"]);
        let step2 = make_rule("step2", vec!["mid.txt"], vec!["output.txt"]);
        let dag = WorkflowDag::from_rules(&[step1, step2]).unwrap();
        assert_eq!(dag.edge_count(), 1);
        assert_eq!(dag.dependencies("step2").unwrap(), vec!["step1"]);
    }

    #[test]
    fn depends_on_duplicate_of_file_edge_is_deduplicated() {
        // step2 consumes mid.txt (file edge) AND declares depends_on = ["step1"]:
        // exactly one edge must exist.
        let step1 = make_rule("step1", vec!["input.txt"], vec!["mid.txt"]);
        let mut step2 = make_rule("step2", vec!["mid.txt"], vec!["output.txt"]);
        step2.depends_on = vec!["step1".to_string()];
        let dag = WorkflowDag::from_rules(&[step1, step2]).unwrap();
        assert_eq!(dag.edge_count(), 1);
        assert_eq!(dag.dependencies("step2").unwrap(), vec!["step1"]);
    }

    #[test]
    fn unresolvable_glob_keeps_old_behavior_no_edge() {
        // Unbalanced bracket — the glob cannot compile. Legacy behavior:
        // no edge, no error.
        let p = make_rule("prod", vec![], vec!["data/a.txt"]);
        let c = make_rule("cons", vec!["data/[.txt"], vec!["out.txt"]);
        let dag = WorkflowDag::from_rules(&[p, c]).unwrap();
        assert!(dag.dependencies("cons").unwrap().is_empty());
    }

    #[test]
    fn config_placeholder_paths_connect_when_values_align() {
        // The same logical path expressed through different config keys
        // (unsupervised: umap_n_neighbors vs leiden_n_neighbors) must form
        // an edge once both expand to the same string.
        let prod = make_rule(
            "umap",
            vec![],
            vec!["results/{config.umap_metric}_{config.umap_n_neighbors}_graph.pickle"],
        );
        let cons = make_rule(
            "leiden",
            vec!["results/{config.leiden_metric}_{config.leiden_n_neighbors}_graph.pickle"],
            vec!["out.csv"],
        );
        let values = HashMap::from([
            ("config.umap_metric".to_string(), "euclidean".to_string()),
            ("config.umap_n_neighbors".to_string(), "15".to_string()),
            ("config.leiden_metric".to_string(), "euclidean".to_string()),
            ("config.leiden_n_neighbors".to_string(), "15".to_string()),
        ]);
        let dag =
            WorkflowDag::from_rules_with_config(&[prod.clone(), cons.clone()], &values).unwrap();
        assert_eq!(dag.dependencies("leiden").unwrap(), vec!["umap"]);

        // Different values → no edge.
        let divergent = HashMap::from([
            ("config.umap_metric".to_string(), "euclidean".to_string()),
            ("config.umap_n_neighbors".to_string(), "15".to_string()),
            ("config.leiden_metric".to_string(), "cosine".to_string()),
            ("config.leiden_n_neighbors".to_string(), "15".to_string()),
        ]);
        let dag =
            WorkflowDag::from_rules_with_config(&[prod.clone(), cons.clone()], &divergent).unwrap();
        assert!(dag.dependencies("leiden").unwrap().is_empty());
    }

    #[test]
    fn differently_named_wildcards_at_same_positions_connect() {
        // Issue #863: a pair-scoped consumer names its wildcards
        // `{experiment}` where the group-scoped producer says `{sample}` —
        // the same positional template, so the edge must still connect
        // (engine execution binds concrete values per instance; only the
        // DAG view was missing the link).
        let prod = make_rule("bqsr", vec![], vec!["bqsr/{sample}/{sample}.bqsr.bam"]);
        let cons = make_rule(
            "mutect2_paired",
            vec!["bqsr/{experiment}/{experiment}.bqsr.bam"],
            vec!["variants/{pair_id}.vcf"],
        );
        let dag = WorkflowDag::from_rules(&[prod, cons]).unwrap();
        assert_eq!(dag.dependencies("mutect2_paired").unwrap(), vec!["bqsr"]);
    }

    #[test]
    fn canonical_match_requires_same_positional_shape() {
        // Differently SHAPED templates are different path families —
        // canonicalization must not fabricate an edge.
        let prod = make_rule("a", vec![], vec!["out/{sample}.bam"]);
        let cons = make_rule("b", vec!["out/{sample}/{sample}.bam"], vec!["o.txt"]);
        let dag = WorkflowDag::from_rules(&[prod, cons]).unwrap();
        assert!(dag.dependencies("b").unwrap().is_empty());

        // Same shape, different literal segments → still no edge.
        let prod = make_rule("c", vec![], vec!["bqsr/{sample}/{sample}.bam"]);
        let cons = make_rule(
            "d",
            vec!["bqsr2/{experiment}/{experiment}.bam"],
            vec!["o.txt"],
        );
        let dag = WorkflowDag::from_rules(&[prod, cons]).unwrap();
        assert!(dag.dependencies("d").unwrap().is_empty());
    }

    #[test]
    fn same_named_wildcards_still_connect_after_canonical_fallback() {
        // The exact match (branch 1) resolves same-name templates before the
        // canonical fallback is reached; the fallback must not duplicate or
        // distort that edge.
        let prod = make_rule("bqsr", vec![], vec!["bqsr/{sample}/{sample}.bqsr.bam"]);
        let cons = make_rule(
            "collect",
            vec!["bqsr/{sample}/{sample}.bqsr.bam"],
            vec!["done.txt"],
        );
        let dag = WorkflowDag::from_rules(&[prod, cons]).unwrap();
        assert_eq!(dag.dependencies("collect").unwrap(), vec!["bqsr"]);
    }

    #[test]
    fn canonical_fallback_does_not_create_self_edge_on_write_back() {
        // A rule writing into its own wildcard template must not gain a
        // self-edge via the canonical pass.
        let prod = make_rule(
            "sort",
            vec!["raw/{sample}.bam"],
            vec!["raw/{sample}.sorted.bam"],
        );
        let dag = WorkflowDag::from_rules(&[prod]).unwrap();
        assert!(dag.dependencies("sort").unwrap().is_empty());
    }

    #[test]
    fn write_back_into_input_dir_does_not_create_a_self_edge() {
        // A summary rule reads a directory and writes its report INTO it
        // (mag's concat_quast: input `QC/`, output `QC/quast_bin_summary.tsv`).
        // The directory-prefix inference must not make the rule depend on
        // itself — that would surface as a bogus cycle.
        let rule = make_rule(
            "concat_quast",
            vec!["{config.out_dir}/GenomeBinning/QC"],
            vec!["{config.out_dir}/GenomeBinning/QC/quast_bin_summary.tsv"],
        );
        let values = HashMap::from([("config.out_dir".to_string(), "results".to_string())]);
        let dag = WorkflowDag::from_rules_with_config(&[rule], &values).unwrap();
        assert!(dag.dependencies("concat_quast").unwrap().is_empty());
    }

    #[test]
    fn file_like_input_gets_no_directory_edges() {
        // Known extension → file semantics → exact edge only, no prefix edges.
        let p1 = make_rule("prod_a", vec![], vec!["refs/genome.fa"]);
        let p2 = make_rule("prod_b", vec![], vec!["refs/genes.gtf"]);
        let c = make_rule("cons", vec!["refs/genome.fa"], vec!["out.txt"]);
        let dag = WorkflowDag::from_rules(&[p1, p2, c]).unwrap();
        assert_eq!(dag.dependencies("cons").unwrap(), vec!["prod_a"]);
    }

    #[test]
    fn concrete_input_matches_template_output_across_dir() {
        // Template wildcard covers an intermediate directory too.
        let p = make_rule("prep", vec![], vec!["libraries/{lib}/reads.fq"]);
        let c = make_rule("quant", vec!["libraries/L1/reads.fq"], vec!["quant.txt"]);
        let dag = WorkflowDag::from_rules(&[p, c]).unwrap();
        assert_eq!(dag.dependencies("quant").unwrap(), vec!["prep"]);
    }

    #[test]
    fn non_matching_concrete_input_creates_no_edges() {
        // Concrete input that neither exact-matches nor fits any template
        // output, and looks like a file (known extension): no edges.
        let p = make_rule("prod", vec![], vec!["results/final.bam"]);
        let c = make_rule("cons", vec!["results/other.txt"], vec!["out.txt"]);
        let dag = WorkflowDag::from_rules(&[p, c]).unwrap();
        assert!(dag.dependencies("cons").unwrap().is_empty());
    }

    // ---- Mermaid / metro export tests -------------------------------------

    #[test]
    fn mermaid_export_has_nodes_and_edges() {
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid.txt"]),
            make_rule("b", vec!["mid.txt"], vec!["out.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_mermaid();
        assert!(mmd.starts_with("graph LR\n"));
        assert!(mmd.contains("n0[\"a\"]"));
        assert!(mmd.contains("n1[\"b\"]"));
        assert!(mmd.contains("n0 --> n1"));
        // Plain Mermaid must not carry %%metro directives.
        assert!(!mmd.contains("%%metro"));
    }

    #[test]
    fn metro_export_single_stage_is_flat() {
        // `make_rule` uses `echo <name>` shells — no stage keywords — so both
        // rules collapse to the generic line and no section is emitted.
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid.txt"]),
            make_rule("b", vec!["mid.txt"], vec!["out.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        assert!(mmd.contains("%%metro line: generic | Analysis | #79706E"));
        assert!(mmd.contains("graph LR"));
        assert!(mmd.contains("n0[\"a\"]"));
        assert!(mmd.contains("n0 -->|generic| n1"));
        assert!(!mmd.contains("subgraph"));
        // No isolated nodes → no off-track directive.
        assert!(!mmd.contains("off_track"));
    }

    #[test]
    fn metro_export_isolated_rules_go_off_track() {
        // Rules without dataflow edges (terminal exports) are auxiliary —
        // nf-metro renders them off-track so the main trunk stays wide
        // (live: 7-station mixscape went from portrait 0.62 to landscape
        // 4.2 with 4 off-track stations). The directive is skipped when
        // EVERY node is isolated (nothing to route).
        let mut chain = make_rule("a", vec!["in.txt"], vec!["mid.txt"]);
        chain.shell = Some("fastqc in.txt".to_string());
        let sink = make_rule("b", vec!["mid.txt"], vec!["out.txt"]);
        let export = make_rule("export_annot", vec![], vec![]);
        let rules = vec![chain, sink, export];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        assert!(mmd.contains("%%metro off_track: n2"));
    }

    #[test]
    fn metro_export_all_isolated_omits_off_track() {
        // No edges at all (wildcard-only DAGs with no concrete matches):
        // the directive would mark every station off-track with no trunk
        // left to route — skipped entirely.
        let a = make_rule("a", vec!["in.txt"], vec!["mid.txt"]);
        let b = make_rule("b", vec![], vec![]);
        let rules = vec![a, b];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        assert!(!mmd.contains("off_track"));
        assert!(mmd.contains("n0[\"a\"]"));
        assert!(mmd.contains("n1[\"b\"]"));
    }

    #[test]
    fn metro_export_module_namespaces_become_sections() {
        // `module::rule` namespaces form flow-ordered sections (the nf-core
        // structure), while the stage line flows through them; station
        // labels drop the redundant module prefix.
        let mut trim = make_rule("fastq_qc::trimgalore", vec!["reads.fq"], vec!["trimmed.fq"]);
        trim.shell = Some("trim_galore reads.fq".to_string());
        let mut align = make_rule(
            "alignment::star_align",
            vec!["trimmed.fq"],
            vec!["mapped.bam"],
        );
        align.shell = Some("STAR --runThreadN 8".to_string());
        let rules = vec![trim, align];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        assert!(mmd.contains("subgraph fastq_qc [Read QC]"));
        assert!(mmd.contains("subgraph alignment [Alignment]"));
        // Station labels are the bare rule names (no `module::` prefix).
        assert!(mmd.contains("n0[\"trimgalore\"]"));
        assert!(mmd.contains("n1[\"star_align\"]"));
        // The cross-section edge carries the SOURCE rule's stage line;
        // a TERMINAL destination instead receives its own (destination)
        // line so the station is painted on its own stage (live: fetchngs
        // reporting terminal previously rendered gray on the Analysis line).
        assert!(mmd.contains("n0 -->|align| n1"));
    }

    #[test]
    fn metro_export_include_modules_place_prefixless_rules() {
        // `[[include]]` without `namespace = "..."` keeps rule names
        // prefixless; the module map must place them into their module
        // section (not fall back to the stage — which can merge distinct
        // modules and cycle the section graph, live: community mag).
        // Digit-leading file stems are sanitized to valid mermaid ids.
        let mut preprocess = make_rule("fastp", vec!["reads.fq"], vec!["trimmed.fq"]);
        preprocess.shell = Some("fastp -i reads.fq".to_string());
        let mut assemble = make_rule("spades_S1", vec!["trimmed.fq"], vec!["contigs.fa"]);
        assemble.shell = Some("spades.py -o out".to_string());
        let rules = vec![preprocess, assemble];
        let modules: HashMap<String, Vec<String>> = HashMap::from([
            ("01_preprocessing".to_string(), vec!["fastp".to_string()]),
            ("02_assembly".to_string(), vec!["spades".to_string()]),
        ]);
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag
            .to_metro(&rules, Some(&modules), MetroGranularity::Rule)
            .unwrap();
        assert!(mmd.contains("subgraph s_01_preprocessing [Preprocessing]"));
        assert!(mmd.contains("subgraph s_02_assembly [Assembly]"));
        assert!(!mmd.contains("subgraph qc [Read QC]"));
        // The inter-section edge is emitted with the source rule's stage line.
        assert!(mmd.contains("n0 -->|generic| n1"));
    }

    #[test]
    fn metro_export_cyclic_module_sections_contract_into_one() {
        // Bidirectional module pair (live: community ampliseq — dada2
        // trims reads that QC plots consume while dada2 quality reports
        // sit in the qc module): the section condensation has a cycle,
        // so both modules contract into one merged section instead of
        // assuming an acyclic module order.
        let mut fastqc = make_rule("qc::fastqc", vec!["reads.fq"], vec!["reads_fastqc.html"]);
        fastqc.shell = Some("fastqc reads.fq".to_string());
        let mut filtntrim = make_rule(
            "dada2::filtntrim",
            vec!["reads_fastqc.html"],
            vec!["trimmed.fq"],
        );
        filtntrim.shell = Some("echo filterAndTrim".to_string());
        let mut read_plot = make_rule("qc::read_plot", vec!["trimmed.fq"], vec!["qc_plot.pdf"]);
        read_plot.shell = Some("echo plotQualityProfile".to_string());
        let mut multiqc = make_rule("report::multiqc", vec!["qc_plot.pdf"], vec!["report.html"]);
        multiqc.shell = Some("multiqc .".to_string());
        let rules = vec![fastqc, filtntrim, read_plot, multiqc];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        // One merged section holds both modules (id joins the members,
        // display joins their titles); no standalone sections remain.
        assert!(
            mmd.contains("subgraph qc_dada2 [Read QC · QC · Dada2]"),
            "merged section missing:\n{mmd}"
        );
        assert!(!mmd.contains("subgraph qc ["));
        assert!(!mmd.contains("subgraph dada2 ["));
        // Both directions flow inside the merged section; the downstream
        // reporting module keeps its own section after the merged one.
        assert!(mmd.contains("n0 -->|qc| n1"));
        assert!(mmd.contains("n1 -->|generic| n2"));
        assert!(mmd.contains("subgraph report [Reporting]"));
        let merged_end = mmd
            .rfind("    end\n")
            .expect("multi-section map has end blocks");
        let merged_pos = mmd.find("subgraph qc_dada2").unwrap();
        let report_pos = mmd.find("subgraph report").unwrap();
        assert!(
            merged_pos < report_pos && report_pos < merged_end,
            "reporting section must follow the merged section:\n{mmd}"
        );
    }

    #[test]
    fn metro_merged_members_use_full_names_and_normalized_raw_stages() {
        // Merged members used to shrink to first words ("Read · Branches")
        // and raw custom-stage tags kept their lowercase fallback ("its").
        // Full module titles + one normalization through the same
        // title-case rules keep the second line readable (live: ampliseq
        // "Read QC · Dada2 · Analysis · …", eager "Read QC\nBranches").
        // Section-level cycle through FOUR distinct rules (no rule-level
        // cycle — the real ampliseq shape: rename → qc and qc → rename via
        // different rules), one side stage-based with a non-canonical tag.
        let mut n1 = make_rule("mm_trim", vec!["reads.fq"], vec!["a.out"]);
        n1.shell = Some("echo trim".to_string());
        n1.tags = vec!["rename".to_string()]; // custom stage → raw display
        let mut d = make_rule("qc::d", vec!["a.out"], vec!["d.out"]);
        d.shell = Some("fastqc a.out".to_string());
        let mut e = make_rule("qc::e", vec!["d.out"], vec!["e.out"]);
        e.shell = Some("fastqc d.out".to_string());
        let mut n2 = make_rule("mm_merge", vec!["e.out"], vec!["c.out"]);
        n2.shell = Some("echo merge".to_string());
        n2.tags = vec!["rename".to_string()];
        let mut r = make_rule("report::r", vec!["c.out"], vec!["rep.html"]);
        r.shell = Some("multiqc .".to_string());
        let rules = vec![n1, d, e, n2, r];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        // The pair contracts (rename → qc → rename) into one section ahead
        // of reporting; the second line lists full titles, the raw
        // custom-stage "rename" is normalized to "Rename", and the
        // dominant stage ("rename") is not repeated there.
        let label = mmd
            .lines()
            .find(|l| l.contains("subgraph") && l.contains("·"))
            .unwrap_or_else(|| panic!("no merged subgraph:\n{mmd}"));
        assert!(
            label.contains("Rename · QC"),
            "unexpected merged label: {label}"
        );
        assert!(
            !label.contains("rename \u{00b7} Rename") && !label.contains("\\nrename"),
            "raw stage tag leaked into merged label: {label}"
        );
    }

    #[test]
    fn metro_export_multi_stage_emits_sections() {
        let mut qc = make_rule("fastqc", vec!["reads.fq"], vec!["reads_fastqc.html"]);
        qc.shell = Some("fastqc reads.fq".to_string());
        let mut align = make_rule("align", vec!["reads.fq"], vec!["mapped.bam"]);
        align.shell = Some("bwa mem ref.fa reads.fq > mapped.sam".to_string());
        let rules = vec![qc, align];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        assert!(mmd.contains("%%metro line: qc | Read QC | #4C78A8"));
        assert!(mmd.contains("%%metro line: align | Alignment | #54A24B"));
        assert!(mmd.contains("subgraph qc [Read QC]"));
        assert!(mmd.contains("subgraph align [Alignment]"));
    }

    #[test]
    fn metro_export_cross_stage_edge_follows_sections() {
        // qc → trim dependency: the edge must carry the source (qc) line and
        // appear after all `end` blocks (nf-metro's inter-section rule).
        let mut qc = make_rule("fastqc", vec!["reads.fq"], vec!["reads_fastqc.html"]);
        qc.shell = Some("fastqc reads.fq".to_string());
        let mut trim = make_rule("trim", vec!["reads_fastqc.html"], vec!["trimmed.fq"]);
        trim.shell = Some("fastp -i reads.fastq.gz".to_string());
        let rules = vec![qc, trim];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        assert!(mmd.contains("n0 -->|trim| n1"));
        let last_end = mmd
            .rfind("    end\n")
            .expect("multi-stage map has sections");
        let edge_pos = mmd.rfind("-->|trim|").expect("cross-stage edge exists");
        assert!(
            edge_pos > last_end,
            "cross-stage edge must follow all `end` blocks:\n{mmd}"
        );
    }

    #[test]
    fn metro_export_explicit_tag_overrides_inference() {
        // The rule's `tags` categorize it as QC even though its shell says
        // `bwa` (an aligner) — explicit tags win over keyword inference.
        let mut rule = make_rule("align_as_qc", vec!["reads.fq"], vec!["out.bam"]);
        rule.shell = Some("bwa mem ref.fa reads.fq".to_string());
        rule.tags = vec!["qc".to_string()];
        let rules = vec![rule];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        assert!(mmd.contains("%%metro line: qc | Read QC | #4C78A8"));
        assert!(!mmd.contains("%%metro line: align"));
    }

    #[test]
    fn mermaid_export_escapes_special_characters_in_rule_names() {
        let mut a = make_rule("a", vec![], vec!["mid.txt"]);
        a.name = "rule\"with\"quotes".to_string();
        let mut b = make_rule("b", vec!["mid.txt"], vec!["out.txt"]);
        b.name = "rule[bracket]".to_string();
        let rules = vec![a, b];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_mermaid();
        // Double quotes must not terminate the label early.
        assert!(
            mmd.contains("n0[\"rule'with'quotes\"]"),
            "escaped rule name not found in:\n{mmd}"
        );
        // Brackets must not terminate the label early.
        assert!(
            mmd.contains("n1[\"rule(bracket)\"]"),
            "escaped bracket not found in:\n{mmd}"
        );
    }

    #[test]
    fn metro_line_ids_survive_sanitize_collisions() {
        // `de-analysis` and `de_analysis` both sanitize to `de_analysis`;
        // nf-metro keeps the first declaration of an id, so the second
        // line must be deduplicated (`_2`) or it silently disappears.
        let mut a = make_rule("a", vec![], vec!["mid.txt"]);
        a.tags = vec!["de-analysis".to_string()];
        let mut b = make_rule("b", vec!["mid.txt"], vec!["out.txt"]);
        b.tags = vec!["de_analysis".to_string()];
        let rules = vec![a, b];
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        assert!(
            mmd.contains("%%metro line: de_analysis | de-analysis |")
                && mmd.contains("%%metro line: de_analysis_2 | de_analysis |"),
            "both colliding lines must be declared:\n{mmd}"
        );
        assert_eq!(
            mmd.matches("%%metro line:").count(),
            2,
            "exactly the two lines:\n{mmd}"
        );
    }

    #[test]
    fn metro_export_escapes_special_characters_in_rule_and_stage_names() {
        let mut a = make_rule("a", vec![], vec!["mid.txt"]);
        a.name = "rule|with|pipes".to_string();
        a.tags = vec!["stage]bracket".to_string()];
        let mut b = make_rule("b", vec!["mid.txt"], vec!["out.txt"]);
        b.name = "rule\"quote\"".to_string();
        b.tags = vec!["stage|pipe".to_string()];
        let rules = vec![a, b];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        // Line directive field separators must survive display names.
        assert!(
            mmd.contains("%%metro line: stage_bracket | stage bracket | "),
            "escaped stage bracket not in line directive:\n{mmd}"
        );
        assert!(
            mmd.contains("%%metro line: stage_pipe | stage/pipe | "),
            "escaped stage pipe not in line directive:\n{mmd}"
        );
        // Subgraph title brackets must not terminate early.
        assert!(
            mmd.contains("subgraph stage_bracket [stage bracket]"),
            "escaped subgraph title not found:\n{mmd}"
        );
        assert!(
            mmd.contains("subgraph stage_pipe [stage/pipe]"),
            "escaped subgraph pipe title not found:\n{mmd}"
        );
        // Node labels must escape quotes and pipes.
        assert!(
            mmd.contains("n0[\"rule/with/pipes\"]"),
            "escaped pipe in node label not found:\n{mmd}"
        );
        assert!(
            mmd.contains("n1[\"rule'quote'\"]"),
            "escaped quote in node label not found:\n{mmd}"
        );
    }

    #[test]
    fn metro_export_single_stage_indentation_is_consistent() {
        let rules = vec![
            make_rule("a", vec!["in.txt"], vec!["mid.txt"]),
            make_rule("b", vec!["mid.txt"], vec!["out.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        let lines: Vec<&str> = mmd.lines().collect();
        let station_line = lines
            .iter()
            .find(|l| l.contains("n0[\"a\"]"))
            .expect("station line exists");
        let edge_line = lines
            .iter()
            .find(|l| l.contains("n0 -->|generic| n1"))
            .expect("edge line exists");
        assert_eq!(
            station_line.len() - station_line.trim_start().len(),
            edge_line.len() - edge_line.trim_start().len(),
            "single-stage station and edge must share the same indentation:\n{mmd}"
        );
    }

    #[test]
    fn metro_process_granularity_collapses_tool_chains() {
        // `samtools sort` → `samtools index` → `samtools stats` is one tool
        // chain; process granularity renders a single "SAMtools" stop.
        let mut rules = vec![
            make_rule("sort", vec!["reads.bam"], vec!["sorted.bam"]),
            make_rule("index", vec!["sorted.bam"], vec!["sorted.bam.bai"]),
            make_rule("stats", vec!["sorted.bam"], vec!["stats.txt"]),
            make_rule("multiqc_report", vec!["stats.txt"], vec!["report.html"]),
        ];
        rules[0].shell = Some("samtools sort -o sorted.bam reads.bam".into());
        rules[1].shell = Some("samtools index sorted.bam".into());
        rules[2].shell = Some("samtools stats sorted.bam > stats.txt".into());
        rules[3].shell = Some("multiqc .".into());
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mmd = dag
            .to_metro(&rules, None, MetroGranularity::Process)
            .unwrap();
        assert!(
            mmd.contains("n0[\"SAMtools\"]"),
            "chain collapses into one tool-named station:\n{mmd}"
        );
        assert!(
            !mmd.contains("n1[") && !mmd.contains("n2["),
            "merged rules no longer get their own stations:\n{mmd}"
        );
        assert!(
            mmd.contains("n0 -->|report| n3"),
            "terminal destination rides its own (report) line likewise:\n{mmd}"
        );

        // Rule granularity keeps the same workflow expanded.
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        assert!(
            mmd.contains("n1["),
            "rule granularity keeps every stop:\n{mmd}"
        );
    }

    #[test]
    fn metro_process_granularity_keeps_independent_uses_separate() {
        // Two FastQC rules not chain-connected (raw vs trimmed reads) stay
        // separate stops, numbered onward within their section.
        let mut rules = vec![
            make_rule("fastqc_raw", vec!["raw.fq"], vec!["raw_fastqc/"]),
            make_rule("trim", vec!["raw.fq"], vec!["trimmed.fq"]),
            make_rule(
                "fastqc_trimmed",
                vec!["trimmed.fq"],
                vec!["trimmed_fastqc/"],
            ),
        ];
        rules[0].shell = Some("fastqc raw.fq".into());
        rules[1].shell = Some("fastp -i raw.fq -o trimmed.fq".into());
        rules[2].shell = Some("fastqc trimmed.fq".into());
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mmd = dag
            .to_metro(&rules, None, MetroGranularity::Process)
            .unwrap();
        assert!(mmd.contains("n0[\"FastQC\"]"), "raw-read stop kept:\n{mmd}");
        assert!(
            mmd.contains("n2[\"FastQC (2)\"]"),
            "independent same-tool use gets its own numbered stop:\n{mmd}"
        );
        assert!(
            mmd.contains("n1[\"fastp\"]"),
            "different-tool rule keeps its rule station:\n{mmd}"
        );
    }

    #[test]
    fn metro_process_granularity_merge_never_crosses_sections() {
        // A tool chain bridging two module sections must not merge across
        // the boundary: each section keeps its own station.
        let mut rules = vec![
            make_rule("align_reads", vec!["reads.fq"], vec!["aln.bam"]),
            make_rule("qc_align", vec!["aln.bam"], vec!["qc/"]),
        ];
        rules[0].shell = Some("bwa mem ref.fa reads.fq > aln.bam".into());
        rules[1].shell = Some("fastqc aln.bam".into());
        let mut modules: HashMap<String, Vec<String>> = HashMap::new();
        modules.insert("alignment".to_string(), vec!["align_reads".to_string()]);
        modules.insert("bam_qc".to_string(), vec!["qc_align".to_string()]);
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mmd = dag
            .to_metro(&rules, Some(&modules), MetroGranularity::Process)
            .unwrap();
        assert!(
            mmd.contains("subgraph alignment [Alignment]") && mmd.contains("n0[\"BWA\"]"),
            "first section keeps its tool station:\n{mmd}"
        );
        assert!(
            mmd.contains("subgraph bam_qc [BAM QC]") && mmd.contains("n1[\"FastQC\"]"),
            "second section keeps its own station (no cross-section merge):\n{mmd}"
        );
    }

    #[test]
    fn metro_export_orders_stations_topologically_within_section() {
        // A left-to-right transit map needs producers left of consumers
        // INSIDE a section; file order can violate dataflow (ported
        // workflows group rules by module — live: community eager's
        // kraken_merge precedes kraken_parse in file order, which
        // nf-metro rejects as collinear routing defects).
        let mut rules = vec![
            make_rule("qc_consumer", vec!["mid.txt"], vec!["out.txt"]),
            make_rule("qc_producer", vec!["in.txt"], vec!["mid.txt"]),
        ];
        rules[0].shell = Some("fastqc mid.txt".into());
        rules[1].shell = Some("fastqc in.txt".into());
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        let producer = mmd.find("n1[\"qc_producer\"]").expect("producer station");
        let consumer = mmd.find("n0[\"qc_consumer\"]").expect("consumer station");
        assert!(
            producer < consumer,
            "producer must sit left of its consumer within the section:\n{mmd}"
        );
    }

    #[test]
    fn metro_module_granularity_emits_one_station_per_section() {
        // Publication tier: stations are the sections themselves (flat
        // graph, no subgraphs), edges are deduplicated section dataflow,
        // each station colored by its section's dominant stage.
        let mut rules = vec![
            make_rule("qc_raw", vec!["raw.fq"], vec!["qc_raw/"]),
            make_rule("align_reads", vec!["raw.fq"], vec!["aln.bam"]),
            make_rule("qc_bam", vec!["aln.bam"], vec!["qc_bam/"]),
            make_rule("report_all", vec!["qc_raw/", "qc_bam/"], vec!["report/"]),
        ];
        rules[0].shell = Some("fastqc raw.fq".into());
        rules[1].shell = Some("bwa mem ref.fa raw.fq > aln.bam".into());
        rules[2].shell = Some("fastqc aln.bam".into());
        rules[3].shell = Some("multiqc .".into());
        let mut modules: HashMap<String, Vec<String>> = HashMap::new();
        modules.insert("fastq_qc".to_string(), vec!["qc_raw".to_string()]);
        modules.insert("alignment".to_string(), vec!["align_reads".to_string()]);
        modules.insert("bam_qc".to_string(), vec!["qc_bam".to_string()]);
        modules.insert("report".to_string(), vec!["report_all".to_string()]);
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mmd = dag
            .to_metro(&rules, Some(&modules), MetroGranularity::Module)
            .unwrap();
        assert!(
            !mmd.contains("subgraph"),
            "module tier is flat — sections ARE the stations:\n{mmd}"
        );
        assert!(mmd.contains("n0[\"Read QC\"]"), "fastq_qc station:\n{mmd}");
        assert!(
            mmd.contains("n1[\"Alignment\"]"),
            "alignment station:\n{mmd}"
        );
        assert!(mmd.contains("n2[\"BAM QC\"]"), "bam_qc station:\n{mmd}");
        assert!(mmd.contains("n3[\"Reporting\"]"), "report station:\n{mmd}");
        assert!(
            mmd.contains("n1 -->|align| n2"),
            "alignment -> bam_qc edge:\n{mmd}"
        );
        assert!(
            mmd.contains("n2 -->|qc| n3"),
            "bam_qc -> report edge:\n{mmd}"
        );
        assert!(
            mmd.contains("n0 -->|qc| n3"),
            "fastq_qc -> report edge:\n{mmd}"
        );
    }

    // ── Audit remediation: DOT escaping, metro reserved ids ────────────────

    #[test]
    fn to_dot_clustered_escapes_rule_names() {
        // `--expanded` concatenates arbitrary scatter values into rule
        // names: a raw `"` or `\` would end the DOT string early and break
        // the graph. `to_dot` escapes via `{:?}`; the clustered export must
        // match.
        let rules = vec![
            make_rule(r#"say "hi""#, vec![], vec!["a.txt"]),
            make_rule(r"back\slash", vec!["a.txt"], vec!["b.txt"]),
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let dot = dag.to_dot_clustered().unwrap();
        assert!(
            dot.contains(r#""say \"hi\"""#),
            "quoted name escaped:\n{dot}"
        );
        assert!(
            dot.contains(r#""back\\slash""#),
            "backslash name escaped:\n{dot}"
        );
    }

    #[test]
    fn metro_export_escapes_reserved_section_ids_and_empty_titles() {
        // A section named `end` would emit `subgraph end [...]`, closing
        // the diagram at that line; an empty title would emit
        // `subgraph stage []`.
        let mut align = make_rule("alignment::star_align", vec!["reads.fq"], vec!["a.bam"]);
        align.shell = Some("STAR".to_string());
        let mut finish = make_rule("end::finalize", vec!["a.bam"], vec!["b.txt"]);
        finish.shell = Some("echo done".to_string());
        let rules = vec![align, finish];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mmd = dag.to_metro(&rules, None, MetroGranularity::Rule).unwrap();
        assert!(
            mmd.contains("subgraph s_end ["),
            "reserved id escaped:\n{mmd}"
        );
        assert!(!mmd.contains("subgraph end"), "raw reserved id:\n{mmd}");

        // Titles never render empty.
        assert_eq!(metro_section_title("", "stage"), "stage");
        assert_eq!(metro_section_title("   ", "stage"), "stage");
        assert_eq!(metro_section_title("Read QC", "x"), "Read QC");
    }

    // ── Issue #1017: transitive-dependent closure ────────────────────────

    #[test]
    fn transitive_dependents_linear_chain() {
        // A → B → C → D: transitive_dependents(B) = [C, D].
        let mut a = make_rule("a", vec![], vec!["a.txt"]);
        a.shell = Some("echo a".into());
        let mut b = make_rule("b", vec!["a.txt"], vec!["b.txt"]);
        b.shell = Some("echo b".into());
        let mut c = make_rule("c", vec!["b.txt"], vec!["c.txt"]);
        c.shell = Some("echo c".into());
        let mut d = make_rule("d", vec!["c.txt"], vec!["d.txt"]);
        d.shell = Some("echo d".into());
        let dag = WorkflowDag::from_rules(&[a, b, c, d]).unwrap();

        let closure = dag.transitive_dependents("b").unwrap();
        assert_eq!(closure, vec!["c".to_string(), "d".to_string()]);

        let closure_a = dag.transitive_dependents("a").unwrap();
        assert_eq!(
            closure_a,
            vec!["b".to_string(), "c".to_string(), "d".to_string()]
        );

        // Leaf node: no downstream.
        let closure_d = dag.transitive_dependents("d").unwrap();
        assert!(closure_d.is_empty());
    }

    #[test]
    fn transitive_dependents_diamond() {
        //     B
        //   ↙   ↘
        //  C     D
        //   ↘   ↙
        //     E
        let mut a = make_rule("a", vec![], vec!["a.txt"]);
        a.shell = Some("echo a".into());
        let mut b = make_rule("b", vec!["a.txt"], vec!["b.txt"]);
        b.shell = Some("echo b".into());
        let mut c = make_rule("c", vec!["b.txt"], vec!["c.txt"]);
        c.shell = Some("echo c".into());
        let mut d = make_rule("d", vec!["b.txt"], vec!["d.txt"]);
        d.shell = Some("echo d".into());
        let mut e = make_rule("e", vec!["c.txt", "d.txt"], vec!["e.txt"]);
        e.shell = Some("echo e".into());
        let dag = WorkflowDag::from_rules(&[a, b, c, d, e]).unwrap();

        let closure = dag.transitive_dependents("b").unwrap();
        // Topological order: C and D both appear before E.
        assert!(closure.contains(&"c".to_string()));
        assert!(closure.contains(&"d".to_string()));
        assert!(closure.contains(&"e".to_string()));
        let pos_c = closure.iter().position(|r| r == "c").unwrap();
        let pos_d = closure.iter().position(|r| r == "d").unwrap();
        let pos_e = closure.iter().position(|r| r == "e").unwrap();
        assert!(pos_c < pos_e, "C before E: {closure:?}");
        assert!(pos_d < pos_e, "D before E: {closure:?}");
    }

    #[test]
    fn transitive_dependents_unknown_rule_errors() {
        let rules = vec![make_rule("only", vec![], vec!["x.txt"])];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        assert!(dag.transitive_dependents("ghost").is_err());
    }
}
