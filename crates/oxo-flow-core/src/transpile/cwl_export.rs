//! CWL v1.2 `CommandLineTool` **export** (issue #1526): emit a parsed
//! [`WorkflowConfig`] as one CWL v1.2 document — a `Workflow` skeleton plus
//! one `CommandLineTool` per rule, packaged in a single `$graph`.
//!
//! Design contract, mirroring the Nextflow exporter's policy:
//!
//! - **Reuse, never retype.** The emitter reads the engine's parsed model
//!   (`WorkflowConfig` rules + the [`WorkflowDag`] the caller already
//!   built); it invents no second representation of the workflow. Memory
//!   strings go through the scheduler's own [`parse_memory_mb`], threads
//!   through [`Rule::effective_threads`].
//! - **Hard error, never silent loss.** Every rule or workflow field the
//!   export cannot carry aborts naming the construct (with the source line
//!   when the authored document is supplied). The gate is exhaustive by
//!   construction: each rule and the whole document are serialized and
//!   their keys checked against the handled allowlists, so a future model
//!   field can never be dropped silently. There is no lenient escape
//!   hatch — conda, singularity, venv, modules, `log`, `benchmark`,
//!   non-core resources, and every fan-out construct are refusals, never
//!   hints.
//! - **Determinism.** Output is a pure function of the parsed workflow:
//!   tools emit in declaration order, ids and maps are sorted, no
//!   timestamps, no hash-map iteration. Emitting twice yields
//!   byte-identical text.
//! - **Honest scoping.** The export is a static, archival projection of a
//!   CONCRETE workflow: any engine wildcard (`{sample}`, `{chr}`, …) in an
//!   input/output pattern is fan-out and refuses — per-instance expansion
//!   is beyond a static export. `when`-gates, scatter, transforms, pairs,
//!   values tables, includes, and dynamic `output_pattern` discovery
//!   refuse the same way.

use crate::config::WorkflowConfig;
use crate::dag::WorkflowDag;
use crate::error::{OxoFlowError, Result};
use crate::rule::{FilePatterns, Rule};
use crate::scheduler::parse_memory_mb;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::LazyLock;

/// The workflow-level sections the exporter handles. Anything else in the
/// serialized document is a hard error naming the section.
///
/// - `config` keys must be consumed by a `{config.key}` placeholder (or be
///   engine-injected); unconsumed keys refuse.
/// - `defaults` keys are allowed only because the CLI export path folds
///   them onto the rules with the engine's own
///   [`WorkflowConfig::apply_defaults`] — every handled key is a key that
///   function consumes. `[defaults] shell_prelude` is deliberately absent:
///   the fold does not carry it, so a prelude would be lost silently.
/// - `types` catalogs are carried as warnings (no CWL counterpart; loud,
///   never silent).
const HANDLED_TOP_LEVEL_KEYS: &[&str] = &[
    "workflow",
    "config",
    "defaults",
    "types",
    "rules",
    "env_groups",
];

/// The `[workflow]` keys the exporter carries (name/version/description
/// travel into the document's header comments and the skeleton's
/// `label`/`doc`). Everything else — `sample_pattern` (fan-out intent),
/// `metadata_file`/`metadata_schema` (the metadata contract), hooks,
/// `interpreter_map`, … — has no CWL counterpart and refuses.
const HANDLED_WORKFLOW_KEYS: &[&str] = &["name", "version", "description"];

/// The `[defaults]` keys [`WorkflowConfig::apply_defaults`] folds onto the
/// rules before export; a folded key is then mapped (or refused) per rule.
/// `shell_prelude` is deliberately not listed — the fold does not consume
/// it, so allowing it here would drop every rule's prelude silently.
const HANDLED_DEFAULTS_KEYS: &[&str] = &[
    "threads",
    "memory",
    "environment",
    "time_limit",
    "staging_mode",
];

/// The rule-level fields the exporter handles (emits, or consciously
/// carries with a warning). Every other serialized key is a hard error —
/// the exhaustive guard against silent loss (issue #1526 policy).
const HANDLED_RULE_KEYS: &[&str] = &[
    "name",
    "input",
    "output",
    "shell",
    "resources",
    "environment",
    "envvars",
    "description",
    "depends_on",
    // Deprecated shorthands folded through `effective_threads()` /
    // `effective_memory()` — the engine's own readers, never retyped.
    "threads",
    "memory",
    // The environment indirection itself has no CWL surface, but its
    // content is materialized onto `rule.environment` by
    // [`WorkflowConfig::apply_defaults`] (env_group → inline → defaults),
    // so the effective environment is carried; only the lookup name is not.
    "env_group",
    // Warned, not silently dropped: CWL has no BioTypes counterpart and
    // guessing EDAM format IRIs would be a guess.
    "types",
];

/// The `[resources]` keys CWL can carry. `threads`/`memory` map onto
/// `ResourceRequirement.coresMin`/`ramMin`; every other resource key
/// (disk, time_limit, partition, gpu, gpu_spec, groups, numa_*) has no
/// core CWL v1.2 requirement and refuses rather than approximating.
const HANDLED_RESOURCE_KEYS: &[&str] = &["threads", "memory"];

/// The `[environment]` keys CWL can carry. Only a docker image spec maps
/// faithfully (`DockerRequirement.dockerPull`); conda/mamba/pixi have no
/// CWL requirement that pins the environment, singularity/venv/modules
/// have no faithful carrier, and approximating any of them with a hint
/// would be exactly the silent drop the exporter forbids.
const HANDLED_ENVIRONMENT_KEYS: &[&str] = &["docker"];

/// The graph id of the emitted `Workflow` skeleton node. A rule named
/// `main` would collide with it inside the `$graph` and refuses.
const WORKFLOW_GRAPH_ID: &str = "main";

/// The CWL version the document pins (the frozen v1.2.1 spec).
pub const CWL_VERSION: &str = "v1.2";

/// Engine placeholders in a shell body: known forms map onto CWL
/// parameter references; anything else is named and rejected.
static PLACEHOLDER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{([A-Za-z_][A-Za-z0-9_.\[\]]*)\}").expect("valid placeholder regex")
});

/// Export a parsed workflow to a CWL v1.2 document plus a list of
/// non-fatal warnings.
///
/// The caller supplies the [`WorkflowDag`] built from the same rules (the
/// CLI constructs it before exporting), so a cyclic workflow can never
/// reach the emitter, and the authored workflow source text so refusals
/// can carry the construct's source line. The returned document is a
/// single `$graph` holding the `Workflow` skeleton (id `main`) followed by
/// one `CommandLineTool` per rule in declaration order; anything outside
/// the documented subset aborts with the construct named.
///
/// Before rendering, the exporter folds `[defaults]` onto the rules with
/// the engine's own [`WorkflowConfig::apply_defaults`] — the documented
/// `env_group` → inline → `[defaults]` precedence the run path executes,
/// never a hand-retyped fold — so the effective per-rule resources and
/// environments are what the export maps (or refuses). Without the fold a
/// `[defaults]` block would silently vanish; with it every folded key is
/// carried or refused by name.
pub fn export_cwl(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    source: &str,
) -> Result<(String, Vec<String>)> {
    let mut config = config.clone();
    config.apply_defaults();

    let src = SourceLines::new(source);
    check_workflow_surface(&config, &src)?;
    let mut warnings = Vec::new();
    warn_type_contracts(&config, &mut warnings);
    warn_dead_env_groups(&config, &mut warnings);

    // Output-pattern → producing rule indices, in declaration order.
    // Mirrors the DAG's `output_to_node` exact-match semantics; multiple
    // producers of one pattern make the wiring ambiguous and abort
    // eagerly (silently picking a producer would drop the other's edge).
    let mut producers: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut used_config_keys = BTreeSet::new();
    for (index, rule) in config.rules.iter().enumerate() {
        for output in rule_output_patterns(rule, &config, &src, &mut used_config_keys)? {
            let entry = producers.entry(output).or_default();
            // A rule declaring the same output pattern twice is one
            // producer, not two — count it once.
            if entry.last() != Some(&index) {
                entry.push(index);
            }
        }
    }
    for (pattern, indices) in &producers {
        if indices.len() > 1 {
            let names = indices
                .iter()
                .map(|&i| config.rules[i].name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(export_error(
                None,
                format!(
                    "the output pattern '{pattern}' is produced by {} rules ({names}) — the \
                     exportable subset wires one producer per output; disambiguate the shared \
                     output or hand-port the workflow",
                    indices.len()
                ),
            ));
        }
    }

    // Per-rule translated state, computed once so the tool bodies and the
    // workflow skeleton agree.
    let mut rendered = Vec::with_capacity(config.rules.len());
    for (index, rule) in config.rules.iter().enumerate() {
        rendered.push(render_rule(
            rule,
            index,
            &config,
            &producers,
            dag,
            &src,
            &mut used_config_keys,
        )?);
    }

    // `[config]` keys the export never referenced have no parameter
    // surface to travel in: the emitted document carries only the
    // `{config.key}` values a rule's placeholders consumed (baked in as
    // literals). Engine-injected keys are not authoring surface and are
    // excluded via the engine's own classifier rather than a hand-copied
    // list.
    for key in config.config.keys() {
        if used_config_keys.contains(key)
            || config.injected_config_keys.contains(key)
            || crate::config_impact::is_engine_injected_key(key)
        {
            continue;
        }
        return Err(export_error(
            src.top_key_line("config"),
            format!(
                "[config] key '{key}' is not referenced by any '{{config.{key}}}' placeholder \
                 in the exportable subset — the exported CWL has no parameter surface to \
                 carry it; inline the value into the rules or hand-port the workflow"
            ),
        ));
    }

    // Workflow-level classification: source input patterns become skeleton
    // inputs; sink output patterns (consumed by no rule) become skeleton
    // outputs.
    let mut source_patterns: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for rule in &rendered {
        for feed in &rule.feeds {
            if let Feed::Source { pattern } = feed {
                source_patterns.insert(pattern.as_str());
            }
        }
    }
    let mut workflow_inputs: BTreeMap<String, String> = BTreeMap::new();
    for pattern in source_patterns {
        let id = pattern_to_identifier(pattern, &|candidate: &str| {
            workflow_inputs
                .values()
                .any(|existing| existing == candidate)
        })?;
        workflow_inputs.insert(pattern.to_string(), id);
    }
    let consumed: std::collections::BTreeSet<&str> = rendered
        .iter()
        .flat_map(|rule| rule.input_patterns.iter().map(String::as_str))
        .collect();
    let mut workflow_outputs: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for (index, rule) in rendered.iter().enumerate() {
        for (output_index, pattern) in rule.output_patterns.iter().enumerate() {
            if consumed.contains(pattern.as_str()) {
                continue;
            }
            let id = workflow_outputs
                .entry(pattern.clone())
                .or_insert((index, output_index));
            debug_assert_eq!(
                id.0, index,
                "sink output patterns are unique — ambiguity aborts above"
            );
        }
    }
    let mut workflow_output_ids: BTreeMap<String, String> = BTreeMap::new();
    for pattern in workflow_outputs.keys() {
        // The guard checks the assigned-ID keyspace (the map is keyed by
        // pattern): two distinct patterns sanitizing to one id would
        // otherwise emit a duplicate YAML key.
        let id = pattern_to_identifier(pattern, &|candidate: &str| {
            workflow_output_ids
                .values()
                .any(|existing| existing == candidate)
        })?;
        workflow_output_ids.insert(pattern.clone(), id);
    }

    let text = emit_document(
        &config,
        &rendered,
        &workflow_inputs,
        &workflow_outputs,
        &workflow_output_ids,
    );
    Ok((text, warnings))
}

/// One rule's translated pieces, shared by the tool body and the workflow
/// skeleton.
struct RenderedRule {
    /// The rule's graph id (a validated CWL identifier).
    id: String,
    /// The resolved input patterns, in declaration order.
    input_patterns: Vec<String>,
    /// The resolved output patterns, in declaration order.
    output_patterns: Vec<String>,
    /// The translated command body (engine placeholders already rewritten
    /// to CWL parameter references / literals).
    command: String,
    docker: Option<String>,
    /// Sorted (key, value) environment definitions.
    envvars: Vec<(String, String)>,
    cores_min: Option<u32>,
    ram_min: Option<u64>,
    description: Option<String>,
    /// For each input, the resolved wiring.
    feeds: Vec<Feed>,
}

impl RenderedRule {
    /// The unique relative parent directories of the declared outputs, in
    /// sorted order (the engine pre-creates these before the command runs).
    fn output_dirs(&self) -> Vec<String> {
        let mut dirs: Vec<String> = self
            .output_patterns
            .iter()
            .filter_map(|pattern| pattern.rsplit_once('/'))
            .map(|(dir, _)| dir.to_string())
            .filter(|dir| !dir.is_empty() && !dir.starts_with('/'))
            // An absolute output parent is skipped silently: the engine
            // refuses absolute output paths at validation, so this branch
            // is unreachable for any workflow that got this far — kept as a
            // guard, not an emission decision.
            .collect();
        dirs.sort();
        dirs.dedup();
        dirs
    }
}

/// One input's resolved wiring in the workflow skeleton.
enum Feed {
    /// The input pattern is produced by another rule's output.
    Upstream { rule: usize, output: usize },
    /// The input pattern is a source input (a skeleton input parameter).
    Source { pattern: String },
}

/// Locate constructs in the authored workflow document so refusals carry a
/// source line (the importer's own parse-error convention).
struct SourceLines {
    lines: Vec<String>,
}

impl SourceLines {
    fn new(source: &str) -> Self {
        Self {
            lines: source.lines().map(str::to_string).collect(),
        }
    }

    /// The 1-based line of the first `[<section>]` / `[[<section>]]`
    /// header, or a bare top-level `key = …` assignment.
    fn top_key_line(&self, key: &str) -> Option<usize> {
        let header = format!("[{key}]");
        let header_list = format!("[[{key}]]");
        let assign = format!("{key} =");
        self.lines
            .iter()
            .position(|line| {
                let trimmed = line.trim_start();
                trimmed == header || trimmed == header_list || trimmed.starts_with(&assign)
            })
            .map(|index| index + 1)
    }

    /// The 1-based line of `key = …` / `key = { … }` inside the `[[rules]]`
    /// block whose `name = "<rule>"` matches. Inline tables
    /// (`resources = { gpu = 1 }`) report the declaring key's line.
    fn rule_key_line(&self, rule: &str, key: &str) -> Option<usize> {
        let mut current: Option<&str> = None;
        for (index, line) in self.lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("[[") {
                current = None;
                continue;
            }
            if trimmed.starts_with('[') {
                current = None;
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("name") {
                let rest = rest.trim_start();
                if let Some(rest) = rest.strip_prefix('=') {
                    let value = rest.trim().trim_matches('"').trim_matches('\'');
                    if current.is_none() {
                        current = Some(value);
                    }
                }
            }
            if current == Some(rule) && Self::is_key_assignment(trimmed, key) {
                return Some(index + 1);
            }
        }
        None
    }

    /// The 1-based line of the first `key = …` assignment anywhere in the
    /// document — the fallback anchor for a construct the rules' own blocks
    /// do not declare (a value folded in from `[defaults]`).
    fn key_line_anywhere(&self, key: &str) -> Option<usize> {
        self.lines
            .iter()
            .position(|line| Self::is_key_assignment(line.trim_start(), key))
            .map(|index| index + 1)
    }

    /// True when the trimmed line assigns `key` (`key = …` or an inline
    /// `key = { … }` table) without matching a longer key name.
    fn is_key_assignment(trimmed: &str, key: &str) -> bool {
        let Some(rest) = trimmed.strip_prefix(key) else {
            return false;
        };
        let rest = rest.trim_start();
        rest.starts_with('=') || rest.starts_with('{')
    }
}

/// The one error shape for the exporter: a Parse error anchored to the
/// virtual document, mirroring the importer's error style, with the
/// construct's source line when it can be located.
fn export_error(line: Option<usize>, message: impl Into<String>) -> OxoFlowError {
    let message = message.into();
    let message = match line {
        Some(line) => format!("line {line}: {message}"),
        None => message,
    };
    OxoFlowError::Parse {
        path: std::path::PathBuf::from("<oxo-flow export-cwl>"),
        message,
    }
}

/// Workflow-level surface gate: every section outside the documented
/// exportable subset is a hard error naming it.
fn check_workflow_surface(config: &WorkflowConfig, src: &SourceLines) -> Result<()> {
    let value = toml::Value::try_from(config).map_err(|e| {
        export_error(
            None,
            format!("workflow cannot be serialized for inspection: {e}"),
        )
    })?;
    let table = value
        .as_table()
        .ok_or_else(|| export_error(None, "workflow document is not a TOML table"))?;
    for key in table.keys() {
        if !HANDLED_TOP_LEVEL_KEYS.contains(&key.as_str()) {
            return Err(export_error(
                src.top_key_line(key),
                format!(
                    "[{key}] has no CWL v1.2 equivalent in the exportable subset — the \
                     exporter refuses to drop it silently; remove the section or hand-port \
                     the workflow"
                ),
            ));
        }
    }
    if let Some(workflow) = table.get("workflow").and_then(toml::Value::as_table) {
        for key in workflow.keys() {
            if !HANDLED_WORKFLOW_KEYS.contains(&key.as_str()) {
                return Err(export_error(
                    src.top_key_line("workflow"),
                    format!(
                        "[workflow] key '{key}' has no CWL v1.2 equivalent in the exportable \
                         subset — the exporter refuses to drop it silently"
                    ),
                ));
            }
        }
    }
    if let Some(defaults) = table.get("defaults").and_then(toml::Value::as_table) {
        for key in defaults.keys() {
            if !HANDLED_DEFAULTS_KEYS.contains(&key.as_str()) {
                return Err(export_error(
                    src.top_key_line("defaults"),
                    format!(
                        "[defaults] key '{key}' has no CWL v1.2 equivalent in the exportable \
                         subset (and the engine's defaults fold does not carry it onto the \
                         rules) — the exporter refuses to drop it silently"
                    ),
                ));
            }
        }
    }
    // `is_defaults_empty` ignores `shell_prelude`, so a `[defaults]` table
    // holding only a prelude never reaches the serialized document and the
    // gate above cannot see it — check the typed field. The exporter's
    // fold (apply_defaults) does not carry a prelude either, so refusing is
    // the only honest outcome.
    if config.defaults.shell_prelude.is_some() {
        return Err(export_error(
            src.top_key_line("defaults"),
            "[defaults] shell_prelude has no CWL v1.2 equivalent in the exportable subset \
             (and the engine's defaults fold does not carry it onto the rules) — the \
             exporter refuses to drop it silently; move the prelude into each rule's shell \
             or hand-port the workflow",
        ));
    }
    Ok(())
}

/// A declared environment group no rule references would vanish from the
/// export silently (only consumed environments land on the rules through
/// the fold) — like the types contracts, the loss is loud.
fn warn_dead_env_groups(config: &WorkflowConfig, warnings: &mut Vec<String>) {
    let mut names: Vec<&String> = config.env_groups.keys().collect();
    names.sort();
    for name in names {
        let referenced = config
            .rules
            .iter()
            .any(|rule| rule.env_group.as_deref() == Some(name.as_str()));
        if !referenced {
            warnings.push(format!(
                "environment group '{name}' is not referenced by any rule's env_group —                 the exported document does not carry it"
            ));
        }
    }
}

/// The `[types.*]` catalogs and per-rule `types` contracts: CWL has no
/// counterpart (and guessing EDAM format IRIs would be a guess), so they
/// travel as loud warnings — never silently.
fn warn_type_contracts(config: &WorkflowConfig, warnings: &mut Vec<String>) {
    let Ok(value) = toml::Value::try_from(config) else {
        return;
    };
    if let Some(types) = value.get("types").and_then(toml::Value::as_table) {
        for name in types.keys() {
            warnings.push(format!(
                "type catalog '{name}' has no CWL equivalent — the exported document does \
                 not carry it"
            ));
        }
    }
    for rule in &config.rules {
        let Ok(value) = toml::Value::try_from(rule) else {
            continue;
        };
        if value.get("types").is_some() {
            warnings.push(format!(
                "rule '{}' carries a types contract — CWL has no equivalent; the exported \
                 document does not carry it",
                rule.name
            ));
        }
    }
}

/// Render one rule into its tool pieces, hard-erroring on every field the
/// export cannot carry.
fn render_rule(
    rule: &Rule,
    index: usize,
    config: &WorkflowConfig,
    producers: &BTreeMap<String, Vec<usize>>,
    dag: &WorkflowDag,
    src: &SourceLines,
    used_config_keys: &mut BTreeSet<String>,
) -> Result<RenderedRule> {
    let name = rule.name.as_str();
    check_rule_surface(rule, src)?;

    // The rule name becomes the tool id and the workflow step id; CWL map
    // keys must be plain identifiers.
    let id = rule_identifier(name, src)?;
    if id == WORKFLOW_GRAPH_ID {
        return Err(export_error(
            src.rule_key_line(name, "name"),
            format!(
                "rule '{name}' collides with the exported Workflow skeleton's graph id \
                 ('{WORKFLOW_GRAPH_ID}') — rename the rule so the `$graph` node ids stay unique"
            ),
        ));
    }

    let inputs = rule_input_patterns(rule, config, src, used_config_keys)?;
    let outputs = rule_output_patterns(rule, config, src, used_config_keys)?;

    // ── Wiring: resolve each input to its producing rule or a skeleton input ──
    let mut feeds = Vec::with_capacity(inputs.len());
    let mut wired_upstreams = Vec::new();
    for pattern in &inputs {
        let producers_of_pattern = producers.get(pattern).cloned().unwrap_or_default();
        let producer = match producers_of_pattern.as_slice() {
            [] => None,
            [only] => Some(*only),
            // Eagerly refused before rendering; unreachable here, but a
            // defensive named error keeps the invariant local.
            several => {
                let names = several
                    .iter()
                    .map(|&i| config.rules[i].name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(export_error(
                    src.rule_key_line(name, "input"),
                    format!(
                        "rule '{name}' declares input '{pattern}' that {} rules produce \
                         ({names}) — the exportable subset wires one producer per input",
                        several.len()
                    ),
                ));
            }
        };
        match producer {
            Some(producer_index) if producer_index == index => {
                // The DAG builder drops self-edges, so this is an authoring
                // typo (an input named like the rule's own output), not an
                // engine/exporter disagreement.
                return Err(export_error(
                    src.rule_key_line(name, "input"),
                    format!(
                        "rule '{name}' declares input '{pattern}' that the rule itself \
                         produces — the engine drops self-edges, so the input would be \
                         read before it exists; rename the input or the output (a common \
                         authoring typo)"
                    ),
                ));
            }
            Some(producer_index) => {
                let producer_rule = &config.rules[producer_index];
                let producer_outputs =
                    rule_output_patterns(producer_rule, config, src, used_config_keys)?;
                let Some(output_index) = producer_outputs.iter().position(|out| out == pattern)
                else {
                    // The producers map is built from the same
                    // exact-match set, so this is an invariant break.
                    return Err(export_error(
                        src.rule_key_line(name, "input"),
                        format!(
                            "rule '{name}' input '{pattern}' resolves to producer '{}' but \
                             that rule does not declare the pattern — DAG/exporter \
                             disagreement, please report this",
                            producer_rule.name
                        ),
                    ));
                };
                wired_upstreams.push(producer_index);
                feeds.push(Feed::Upstream {
                    rule: producer_index,
                    output: output_index,
                });
            }
            None => feeds.push(Feed::Source {
                pattern: pattern.clone(),
            }),
        }
    }

    // Declared ordering-only dependencies have no CWL carrier: workflow
    // steps are connected by data links only (`in`/`source`), so an edge
    // no input consumes would be dropped silently.
    for dep in &rule.depends_on {
        let dep_index = config
            .rules
            .iter()
            .position(|candidate| candidate.name == *dep)
            .ok_or_else(|| {
                export_error(
                    src.rule_key_line(name, "depends_on"),
                    format!(
                        "rule '{name}' depends on '{dep}', which is not declared — fix the \
                         dependency before exporting"
                    ),
                )
            })?;
        if !wired_upstreams.contains(&dep_index) {
            return Err(export_error(
                src.rule_key_line(name, "depends_on"),
                format!(
                    "rule '{name}' declares ordering-only depends_on ['{dep}'] with no input \
                     produced by it — CWL workflow steps are connected by data links only, \
                     so the edge would be dropped; wire the dependency through an input or \
                     hand-port the rule"
                ),
            ));
        }
    }
    // Cross-check against the DAG the caller built: every wired upstream
    // must be a recorded dependency (the DAG may additionally carry
    // depends_on-only edges, covered above).
    let dag_dependencies = dag.dependencies(name)?;
    for upstream in &wired_upstreams {
        let upstream_name = config.rules[*upstream].name.as_str();
        if !dag_dependencies.iter().any(|dep| dep == upstream_name) {
            return Err(export_error(
                src.rule_key_line(name, "input"),
                format!(
                    "rule '{name}' wires input from '{upstream_name}' but the DAG does not \
                     record that edge — DAG/exporter disagreement, please report this"
                ),
            ));
        }
    }

    let command = translate_shell(rule, config, &inputs, &outputs, src, used_config_keys)?;

    // Resources: the engine's own effective readers (never retyped), and
    // the scheduler's own memory parser. Unknown is never zero — a
    // resource the rule does not declare is omitted from the requirement,
    // not defaulted.
    let threads = rule.effective_threads();
    let cores_min = (threads != 1).then_some(threads);
    let ram_min = match rule.effective_memory() {
        None => None,
        Some(memory) => match parse_memory_mb(memory) {
            Some(mib) if mib > 0 => Some(mib),
            other => {
                return Err(export_error(
                    src.rule_key_line(name, "memory"),
                    format!(
                        "rule '{name}' memory '{memory}' is not a plain MB/G/T size the \
                         ResourceRequirement.ramMin mapping can carry (parsed: {other:?}) — \
                         declare e.g. \"8G\" or \"8000M\""
                    ),
                ));
            }
        },
    };

    Ok(RenderedRule {
        id,
        input_patterns: inputs,
        output_patterns: outputs,
        command,
        docker: rule.environment.docker.clone(),
        envvars: {
            let mut vars: Vec<(String, String)> = rule
                .envvars
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            vars.sort();
            vars
        },
        cores_min,
        ram_min,
        description: rule.description.clone(),
        feeds,
    })
}

/// Rule-level surface gate: exhaustive by construction — the rule is
/// serialized and every key outside [`HANDLED_RULE_KEYS`] is a hard error.
fn check_rule_surface(rule: &Rule, src: &SourceLines) -> Result<()> {
    let name = rule.name.as_str();
    let value = toml::Value::try_from(rule)
        .map_err(|e| export_error(None, format!("rule '{name}' cannot be serialized: {e}")))?;
    let table = value
        .as_table()
        .ok_or_else(|| export_error(None, format!("rule '{name}' is not a TOML table")))?;
    for key in table.keys() {
        if !HANDLED_RULE_KEYS.contains(&key.as_str()) {
            return Err(export_error(
                src.rule_key_line(name, key),
                format!(
                    "rule '{name}' sets '{key}', which has no CWL v1.2 equivalent in the \
                     exportable subset — the exporter refuses to drop it silently; remove \
                     the field or hand-port the workflow"
                ),
            ));
        }
    }
    if let Some(resources) = table.get("resources").and_then(toml::Value::as_table) {
        for key in resources.keys() {
            if !HANDLED_RESOURCE_KEYS.contains(&key.as_str()) {
                return Err(export_error(
                    src.rule_key_line(name, "resources")
                        .or_else(|| src.key_line_anywhere(key)),
                    format!(
                        "rule '{name}' resource '{key}' has no CWL v1.2 requirement in the \
                         exportable subset (cores/ram only) — the exporter refuses to drop \
                         it silently"
                    ),
                ));
            }
        }
    }
    if let Some(environment) = table.get("environment").and_then(toml::Value::as_table) {
        for key in environment.keys() {
            if !HANDLED_ENVIRONMENT_KEYS.contains(&key.as_str()) {
                return Err(export_error(
                    src.rule_key_line(name, "environment")
                        .or_else(|| src.key_line_anywhere(key)),
                    format!(
                        "rule '{name}' environment backend '{key}' has no CWL v1.2 \
                         requirement in the exportable subset (only a docker image maps to \
                         DockerRequirement.dockerPull; conda/mamba/pixi/venv/singularity/\
                         modules are refused, never approximated)"
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// The rule's declared input patterns after `{config.key}` expansion, with
/// the fan-out gate: any other brace placeholder in a pattern is per-instance
/// expansion and refuses. Source inputs must be concrete paths — a glob
/// input has no single `File` to bind.
fn rule_input_patterns(
    rule: &Rule,
    config: &WorkflowConfig,
    src: &SourceLines,
    used_config_keys: &mut BTreeSet<String>,
) -> Result<Vec<String>> {
    let name = rule.name.as_str();
    let declared = match &rule.input {
        FilePatterns::List(patterns) => patterns.clone(),
        other => {
            return Err(export_error(
                src.rule_key_line(name, "input"),
                format!(
                    "rule '{name}' uses a non-list input form ({other:?}) — the exportable \
                     subset maps named `File` parameters only"
                ),
            ));
        }
    };
    let mut resolved = Vec::with_capacity(declared.len());
    for pattern in &declared {
        let pattern =
            expand_config_in_pattern(rule, config, pattern, "input", src, used_config_keys)?;
        if wildcard_names(&pattern).is_some() {
            return Err(export_error(
                src.rule_key_line(name, "input"),
                format!(
                    "rule '{name}' input '{pattern}' carries an engine wildcard — per-instance \
                     fan-out is beyond a static export; export a concrete workflow (the \
                     scoping is documented in docs/guide/src/commands/export-cwl.md)"
                ),
            ));
        }
        if pattern.contains(['*', '?', '[']) {
            return Err(export_error(
                src.rule_key_line(name, "input"),
                format!(
                    "rule '{name}' input '{pattern}' is a glob — a CWL input binds one \
                     concrete `File`; declare the exact path or hand-port the rule"
                ),
            ));
        }
        if pattern.contains('\n') {
            return Err(export_error(
                src.rule_key_line(name, "input"),
                format!(
                    "rule '{name}' input '{pattern}' spans multiple lines — a path pattern \
                     cannot carry a newline"
                ),
            ));
        }
        resolved.push(pattern);
    }
    Ok(resolved)
}

/// The rule's declared output patterns after `{config.key}` expansion, with
/// the fan-out gate: any engine wildcard refuses. Glob syntax (`*`, `?`,
/// `[…]`) is literal CWL glob syntax and passes through to `outputBinding`.
fn rule_output_patterns(
    rule: &Rule,
    config: &WorkflowConfig,
    src: &SourceLines,
    used_config_keys: &mut BTreeSet<String>,
) -> Result<Vec<String>> {
    let name = rule.name.as_str();
    let declared = match &rule.output {
        FilePatterns::List(patterns) => patterns.clone(),
        other => {
            return Err(export_error(
                src.rule_key_line(name, "output"),
                format!(
                    "rule '{name}' uses a non-list output form ({other:?}) — the exportable \
                     subset maps glob-bound `File` outputs only"
                ),
            ));
        }
    };
    let mut resolved = Vec::with_capacity(declared.len());
    for pattern in &declared {
        let pattern =
            expand_config_in_pattern(rule, config, pattern, "output", src, used_config_keys)?;
        if wildcard_names(&pattern).is_some() {
            return Err(export_error(
                src.rule_key_line(name, "output"),
                format!(
                    "rule '{name}' output '{pattern}' carries an engine wildcard — \
                     per-instance fan-out is beyond a static export (a CWL `outputBinding` \
                     glob carries literal glob syntax only); export a concrete workflow"
                ),
            ));
        }
        if pattern.contains('\n') {
            return Err(export_error(
                src.rule_key_line(name, "output"),
                format!(
                    "rule '{name}' output '{pattern}' spans multiple lines — a path pattern \
                     cannot carry a newline"
                ),
            ));
        }
        resolved.push(pattern);
    }
    Ok(resolved)
}

/// Expand `{config.key}` placeholders in a declared pattern the way the
/// engine resolves them at plan time (the resolved value is what the DAG
/// and the export see), recording the key as consumed. Any other brace
/// token is left in place for the fan-out gate to name.
fn expand_config_in_pattern(
    rule: &Rule,
    config: &WorkflowConfig,
    pattern: &str,
    side: &str,
    src: &SourceLines,
    used_config_keys: &mut BTreeSet<String>,
) -> Result<String> {
    let mut out = String::with_capacity(pattern.len());
    let mut last_match = 0usize;
    for caps in PLACEHOLDER_RE.captures_iter(pattern) {
        let whole = caps.get(0).expect("capture 0");
        let key = &caps[1];
        let replacement = match key.strip_prefix("config.") {
            Some(config_key) => {
                let value = config_scalar(config, config_key).ok_or_else(|| {
                    export_error(
                        src.rule_key_line(&rule.name, side),
                        format!(
                            "rule '{}' {side} '{pattern}' references '{{{key}}}' but [config] \
                             declares no value for '{config_key}'",
                            rule.name
                        ),
                    )
                })?;
                if sensitive_config_key(config, config_key) {
                    return Err(export_error(
                        src.rule_key_line(&rule.name, side),
                        format!(
                            "rule '{}' {side} '{pattern}' references '{{{key}}}' — [config] \
                             declares '{config_key}' with `sensitive = true`, and the export \
                             bakes consumed values into the document as plaintext, so the \
                             secret would leak into the archived CWL; hand-port the workflow \
                             or keep the value outside the workflow",
                            rule.name
                        ),
                    ));
                }
                used_config_keys.insert(config_key.to_string());
                value
            }
            None => {
                out.push_str(&pattern[last_match..whole.start()]);
                out.push_str(&pattern[whole.start()..whole.end()]);
                last_match = whole.end();
                continue;
            }
        };
        out.push_str(&pattern[last_match..whole.start()]);
        out.push_str(&replacement);
        last_match = whole.end();
    }
    out.push_str(&pattern[last_match..]);
    Ok(out)
}

/// True when a `[config]` key is declared `sensitive = true` (the
/// declarative inline-table form; `config_meta` never reaches the
/// serialized document, so the surface gate cannot see the flag).
fn sensitive_config_key(config: &WorkflowConfig, key: &str) -> bool {
    config.config_meta.get(key).is_some_and(|def| def.sensitive)
}

/// The literal string a `{config.key}` placeholder resolves to. Non-scalar
/// config values (tables/arrays) have no command-text rendering and return
/// `None` (the caller refuses).
fn config_scalar(config: &WorkflowConfig, key: &str) -> Option<String> {
    match config.config.get(key)? {
        toml::Value::String(text) => Some(text.clone()),
        toml::Value::Integer(number) => Some(number.to_string()),
        toml::Value::Float(number) => Some(number.to_string()),
        toml::Value::Boolean(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// True when a pattern carries an engine wildcard (a `{name}` placeholder
/// other than an already-expanded `{config.key}`).
fn wildcard_names(pattern: &str) -> Option<String> {
    let caps = PLACEHOLDER_RE.captures(pattern)?;
    Some(caps[1].to_string())
}

/// A rule name that is a valid CWL map key / graph node id.
fn rule_identifier(name: &str, src: &SourceLines) -> Result<String> {
    let valid = !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return Err(export_error(
            src.rule_key_line(name, "name"),
            format!(
                "rule '{name}' is not a CWL identifier ([A-Za-z_][A-Za-z0-9_]*) — the name \
                 becomes the tool id and the workflow step id; rename the rule"
            ),
        ));
    }
    Ok(name.to_string())
}

/// Derive a workflow input/output id from a declared pattern: replace every
/// character outside the identifier charset with `_`, prefix a leading
/// digit, and refuse when the sanitization collides with an id already
/// assigned (the collision would silently merge two parameters).
fn pattern_to_identifier(pattern: &str, taken: &dyn Fn(&str) -> bool) -> Result<String> {
    let mut id: String = pattern
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if id.is_empty() {
        id.push('_');
    }
    if id.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        id.insert(0, '_');
    }
    if taken(&id) {
        return Err(export_error(
            None,
            format!(
                "the declared pattern '{pattern}' sanitizes to the parameter id '{id}', \
                 which another pattern already uses — the skeleton inputs would collide; \
                 rename one of the patterns or hand-port the workflow"
            ),
        ));
    }
    Ok(id)
}

/// Shell metacharacter classes the exportable subset refuses, and what each
/// means. The scan is textual (not quote-aware) — a metacharacter inside a
/// quoted string refuses too, which is the fail-closed direction: a false
/// refusal is annoying, a false pass would change the command.
const REFUSED_SHELL_TOKENS: &[(&str, &str)] = &[
    (
        "$(",
        "command substitution `$(…)` — it collides with CWL parameter-reference syntax",
    ),
    (
        "${",
        "shell parameter expansion `${…}` — it collides with CWL expression syntax",
    ),
    ("`", "command substitution with backticks"),
    ("&&", "multi-command shell (`&&`)"),
    ("||", "multi-command shell (`||`)"),
    ("|", "multi-command shell (`|`)"),
    (";", "multi-command shell (`;`)"),
    (
        "<",
        "input redirect / heredoc (`<`) — CWL carries files through declared inputs only",
    ),
];

/// Translate the shell body's engine placeholders into CWL parameter
/// references and literals, refusing every construct the single-command
/// `arguments` string cannot carry.
///
/// The emitted body is one shell string run under
/// `ShellCommandRequirement` (`sh -c`) — exactly the execution model an
/// oxo-flow rule shell has — so `>` redirects and uppercase environment
/// references (`$PATH`) stay faithful. `$(…)`, `${…}`, backticks, pipes,
/// `&&`/`||`, `;`, and `<` refuse (see [`REFUSED_SHELL_TOKENS`]).
fn translate_shell(
    rule: &Rule,
    config: &WorkflowConfig,
    inputs: &[String],
    outputs: &[String],
    src: &SourceLines,
    used_config_keys: &mut BTreeSet<String>,
) -> Result<String> {
    let name = rule.name.as_str();
    let shell = rule.shell.as_deref().unwrap_or_default();
    let shell_line = src.rule_key_line(name, "shell");
    if shell.trim().is_empty() {
        return Err(export_error(
            shell_line,
            format!(
                "rule '{name}' has no shell body — the exportable subset emits \
                 CommandLineTool `arguments` from it"
            ),
        ));
    }

    // Refused constructs, earliest occurrence first, anchored to the line
    // of the offending shell line.
    let mut earliest: Option<(usize, &'static str)> = None;
    for (token, reason) in REFUSED_SHELL_TOKENS {
        if let Some(offset) = shell.find(token) {
            let better = earliest.is_none_or(|(best, _)| offset < best);
            if better {
                earliest = Some((offset, reason));
            }
        }
    }
    if let Some((offset, reason)) = earliest {
        let line = shell_line.map(|base| base + shell[..offset].lines().count() - 1);
        let rest = &shell[offset..];
        let end = rest.find('\n').unwrap_or(rest.len()).min(40);
        let excerpt = rest[..end].trim();
        return Err(export_error(
            line,
            format!(
                "rule '{name}' shell carries {reason} (at \"{excerpt}\") — the exportable \
                 subset emits one single-invocation command; hand-port the rule"
            ),
        ));
    }

    // Placeholder translation. `{input}`/`{input[N]}` become CWL parameter
    // references to the staged input file; `{output}`/`{output[N]}` and
    // `{config.key}` become their declared literals (the tool writes the
    // concrete path, and the output binding globs the same path);
    // `{threads}`/`{effective_threads}` become `$(runtime.cores)`;
    // `{effective_memory_mb}` becomes `$(runtime.ram)`. Anything else is a
    // fan-out or engine-only placeholder and refuses.
    let mut translated = String::with_capacity(shell.len());
    let mut last_match = 0usize;
    for caps in PLACEHOLDER_RE.captures_iter(shell) {
        let whole = caps.get(0).expect("capture 0");
        let key = &caps[1];
        let replacement = match key {
            "threads" | "effective_threads" => "$(runtime.cores)".to_string(),
            "effective_memory_mb" => "$(runtime.ram)".to_string(),
            "input" => {
                if inputs.len() != 1 {
                    return Err(export_error(
                        shell_line.map(|base| base + shell[..whole.start()].lines().count() - 1),
                        format!(
                            "rule '{name}' shell references {{input}} but declares {} inputs \
                             — the exportable subset maps {{input}} only for single-input \
                             rules; use positional {{input[N]}} forms",
                            inputs.len()
                        ),
                    ));
                }
                "$(inputs.in0.path)".to_string()
            }
            "output" => {
                if outputs.len() != 1 {
                    return Err(export_error(
                        shell_line.map(|base| base + shell[..whole.start()].lines().count() - 1),
                        format!(
                            "rule '{name}' shell references {{output}} but declares {} outputs \
                             — the exportable subset maps {{output}} only for single-output \
                             rules; use positional {{output[N]}} forms",
                            outputs.len()
                        ),
                    ));
                }
                outputs[0].clone()
            }
            other => {
                let positional = other
                    .strip_prefix("input[")
                    .and_then(|rest| rest.strip_suffix(']'))
                    .and_then(|rest| rest.parse::<usize>().ok().map(|index| (index, "input")));
                let positional = match positional {
                    Some(found) => Some(found),
                    None => other
                        .strip_prefix("output[")
                        .and_then(|rest| rest.strip_suffix(']'))
                        .and_then(|rest| rest.parse::<usize>().ok().map(|index| (index, "output"))),
                };
                match positional {
                    Some((index, "input")) => {
                        if index >= inputs.len() {
                            return Err(export_error(
                                shell_line
                                    .map(|base| base + shell[..whole.start()].lines().count() - 1),
                                format!(
                                    "rule '{name}' shell references {{{other}}} but the rule \
                                     declares {} inputs",
                                    inputs.len()
                                ),
                            ));
                        }
                        format!("$(inputs.in{index}.path)")
                    }
                    Some((index, "output")) => {
                        if index >= outputs.len() {
                            return Err(export_error(
                                shell_line
                                    .map(|base| base + shell[..whole.start()].lines().count() - 1),
                                format!(
                                    "rule '{name}' shell references {{{other}}} but the rule \
                                     declares {} outputs",
                                    outputs.len()
                                ),
                            ));
                        }
                        outputs[index].clone()
                    }
                    _ => match other.strip_prefix("config.") {
                        Some(config_key) => {
                            let Some(value) = config_scalar(config, config_key) else {
                                return Err(export_error(
                                    shell_line.map(|base| {
                                        base + shell[..whole.start()].lines().count() - 1
                                    }),
                                    format!(
                                        "rule '{name}' shell references {{{key}}} but [config] \
                                         declares no value for '{config_key}'"
                                    ),
                                ));
                            };
                            if sensitive_config_key(config, config_key) {
                                return Err(export_error(
                                    shell_line.map(|base| {
                                        base + shell[..whole.start()].lines().count() - 1
                                    }),
                                    format!(
                                        "rule '{name}' shell references {{key}} — [config] \
                                         declares '{config_key}' with `sensitive = true`, and the export bakes \
                                         consumed values into the document as plaintext, so the secret would \
                                         leak into the archived CWL; hand-port the workflow or keep the value \
                                         outside the workflow"
                                    ),
                                ));
                            }
                            used_config_keys.insert(config_key.to_string());
                            value
                        }
                        None => {
                            return Err(export_error(
                                shell_line
                                    .map(|base| base + shell[..whole.start()].lines().count() - 1),
                                format!(
                                    "rule '{name}' shell references {{{other}}} — no CWL \
                                     equivalent in the exportable subset (the emitter maps \
                                     input/output positions, {{threads}}, \
                                     {{effective_threads}}, {{effective_memory_mb}}, and \
                                     {{config.key}} only); fan-out placeholders are beyond a \
                                     static export"
                                ),
                            ));
                        }
                    },
                }
            }
        };
        translated.push_str(&shell[last_match..whole.start()]);
        translated.push_str(&replacement);
        last_match = whole.end();
    }
    translated.push_str(&shell[last_match..]);
    Ok(translated)
}

/// True when a single-line string can be emitted as a plain (unquoted) YAML
/// scalar. Everything else is emitted single-quoted — the conservative
/// direction for generated YAML.
fn yaml_plain_ok(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let first = value.chars().next().expect("non-empty");
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
    {
        return false;
    }
    // Words YAML would read as booleans/nulls stay quoted.
    !matches!(
        value,
        "true"
            | "false"
            | "null"
            | "True"
            | "False"
            | "Null"
            | "TRUE"
            | "FALSE"
            | "NULL"
            | "y"
            | "Y"
            | "n"
            | "N"
            | "yes"
            | "no"
            | "on"
            | "off"
    )
}

/// A single-line YAML scalar, plain or single-quoted (with `''` escaping).
/// The caller must not pass multi-line text (use [`push_yaml_block`]).
fn yaml_scalar(value: &str) -> String {
    if yaml_plain_ok(value) {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "''"))
    }
}

/// Emit a YAML block scalar that reproduces `value` byte-for-byte, prefixed
/// by `header` (the line the scalar hangs from, e.g. `  - `): `|-` when the
/// text has no trailing newline, `|` for exactly one, `|+` plus trailing
/// blank lines for more. Empty lines are emitted bare; non-empty lines
/// carry the block indentation (deeper-leading lines keep their relative
/// indentation, per the block-scalar rules).
fn push_yaml_block(out: &mut String, header: &str, value: &str, indent: &str) {
    let trailing_newlines = value.len() - value.trim_end_matches('\n').len();
    match trailing_newlines {
        0 => {
            let _ = writeln!(out, "{header}|-");
        }
        1 => {
            let _ = writeln!(out, "{header}|");
        }
        _ => {
            let _ = writeln!(out, "{header}|+");
        }
    }
    let body = value.trim_end_matches('\n');
    for line in body.split('\n') {
        if line.is_empty() {
            out.push('\n');
        } else {
            let _ = writeln!(out, "{indent}{line}");
        }
    }
    if trailing_newlines > 1 {
        for _ in 0..(trailing_newlines - 1) {
            out.push('\n');
        }
    }
}

/// A single-line `doc:`/`label:` value; multi-line text becomes a block
/// scalar at the given indentation.
fn push_doc_field(out: &mut String, indent: &str, text: &str) {
    if !text.contains('\n') {
        let _ = writeln!(out, "{}doc: {}", indent, yaml_scalar(text));
    } else {
        let _ = writeln!(out, "{}doc:", indent);
        push_yaml_block(out, "", text, &format!("{indent}  "));
    }
}

/// Emit the CWL document: header comments, the `$graph` root carrying the
/// `Workflow` skeleton (id `main`, first node — the root an executor picks
/// for a `$graph` document), then one `CommandLineTool` per rule in
/// declaration order. Pure function of the inputs: no timestamps, sorted
/// maps, fixed requirement order — two exports are byte-identical.
#[allow(clippy::too_many_arguments)]
fn emit_document(
    config: &WorkflowConfig,
    rendered: &[RenderedRule],
    workflow_inputs: &BTreeMap<String, String>,
    workflow_outputs: &BTreeMap<String, (usize, usize)>,
    workflow_output_ids: &BTreeMap<String, String>,
) -> String {
    let mut out = String::with_capacity(4096);
    let _ = writeln!(out, "### Exported from oxo-flow by `oxo-flow export-cwl`.");
    let _ = writeln!(
        out,
        "### Workflow '{}' v{}.",
        config.workflow.name, config.workflow.version
    );
    if let Some(description) = &config.workflow.description {
        for line in description.lines() {
            let _ = writeln!(out, "### {line}");
        }
    }
    let _ = writeln!(out, "###");
    let _ = writeln!(
        out,
        "### Scope: a static, archival projection of a CONCRETE oxo-flow workflow"
    );
    let _ = writeln!(
        out,
        "### (no wildcards, no when-gates). Every construct the exportable subset"
    );
    let _ = writeln!(
        out,
        "### cannot carry is a hard error at export time — nothing was dropped"
    );
    let _ = writeln!(
        out,
        "### silently. Mapping contract: docs/guide/src/commands/export-cwl.md"
    );
    let _ = writeln!(out, "cwlVersion: {CWL_VERSION}");
    // The root selection for a `$graph` document: `cwltool` validates the
    // whole graph and runs the first node when the document carries no
    // top-level `class` — so the `Workflow` skeleton is the first node
    // (pinned by the cwltool probe in `tests/cwl_export_cwltool.rs`).
    let _ = writeln!(out, "$graph:");
    let _ = writeln!(out, "- class: Workflow");
    let _ = writeln!(out, "  id: {WORKFLOW_GRAPH_ID}");
    let _ = writeln!(out, "  label: {}", yaml_scalar(&config.workflow.name));
    if let Some(description) = &config.workflow.description {
        push_doc_field(&mut out, "  ", description);
    }
    let _ = writeln!(out, "  inputs:");
    if workflow_inputs.is_empty() {
        let _ = writeln!(out, "    {{}}");
    }
    for (pattern, id) in workflow_inputs {
        let _ = writeln!(out, "    {id}:");
        let _ = writeln!(out, "      type: File");
        let _ = writeln!(
            out,
            "      doc: {}",
            yaml_scalar(&format!("declared input: {pattern}"))
        );
    }
    let _ = writeln!(out, "  outputs:");
    if workflow_output_ids.is_empty() {
        let _ = writeln!(out, "    {{}}");
    }
    for (pattern, id) in workflow_output_ids {
        let Some(&(rule_index, output_index)) = workflow_outputs.get(pattern) else {
            continue;
        };
        let _ = writeln!(out, "    {id}:");
        let _ = writeln!(out, "      type: File");
        let _ = writeln!(
            out,
            "      outputSource: {}/out{output_index}",
            rendered[rule_index].id
        );
        let _ = writeln!(
            out,
            "      doc: {}",
            yaml_scalar(&format!("declared output: {pattern}"))
        );
    }
    let _ = writeln!(out, "  steps:");
    if rendered.is_empty() {
        let _ = writeln!(out, "    {{}}");
    }
    for rule in rendered {
        let _ = writeln!(out, "    {}:", rule.id);
        // The fragment form is how a step's `run` resolves another node of
        // the same `$graph` (a bare id resolves as an external file).
        let _ = writeln!(
            out,
            "      run: {}",
            yaml_scalar(&format!("#{id}", id = rule.id))
        );
        // `in` is a required WorkflowStep field even when the step binds
        // nothing (cwltool rejects a bare step).
        if rule.feeds.is_empty() {
            let _ = writeln!(out, "      in: {{}}");
        } else {
            let _ = writeln!(out, "      in:");
            for (position, feed) in rule.feeds.iter().enumerate() {
                let source = match feed {
                    Feed::Upstream { rule, output } => {
                        format!("{}/out{output}", rendered[*rule].id)
                    }
                    Feed::Source { pattern } => workflow_inputs
                        .get(pattern)
                        .map(String::as_str)
                        .expect("every source pattern was classified as a skeleton input")
                        .to_string(),
                };
                let _ = writeln!(out, "        in{position}: {}", yaml_scalar(&source));
            }
        }
        let outs: Vec<String> = (0..rule.output_patterns.len())
            .map(|index| format!("out{index}"))
            .collect();
        let _ = writeln!(out, "      out: [{}]", outs.join(", "));
    }

    for rule in rendered {
        let _ = writeln!(out, "- class: CommandLineTool");
        let _ = writeln!(out, "  id: {}", rule.id);
        let _ = writeln!(out, "  label: {}", yaml_scalar(&rule.id));
        if let Some(description) = &rule.description {
            push_doc_field(&mut out, "  ", description);
        }
        let _ = writeln!(out, "  requirements:");
        let _ = writeln!(out, "  - class: ShellCommandRequirement");
        if let Some(docker) = &rule.docker {
            let _ = writeln!(out, "  - class: DockerRequirement");
            let _ = writeln!(out, "    dockerPull: {}", yaml_scalar(docker));
        }
        if !rule.envvars.is_empty() {
            let _ = writeln!(out, "  - class: EnvVarRequirement");
            let _ = writeln!(out, "    envDef:");
            for (key, value) in &rule.envvars {
                let _ = writeln!(out, "    - envName: {}", yaml_scalar(key));
                let _ = writeln!(out, "      envValue: {}", yaml_scalar(value));
            }
        }
        if rule.cores_min.is_some() || rule.ram_min.is_some() {
            let _ = writeln!(out, "  - class: ResourceRequirement");
            if let Some(cores) = rule.cores_min {
                let _ = writeln!(out, "    coresMin: {cores}");
            }
            if let Some(ram) = rule.ram_min {
                let _ = writeln!(out, "    ramMin: {ram}");
            }
        }
        // The engine pre-creates every declared output's parent directory
        // before the rule runs (`create_rule_dir`), so a command like
        // `cat x > results/final.txt` works without an authored mkdir.
        // An InitialWorkDirRequirement with an empty Directory entry
        // reproduces that in the step's output directory — otherwise the
        // redirected command fails there with ENOENT.
        let output_dirs = rule.output_dirs();
        if !output_dirs.is_empty() {
            // The empty-Directory entry requires a JS expression in the
            // runners' loading path, so the block carries
            // InlineJavascriptRequirement; the expression is the
            // exporter's own, never authored shell text.
            let _ = writeln!(out, "  - class: InlineJavascriptRequirement");
            let _ = writeln!(out, "  - class: InitialWorkDirRequirement");
            let _ = writeln!(out, "    listing:");
            for dir in &output_dirs {
                let _ = writeln!(out, "    - entryname: {}", yaml_scalar(dir));
                let _ = writeln!(
                    out,
                    "      entry: '$({{\"class\": \"Directory\", \"listing\": []}})'"
                );
            }
        }
        let _ = writeln!(out, "  inputs:");
        if rule.input_patterns.is_empty() {
            let _ = writeln!(out, "    {{}}");
        }
        for position in 0..rule.input_patterns.len() {
            let _ = writeln!(out, "    in{position}:");
            let _ = writeln!(out, "      type: File");
            let _ = writeln!(
                out,
                "      doc: {}",
                yaml_scalar(&format!(
                    "declared input: {}",
                    rule.input_patterns[position]
                ))
            );
        }
        let _ = writeln!(out, "  outputs:");
        if rule.output_patterns.is_empty() {
            let _ = writeln!(out, "    {{}}");
        }
        for (index, pattern) in rule.output_patterns.iter().enumerate() {
            let _ = writeln!(out, "    out{index}:");
            let _ = writeln!(out, "      type: File");
            let _ = writeln!(out, "      outputBinding:");
            let _ = writeln!(out, "        glob: {}", yaml_scalar(pattern));
        }
        let _ = writeln!(out, "  arguments:");
        // A bare `arguments` string is a CommandLineBinding whose
        // `shellQuote` DEFAULTS TO TRUE: the whole command would reach
        // `sh -c` as one quoted word (`command not found`). The explicit
        // `shellQuote: false` valueFrom binding is what puts the raw
        // command text under the shell.
        let _ = writeln!(out, "  - shellQuote: false");
        let _ = write!(out, "    valueFrom: ");
        push_yaml_block(&mut out, "", &rule.command, "      ");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkflowConfig;
    use crate::dag::WorkflowDag;

    /// Parse a TOML document and build its DAG — the same steps the CLI
    /// performs before exporting.
    fn ready(toml: &str) -> (WorkflowConfig, WorkflowDag) {
        let config = WorkflowConfig::parse(toml).expect("workflow parses");
        let dag = WorkflowDag::from_rules(&config.rules).expect("dag builds");
        (config, dag)
    }

    fn export_toml(toml: &str) -> String {
        let (config, dag) = ready(toml);
        export_cwl(&config, &dag, toml).expect("exports").0
    }

    fn export_err(toml: &str) -> String {
        let (config, dag) = ready(toml);
        export_cwl(&config, &dag, toml)
            .expect_err("must refuse")
            .to_string()
    }

    /// A concrete two-rule DAG: producer → consumer, docker + envvars +
    /// resources on the producer, nothing but the shell on the consumer.
    const TWO_STEP: &str = r#"
[workflow]
name = "stage_pipeline"
version = "0.2.0"
description = "A concrete two-stage DAG"

[[rules]]
name = "stage_one"
description = "produce the intermediate"
resources = { threads = 4, memory = "8G" }
environment = { docker = "biocontainers/samtools:1.25" }
envvars = { REF = "GRCh38" }
input = ["data/reference.fa"]
output = ["stage_one.txt"]
shell = "run1 --threads {threads} --ref $REF {input} > {output}"

[[rules]]
name = "stage_two"
depends_on = ["stage_one"]
input = ["stage_one.txt"]
output = ["results/final.txt"]
shell = "run2 {input} {output[0]}"
"#;

    #[test]
    fn export_is_byte_stable() {
        // Determinism: emitting twice yields byte-identical output — tools
        // in declaration order, sorted env vars, no timestamps, no
        // hash-map iteration.
        let first = export_toml(TWO_STEP);
        let second = export_toml(TWO_STEP);
        assert_eq!(first, second);
        assert!(first.contains("cwlVersion: v1.2"));
        assert!(first.contains("class: Workflow"));
        assert!(first.contains("- class: CommandLineTool"));
        assert!(first.contains("id: stage_one"));
        assert!(first.contains("id: stage_two"));
    }

    #[test]
    fn skeleton_wires_producer_to_consumer_and_sinks() {
        let exported = export_toml(TWO_STEP);
        // The source input becomes a skeleton input parameter; the
        // consumer's step sources the producer's positional output; the
        // unconsumed sink output is the workflow output.
        assert!(
            exported.contains("declared input: data/reference.fa"),
            "{exported}"
        );
        assert!(
            exported.contains("stage_two:\n      run: \'#stage_two\'"),
            "{exported}"
        );
        assert!(exported.contains("in0: stage_one/out0"), "{exported}");
        assert!(
            exported.contains("outputSource: stage_two/out0"),
            "{exported}"
        );
    }

    #[test]
    fn tool_bodies_carry_the_mapped_directives() {
        let exported = export_toml(TWO_STEP);
        // ShellCommandRequirement + DockerRequirement + env vars sorted +
        // ResourceRequirement in MiB.
        assert!(
            exported.contains("- class: ShellCommandRequirement"),
            "{exported}"
        );
        assert!(
            exported.contains("dockerPull: 'biocontainers/samtools:1.25'"),
            "{exported}"
        );
        assert!(
            exported.contains("- envName: REF\n      envValue: GRCh38"),
            "{exported}"
        );
        assert!(exported.contains("coresMin: 4"), "{exported}");
        assert!(exported.contains("ramMin: 8192"), "{exported}");
        // Placeholders map onto CWL parameter references; `{output[N]}`
        // becomes the declared literal the output binding globs; `$REF`
        // stays a shell variable (ShellCommandRequirement).
        assert!(exported.contains("$(runtime.cores)"), "{exported}");
        assert!(exported.contains("$(inputs.in0.path)"), "{exported}");
        assert!(
            exported.contains("run2 $(inputs.in0.path) results/final.txt"),
            "{exported}"
        );
        assert!(exported.contains("glob: results/final.txt"), "{exported}");
    }

    #[test]
    fn multi_output_producer_wires_positional_outputs() {
        let toml = r#"
[workflow]
name = "prod_pipeline"
version = "0.1.0"

[[rules]]
name = "prod"
input = ["seed.txt"]
output = ["out_a.txt", "out_b.txt"]
shell = "make {output[0]} {output[1]}"

[[rules]]
name = "sink_b"
input = ["out_b.txt"]
output = ["final.txt"]
shell = "cp {input} {output}"
"#;
        let exported = export_toml(toml);
        assert!(exported.contains("in0: prod/out1"), "{exported}");
        assert!(exported.contains("glob: out_a.txt"), "{exported}");
        // `out_b.txt` is consumed, so only `final.txt` is a workflow output.
        assert!(exported.contains("outputSource: sink_b/out0"), "{exported}");
        assert!(
            !exported.contains("declared output: out_b.txt"),
            "{exported}"
        );
    }

    #[test]
    fn glob_output_is_a_literal_cwl_glob() {
        let toml = r#"
[workflow]
name = "glob_pipeline"
version = "0.1.0"

[[rules]]
name = "emit"
output = ["out/*.txt"]
shell = "write out"
"#;
        let exported = export_toml(toml);
        assert!(exported.contains("glob: 'out/*.txt'"), "{exported}");
    }

    #[test]
    fn config_placeholders_bake_the_declared_value() {
        let toml = r#"
[workflow]
name = "conf_pipeline"
version = "0.1.0"

[config]
motif = "ACGT"

[[rules]]
name = "scan"
input = ["data.txt"]
output = ["hits.txt"]
shell = "scan --motif {config.motif} {input} > {output}"
"#;
        let exported = export_toml(toml);
        assert!(
            exported.contains("scan --motif ACGT $(inputs.in0.path)"),
            "{exported}"
        );

        // An unconsumed [config] key has no parameter surface to travel in.
        let unused = r#"
[workflow]
name = "conf_pipeline"
version = "0.1.0"

[config]
spare = "x"

[[rules]]
name = "scan"
output = ["hits.txt"]
shell = "scan > {output}"
"#;
        let message = export_err(unused);
        assert!(message.contains("[config] key 'spare'"), "{message}");
    }

    #[test]
    fn out_of_subset_constructs_are_hard_errors_naming_the_construct() {
        // Never silent loss: each unmappable construct is refused with its
        // name (the CWL-relevant subset of import.md's unmappable list).
        let base = |body: &str| {
            format!(
                r#"
[workflow]
name = "a_pipeline"
version = "0.1.0"

{body}
"#
            )
        };
        let rule = |fields: &str| {
            base(&format!(
                r#"[[rules]]
name = "a"
{fields}
"#
            ))
        };
        let cases: Vec<(String, &str)> = vec![
            (
                rule("log = \"logs/a.txt\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'log'",
            ),
            (
                rule(
                    "benchmark = \"bench/a.tsv\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'benchmark'",
            ),
            (
                rule(
                    "environment = { conda = \"bioconda::samtools=1.25\" }\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'conda'",
            ),
            (
                rule(
                    "environment = { singularity = \"docker://biocontainers/samtools:1.25\" }\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'singularity'",
            ),
            (
                rule(
                    "environment = { venv = \"envs/venv\" }\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'venv'",
            ),
            (
                rule(
                    "environment = { modules = \"gcc/11\" }\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'modules'",
            ),
            (
                rule(
                    "environment = { mamba = \"env.yaml\" }\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'mamba'",
            ),
            (
                rule(
                    "environment = { pixi = \"env.toml\" }\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'pixi'",
            ),
            (
                rule(
                    "environment = { docker = \"img:1\", gpus = \"all\" }\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'gpus'",
            ),
            (
                rule("resources = { gpu = 1 }\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'gpu'",
            ),
            (
                rule(
                    "resources = { disk = \"100G\" }\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'disk'",
            ),
            (
                rule(
                    "resources = { time_limit = \"2h\" }\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'time_limit'",
            ),
            (
                rule(
                    "resources = { partition = \"main\" }\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'partition'",
            ),
            (
                rule("scratch = true\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'scratch'",
            ),
            (
                rule("retries = 3\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'retries'",
            ),
            (
                rule(
                    "when = \"config.enable\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[config]\nenable = true",
                ),
                "'when'",
            ),
            (
                rule("params = { k = 1 }\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'params'",
            ),
            (
                rule("pre_exec = \"mkdir -p x\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'pre_exec'",
            ),
            (
                rule(
                    "on_success = \"echo done\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'on_success'",
            ),
            (
                rule("group = \"batch\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'group'",
            ),
            (
                rule("priority = 5\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'priority'",
            ),
            (
                rule("target = true\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'target'",
            ),
            (
                rule("localrule = true\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'localrule'",
            ),
            (
                rule("optional = true\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'optional'",
            ),
            (
                rule("required = false\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'required'",
            ),
            (
                rule("temporary = true\noutput = [\"a.txt\"]\nshell = \"touch {output}\""),
                "'temporary'",
            ),
            (
                rule(
                    "protected_output = [\"keep.txt\"]\noutput = [\"a.txt\"]\nshell = \"touch {output}\"",
                ),
                "'protected_output'",
            ),
            (
                rule("script = \"run.py\"\noutput = [\"a.txt\"]"),
                "'script'",
            ),
            (
                rule("output_pattern = \"out/*.txt\"\nshell = \"write out\""),
                "'output_pattern'",
            ),
            (
                rule(
                    "expand_inputs = [{ pattern = \"chunks/*.txt\" }]\noutput = [\"a.txt\"]\nshell = \"cat > {output}\"",
                ),
                "'expand_inputs'",
            ),
            (
                rule(
                    "input = { reads = \"data/a.fq\" }\noutput = [\"a.txt\"]\nshell = \"run {input}\"",
                ),
                "non-list input form",
            ),
            (
                rule("input = [\"chunks/*.txt\"]\noutput = [\"a.txt\"]\nshell = \"run {input}\""),
                "is a glob",
            ),
            // Shell constructs.
            (
                rule("output = [\"a.txt\"]\nshell = \"a | b > {output}\""),
                "multi-command shell (`|`)",
            ),
            (
                rule("output = [\"a.txt\"]\nshell = \"a && b\""),
                "multi-command shell (`&&`)",
            ),
            (
                rule("output = [\"a.txt\"]\nshell = \"a; b\""),
                "multi-command shell (`;`)",
            ),
            (
                rule("output = [\"a.txt\"]\nshell = \"echo $(date) > {output}\""),
                "command substitution",
            ),
            (
                rule("output = [\"a.txt\"]\nshell = \"echo ${HOME} > {output}\""),
                "parameter expansion",
            ),
            (
                rule("output = [\"a.txt\"]\nshell = \"cat < in.txt > {output}\""),
                "input redirect",
            ),
            (
                rule("input = [\"a.txt\"]\noutput = [\"b.txt\"]\nshell = \"run {input} {sample}\""),
                "{sample}",
            ),
            // Workflow-level sections.
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[engine]\nmin_free_disk = \"10G\"",
                ),
                "[engine]",
            ),
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[[values]]\nname = \"chr\"\nvalues = [\"1\"]",
                ),
                "[values]",
            ),
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[[pairs]]\npair_id = \"cmp\"\nexperiment = \"e1\"",
                ),
                "[pairs]",
            ),
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"s1\"]",
                ),
                "[sample_groups]",
            ),
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[[include]]\npath = \"mod.oxoflow\"",
                ),
                "[include]",
            ),
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[metadata]\ns1 = { batch = \"b1\" }",
                ),
                "[metadata]",
            ),
            (
                r#"
[workflow]
name = "a_pipeline"
version = "0.1.0"
sample_pattern = "data/{sample}.txt"

[[rules]]
name = "a"
output = ["a.txt"]
shell = "touch {output}"
"#
                .to_string(),
                "sample_pattern",
            ),
            (
                r#"
[workflow]
name = "a_pipeline"
version = "0.1.0"

[workflow.metadata_schema]
id_column = "sample"

[[rules]]
name = "a"
output = ["a.txt"]
shell = "touch {output}"
"#
                .to_string(),
                "metadata_schema",
            ),
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[wildcard_constraints]\nsample = \"S\\\\d+\"",
                ),
                "wildcard_constraints",
            ),
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[[references]]\nname = \"idx\"\noutput = \"idx.tar\"\nbuild = \"make idx\"",
                ),
                "[references]",
            ),
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[resource_groups]\ndb = { max = 1 }",
                ),
                "resource_groups",
            ),
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch {output}\"\n\n[defaults]\nshell_prelude = \"set -x\"",
                ),
                "shell_prelude",
            ),
            // Wiring refusals.
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"touch a.txt\"\n\n[[rules]]\nname = \"b\"\ndepends_on = [\"a\"]\noutput = [\"b.txt\"]\nshell = \"touch b.txt\"",
                ),
                "ordering-only depends_on",
            ),
            (
                base(
                    "[[rules]]\nname = \"p1\"\noutput = [\"shared.txt\"]\nshell = \"touch shared.txt\"\n\n[[rules]]\nname = \"p2\"\noutput = [\"shared.txt\"]\nshell = \"touch shared.txt\"\n\n[[rules]]\nname = \"c\"\ninput = [\"shared.txt\"]\noutput = [\"c.txt\"]\nshell = \"cat {input} > {output}\"",
                ),
                "produced by 2 rules",
            ),
            (
                base(
                    "[[rules]]\nname = \"my-rule\"\noutput = [\"a.txt\"]\nshell = \"touch a.txt\"",
                ),
                "is not a CWL identifier",
            ),
            (
                base("[[rules]]\nname = \"main\"\noutput = [\"a.txt\"]\nshell = \"touch a.txt\""),
                "collides with the exported Workflow skeleton",
            ),
            // Fan-out scoping.
            (
                base(
                    "[[rules]]\nname = \"a\"\ninput = [\"data/{sample}.txt\"]\noutput = [\"a.txt\"]\nshell = \"run {input}\"",
                ),
                "carries an engine wildcard",
            ),
            (
                base(
                    "[[rules]]\nname = \"a\"\noutput = [\"{sample}.txt\"]\nshell = \"run > {output}\"",
                ),
                "carries an engine wildcard",
            ),
        ];
        for (toml, expected_fragment) in cases {
            let (config, dag) = ready(&toml);
            let message = match export_cwl(&config, &dag, &toml) {
                Err(error) => error.to_string(),
                Ok(_) => {
                    panic!("fixture must refuse naming {expected_fragment} but exported:\n{toml}")
                }
            };
            assert!(
                message.contains(expected_fragment),
                "expected the error to name {expected_fragment}: {message}\n--- toml:\n{toml}"
            );
        }
    }

    #[test]
    fn refusals_carry_source_lines() {
        let toml = r#"
[workflow]
name = "a_pipeline"
version = "0.1.0"

[[rules]]
name = "a"
log = "logs/a.txt"
output = ["a.txt"]
shell = "touch a.txt"
"#;
        // `log` sits on line 8 (1-based) of the document.
        let message = export_err(toml);
        assert!(message.contains("line 8:"), "{message}");

        let pipe = r#"
[workflow]
name = "a_pipeline"
version = "0.1.0"

[[rules]]
name = "a"
output = ["a.txt"]
shell = '''
one
two | three
'''
"#;
        let message = export_err(pipe);
        assert!(
            message.contains("line 10:") && message.contains("multi-command shell"),
            "{message}"
        );
    }

    #[test]
    fn types_contracts_warn_but_do_not_fail() {
        let toml = r#"
[workflow]
name = "typed_pipeline"
version = "0.1.0"

[[rules]]
name = "a"
input = ["in.fastq"]
output = ["a.txt"]
shell = "touch {output}"
types = { inputs = { in = "fastq" } }
"#;
        let (config, dag) = ready(toml);
        let (_, warnings) = export_cwl(&config, &dag, toml).expect("exports");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("types contract"), "{warnings:?}");
    }

    #[test]
    fn arguments_carry_explicit_shell_quote_false() {
        // A bare `arguments` string is shell-quoted into ONE word (the CWL
        // default), which reviewers proved unexecutable — the emitted
        // binding must carry `shellQuote: false` on a valueFrom entry.
        let exported = export_toml(TWO_STEP);
        assert!(exported.contains("  arguments:"), "{exported}");
        assert!(exported.contains("  - shellQuote: false"), "{exported}");
        assert!(exported.contains("    valueFrom:"), "{exported}");
        // Subdirectory outputs pre-create their parent directory the way
        // the engine does (create_rule_dir) via an IWD entry.
        assert!(
            exported.contains("class: InitialWorkDirRequirement"),
            "{exported}"
        );
        assert!(exported.contains("entryname: results"), "{exported}");
    }

    #[test]
    fn sensitive_config_values_refuse_instead_of_baking_plaintext() {
        let toml = r#"
[workflow]
name = "secret_pipeline"
version = "0.1.0"

[config]
token = { default = "SUPERSECRET", sensitive = true }

[[rules]]
name = "scan"
input = ["in.txt"]
output = ["a.txt"]
shell = "scan --token {config.token} {input} > {output}"
"#;
        let message = export_err(toml);
        assert!(message.contains("`sensitive = true`"), "{message}");
        assert!(message.contains("'token'"), "{message}");
        assert!(
            !message.contains("SUPERSECRET"),
            "the secret must not appear in the refusal: {message}"
        );
    }

    #[test]
    fn a_rule_consuming_its_own_output_is_an_authoring_typo() {
        let toml = r#"
[workflow]
name = "self_pipeline"
version = "0.1.0"

[[rules]]
name = "a"
input = ["a.txt"]
output = ["a.txt"]
shell = "run {input} > {output}"
"#;
        let message = export_err(toml);
        assert!(message.contains("the rule itself produces"), "{message}");
        assert!(message.contains("authoring typo"), "{message}");
        assert!(!message.contains("please report this"), "{message}");
    }

    #[test]
    fn colliding_sink_output_ids_refuse() {
        // `results/final.txt` and `results_final_txt` sanitize to the same
        // skeleton output id; the guard must check the ASSIGNED-ID keyspace,
        // not the pattern keys, or the YAML emits a duplicate key.
        let toml = r#"
[workflow]
name = "collide_pipeline"
version = "0.1.0"

[[rules]]
name = "a"
output = ["results/final.txt", "results_final_txt"]
shell = "run > {output[0]} > {output[1]}"
"#;
        let message = export_err(toml);
        assert!(
            message.contains("sanitizes to the parameter id"),
            "{message}"
        );
    }

    #[test]
    fn dead_env_groups_warn_instead_of_vanishing() {
        let toml = r#"
[workflow]
name = "envy_pipeline"
version = "0.1.0"

[env_groups.unused_group]
docker = "img:1"

[[rules]]
name = "a"
output = ["a.txt"]
shell = "touch {output}"
"#;
        let (config, dag) = ready(toml);
        let (_, warnings) = export_cwl(&config, &dag, toml).expect("exports");
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("environment group 'unused_group'")),
            "{warnings:?}"
        );
    }

    #[test]
    fn defaults_fold_via_the_engine_before_export() {
        // The CLI applies WorkflowConfig::apply_defaults before exporting;
        // the folded threads land in the ResourceRequirement.
        let toml = r#"
[workflow]
name = "def_pipeline"
version = "0.1.0"

[defaults]
threads = 6

[[rules]]
name = "a"
output = ["a.txt"]
shell = "touch {output}"
"#;
        let (mut config, dag) = ready(toml);
        config.apply_defaults();
        let (exported, _) = export_cwl(&config, &dag, toml).expect("exports");
        assert!(exported.contains("coresMin: 6"), "{exported}");
    }

    #[test]
    fn shell_multiline_and_trailing_variants_are_reproduced_exactly() {
        // A multi-line shell with an internal blank line and a trailing
        // newline is emitted through a clipped block scalar; the rendered
        // command text must be the exact shell (with placeholders mapped).
        let toml = r#"
[workflow]
name = "ml_pipeline"
version = "0.1.0"

[[rules]]
name = "a"
input = ["in.txt"]
output = ["a.txt"]
shell = '''
echo start

echo {input}
'''
"#;
        let exported = export_toml(toml);
        // The interior blank line is preserved bare in the block scalar and
        // the trailing newline selects clip (`|`) chomping.
        assert!(
            exported
                .contains("    valueFrom: |\n      echo start\n\n      echo $(inputs.in0.path)\n"),
            "{exported}"
        );
    }
}
