//! Known-key whitelist for the `.oxoflow` TOML surface (E017).
//!
//! Serde silently drops every key it does not recognise, so a typo'd key
//! (`envgroup`, `samle_pattern`) or a misplaced section (`[sample_pattern]`
//! instead of `sample_pattern = …` inside `[workflow]`) parsed through
//! without a sound and the setting simply never took effect.
//!
//! Deserialization itself stays lenient — `deny_unknown_fields` would reject
//! every older workflow and every engine-injected field the moment a key is
//! renamed — instead the raw table is walked after parsing and each key
//! outside the whitelists below is reported as an **E017** error naming the
//! closest known key. Sections whose keys are user-defined by design
//! (`[config]`, `params`, `metadata`, `wildcard_constraints`, …) are exempt.
//!
//! The whitelists mirror the serde structs they describe, and the
//! `*_keys_*` tests at the bottom fail when a whitelist entry stops being a
//! struct field or is missing from the shipped `oxoflow-v1.schema.json`, so
//! struct, whitelist and schema cannot drift apart.

use crate::error::{OxoFlowError, Result};

/// Top-level keys/sections of a `.oxoflow` file.
///
/// `pub(crate)` so the lint-side S006 list (`format.rs`) shares this single
/// source of truth — two hand-maintained lists drifted once and `[[values]]`
/// (a documented flagship section) was flagged "unknown" by S006 while
/// parsing fine (E017 accepted it).
pub(crate) const TOP_LEVEL_KEYS: &[&str] = &[
    "ai",
    "citation",
    "cluster",
    "config",
    "defaults",
    "engine",
    "env_groups",
    "include",
    "metadata",
    "pairs",
    "plugins",
    "reference_db",
    "reference_dir",
    "references",
    "report",
    "resource_budget",
    "resource_groups",
    "rules",
    "sample_groups",
    "types",
    "values",
    "webhook",
    "wildcard_constraints",
    "workflow",
];

/// What a top-level typo most likely meant: a top-level section, or the
/// `[workflow]` key the author wrote as a section of its own.
const TOP_LEVEL_SUGGESTIONS: &[&str] = &[
    "ai",
    "citation",
    "cluster",
    "config",
    "defaults",
    "engine",
    "env_groups",
    "include",
    "metadata",
    "pairs",
    "plugins",
    "reference_db",
    "reference_dir",
    "references",
    "report",
    "resource_budget",
    "resource_groups",
    "rules",
    "sample_groups",
    "values",
    "wildcard_constraints",
    "workflow",
    "workflow.author",
    "workflow.description",
    "workflow.format_version",
    "workflow.genome_build",
    "workflow.interpreter_map",
    "workflow.metadata_file",
    "workflow.metadata_schema",
    "workflow.min_version",
    "workflow.name",
    "workflow.on_complete",
    "workflow.on_error",
    "workflow.pairs_file",
    "workflow.pairs_pattern",
    "workflow.profile_mode",
    "workflow.sample_groups_file",
    "workflow.sample_pattern",
    "workflow.version",
    "types",
];

/// Keys of the `[workflow]` table.
const WORKFLOW_KEYS: &[&str] = &[
    "author",
    "description",
    "format_version",
    "genome_build",
    "interpreter_map",
    "metadata_file",
    "metadata_schema",
    "min_version",
    "name",
    "on_complete",
    "on_error",
    "pairs_file",
    "pairs_pattern",
    "profile_mode",
    "sample_groups_file",
    "sample_pattern",
    "version",
];

/// Keys of the `[workflow.metadata_schema]` contract table (issue #1368).
const METADATA_SCHEMA_KEYS: &[&str] = &[
    "allow_extra_columns",
    "columns",
    "coverage",
    "id_column",
    "required_columns",
];

/// Keys of one `[[workflow.metadata_schema.columns]]` entry.
const METADATA_COLUMN_KEYS: &[&str] = &["enum", "name", "regex", "required", "type", "unique"];

/// Keys of the `[defaults]` table.
const DEFAULTS_KEYS: &[&str] = &[
    "environment",
    "memory",
    "shell_prelude",
    "staging_mode",
    "threads",
    "time_limit",
];

/// Keys of the `[report]` table.
const REPORT_KEYS: &[&str] = &["format", "sections", "template"];

/// Keys of one `[[include]]` entry.
const INCLUDE_KEYS: &[&str] = &[
    "inputs",
    "name",
    "namespace",
    "outputs",
    "params",
    "path",
    "ref",
    "repo",
];

/// Keys of the `[citation]` table.
const CITATION_KEYS: &[&str] = &[
    "abstract",
    "authors",
    "date_released",
    "doi",
    "keywords",
    "license",
    "repository_code",
    "title",
    "type",
    "url",
    "version",
];

/// Keys of the `[ai]` table (issue #634) — mirrors the keys
/// `oxo_flow_ai::config::AiConfig::from_workflow_toml` reads. `api_key` and
/// `api_url` are deliberately absent: that reader never takes credentials
/// from workflow files.
const AI_KEYS: &[&str] = &[
    "auto_fix",
    "enabled",
    "max_retries",
    "model",
    "provider",
    "skills",
    "team_profile",
    "temperature",
];

/// Upper bound of `[ai] max_retries` (issue #1703). Mirrored in
/// `oxo_flow_ai::config::MAX_AI_MAX_RETRIES` (the AI crate does not depend
/// on core); the CLI test `ai_activation` pins the two equal.
pub const MAX_AI_MAX_RETRIES: u32 = 100;

/// Inclusive bounds of `[ai] temperature` (issue #1702). A sampling
/// temperature outside this range or non-finite (NaN/±inf) is rejected with
/// E027; mirrored in `oxo_flow_ai::config` and pinned equal by the CLI test
/// `ai_activation`.
pub const MIN_AI_TEMPERATURE: f64 = 0.0;
pub const MAX_AI_TEMPERATURE: f64 = 2.0;

/// Keys of the `[webhook]` table (issue #227 item 1) — mirrors
/// `crate::webhook::WebhookConfig`.
const WEBHOOK_KEYS: &[&str] = &[
    "events",
    "headers",
    "max_retries",
    "method",
    "secret",
    "signature_scheme",
    "timeout_secs",
    "url",
];

/// Keys of the `[cluster]` table.
const CLUSTER_KEYS: &[&str] = &[
    "account",
    "backend",
    "environment_prefer",
    "extra_args",
    "max_array_size",
    "max_submitted",
    "partition",
    "placement",
    "poll_interval",
    "singularity_sifs",
    "volume",
    "walltime",
];

/// Keys of the `[cluster.placement]` table (issue #1663).
const PLACEMENT_KEYS: &[&str] = &[
    "fallback",
    "match",
    "partitions",
    "probe",
    "probe_timeout",
    "respect_rule_partition",
    "strategy",
];

/// Keys of the `[cluster.volume]` table (shared-filesystem declaration for
/// the Kubernetes backend).
const VOLUME_KEYS: &[&str] = &[
    "claim_name",
    "host_path",
    "kind",
    "mount_root",
    "path",
    "server",
];

/// Keys of the declarative inline-table form of a `[config]` entry
/// (`key = { default = "…", required = true, … }`).
const CONFIG_DEF_KEYS: &[&str] = &[
    "choices",
    "default",
    "help",
    "must_exist",
    "range",
    "required",
    "sensitive",
    "type",
];

/// Keys of one `[[references]]` entry.
const REFERENCE_KEYS: &[&str] = &[
    "build",
    "description",
    "environment",
    "memory",
    "name",
    "output",
    "source",
    "threads",
];

/// Keys of the `[resource_budget]` table.
const RESOURCE_BUDGET_KEYS: &[&str] = &["max_cost", "max_jobs", "max_memory", "max_threads"];

/// Keys of the `[resource_budget.max_cost]` table (issue #1400 cost budget;
/// issue #1772 — a typo inside it used to be silently dropped by serde).
const COST_BUDGET_KEYS: &[&str] = &[
    "amount",
    "currency",
    "cpu_second_rate",
    "gb_second_rate",
    "on_unknown",
];

/// Keys of the `[engine]` table (issue #843 disk-pressure monitoring;
/// issue #907 global temp-directory routing; issue #935 protected-tree
/// drift baselines; issue #1089 dispatch tie-break).
const ENGINE_KEYS: &[&str] = &[
    "content_aware_cutoff",
    "dispatch_order",
    "locked",
    "min_free_disk",
    "numa_aware",
    "protected_data_trees",
    "reclaim_free_disk",
    "staging_mode",
    "strict_placeholders",
    "tier0_ram_scratch",
    "tier1_nvme_scratch",
    "tier2_shared_scratch",
    "tmp_dir",
];

/// Keys of one `[resource_groups]` entry.
const RESOURCE_GROUP_KEYS: &[&str] = &["max", "wait"];

/// Keys of one `[[reference_db]]` entry.
const REFERENCE_DB_KEYS: &[&str] = &["accessed_date", "checksum", "name", "source", "version"];

/// Keys of one `[[pairs]]` entry (including the `tumor`/`normal` aliases).
const PAIR_KEYS: &[&str] = &[
    "control",
    "experiment",
    "experiment_type",
    "metadata",
    "normal",
    "pair_id",
    "tumor",
    "tumor_type",
    "when",
];

/// Keys of one `[[sample_groups]]` entry.
const SAMPLE_GROUP_KEYS: &[&str] = &["metadata", "name", "samples"];

/// Keys of one `[[values]]` entry.
const VALUE_KEYS: &[&str] = &["name", "values", "values_from"];

/// Keys of the `[plugins]` table.
const PLUGINS_KEYS: &[&str] = &["executor", "reports", "rules", "trusted_keys_file"];

/// Keys of one `[[rules]]` entry.
const RULE_KEYS: &[&str] = &[
    "ancient",
    "benchmark",
    "cache_key",
    "checkpoint",
    "checkpoint_manifest",
    "checksum",
    "depends_on",
    "description",
    "env_group",
    "environment",
    "envvars",
    "expand_inputs",
    "extends",
    "format_hint",
    "group",
    "input",
    "input_function",
    "input_groups",
    "interpreter",
    "localrule",
    "log",
    "memory",
    "name",
    "on_failure",
    "on_success",
    "optional",
    "output",
    "output_pattern",
    "params",
    "pipe",
    "pre_exec",
    "priority",
    "protected_output",
    "report",
    "required",
    "resource_hint",
    "resources",
    "retries",
    "retry_delay",
    "rule_metadata",
    "scatter",
    "scratch",
    "shell",
    "script",
    "singleton",
    "staging_mode",
    "tags",
    "target",
    "temp_output",
    "temporary",
    "threads",
    "transform",
    "types",
    "when",
];

/// Keys of the `[resources]` table.
const RESOURCES_KEYS: &[&str] = &[
    "disk",
    "gpu",
    "gpu_spec",
    "groups",
    "memory",
    "numa_node",
    "numa_pin",
    "partition",
    "threads",
    "time_limit",
];

/// Keys of the `[resources.gpu_spec]` table.
const GPU_SPEC_KEYS: &[&str] = &["compute_capability", "count", "memory_gb", "model"];

/// Keys of a `[types.<name>]` biological semantic type specification.
const BIOTYPE_KEYS: &[&str] = &[
    "attributes",
    "compression",
    "format",
    "index",
    "read_groups",
    "reference_build",
    "sort_order",
];

/// Keys of a rule-level `[rules.types]` table.
const RULE_TYPES_KEYS: &[&str] = &["inputs", "outputs"];

/// Keys of an `environment` table (rule-level, `[defaults]`, `[[references]]`).
const ENVIRONMENT_KEYS: &[&str] = &[
    "conda",
    "conda_prefix",
    "docker",
    "gpus",
    "mamba",
    "mamba_prefix",
    "modules",
    "pixi",
    "prefer",
    "singularity",
    "venv",
    "venv_requirements",
];

/// Keys of a `[scatter]` table.
const SCATTER_KEYS: &[&str] = &["gather", "values", "values_from", "variable"];

/// Keys of a `[transform]` table.
const TRANSFORM_KEYS: &[&str] = &["cleanup", "combine", "map", "split"];

/// Keys of a `[transform.split]` table.
const SPLIT_KEYS: &[&str] = &["by", "glob", "n", "values", "values_from"];

/// Keys of a `[transform.combine]` table.
const COMBINE_KEYS: &[&str] = &["aggregate", "header", "method", "shell"];

/// Keys of one `[[expand_inputs]]` entry.
const EXPAND_INPUT_KEYS: &[&str] = &["pattern", "variables"];

/// Keys of one `[[input_groups]]` entry.
const INPUT_GROUP_KEYS: &[&str] = &["group_by", "keep", "pattern"];

/// Keys of a `[resource_hint]` table.
const RESOURCE_HINT_KEYS: &[&str] = &["input_size", "io_bound", "memory_scale", "runtime"];

/// A key the whitelist does not know about.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UnknownKey {
    /// Human-readable location, e.g. `[[rules]] #0.resources`; empty at the
    /// top level.
    pub(crate) location: String,
    /// The key as written in the TOML.
    pub(crate) key: String,
    /// The closest known key, when one is close enough to be a likely typo.
    pub(crate) suggestion: Option<String>,
    /// A location/key-specific remediation for a known foreign-dialect slip
    /// where no single closest key is enough (e.g. `container` in an
    /// environment table must name the replacement syntax). `None` for a
    /// plain typo.
    pub(crate) hint: Option<String>,
}

impl std::fmt::Display for UnknownKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.location.as_str() {
            "" => write!(f, "unknown top-level key '{}'", self.key)?,
            loc => write!(f, "unknown key '{}' in {}", self.key, loc)?,
        }
        if let Some(ref suggestion) = self.suggestion {
            write!(f, " — did you mean '{suggestion}'?")?;
        }
        if let Some(ref hint) = self.hint {
            write!(f, " {hint}")?;
        }
        Ok(())
    }
}

/// Levenshtein edit distance between two keys, capped so unrelated pairs exit
/// early. Exported because the CLI's did-you-mean diagnostics (`--KEY VALUE`
/// overrides, `--rule` typos) must share the exact heuristic with the core
/// unknown-key check — hand-copied distance helpers drift from their origin
/// (engineering invariant: don't mirror semantics, share them).
pub fn edit_distance(a: &str, b: &str, cap: usize) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > cap {
        return cap + 1;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// The known key closest to `key` — the same key ignoring case, or within a
/// two-edit typo. Case-insensitive equality wins: `Shell` is a case slip, not
/// a guess. Qualified candidates (`workflow.sample_pattern`) compare by their
/// last segment and are reported in full, so a top-level typo is pointed at
/// the section it belongs in.
fn closest<'a>(key: &str, candidates: &[&'a str]) -> Option<&'a str> {
    if let Some(exact) = candidates.iter().find(|c| c.eq_ignore_ascii_case(key)) {
        return Some(exact);
    }
    let lowered = key.to_ascii_lowercase();
    candidates
        .iter()
        .filter(|c| !c.eq_ignore_ascii_case(key))
        .filter_map(|c| {
            let tail = c.rsplit('.').next().unwrap_or(c);
            let distance = edit_distance(&lowered, &tail.to_ascii_lowercase(), 2);
            (distance <= 2).then_some((c, distance))
        })
        .min_by_key(|&(_, distance)| distance)
        .map(|(c, _)| *c)
}

/// Whether `location` names an environment specification table:
/// `[rules] #0.environment` (table or inline), `[defaults].environment`,
/// `[[references]] #N.environment`, or an `[env_groups].<name>` entry
/// (which IS an environment spec, not a table containing one).
fn is_environment_location(location: &str) -> bool {
    location.ends_with(".environment") || location.starts_with("[env_groups]")
}

/// Contextual remediation for the `container` foreign-dialect slip.
///
/// `container` is the field name several adjacent workflow dialects use for
/// "run this rule in an image", but `.oxoflow` names the backend explicitly.
/// A generic "check the spelling" hint made models repeat the same E017
/// across seeds in the #1395 campaign, so the key gets the exact replacement
/// syntax. Scoped to environment tables: a `container` key anywhere else
/// stays a plain unknown key (no blanket suggestion).
fn environment_container_hint(location: &str, key: &str) -> Option<String> {
    if key != "container" || !is_environment_location(location) {
        return None;
    }
    Some(
        "a container image is declared as environment = { docker = \"image:tag\" } or \
         environment = { singularity = \"docker://image:tag\" }"
            .to_string(),
    )
}

/// Build the report for one unknown key found under `location`.
fn unknown(location: &str, key: &str, candidates: &[&str]) -> UnknownKey {
    let hint = environment_container_hint(location, key);
    UnknownKey {
        location: location.to_string(),
        key: key.to_string(),
        // A contextual hint supersedes the edit-distance guess: `container`
        // is not a typo of any single environment key (it needs the whole
        // replacement syntax), so name the primary backend explicitly.
        suggestion: if hint.is_some() {
            Some("docker".to_string())
        } else {
            closest(key, candidates).map(str::to_string)
        },
        hint,
    }
}

/// A known key whose value is a table with its own whitelist.
fn nested_table(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "ai" => Some(AI_KEYS),
        "citation" => Some(CITATION_KEYS),
        "cluster" => Some(CLUSTER_KEYS),
        "volume" => Some(VOLUME_KEYS),
        "combine" => Some(COMBINE_KEYS),
        "defaults" => Some(DEFAULTS_KEYS),
        "engine" => Some(ENGINE_KEYS),
        "environment" => Some(ENVIRONMENT_KEYS),
        "gpu_spec" => Some(GPU_SPEC_KEYS),
        "max_cost" => Some(COST_BUDGET_KEYS),
        "metadata_schema" => Some(METADATA_SCHEMA_KEYS),
        "placement" => Some(PLACEMENT_KEYS),
        "plugins" => Some(PLUGINS_KEYS),
        "report" => Some(REPORT_KEYS),
        "resource_budget" => Some(RESOURCE_BUDGET_KEYS),
        "resource_hint" => Some(RESOURCE_HINT_KEYS),
        "resources" => Some(RESOURCES_KEYS),
        "scatter" => Some(SCATTER_KEYS),
        "split" => Some(SPLIT_KEYS),
        "transform" => Some(TRANSFORM_KEYS),
        "types" => Some(RULE_TYPES_KEYS),
        "webhook" => Some(WEBHOOK_KEYS),
        "workflow" => Some(WORKFLOW_KEYS),
        _ => None,
    }
}

/// A known key whose value is an array of tables with their own whitelist.
fn array_of_tables(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "columns" => Some(METADATA_COLUMN_KEYS),
        "expand_inputs" => Some(EXPAND_INPUT_KEYS),
        "include" => Some(INCLUDE_KEYS),
        "input_groups" => Some(INPUT_GROUP_KEYS),
        "pairs" => Some(PAIR_KEYS),
        "reference_db" => Some(REFERENCE_DB_KEYS),
        "references" => Some(REFERENCE_KEYS),
        "rules" => Some(RULE_KEYS),
        "sample_groups" => Some(SAMPLE_GROUP_KEYS),
        "values" => Some(VALUE_KEYS),
        _ => None,
    }
}

/// A known key whose value maps arbitrary names to whitelisted tables
/// (`[env_groups.<name>]`, `[resource_groups.<name>]`).
fn table_of_tables(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "env_groups" => Some(ENVIRONMENT_KEYS),
        "resource_groups" => Some(RESOURCE_GROUP_KEYS),
        "types" => Some(BIOTYPE_KEYS),
        _ => None,
    }
}

/// How a known key's value nests into further whitelisted tables.
enum Nesting {
    /// No further keys below it (`config` is user vocabulary, scalars end).
    None,
    /// A single table: `[workflow]`, `rules[i].resources`.
    Table(&'static [&'static str]),
    /// An array of tables, located by index: `[[rules]] #0`.
    Array(&'static [&'static str]),
    /// A table of named tables, located by name: `[env_groups.star]`.
    NamedTables(&'static [&'static str]),
    /// The declarative inline tables inside the user-defined `[config]`
    /// (`genome = { default = "hg38", required = true }`).
    Config,
}

/// Keys of a rule-level `report = { file, caption }` annotation (issue #281).
const RULE_REPORT_KEYS: &[&str] = &["caption", "file"];

/// How the value stored under `key` nests.
fn nesting(key: &str, value: &toml::Value) -> Nesting {
    match value {
        toml::Value::Table(_) if key == "config" => Nesting::Config,
        toml::Value::Table(_) => match nested_table(key) {
            Some(keys) => {
                // `report` is ambiguous without location context: the
                // top-level `[report]` table (format/sections/template) vs a
                // rule-level `report = { file, caption }` annotation (issue
                // #281). The key sets are disjoint, so affinity decides.
                let is_rule_report = key == "report"
                    && value
                        .as_table()
                        .is_some_and(|t| t.contains_key("file") || t.contains_key("caption"));
                if is_rule_report {
                    Nesting::Table(RULE_REPORT_KEYS)
                } else if key == "types" {
                    let is_rule_types = value
                        .as_table()
                        .is_some_and(|t| t.contains_key("inputs") || t.contains_key("outputs"));
                    if is_rule_types {
                        Nesting::Table(RULE_TYPES_KEYS)
                    } else if let Some(table_keys) = table_of_tables("types") {
                        Nesting::NamedTables(table_keys)
                    } else {
                        Nesting::Table(keys)
                    }
                } else {
                    Nesting::Table(keys)
                }
            }
            None => {
                if let Some(keys) = table_of_tables(key) {
                    Nesting::NamedTables(keys)
                } else {
                    Nesting::None
                }
            }
        },
        toml::Value::Array(_) => {
            if let Some(keys) = array_of_tables(key) {
                Nesting::Array(keys)
            } else if let Some(keys) = table_of_tables(key) {
                Nesting::NamedTables(keys)
            } else {
                Nesting::None
            }
        }
        _ => Nesting::None,
    }
}

/// Append every unknown key of `table` to `out`, recursing into known
/// sub-tables. `location` is empty at the top level and `[workflow]`-style
/// below it.
fn walk(
    table: &toml::Table,
    keys: &[&str],
    location: &str,
    candidates: &[&str],
    out: &mut Vec<UnknownKey>,
) {
    for (key, value) in table {
        if !keys.contains(&key.as_str()) {
            out.push(unknown(location, key, candidates));
            continue;
        }
        let label = if location.is_empty() {
            format!("[{key}]")
        } else {
            format!("{location}.{key}")
        };
        match nesting(key, value) {
            Nesting::None => {}
            Nesting::Table(child_keys) => {
                let toml::Value::Table(child) = value else {
                    continue;
                };
                walk(child, child_keys, &label, child_keys, out);
            }
            Nesting::Array(child_keys) => {
                let Some(toml::Value::Array(entries)) = table.get(key) else {
                    continue;
                };
                for (index, entry) in entries.iter().enumerate() {
                    let toml::Value::Table(child) = entry else {
                        continue;
                    };
                    walk(
                        child,
                        child_keys,
                        &format!("{label} #{index}"),
                        child_keys,
                        out,
                    );
                }
            }
            Nesting::NamedTables(child_keys) => {
                let toml::Value::Table(children) = value else {
                    continue;
                };
                for (name, child) in children {
                    let toml::Value::Table(child) = child else {
                        continue;
                    };
                    walk(
                        child,
                        child_keys,
                        &format!("{label}.{name}"),
                        child_keys,
                        out,
                    );
                }
            }
            Nesting::Config => {
                // Declarative entries live in the user-defined `[config]`
                // table, so they are located by their own key. A table
                // whose keys are NOT all declarative fields is user
                // vocabulary (e.g. `[config] tool = { mem = "4G" }`) and
                // stays fully exempt — only declarative-shaped tables
                // (`{ default = ..., help = ... }`) are walked.
                let toml::Value::Table(entries) = value else {
                    continue;
                };
                for (name, entry) in entries {
                    let toml::Value::Table(child) = entry else {
                        continue;
                    };
                    // `[config]` is user vocabulary: scalars and
                    // vocabulary tables (`tool = { mem = "4G" }`) are
                    // fully exempt. The only thing worth flagging is a
                    // near-miss of a declarative field (`defualt` →
                    // `default`) — reported individually; never walk the
                    // table itself, its other keys are the user's own.
                    for k in child.keys() {
                        if !CONFIG_DEF_KEYS.contains(&k.as_str())
                            && closest(k, CONFIG_DEF_KEYS).is_some()
                        {
                            out.push(unknown(&format!("[config].{name}"), k, CONFIG_DEF_KEYS));
                        }
                    }
                }
            }
        }
    }
}

/// Every unknown key in a raw workflow table, in file order.
pub(crate) fn unknown_keys(raw: &toml::Table) -> Vec<UnknownKey> {
    let mut out = Vec::new();
    walk(raw, TOP_LEVEL_KEYS, "", TOP_LEVEL_SUGGESTIONS, &mut out);
    out
}

/// Fail with E017 when `raw` holds any key outside the whitelists, and with
/// E027 when `[ai] max_retries` or `[ai] temperature` is outside its range.
///
/// Every offender is named (capped at five) so one validate round reports the
/// whole typo cluster instead of one typo per run.
pub(crate) fn check(raw: &toml::Table) -> Result<()> {
    check_ai_max_retries(raw)?;
    check_ai_temperature(raw)?;
    let unknown = unknown_keys(raw);
    if unknown.is_empty() {
        return Ok(());
    }
    const MAX_LISTED: usize = 5;
    // The hint sentence is only truthful when the hint-bearing key is
    // actually in the listed (non-truncated) prefix.
    let listed_unknown: Vec<&UnknownKey> = unknown.iter().take(MAX_LISTED).collect();
    let listed: Vec<String> = listed_unknown.iter().map(ToString::to_string).collect();
    // A contextual hint (e.g. `container` in an environment table) already
    // names the replacement syntax; repeating "check the spelling" there
    // buried the actionable part of the message (#1395). A hint on a
    // truncated (>MAX_LISTED) key is not visible, so it must not select
    // this sentence.
    let trailing = if listed_unknown.iter().any(|key| key.hint.is_some()) {
        "The hint above gives the replacement syntax; see the workflow format reference for the valid sections."
    } else {
        "Check the spelling (see the workflow format reference for the valid sections)."
    };
    let mut message = format!("{} — not a .oxoflow key. {trailing}", listed.join("; "));
    let hidden = unknown.len() - listed.len();
    if hidden > 0 {
        message.push_str(&format!(" … and {hidden} more"));
    }
    Err(OxoFlowError::Config {
        message: format!("E017: {message}"),
    })
}

/// Reject `[ai] max_retries` values outside `0..=MAX_AI_MAX_RETRIES` (E027,
/// issue #1703).
///
/// `AiConfig::from_workflow_toml` reads the value with `as_integer()` and
/// casts to `u32`, so a negative value used to wrap to `u32::MAX`
/// (effectively unbounded rounds/attempts) and an oversized value was
/// accepted silently. The static workflow contract rejects both — and a
/// non-integer — at parse/validate time; the AI reader additionally falls
/// back to the default for unvalidated project config files.
fn check_ai_max_retries(raw: &toml::Table) -> Result<()> {
    let Some(ai) = raw.get("ai").and_then(|value| value.as_table()) else {
        return Ok(());
    };
    let Some(value) = ai.get("max_retries") else {
        return Ok(());
    };
    let message = match value.as_integer() {
        Some(n) if (0..=i64::from(MAX_AI_MAX_RETRIES)).contains(&n) => return Ok(()),
        Some(n) => format!(
            "[ai] max_retries = {n} is out of range; it must be an integer between 0 and {MAX_AI_MAX_RETRIES}"
        ),
        None => format!(
            "[ai] max_retries must be an integer between 0 and {MAX_AI_MAX_RETRIES}, got {value}"
        ),
    };
    Err(OxoFlowError::Config {
        message: format!("E027: {message}"),
    })
}

/// Reject `[ai] temperature` values that are not finite numbers in
/// `MIN_AI_TEMPERATURE..=MAX_AI_TEMPERATURE` (E027).
///
/// TOML accepts `nan`/`inf` floats; forwarding them to JSON produced `null`
/// (serde serializes non-finite floats as null) or broke providers that
/// require a bounded sampling temperature. Integers are accepted as their
/// exact float value (`temperature = 1`).
fn check_ai_temperature(raw: &toml::Table) -> Result<()> {
    let Some(ai) = raw.get("ai").and_then(|value| value.as_table()) else {
        return Ok(());
    };
    let Some(value) = ai.get("temperature") else {
        return Ok(());
    };
    let parsed = value
        .as_float()
        .or_else(|| value.as_integer().map(|n| n as f64));
    let message = match parsed {
        Some(t) if t.is_finite() && (MIN_AI_TEMPERATURE..=MAX_AI_TEMPERATURE).contains(&t) => {
            return Ok(());
        }
        Some(t) => format!(
            "[ai] temperature = {t} is out of range; it must be a finite number between {MIN_AI_TEMPERATURE} and {MAX_AI_TEMPERATURE}"
        ),
        None => format!(
            "[ai] temperature must be a finite number between {MIN_AI_TEMPERATURE} and {MAX_AI_TEMPERATURE}, got {value}"
        ),
    };
    Err(OxoFlowError::Config {
        message: format!("E027: {message}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(content: &str) -> toml::Table {
        toml::from_str(content).expect("test TOML must parse")
    }

    fn errors(content: &str) -> Vec<String> {
        unknown_keys(&parse(content))
            .into_iter()
            .map(|u| u.to_string())
            .collect()
    }

    // ---- clean workflows pass ------------------------------------------------

    #[test]
    fn accepts_a_workflow_using_every_section() {
        let toml = r#"
            [workflow]
            name = "wf"
            sample_pattern = "raw/{sample}.fastq.gz"
            on_complete = "echo done"

            [config]
            genome = "hg38"

            [defaults]
            threads = 2

            [[rules]]
            name = "align"
            input = "raw/{sample}.fastq.gz"
            output = "out/{sample}.bam"
            shell = "bwa mem {input} > {output}"
            env_group = "aligner"

            [[rules]]
            name = "index"
            input = "out/{sample}.bam"
            output = "out/{sample}.bam.bai"
            depends_on = ["align"]

            [env_groups.aligner]
            conda = "bioconda::bwa"

            [[pairs]]
            pair_id = "P1"
            tumor = "T"
            normal = "N"

            [[values]]
            name = "assembler"
            values = ["spades"]
        "#;
        assert!(errors(toml).is_empty(), "{:?}", errors(toml));
    }

    #[test]
    fn accepts_every_gallery_workflow() {
        // The gallery is the compatibility floor: all 17 must stay E017-clean.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).expect("gallery directory exists") {
            let path = entry.expect("readable gallery entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("oxoflow") {
                continue;
            }
            let content = std::fs::read_to_string(&path).expect("gallery file readable");
            let unknown = unknown_keys(&parse(&content));
            assert!(
                unknown.is_empty(),
                "{} has unknown keys: {unknown:?}",
                path.display()
            );
            checked += 1;
        }
        assert_eq!(checked, 17, "expected the full 17-workflow gallery");
    }

    /// Convert parsed workflow TOML into a JSON value for schema validation.
    ///
    /// `toml::Value` → `serde_json::Value` loses nothing the schema cares
    /// about (the schema's leaves are strings/numbers/bools/arrays/objects).
    fn to_json(value: &toml::Value) -> serde_json::Value {
        match value {
            toml::Value::String(s) => serde_json::Value::String(s.clone()),
            toml::Value::Integer(i) => serde_json::json!(i),
            toml::Value::Float(f) => serde_json::json!(f),
            toml::Value::Boolean(b) => serde_json::json!(b),
            toml::Value::Datetime(d) => serde_json::json!(d.to_string()),
            toml::Value::Array(items) => {
                serde_json::Value::Array(items.iter().map(to_json).collect())
            }
            toml::Value::Table(map) => serde_json::Value::Object(
                map.iter().map(|(k, v)| (k.clone(), to_json(v))).collect(),
            ),
        }
    }

    #[test]
    fn schema_validates_every_gallery_workflow() {
        // Issue #973 F5: the shipped schema is what `oxo-flow schema`,
        // the VS Code extension, and external validators enforce, so the
        // gallery (the compatibility floor) must validate against it too —
        // otherwise documented-but-rejected forms silently erode IDE trust.
        let schema_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../oxo-flow-cli/schema/oxoflow-v1.schema.json");
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&schema_path).expect("schema readable"))
                .expect("schema is valid JSON");
        let compiled = jsonschema::validator_for(&schema).expect("schema compiles");

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).expect("gallery directory exists") {
            let path = entry.expect("readable gallery entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("oxoflow") {
                continue;
            }
            let content = std::fs::read_to_string(&path).expect("gallery file readable");
            let value = to_json(&toml::Value::Table(parse(&content)));
            let errors: Vec<String> = compiled
                .iter_errors(&value)
                .map(|e| {
                    let at = e
                        .instance_path()
                        .iter()
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>()
                        .join("/");
                    if at.is_empty() {
                        e.to_string()
                    } else {
                        format!("at `{at}`: {e}")
                    }
                })
                .collect();
            assert!(
                errors.is_empty(),
                "{} fails schema validation: {}",
                path.display(),
                errors.join("; ")
            );
            checked += 1;
        }
        assert_eq!(checked, 17, "expected the full 17-workflow gallery");
    }

    #[test]
    fn accepts_the_documented_ai_section() {
        // Issue #634: `[ai] enabled = true` is the documented activation
        // path (AGENTS.md, docs/guide/src/reference/ai-cli.md) but the
        // whitelist rejected it with E017 before the AI config reader ever
        // saw the file.
        let toml = r#"
            [workflow]
            name = "wf"

            [ai]
            enabled = true
            provider = "deepseek"
            model = "deepseek-chat"
            max_retries = 6
            auto_fix = "ask"
            temperature = 0.2
            skills = ["my-skill"]
            team_profile = "compact"

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        assert!(errors(toml).is_empty(), "{:?}", errors(toml));
    }

    #[test]
    fn reports_an_ai_section_key_typo() {
        let toml = r#"
            [ai]
            enable = true

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("'enable'") && errs[0].contains("'enabled'"),
            "{errs:?}"
        );
    }

    #[test]
    fn ai_max_retries_accepts_the_documented_range() {
        for value in [0, 1, MAX_AI_MAX_RETRIES] {
            let toml = format!(
                r#"
                [workflow]
                name = "wf"

                [ai]
                enabled = true
                max_retries = {value}

                [[rules]]
                name = "r"
                shell = "true"
                "#
            );
            assert!(check(&parse(&toml)).is_ok(), "max_retries = {value}");
        }
    }

    #[test]
    fn ai_max_retries_rejects_negative_oversized_and_non_integer() {
        // Issue #1703: `-1` used to wrap to u32::MAX in the AI reader and the
        // schema had no minimum; the static contract must fail closed with
        // E027 at parse/validate time.
        for (value, fragment) in [
            ("-1", "out of range"),
            (&(MAX_AI_MAX_RETRIES + 1).to_string(), "out of range"),
            ("\"many\"", "must be an integer"),
            ("1.5", "must be an integer"),
        ] {
            let toml = format!(
                r#"
                [workflow]
                name = "wf"

                [ai]
                max_retries = {value}

                [[rules]]
                name = "r"
                shell = "true"
                "#
            );
            let error = check(&parse(&toml)).expect_err("invalid max_retries must fail");
            let message = error.to_string();
            assert!(message.contains("E027"), "{message}");
            assert!(message.contains(fragment), "{message}");
        }
    }

    #[test]
    fn ai_max_retries_rejection_surfaces_through_workflow_parse() {
        let toml = r#"
            [workflow]
            name = "wf"

            [ai]
            enabled = true
            max_retries = -1

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        let error = crate::config::WorkflowConfig::parse(toml)
            .expect_err("negative max_retries must fail WorkflowConfig::parse");
        let message = error.to_string();
        assert!(message.contains("E027"), "{message}");
    }

    #[test]
    fn ai_temperature_accepts_the_documented_range() {
        for value in ["0", "0.0", "0.5", "1", "2", "2.0"] {
            let toml = format!(
                r#"
                [workflow]
                name = "wf"

                [ai]
                temperature = {value}

                [[rules]]
                name = "r"
                shell = "true"
                "#
            );
            assert!(check(&parse(&toml)).is_ok(), "temperature = {value}");
        }
    }

    #[test]
    fn ai_temperature_rejects_non_finite_out_of_range_and_non_number() {
        for (value, fragment) in [
            ("nan", "out of range"),
            ("inf", "out of range"),
            ("-inf", "out of range"),
            ("-0.1", "out of range"),
            ("2.5", "out of range"),
            ("\"hot\"", "must be a finite number"),
            ("true", "must be a finite number"),
        ] {
            let toml = format!(
                r#"
                [workflow]
                name = "wf"

                [ai]
                temperature = {value}

                [[rules]]
                name = "r"
                shell = "true"
                "#
            );
            let error = check(&parse(&toml)).expect_err("invalid temperature must fail");
            let message = error.to_string();
            assert!(message.contains("E027"), "{message}");
            assert!(message.contains(fragment), "{message}");
        }
    }

    #[test]
    fn ai_temperature_rejection_surfaces_through_workflow_parse() {
        let toml = r#"
            [workflow]
            name = "wf"

            [ai]
            temperature = nan

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        let error = crate::config::WorkflowConfig::parse(toml)
            .expect_err("non-finite temperature must fail WorkflowConfig::parse");
        let message = error.to_string();
        assert!(message.contains("E027"), "{message}");
    }

    #[test]
    fn accepts_cluster_singularity_sifs_mapping() {
        // Issue #1600: the operator URI→SIF map is a known `[cluster]` key
        // whose arbitrary URI keys must be exempt from unknown-key reports.
        let toml = r#"
            [workflow]
            name = "wf"

            [cluster]
            backend = "slurm"

            [cluster.singularity_sifs]
            "docker://quay.io/biocontainers/bwa:0.7.17" = "/shared/sifs/bwa_0.7.17.sif"
            "https://depot.galaxyproject.org/singularity/delly%3A1.7.2" = "/shared/sifs/delly.sif"

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        assert!(errors(toml).is_empty(), "{:?}", errors(toml));
    }

    #[test]
    fn accepts_cluster_placement_and_reports_a_typo() {
        // Issue #1663: `[cluster.placement]` is a whitelisted nested table
        // with actionable typo suggestions.
        let toml = r#"
            [workflow]
            name = "wf"

            [cluster]
            backend = "slurm"
            partition = "cpu"

            [cluster.placement]
            partitions = ["cpu", "gpu"]
            strategy = "most-free"
            match = ["memory", "cpus", "gpu"]
            probe = "auto"
            probe_timeout = "5s"
            respect_rule_partition = true
            fallback = "profile-partition"

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        assert!(errors(toml).is_empty(), "{:?}", errors(toml));

        let typo = r#"
            [cluster]
            backend = "slurm"

            [cluster.placement]
            partition = ["cpu"]

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        let errs = errors(typo);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("unknown key 'partition' in [cluster].placement")
                && errs[0].contains("did you mean 'partitions'?"),
            "{errs:?}"
        );
    }

    // ---- typo'd keys ---------------------------------------------------------

    #[test]
    fn reports_a_rule_key_typo_with_a_suggestion() {
        let toml = r#"
            [[rules]]
            name = "r"
            envgroup = "aligner"
            shell = "true"
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("unknown key 'envgroup' in [rules] #0")
                && errs[0].contains("did you mean 'env_group'?"),
            "{errs:?}"
        );
    }

    #[test]
    fn reports_a_workflow_key_typo() {
        let toml = r#"
            [workflow]
            name = "wf"
            samle_pattern = "raw/{sample}.fastq.gz"
        "#;
        let errs = errors(toml);
        assert!(
            errs[0].contains("'samle_pattern'")
                && errs[0].contains("did you mean 'sample_pattern'?"),
            "{errs:?}"
        );
    }

    #[test]
    fn reports_typos_in_nested_tables() {
        let toml = r#"
            [defaults]
            threadz = 4

            [[rules]]
            name = "r"
            shell = "true"
            [rules.resources]
            threadz = 4
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 2, "{errs:?}");
        assert!(errs.iter().all(|e| e.contains("'threadz'")), "{errs:?}");
        assert!(
            errs.iter().any(|e| e.contains("in [rules] #0.resources")),
            "{errs:?}"
        );
    }

    #[test]
    fn reports_an_unknown_top_level_section() {
        // P9-7: `sample_pattern` belongs inside [workflow] — as a section of
        // its own it is dropped on the floor.
        let toml = r#"
            [sample_pattern]
            raw = "data/{sample}.fastq.gz"

            [workflow]
            name = "wf"

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("unknown top-level key 'sample_pattern'")
                && errs[0].contains("did you mean 'workflow.sample_pattern'?"),
            "{errs:?}"
        );
    }

    #[test]
    fn reports_a_declarative_config_key_typo() {
        let toml = r#"
            [workflow]
            name = "wf"

            [config]
            genome = { defualt = "hg38", required = true }

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("'defualt'") && errs[0].contains("'default'"),
            "{errs:?}"
        );
    }

    // ---- foreign-dialect `container` key -------------------------------------
    //
    // #1395: proprietary 10x tools with no Bioconda package led the model to
    // `[rules.environment] container = "..."`. The generic "check the
    // spelling" message did not converge; the diagnostic must teach the real
    // syntax (docker/singularity), scoped to environment tables only.

    #[test]
    fn reports_container_key_in_rule_environment_with_docker_singularity_hint() {
        let toml = r#"
            [[rules]]
            name = "r"
            shell = "true"
            [rules.environment]
            container = "10xgenomics/cellranger-arc:2.2.1"
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        let msg = &errs[0];
        assert!(
            msg.contains("unknown key 'container'") && msg.contains("environment"),
            "{errs:?}"
        );
        assert!(msg.contains("did you mean 'docker'?"), "{errs:?}");
        assert!(
            msg.contains("environment = { docker = \"image:tag\" }")
                && msg.contains("environment = { singularity = \"docker://image:tag\" }"),
            "the hint must teach both container backends' syntax: {errs:?}"
        );
        let full = check(&parse(toml))
            .expect_err("unknown key must fail")
            .to_string();
        assert!(
            full.contains("The hint above gives the replacement syntax"),
            "a listed hint must select the hint-aware trailing sentence: {full}"
        );
    }

    #[test]
    fn reports_container_key_in_inline_environment_table() {
        let toml = r#"
            [[rules]]
            name = "r"
            shell = "true"
            environment = { container = "10xgenomics/spaceranger:3.0.1" }
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("'container'") && errs[0].contains("'docker'"),
            "{errs:?}"
        );
    }

    #[test]
    fn container_key_outside_an_environment_table_gets_no_blanket_hint() {
        let toml = r#"
            [container]
            image = "x"

            [[rules]]
            name = "r"
            shell = "true"
            container = "not-an-environment-context"
        "#;
        let errs = errors(toml);
        assert!(!errs.is_empty(), "{errs:?}");
        assert!(
            errs.iter().all(|e| !e.contains("environment = { docker")),
            "the docker/singularity hint is scoped to environment tables: {errs:?}"
        );
    }

    #[test]
    fn reports_container_key_in_env_group_with_the_same_hint() {
        let toml = r#"
            [env_groups.arc]
            container = "10xgenomics/cellranger-arc:2.2.1"

            [[rules]]
            name = "r"
            shell = "true"
            env_group = "arc"
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("'container'") && errs[0].contains("'docker'"),
            "{errs:?}"
        );
    }

    #[test]
    fn reports_container_key_in_reference_environment_with_the_same_hint() {
        // `[[references]] #N.environment` is an environment spec too.
        let toml = r#"
            [[references]]
            name = "genome"
            output = "ref/genome.fa"
            source = "https://example.com/genome.fa"
            environment = { container = "10xgenomics/cellranger-arc:2.2.1" }
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("[references] #0.environment")
                && errs[0].contains("'container'")
                && errs[0].contains("'docker'"),
            "{errs:?}"
        );
    }

    #[test]
    fn truncated_hint_does_not_select_the_hint_sentence() {
        // Five unknown rule keys sort before `environment`, so `container`
        // is the sixth offender and is truncated from the listed prefix.
        // The message must fall back to "Check the spelling" rather than
        // claiming a hint above that the reader cannot see.
        let toml = r#"
            [[rules]]
            name = "r"
            shell = "true"
            aaa = 1
            bbb = 2
            ccc = 3
            ddd = 4
            eee = 5
            [rules.environment]
            container = "10xgenomics/cellranger-arc:2.2.1"
        "#;
        let errs = errors(toml);
        // `errors()` renders each offender independently; exercise the full
        // `check` message because the truncation decision lives there.
        let err = check(&parse(toml)).expect_err("unknown keys must fail");
        let message = err.to_string();
        assert!(
            message.contains("… and 1 more"),
            "the container hint key must be truncated: {message}"
        );
        assert!(
            message.contains("Check the spelling"),
            "a truncated hint must not select the hint sentence: {message}"
        );
        assert!(
            !message.contains("The hint above gives the replacement syntax"),
            "the hint sentence must not appear without the hint: {message}"
        );
        // The offender is still reported as an unknown key (not silently
        // dropped), which is what the truncation clause is for.
        assert_eq!(errs.len(), 6, "{errs:?}");
    }

    #[test]
    fn ordinary_environment_typo_does_not_get_the_container_hint() {
        let toml = r#"
            [[rules]]
            name = "r"
            shell = "true"
            [rules.environment]
            dockr = "biocontainers/bwa:0.7.17"
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].contains("did you mean 'docker'?"), "{errs:?}");
        assert!(
            !errs[0].contains("environment = { singularity"),
            "a genuine docker typo needs only the edit-distance suggestion: {errs:?}"
        );
    }

    #[test]
    fn reports_engine_internal_keys_as_unknown() {
        // `cleanup_chunks` is engine-internal (skip_deserializing): writing it
        // in TOML has never done anything.
        let toml = r#"
            [[rules]]
            name = "r"
            shell = "true"
            cleanup_chunks = true
        "#;
        assert!(
            errors(toml)[0].contains("'cleanup_chunks'"),
            "{:?}",
            errors(toml)
        );
    }

    #[test]
    fn user_defined_vocabularies_are_exempt() {
        let toml = r#"
            [config]
            anything_goes = "yes"
            declared = { default = "1", help = "x" }

            [wildcard_constraints]
            sample = 'S\d+'

            [env_groups.conda_env]
            conda = "bioconda::samtools"

            [resource_groups.api]
            max = 2
            wait = "queue"

            [[rules]]
            name = "r"
            shell = "true"
            params = { arbitrary = 1, nested = { deep = 2 } }
            rule_metadata = { assay = "rna" }
            envvars = { PATH_EXTRA = "/tmp" }
            resources.groups = { database = 1 }

            [metadata.SE1]
            endedness = "SE"
        "#;
        assert!(errors(toml).is_empty(), "{:?}", errors(toml));
    }

    #[test]
    fn check_collects_the_whole_cluster_of_typos() {
        let toml = r#"
            [workflow]
            name = "wf"
            versionn = "1.0"

            [defaluts]
            threads = 1

            [[rules]]
            name = "r"
            shell = "true"
            local_rules = true
        "#;
        let err = check(&parse(toml)).expect_err("unknown keys must fail");
        let message = err.to_string();
        assert!(message.contains("E017"), "{message}");
        assert!(message.contains("'versionn'"), "{message}");
        assert!(message.contains("'local_rules'"), "{message}");
        // All three typos are named in full — no truncation.
        assert!(message.contains("'defaluts'"), "{message}");
    }

    // ---- suggestion machinery ------------------------------------------------

    #[test]
    fn case_insensitive_match_wins() {
        assert_eq!(closest("Shell", RULE_KEYS), Some("shell"));
    }

    #[test]
    fn distant_keys_get_no_suggestion() {
        assert_eq!(closest("zzzzzzzz", RULE_KEYS), None);
        // A top-level typo is answered with the qualified `[workflow]` key.
        assert_eq!(
            closest("sample_pattern", TOP_LEVEL_SUGGESTIONS),
            Some("workflow.sample_pattern")
        );
        assert_eq!(closest("output_pattern", TOP_LEVEL_SUGGESTIONS), None);
    }

    #[test]
    fn edit_distance_is_standard_levenshtein() {
        assert_eq!(edit_distance("kitten", "sitting", 8), 3);
        assert_eq!(edit_distance("abc", "abc", 2), 0);
        assert_eq!(edit_distance("abc", "abd", 2), 1);
        // abc -> wxyz: three substitutions plus one insertion.
        assert_eq!(edit_distance("abc", "wxyz", 2), 4);
    }

    // ---- struct / whitelist / schema sync ------------------------------------

    /// The whitelist must name only keys the structs really deserialize: each
    /// entry below is set to a non-default value, and the round-trip through
    /// `Rule` has to give it back. A key that stops being a `Rule` field —
    /// renamed, removed, or `skip_deserializing` — disappears here.
    #[test]
    fn rule_keys_round_trip_through_the_struct() {
        let toml = r#"
            name = "probe"
            description = "d"
            input = ["a.txt"]
            output = ["b.txt"]
            output_pattern = "c/*.txt"
            expand_inputs = [{ pattern = "p/*.txt" }]
            input_groups = [{ pattern = "p/{lane}/*.fq", group_by = "lane" }]
            shell = "true"
            script = "x.py"
            threads = 2
            memory = "4G"
            resources = { threads = 2, memory = "4G", gpu = 1, disk = "10G",
                          time_limit = "1h", partition = "main", groups = { db = 1 } }
            environment = { conda = "x" }
            env_group = "e"
            log = "l.log"
            benchmark = "b.tsv"
            params = { k = 1 }
            priority = 1
            target = true
            optional = "any"
            group = "g"
            when = "true"
            temporary = true
            scratch = true
            singleton = true
            scatter = { variable = "v", values = ["a"] }
            transform = { split = { by = "s" }, map = "m" }
            temp_output = ["t.txt"]
            protected_output = ["p.txt"]
            input_function = "f"
            retries = 2
            tags = ["t"]
            shadow = "minimal"
            ancient = ["a.txt"]
            localrule = true
            envvars = { A = "B" }
            checkpoint = true
            checkpoint_manifest = "m.toml"
            required = false
            depends_on = ["d"]
            extends = "base"
            retry_delay = "5s"
            pre_exec = "echo"
            on_success = "echo"
            on_failure = "echo"
            format_hint = ["bam"]
            pipe = true
            staging_mode = "stream"
            checksum = "md5"
            resource_hint = { input_size = "small" }
            rule_metadata = { assay = "rna" }
            cache_key = "k"
            interpreter = "python"
            report = { file = "notes/report.md", caption = "Alignment QC" }
            types = { inputs = { reads = "fastq" }, outputs = { bam = "bam" } }
        "#;
        let rule: crate::rule::Rule = toml::from_str(toml).expect("probe rule deserializes");
        let written = toml::to_string(&rule)
            .expect("rule serializes")
            .parse::<toml::Table>()
            .expect("serialized rule is a table")
            .keys()
            .cloned()
            .collect::<Vec<_>>();

        // Every whitelist key must come back out of the struct. `gpu_spec`
        // nests under `resources` (its own RESOURCES_KEYS list), so it is
        // deliberately absent from RULE_KEYS and must not appear here as a
        // dropped key.
        let dropped: Vec<&str> = RULE_KEYS
            .iter()
            .copied()
            .filter(|k| !written.contains(&k.to_string()))
            .collect();
        assert!(
            dropped.is_empty(),
            "whitelist keys no longer on Rule: {dropped:?}"
        );
    }

    /// Same contract for `[workflow]`.
    #[test]
    fn workflow_keys_round_trip_through_the_struct() {
        let toml = r#"
            name = "probe"
            version = "1.0.0"
            description = "d"
            author = "a"
            min_version = "0.1.0"
            format_version = "1.0"
            on_complete = "echo"
            on_error = "echo"
            genome_build = "hg38"
            interpreter_map = { ".m" = "octave" }
            pairs_file = "pairs.tsv"
            sample_groups_file = "groups.tsv"
            pairs_pattern = "p/{pair_id}.bam"
            metadata_file = "samples.tsv"
            sample_pattern = "raw/{sample}.fastq.gz"
            profile_mode = "override"
            metadata_schema = { id_column = "sample", required_columns = ["batch"],
                                allow_extra_columns = false, coverage = "error",
                                columns = [{ name = "batch", type = "integer", unique = true,
                                             regex = "^b\\d+$", enum = ["b1"] }] }
        "#;
        let meta: crate::config::WorkflowMeta =
            toml::from_str(toml).expect("probe metadata deserializes");
        let written = toml::to_string(&meta)
            .expect("metadata serializes")
            .parse::<toml::Table>()
            .expect("serialized metadata is a table")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for key in WORKFLOW_KEYS {
            assert!(
                written.iter().any(|k| k == key),
                "[workflow] round-trip lost '{key}'"
            );
        }
    }

    /// The shipped JSON schema must cover every whitelisted key — a key the
    /// schema omits is a key editors and `oxo-flow schema` never surface.
    #[test]
    fn whitelisted_keys_are_in_the_schema() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../oxo-flow-cli/schema/oxoflow-v1.schema.json");
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("schema file is readable"))
                .expect("schema is valid JSON");

        let properties = |pointer: &str| -> Vec<String> {
            schema
                .pointer(pointer)
                .and_then(|v| v.get("properties"))
                .and_then(|p| p.as_object())
                .map(|p| p.keys().cloned().collect())
                .unwrap_or_default()
        };

        let rule_props = properties("/$defs/rule");
        let workflow_props = properties("/properties/workflow");
        assert!(
            !rule_props.is_empty() && !workflow_props.is_empty(),
            "schema shape changed"
        );

        let top_level_props: Vec<String> = schema
            .pointer("/properties")
            .and_then(|p| p.as_object())
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default();
        assert!(
            !top_level_props.is_empty(),
            "schema root /properties is missing or shape changed"
        );

        for key in RULE_KEYS {
            assert!(
                rule_props.iter().any(|p| p == key),
                "schema $defs/rule omits '{key}'"
            );
        }
        for key in TOP_LEVEL_KEYS {
            assert!(
                top_level_props.iter().any(|p| p == key),
                "schema root /properties omits '{key}'"
            );
        }
        for key in WORKFLOW_KEYS {
            assert!(
                workflow_props.iter().any(|p| p == key),
                "schema properties.workflow omits '{key}'"
            );
        }
        for (keys, pointer) in [
            (AI_KEYS, "/properties/ai"),
            (DEFAULTS_KEYS, "/properties/defaults"),
            (REPORT_KEYS, "/properties/report"),
            (CLUSTER_KEYS, "/properties/cluster"),
            (VOLUME_KEYS, "/properties/cluster/properties/volume"),
            (PLACEMENT_KEYS, "/properties/cluster/properties/placement"),
            (CITATION_KEYS, "/properties/citation"),
            (INCLUDE_KEYS, "/properties/include/items"),
            (ENGINE_KEYS, "/properties/engine"),
            (RESOURCE_BUDGET_KEYS, "/properties/resource_budget"),
            (
                COST_BUDGET_KEYS,
                "/properties/resource_budget/properties/max_cost",
            ),
            (PLUGINS_KEYS, "/properties/plugins"),
            (RESOURCES_KEYS, "/$defs/resources"),
            (ENVIRONMENT_KEYS, "/$defs/environmentSpec"),
            (SCATTER_KEYS, "/$defs/scatterConfig"),
            (TRANSFORM_KEYS, "/$defs/transformConfig"),
            (RESOURCE_HINT_KEYS, "/$defs/resourceHint"),
            (BIOTYPE_KEYS, "/$defs/bioTypeSpec"),
            (
                METADATA_SCHEMA_KEYS,
                "/properties/workflow/properties/metadata_schema",
            ),
            (METADATA_COLUMN_KEYS, "/$defs/metadataColumn"),
        ] {
            let pointer = if pointer.is_empty() {
                "/properties"
            } else {
                pointer
            };
            let props = properties(pointer);
            for key in keys {
                assert!(
                    props.iter().any(|p| p == key),
                    "schema {pointer} omits '{key}'"
                );
            }
        }
    }

    #[test]
    fn reports_typos_inside_inline_cost_budget_table() {
        // Issue #1772: the unknown-key check must descend into
        // `[resource_budget].max_cost` (inline-table form).
        let toml = r#"
            [workflow]
            name = "wf"

            [resource_budget]
            max_cost = { amount = 5.0, currency = "USD", cpu_second_rate = 0.001, on_unkonwn = "report" }

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("unknown key 'on_unkonwn' in [resource_budget].max_cost")
                && errs[0].contains("did you mean 'on_unknown'?"),
            "{errs:?}"
        );
    }

    #[test]
    fn reports_typos_inside_dotted_cost_budget_keys() {
        // Dotted keys land the same table shape as the inline form.
        let toml = r#"
            [workflow]
            name = "wf"

            [resource_budget]
            max_cost.amount = 10.0
            max_cost.currency = "USD"
            max_cost.gb_seond_rate = 0.00002

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("unknown key 'gb_seond_rate' in [resource_budget].max_cost")
                && errs[0].contains("did you mean 'gb_second_rate'?"),
            "{errs:?}"
        );
    }

    #[test]
    fn reports_typos_inside_cost_budget_subtable() {
        // Sub-table header form `[resource_budget.max_cost]`.
        let toml = r#"
            [workflow]
            name = "wf"

            [resource_budget.max_cost]
            amount = 5.0
            currency = "USD"
            cpu_second_rate = 0.001
            cpu_second_ratee = 0.002

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        let errs = errors(toml);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("unknown key 'cpu_second_ratee' in [resource_budget].max_cost")
                && errs[0].contains("did you mean 'cpu_second_rate'?"),
            "{errs:?}"
        );
        // The full E017 gate rejects the same workflow.
        let err = check(&parse(toml))
            .expect_err("unknown max_cost key must fail E017")
            .to_string();
        assert!(err.contains("E017:"), "{err}");
    }

    #[test]
    fn accepts_a_clean_cost_budget_table() {
        let toml = r#"
            [workflow]
            name = "wf"

            [resource_budget]
            max_cost = { amount = 10.0, currency = "USD", cpu_second_rate = 0.0001, gb_second_rate = 0.00002, on_unknown = "report" }

            [[rules]]
            name = "r"
            shell = "true"
        "#;
        assert!(errors(toml).is_empty(), "{:?}", errors(toml));
    }

    #[test]
    fn placement_partition_schema_description_matches_validation() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../oxo-flow-cli/schema/oxoflow-v1.schema.json");
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("schema file is readable"))
                .expect("schema is valid JSON");
        let description = schema
            .pointer("/properties/cluster/properties/placement/properties/partitions/description")
            .and_then(|value| value.as_str())
            .expect("placement partitions schema description");
        assert!(
            description.contains("control/ANSI") && description.contains("start with '-'"),
            "schema description must document control/ANSI and leading-dash rejection: {description}"
        );
    }
}
