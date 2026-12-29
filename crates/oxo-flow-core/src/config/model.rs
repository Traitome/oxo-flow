//! Workflow-config data model: types, state machine, shared helpers.
//! Workflow configuration and `.oxoflow` file parsing.
// Accesses deprecated `Rule::threads` / `Rule::memory` shorthand fields to
// apply defaults and expand rules.  Will be removed once the shorthand
// fields are retired.
#![allow(deprecated)]
//!
//! The `.oxoflow` format is TOML-based with workflow metadata, configuration
//! variables, default settings, and a list of rules.

use crate::error::{OxoFlowError, Result};
use crate::rule::{EnvironmentSpec, FilePatterns, Rule};
use crate::scheduler::DispatchOrder;
use regex::Regex;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet, HashMap};

fn serialize_sorted_map<S, V>(
    map: &HashMap<String, V>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    S: Serializer,
    V: Serialize,
{
    map.iter().collect::<BTreeMap<_, _>>().serialize(serializer)
}

fn serialize_sorted_nested_string_map<S>(
    map: &HashMap<String, HashMap<String, String>>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    S: Serializer,
{
    let sorted: BTreeMap<&str, BTreeMap<&str, &str>> = map
        .iter()
        .map(|(outer, inner)| {
            (
                outer.as_str(),
                inner
                    .iter()
                    .map(|(key, value)| (key.as_str(), value.as_str()))
                    .collect(),
            )
        })
        .collect();
    sorted.serialize(serializer)
}
use std::path::Path;
use std::sync::LazyLock;

/// [`crate::wildcard::expand_values_namespace`].
pub(crate) static VALUES_NS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{values\.(\w+)\}").expect("valid values-namespace regex"));

/// Matches the namespaced `{meta.<column>}` wildcard form — the per-sample
/// metadata vocabulary (issue #227 item 2). Like `{values.name}`, the
/// engine's placeholder regex (`\w+` only) cannot match dotted names, so
/// this namespace is detected and substituted textually.
pub(crate) static META_NS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{meta\.(\w+)\}").expect("valid meta-namespace regex"));

/// Matches a `wildcard.<key>` reference inside a `when` expression (the
/// per-instance pair/group binding vocabulary, including metadata keys).
pub(crate) static WHEN_WILDCARD_REF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"wildcard\.(\w+)").expect("valid when-wildcard regex"));

/// Matches a `config.<key>` reference inside a pair-level `when`
/// expression — the plan-time typo guard for pair gating. TOML keys may be
/// dotted (`config.seq.type`), so the captured name spans word chars,
/// dots, and hyphens.
pub(crate) static PAIR_WHEN_CONFIG_REF_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"config\.([A-Za-z_][A-Za-z0-9_.\-]*)").expect("valid pair-when config regex")
});

/// Collect the `config.<key>` references in a pair-level `when` that are
/// NOT defined in `[config]`, deduplicated in order of first appearance.
///
/// The unbound→false stance (#199) is correct for rule gates, but at pair
/// scope a false condition silently drops the pair's WHOLE rule set — so a
/// typo (`config.extened`) deletes instances with no error. The caller
/// warns once per pair+key at plan time, matching the `{meta.<column>}`
/// typo-warning style (warn, never error).
pub(crate) fn pair_when_unknown_config_keys<'a>(
    when: &'a str,
    config: &HashMap<String, toml::Value>,
) -> Vec<&'a str> {
    let mut unknown = Vec::new();
    for cap in PAIR_WHEN_CONFIG_REF_RE.captures_iter(when) {
        let Some(m) = cap.get(1) else { continue };
        let key = &when[m.start()..m.end()];
        if !config.contains_key(key) && !unknown.contains(&key) {
            unknown.push(key);
        }
    }
    unknown
}

/// Collect the `{meta.<column>}` references across a rule's texts that NO
/// metadata row defines, deduplicated in order of first appearance. The
/// caller aggregates across rules and emits one warn per column (#375 §1).
///
/// `#` shell comments are documentation, not executed code — a comment
/// mentioning `{meta.id}` (e.g. explaining a filter idiom) must not warn
/// (mag's ale_spades false positive). Scanning runs on comment-stripped
/// text.
pub(crate) fn missing_meta_columns(
    texts: &[&str],
    known: &std::collections::HashSet<String>,
) -> Vec<String> {
    let mut missing = Vec::new();
    for text in texts {
        let stripped = crate::wildcard::strip_shell_comments(text);
        for cap in META_NS_RE.captures_iter(&stripped) {
            let Some(m) = cap.get(1) else { continue };
            let column = stripped[m.start()..m.end()].to_string();
            if !known.contains(column.as_str()) && !missing.contains(&column) {
                missing.push(column);
            }
        }
    }
    missing
}

pub(crate) fn is_defaults_empty(d: &Defaults) -> bool {
    d.threads.is_none() && d.memory.is_none() && d.environment.is_none() && d.time_limit.is_none()
}

/// Maximum depth for nested include directives to prevent infinite recursion.
pub(crate) const MAX_INCLUDE_DEPTH: usize = 16;

/// Strongly-typed rule name for compile-time safety.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RuleName(pub String);

impl std::fmt::Display for RuleName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<&str> for RuleName {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for RuleName {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// Strongly-typed wildcard pattern.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WildcardPattern(pub String);

impl std::fmt::Display for WildcardPattern {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<&str> for WildcardPattern {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for WildcardPattern {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// How `profiles/<name>.toml` values merge into the workflow config.
///
/// Declared as `[workflow] profile_mode = "fill" | "override"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileMode {
    /// Profile values only fill in keys the workflow does not set —
    /// existing workflow values always win. Default, keeps pre-1.x
    /// behavior.
    #[default]
    Fill,
    /// Profile values replace workflow values. Nested tables deep-merge
    /// recursively (keys from both sides survive); scalars and arrays
    /// replace the workflow value wholesale. Enables "cluster vs local"
    /// profile variants of the same workflow.
    Override,
}

/// Top-level workflow metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowMeta {
    /// Workflow name.
    pub name: String,

    /// Semantic version.
    #[serde(default = "default_version")]
    pub version: String,

    /// Optional description.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Author name or organization.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,

    /// Format specification version (e.g., "1.0").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_version: Option<String>,

    /// Format specification version for compatibility checking.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format_version: Option<String>,

    /// Shell command to run once after the whole workflow completes
    /// successfully (no failed rules). Rendered with `{config.*}` and the
    /// run counters `{succeeded}`/`{failed}`/`{skipped}`/`{workdir}`.
    ///
    /// Best-effort like rule hooks: a failing hook warns, never changes
    /// the run status.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_complete: Option<String>,

    /// Shell command to run once after the workflow reaches a terminal
    /// state with at least one failed rule. Same rendering as `on_complete`.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_error: Option<String>,

    /// Genome build (e.g., "GRCh38", "hg38", "GRCh37").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genome_build: Option<String>,

    /// Custom interpreter mappings for script file extensions.
    ///
    /// Overrides default auto-detection for specified extensions.
    /// Example: `interpreter_map = { ".m" = "octave", ".sas" = "sas" }`.
    #[serde(default)]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub interpreter_map: HashMap<String, String>,

    /// Path to an external file containing experiment-control pairs.
    ///
    /// Supports TSV, CSV, and JSON formats. Useful for large cohort studies
    /// with hundreds or thousands of sample pairs.
    ///
    /// # File format
    ///
    /// **TSV/CSV** (tab or comma separated):
    /// ```text
    /// pair_id    experiment    control    experiment_type
    /// CASE_001    EXP_01    CTRL_01    lung_adenocarcinoma
    /// CASE_002    EXP_02    CTRL_02    colorectal
    /// ```
    ///
    /// **JSON**:
    /// ```json
    /// [
    ///   {"pair_id": "CASE_001", "experiment": "EXP_01", "control": "CTRL_01"},
    ///   {"pair_id": "CASE_002", "experiment": "EXP_02", "control": "CTRL_02"}
    /// ]
    /// ```
    ///
    /// Inline `[[pairs]]` and `pairs_file` can be used together; entries from
    /// both sources are merged.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pairs_file: Option<String>,

    /// Path to an external file containing sample groups.
    ///
    /// Supports TSV, CSV, and JSON formats.
    ///
    /// # File format
    ///
    /// **TSV/CSV**:
    /// ```text
    /// name    samples
    /// control    CTRL_001,CTRL_002,CTRL_003
    /// case    S001,S002,S003
    /// ```
    ///
    /// **JSON**:
    /// ```json
    /// [
    ///   {"name": "control", "samples": ["CTRL_001", "CTRL_002"]},
    ///   {"name": "case", "samples": ["S001", "S002"]}
    /// ]
    /// ```
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_groups_file: Option<String>,

    /// Wildcard pattern for auto-discovering experiment-control pairs.
    ///
    /// The pattern must contain `{pair_id}`, `{experiment}`, and `{control}` wildcards.
    /// oxo-flow scans matching files and extracts pair definitions from paths.
    ///
    /// # Example
    ///
    /// ```toml
    /// [workflow]
    /// pairs_pattern = "aligned/{pair_id}/{experiment}_vs_{control}.bam"
    /// ```
    ///
    /// For file `aligned/CASE_001/EXP_01_vs_CTRL_01.bam`, creates pair:
    /// - pair_id = CASE_001, experiment = EXP_01, control = CTRL_01
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pairs_pattern: Option<String>,

    /// Path to an external per-sample metadata table (a samplesheet).
    ///
    /// Supports TSV, CSV, and JSON formats, like `pairs_file` /
    /// `sample_groups_file`. The first column holds the sample id (matching
    /// the `{sample}` wildcard values; pair workflows may also key rows by
    /// `pair_id` / experiment); every other column is an arbitrary key
    /// addressed as `{meta.<column>}` in rule shells, inputs, outputs,
    /// `when` expressions, scripts, and hooks. Rows do NOT define the
    /// sample set — samples come from the normal sources (sample groups,
    /// pairs, `sample_pattern`); the table is a per-sample lookup.
    ///
    /// # File format
    ///
    /// **TSV/CSV** (tab or comma separated):
    /// ```text
    /// sample    endedness    adapters
    /// SE1    SE    AGATCGGAAG
    /// PE1    PE    CTGTCTCTTA
    /// ```
    ///
    /// **JSON** (array of objects; the `sample` key is the id):
    /// ```json
    /// [
    ///   {"sample": "SE1", "endedness": "SE", "adapters": "AGATCGGAAG"}
    /// ]
    /// ```
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_file: Option<String>,

    /// Wildcard pattern for auto-discovering samples from the filesystem.
    ///
    /// When specified, oxo-flow scans for files matching this pattern and extracts
    /// `{sample}` values automatically, eliminating the need for explicit
    /// `[[sample_groups]]` declaration.
    ///
    /// The pattern must contain the `{sample}` wildcard.
    ///
    /// # Example
    ///
    /// ```toml
    /// [workflow]
    /// sample_pattern = "raw/{sample}_R1.fastq.gz"
    /// ```
    ///
    /// For files `raw/Pt01_R1.fastq.gz`, `raw/Pt02_R1.fastq.gz`, creates sample
    /// group `auto-discovered` with samples ["Pt01", "Pt02"].
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_pattern: Option<String>,

    /// How `profiles/<name>.toml` values merge into this workflow:
    /// `"fill"` (default) fills in only unset keys, `"override"` lets the
    /// profile replace workflow values (deep merge for nested tables,
    /// scalar/array replacement).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_mode: Option<ProfileMode>,

    /// Optional validated metadata/cohort contract for the `metadata_file`
    /// table (issue #1368): declared columns, types, uniqueness, enums,
    /// regexes, extra-column policy, and sample/pair domain coverage.
    /// Findings are `META-001` … `META-012`; the canonical digest of the
    /// resolved contract plus rows is recorded in the checkpoint
    /// provenance.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_schema: Option<super::metadata::MetadataSchema>,
}

impl WorkflowMeta {
    /// The workflow-level terminal hooks, each paired with its TOML field
    /// name (issue #1340): `on_complete`, `on_error`.
    ///
    /// One definition shared by the local terminal-hook runner, the cluster
    /// `run --profile` terminal-hook runner, and the `cluster submit` gate so
    /// the set of workflow-level hook fields cannot drift between them. They
    /// run at the terminal outcome of a local `run` and of a cluster
    /// `run --profile` (every terminal path, including an interrupted run,
    /// which selects `on_error`, and an all-up-to-date rerun, which selects
    /// `on_complete`). Standalone `cluster submit` renders scripts only and
    /// rejects them rather than dropping them.
    #[must_use]
    pub fn lifecycle_hooks(&self) -> [(&'static str, Option<&str>); 2] {
        [
            ("on_complete", self.on_complete.as_deref()),
            ("on_error", self.on_error.as_deref()),
        ]
    }
}

fn default_version() -> String {
    "0.1.0".to_string()
}

/// Default settings applied to all rules unless overridden.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Defaults {
    /// Default thread count.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,

    /// Default memory.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,

    /// Default environment.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentSpec>,

    /// Shell prelude prepended to every rule shell command (and hooks),
    /// on its own line — e.g. `"set -euo pipefail"` for fail-fast shells
    /// (issue #92). Opt-in: empty by default, so existing workflows keep
    /// their exact command text.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell_prelude: Option<String>,

    /// Default wall-time limit (e.g. `"48h"`) applied to every rule whose
    /// `resources.time_limit` is unset — the cluster-pathSBATCH `-t` value.
    /// Catalog repos declared it here historically (eager, auto-sra); the
    /// E017 whitelist previously rejected the key, so this makes the
    /// documented intent real (catalog sweep 2026-08-29).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_limit: Option<String>,

    /// Default remote input staging mode ("eager", "stream_fifo" / "stream", "passthrough").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staging_mode: Option<crate::storage::StagingMode>,
}

/// Prepend a shell prelude to a command on its own line (issue #92).
///
/// Returns the command unchanged when no prelude is configured. The single
/// point all execution paths route through — local rules, hooks, reference
/// builds, and the cluster plan — so prelude semantics cannot drift.
pub fn prepend_shell_prelude(cmd: &str, prelude: Option<&str>) -> String {
    match prelude {
        Some(p) if !p.trim().is_empty() => format!("{p}\n{cmd}"),
        _ => cmd.to_string(),
    }
}

impl Defaults {
    /// Prepend the configured shell prelude to a command on its own line.
    ///
    /// Returns the command unchanged when no prelude is configured. Applied
    /// at command-build time — inside environment wrappers — so the local,
    /// container, and reference-build paths share one semantics (issue #92).
    pub fn apply_shell_prelude(&self, cmd: &str) -> String {
        prepend_shell_prelude(cmd, self.shell_prelude.as_deref())
    }
}

/// Report configuration section.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReportConfig {
    /// Report template name.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,

    /// Output formats (html, pdf, json).
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub format: Vec<String>,

    /// Report sections to include.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<String>,
}

/// Include directive for modular workflow composition.
///
/// Allows importing rules from another `.oxoflow` file into the
/// current workflow.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IncludeDirective {
    /// Path to the included `.oxoflow` file.
    pub path: String,

    /// Optional namespace prefix for included rule names.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,

    /// Module name for partial runs (`run --module <name>`, issue #112
    /// elasticity). Defaults to the included file's stem (`rules/20_germline.oxoflow`
    /// → `20_germline`), so existing composed workflows are addressable
    /// without changes.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// Git repository the included path lives in (issue #112): `path` is
    /// resolved inside a checkout pinned at `ref`. Supports any git URL —
    /// https, ssh, file:// — with the China-mirror fallback for github.com.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,

    /// The git ref (tag/branch/commit) pinning the module version. Required
    /// when `repo` is set — versioned modules are the point.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,

    /// Interface contract (issue #112 module slice): file patterns the HOST
    /// must wire into the module. Validation fails when a concrete (no
    /// `{`-wildcard) declared input is not produced by any rule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,

    /// Interface contract: files the module exposes to the host. Validation
    /// fails when a declared output is not produced by a module rule, and
    /// warns when a host rule reads a module-internal file that is NOT
    /// declared here (encapsulation).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<String>,

    /// Interface contract: defaults for config keys the module reads —
    /// filled into the host config profile-style (host values win).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub params: HashMap<String, toml::Value>,
}

/// A resolved include contract, namespaced rule provenance attached.
#[derive(Debug, Clone, Default)]
pub struct ResolvedIncludeContract {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

/// Resolved include provenance (issue #899): which repo@ref a module
/// include resolved to and the exact commit SHA the checkout was at when
/// the workflow loaded. Persisted in the checkpoint next to
/// `workflow_git_sha` (issue #115) — branch/tag pins re-fetch on every
/// activation, so without the recorded SHA a run/resume pair cannot prove
/// the modules did not drift between the two.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, PartialOrd, Ord)]
pub struct IncludeProvenance {
    /// The include's `repo` URL.
    pub repo: String,
    /// The include's `ref` (tag/branch/commit SHA as declared).
    pub git_ref: String,
    /// Path inside the checkout the module file was resolved from.
    pub path: String,
    /// The checkout's HEAD SHA at resolution time.
    pub resolved_sha: String,
}

/// One resolved include source (issue #1399): the include's canonical
/// identity plus a content digest, recorded at include-resolution time so
/// the workflow lock can pin the whole include graph.
///
/// A local include's `path` is workflow-root-relative with `/` separators
/// (never absolute, never host-specific); a repo include keeps the
/// repository-relative `path` plus its `repo`/`ref`/resolved HEAD SHA.
/// Collected during parse; never serialized from TOML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedIncludeSource {
    /// Workflow-root-relative path (`/`-separated) for a local include;
    /// repository-relative path for a repo include.
    pub path: String,
    /// Set for a git-module include.
    pub repo: Option<String>,
    /// The include's declared `ref` (repo includes only).
    pub git_ref: Option<String>,
    /// The checkout's HEAD SHA at resolution time (repo includes only).
    pub resolved_sha: Option<String>,
    /// Set for a local include that is itself nested inside a git module:
    /// the owning module's `repo@ref`, so two modules' identically named
    /// internal files never collide in the lock's include map.
    pub origin: Option<String>,
    /// Content digest (`sha256:<hex>`) of the included file, or the
    /// explicit `unresolved` sentinel when it could not be read back.
    pub content_sha256: String,
}

impl ResolvedIncludeSource {
    /// Stable key naming this include in a lock document: the relative path
    /// for a local include, `repo@ref:path` for a git module, and
    /// `repo@ref::path` for a module-nested local include.
    #[must_use]
    pub fn lock_key(&self) -> String {
        if let Some(repo) = &self.repo {
            return format!(
                "{}@{}:{}",
                repo,
                self.git_ref.as_deref().unwrap_or(""),
                self.path
            );
        }
        match &self.origin {
            Some(origin) => format!("{origin}::{}", self.path),
            None => self.path.clone(),
        }
    }
}

/// A structured citation author (issue #1583).
///
/// Mirrors the CFF 1.2.0 author object; every field is optional and omitted
/// when absent, so an empty table round-trips as an empty table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StructuredAuthor {
    /// Family name (surname).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family_names: Option<String>,
    /// Given names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given_names: Option<String>,
    /// Full/entity name used instead of split family/given names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// ORCID identifier URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orcid: Option<String>,
    /// Affiliation of the author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affiliation: Option<String>,
    /// Contact email.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

/// A citation author: either a plain string (`"Alice"`) or a structured table
/// (`{ family_names = "Wang", given_names = "Shixiang" }`).
///
/// Untagged serde keeps plain strings working byte-identically to the pre-#1583
/// representation while allowing structured fields for CFF round-trips.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CitationAuthor {
    /// Plain author string.
    Plain(String),
    /// Structured author table.
    Structured(StructuredAuthor),
}

impl CitationAuthor {
    /// Borrower-friendly constructor for a plain author string.
    #[must_use]
    pub fn plain(name: impl Into<String>) -> Self {
        Self::Plain(name.into())
    }
}

impl From<String> for CitationAuthor {
    fn from(value: String) -> Self {
        Self::Plain(value)
    }
}

impl From<&str> for CitationAuthor {
    fn from(value: &str) -> Self {
        Self::Plain(value.to_string())
    }
}

/// Citation information for workflow reproducibility and publication.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct CitationInfo {
    /// DOI reference for this workflow.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doi: Option<String>,
    /// URL to the workflow repository or publication.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Authors of this workflow (plain strings or structured author tables).
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<CitationAuthor>,
    /// Associated publication/software title.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Source-code repository URL (CFF `repository-code`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository_code: Option<String>,
    /// Version of the software (CFF `version`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Release date in ISO 8601 (CFF `date-released`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_released: Option<String>,
    /// License identifier or expression (CFF `license`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Keywords describing the workflow (CFF `keywords`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// Abstract/summary (CFF `abstract`).
    #[serde(default, rename = "abstract")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#abstract: Option<String>,
    /// Work type (CFF `type`), e.g. `"software"`.
    #[serde(default, rename = "type")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
}

/// Cluster execution profile for HPC deployment.
///
/// Declared as `[cluster]` in a workflow or in `profiles/<NAME>.toml`. Its
/// presence is what makes `run --profile <NAME>` submit to a scheduler
/// instead of executing locally (issue #74); a profile with only `[config]`
/// keeps the local path.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ClusterProfile {
    /// Backend type (slurm, pbs, sge, lsf).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    /// Default partition/queue.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partition: Option<String>,
    /// Default account for billing.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Default wall-time limit (`24h`, `2d`, or `24:00:00`). A rule's own
    /// `time_limit` wins over this.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub walltime: Option<String>,
    /// Jobs in flight at once (pending + running); submissions top up to
    /// this cap as slots free.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_submitted: Option<usize>,
    /// Maximum scheduler array size (SLURM `MaxArraySize`, commonly 1001):
    /// larger scatter groups are chunked into several arrays (issue #74
    /// phase 3).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_array_size: Option<usize>,
    /// Delay between scheduler polls, as a duration string (`30s`, `2m`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_interval: Option<String>,
    /// Additional arguments passed to the scheduler.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
    /// Shared-filesystem declaration rendered by Kubernetes and the cloud
    /// batch backends (aws-batch, gcp-batch, tencent-batch): the run workdir
    /// and the run command directories live ON this volume, which pods and
    /// cloud nodes see at `mount_root`. Absent = the historical single-node
    /// Kubernetes `hostPath` behavior (the workdir's submit-host path
    /// mounted directly) and, on cloud backends, the vendor agent's default
    /// directory. HPC schedulers reject a declared volume.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<ClusterVolume>,
    /// Operator URI→local-SIF map for HPC cluster jobs (`[cluster.singularity_sifs]`,
    /// issue #1600): keys are workflow-declared singularity pull URIs, values are
    /// absolute paths to pre-staged SIFs on a filesystem shared with compute nodes.
    /// Applied at submit time instead of pulling on compute nodes.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub singularity_sifs: std::collections::BTreeMap<String, String>,
    /// Operator backend preference list for this cluster profile (issue #1605):
    /// an ordered subset of environment backends. When non-empty, only rule
    /// backends named here (or `system`) are candidates, tried in this order
    /// instead of the workflow author's `prefer` list. Lets an operator pin
    /// or reorder backends for a host without editing workflow repos.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environment_prefer: Vec<String>,
    /// Opt-in HPC placement policy (issue #1663): choose an eligible
    /// `(partition, node)` from an operator-declared pool before each
    /// submission. Supported on the file-based HPC schedulers only
    /// (`slurm`, `pbs`, `sge`, `lsf`); see [`crate::placement`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<ClusterPlacement>,
}

/// Opt-in HPC placement policy (`[cluster.placement]`, issue #1663).
///
/// The engine probes the scheduler's normalized node inventory before each
/// submission and picks one `(partition, node)` from `partitions` according
/// to `strategy`, `match`, and the run's own in-flight reservations. Raw
/// values are validated by [`crate::placement::validate_placement`]; the
/// effective defaults are `strategy = "first-fit"`,
/// `match = ["memory", "cpus", "gpu"]`, `probe = "auto"`,
/// `probe_timeout = "5s"`, `respect_rule_partition = true`, and
/// `fallback = "profile-partition"`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ClusterPlacement {
    /// Ordered partition/queue pool; order is pool priority for
    /// `first-fit` and the final pool-order tie-break for load-aware
    /// strategies. Required, non-empty, unique; entries may not be empty,
    /// contain whitespace, commas, control/ANSI escape characters, or start
    /// with `-` (scheduler option injection).
    #[serde(default)]
    pub partitions: Vec<String>,
    /// `first-fit` (default), `most-free`, or `least-allocated`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<String>,
    /// Subset of `["memory", "cpus", "gpu"]` (default: all three).
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_dims: Option<Vec<String>>,
    /// `"auto"` (default) or the backend's native probe name
    /// (`scontrol`, `pbsnodes`, `qhost`, `bhosts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
    /// Per-probe timeout as a duration string (`5s` default; positive,
    /// at most 300s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_timeout: Option<String>,
    /// Whether an explicit rule `resources.partition` narrows the pool
    /// (default `true`) or placement supersedes it (`false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub respect_rule_partition: Option<bool>,
    /// `"profile-partition"` (default), `"fail"`, or `"scheduler"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

/// A shared volume a Kubernetes pod mounts so multi-node clusters can see
/// the run workdir (`[cluster.volume]`). `hostpath` keeps the direct
/// submit-host mount (single-node mode); `nfs`/`pvc` name a genuinely
/// shared filesystem. In every case the workdir is made available in-pod at
/// `mount_root` (default `/oxoflow`) — the command's folded
/// `cd '<submit-host-workdir>'` is rewritten accordingly at render time.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ClusterVolume {
    /// `nfs` (needs `server` + `path`), `pvc` (needs `claim_name`), or
    /// `hostpath` (needs `path`; single-node semantics unchanged).
    pub kind: String,
    /// NFS server hostname or IP (`kind = "nfs"`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// NFS export path (`kind = "nfs"`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Bound PersistentVolumeClaim name (`kind = "pvc"`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_name: Option<String>,
    /// Absolute host path (`kind = "hostpath"`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_path: Option<String>,
    /// The absolute submit-host path the volume's ROOT corresponds to. For
    /// `nfs` this defaults to `path` (the export); for `hostpath` to
    /// `host_path`; for `pvc` it is REQUIRED (a claim has no inherent host
    /// path). The run workdir must live under this directory — the in-pod
    /// workdir path is `mount_root/<workdir relative to volume_root>`.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_root: Option<String>,
    /// In-pod mount point for the shared volume (default `/oxoflow`); the
    /// run workdir appears AT this path.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mount_root: Option<String>,
}

impl ClusterVolume {
    /// The in-pod path the run workdir appears at.
    pub fn mount_root(&self) -> &str {
        self.mount_root.as_deref().unwrap_or("/oxoflow")
    }

    /// The volume-root's submit-host path: explicit `volume_root`, else the
    /// NFS export / hostPath, else `None` (a `pvc` without one — rejected
    /// by [`Self::validate`]).
    pub fn volume_root(&self) -> Option<&str> {
        self.volume_root
            .as_deref()
            .or(self.path.as_deref())
            .or(self.host_path.as_deref())
    }

    /// Map a submit-host path (the run workdir, or a command directory
    /// under it) onto the in-pod mount: `mount_root/<relative>`. Paths
    /// outside the volume root return `None` — the caller turns that into
    /// a named error rather than a silent wrong mount.
    ///
    /// The authored lexical spelling is tried first; if either side has
    /// been canonicalized (a symlinked volume root or workdir — issue
    /// #1637 review), the canonical forms are compared as a fallback so
    /// the same host directory still maps to the same pod path.
    pub fn in_pod_path(&self, host_path: &str) -> Option<String> {
        let root = self.volume_root()?;
        let rel = strip_relative_under_root(host_path, root)
            .or_else(|| {
                // The plan resolves a relative workdir to an absolute path,
                // while a hand-written relative volume_root still names the
                // submit-host root against the process cwd; normalize that
                // pair before canonicalization.
                let root_path = std::path::Path::new(root);
                let host = std::path::Path::new(host_path);
                if root_path.is_absolute() && host.is_absolute() {
                    return None;
                }
                let cwd = std::env::current_dir().ok()?;
                let absolute_root = if root_path.is_absolute() {
                    root_path.to_path_buf()
                } else {
                    cwd.join(root_path)
                };
                let absolute_host = if host.is_absolute() {
                    host.to_path_buf()
                } else {
                    cwd.join(host)
                };
                strip_relative_under_root(
                    &absolute_host.to_string_lossy(),
                    &absolute_root.to_string_lossy(),
                )
            })
            .or_else(|| {
                let canonical_root = std::fs::canonicalize(root).ok()?;
                let canonical_root = canonical_root.to_string_lossy();
                // A path under the resolved root may not exist yet (for
                // example a fresh run directory); try its lexical spelling
                // against the resolved root before requiring both sides to
                // exist.
                strip_relative_under_root(host_path, &canonical_root).or_else(|| {
                    let canonical_host = std::fs::canonicalize(host_path).ok()?;
                    strip_relative_under_root(&canonical_host.to_string_lossy(), &canonical_root)
                })
            })?;
        let mount = self.mount_root().trim_end_matches('/');
        Some(if rel.is_empty() {
            mount.to_string()
        } else {
            format!("{mount}/{rel}")
        })
    }

    /// Validate the kind/field combination, naming every missing field.
    pub fn validate(&self) -> std::result::Result<(), String> {
        match self.kind.as_str() {
            "nfs" => {
                let mut missing = Vec::new();
                if self.server.is_none() {
                    missing.push("server");
                }
                if self.path.is_none() {
                    missing.push("path");
                }
                if missing.is_empty() {
                    Ok(())
                } else {
                    Err(format!(
                        "[cluster.volume] kind = \"nfs\" requires {}",
                        missing.join(" and ")
                    ))
                }
            }
            "pvc" => {
                if self.claim_name.is_none() {
                    return Err("[cluster.volume] kind = \"pvc\" requires claim_name".to_string());
                }
                self.volume_root.is_some().then_some(()).ok_or_else(|| {
                    "[cluster.volume] kind = \"pvc\" requires volume_root — the submit-host                      directory the claim is mounted at (a PVC has no inherent host path)"
                        .to_string()
                })
            }
            "hostpath" => self.host_path.is_some().then_some(()).ok_or_else(|| {
                "[cluster.volume] kind = \"hostpath\" requires host_path".to_string()
            }),
            other => Err(format!(
                "[cluster.volume] unknown kind '{other}' — expected nfs, pvc, or hostpath"
            )),
        }
    }
}

/// The path of `host_path` relative to `root`, requiring a component
/// boundary (so `/data/vol2/x` is not under `/data/vol`). A `/` root
/// contains every absolute path. Lexical only; canonicalization is the
/// caller's fallback.
fn strip_relative_under_root(host_path: &str, root: &str) -> Option<String> {
    let trimmed_root = root.trim_end_matches('/');
    let rest = if trimmed_root.is_empty() {
        if !host_path.starts_with('/') {
            return None;
        }
        host_path
    } else {
        host_path.strip_prefix(trimmed_root)?
    };
    if rest.is_empty() {
        return Some(String::new());
    }
    let relative = rest.strip_prefix('/')?;
    Some(relative.trim_start_matches('/').to_string())
}

#[cfg(test)]
mod volume_tests {
    use super::ClusterVolume;

    #[test]
    fn cluster_volume_validates_kind_field_combinations() {
        // Incomplete combinations name every missing field.
        let err = ClusterVolume {
            kind: "nfs".into(),
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(err.contains("server") && err.contains("path"), "{err}");
        let err = ClusterVolume {
            kind: "pvc".into(),
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(err.contains("claim_name"), "{err}");
        let err = ClusterVolume {
            kind: "hostpath".into(),
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(err.contains("host_path"), "{err}");
        let err = ClusterVolume {
            kind: "ceph".into(),
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(err.contains("unknown kind"), "{err}");
        // Complete combinations pass.
        assert!(
            ClusterVolume {
                kind: "nfs".into(),
                server: Some("10.0.0.9".into()),
                path: Some("/exports/oxoflow".into()),
                ..Default::default()
            }
            .validate()
            .is_ok()
        );
        // mount_root default; volume_root fallback chain and the relative mapping.
        let pvc = ClusterVolume {
            kind: "pvc".into(),
            claim_name: Some("w".into()),
            volume_root: Some("/srv/work".into()),
            ..Default::default()
        };
        assert_eq!(pvc.mount_root(), "/oxoflow");
        assert_eq!(
            pvc.in_pod_path("/srv/work/runs/r1").as_deref(),
            Some("/oxoflow/runs/r1")
        );
        assert_eq!(pvc.in_pod_path("/srv/work").as_deref(), Some("/oxoflow"));
        assert_eq!(pvc.in_pod_path("/elsewhere/x"), None);
        // nfs without explicit volume_root falls back to the export path.
        let nfs = ClusterVolume {
            kind: "nfs".into(),
            server: Some("s".into()),
            path: Some("/exports/oxoflow".into()),
            ..Default::default()
        };
        assert_eq!(nfs.volume_root(), Some("/exports/oxoflow"));
        assert_eq!(
            nfs.in_pod_path("/exports/oxoflow/wf").as_deref(),
            Some("/oxoflow/wf")
        );
        // A pvc without volume_root fails validation naming the field.
        let err = ClusterVolume {
            kind: "pvc".into(),
            claim_name: Some("w".into()),
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(err.contains("volume_root"), "{err}");
        // A root prefix must end at a path component boundary.
        assert_eq!(pvc.in_pod_path("/srv/work2/x"), None);
    }

    #[cfg(unix)]
    #[test]
    fn in_pod_path_maps_symlinked_volume_roots_and_workdirs() {
        // Issue #1637 review: a symlinked workdir and/or volume_root may
        // reach the renderer in authored lexical or canonical spelling;
        // both must map to the same in-pod path.
        let base = tempfile::tempdir().unwrap();
        let real = base.path().join("real");
        let proj = real.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let link = base.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let link_proj = link.join("proj").display().to_string();
        let canonical_proj = std::fs::canonicalize(&proj).unwrap().display().to_string();
        let canonical_root = std::fs::canonicalize(&link).unwrap().display().to_string();

        let mut volume = ClusterVolume {
            kind: "nfs".into(),
            server: Some("nfs.example".into()),
            path: Some("/exports/unused".into()),
            volume_root: Some(link.display().to_string()),
            ..Default::default()
        };
        assert_eq!(
            volume.in_pod_path(&link_proj).as_deref(),
            Some("/oxoflow/proj"),
            "lexical spelling stays lexical"
        );
        assert_eq!(
            volume.in_pod_path(&canonical_proj).as_deref(),
            Some("/oxoflow/proj"),
            "canonical workdir under a symlinked volume root must still map"
        );

        volume.volume_root = Some(canonical_root);
        assert_eq!(
            volume.in_pod_path(&link_proj).as_deref(),
            Some("/oxoflow/proj"),
            "lexical workdir under a canonical volume root must still map"
        );
        assert_eq!(
            volume.in_pod_path(&canonical_proj).as_deref(),
            Some("/oxoflow/proj")
        );
    }
}

#[cfg(test)]
mod cluster_profile_tests {
    use super::ClusterProfile;

    #[test]
    fn singularity_sifs_round_trip_through_toml() {
        let toml = r#"
            backend = "slurm"
            [singularity_sifs]
            "docker://quay.io/biocontainers/bwa:0.7.17" = "/shared/sifs/bwa_0.7.17.sif"
            "https://depot.galaxyproject.org/singularity/delly%3A1.7.2" = "/shared/sifs/delly.sif"
        "#;
        let profile: ClusterProfile = toml::from_str(toml).expect("profile deserializes");
        assert_eq!(
            profile
                .singularity_sifs
                .get("docker://quay.io/biocontainers/bwa:0.7.17")
                .map(String::as_str),
            Some("/shared/sifs/bwa_0.7.17.sif")
        );
        assert_eq!(
            profile
                .singularity_sifs
                .get("https://depot.galaxyproject.org/singularity/delly%3A1.7.2")
                .map(String::as_str),
            Some("/shared/sifs/delly.sif")
        );
        let serialized = toml::to_string(&profile).expect("profile serializes");
        let round_tripped: ClusterProfile =
            toml::from_str(&serialized).expect("serialized profile deserializes");
        assert_eq!(round_tripped.singularity_sifs, profile.singularity_sifs);

        // The empty default map is omitted from serialization.
        let empty = toml::to_string(&ClusterProfile::default()).expect("default serializes");
        assert!(!empty.contains("singularity_sifs"), "{empty}");
    }

    #[test]
    fn cluster_placement_round_trips_through_toml() {
        let toml = r#"
            backend = "slurm"
            [placement]
            partitions = ["cpu", "gpu"]
            strategy = "most-free"
            match = ["memory", "gpus"]
            probe = "scontrol"
            probe_timeout = "10s"
            respect_rule_partition = false
            fallback = "fail"
        "#;
        let profile: super::ClusterProfile = toml::from_str(toml).expect("profile parses");
        let placement = profile.placement.clone().expect("placement present");
        assert_eq!(placement.partitions, vec!["cpu", "gpu"]);
        assert_eq!(placement.strategy.as_deref(), Some("most-free"));
        assert_eq!(
            placement.match_dims.as_ref().unwrap(),
            &vec!["memory".to_string(), "gpus".to_string()]
        );
        assert_eq!(placement.respect_rule_partition, Some(false));
        let serialized = toml::to_string(&profile).expect("profile serializes");
        let back: super::ClusterProfile = toml::from_str(&serialized).expect("round trip");
        assert_eq!(back.placement, profile.placement);
    }
}

impl ClusterProfile {
    /// Poll interval in seconds, or `None` when unset/unparseable — the
    /// caller supplies the driver default rather than guessing here.
    pub fn poll_interval_secs(&self) -> Option<u64> {
        self.poll_interval
            .as_deref()
            .and_then(crate::rule::parse_duration_secs)
    }

    /// Poll interval as a Duration, additionally accepting millisecond
    /// durations (`"200ms"`) for fast polling/tests; whole-second values
    /// use the shared [`crate::rule::parse_duration_secs`] grammar.
    pub fn poll_interval_duration(&self) -> Option<std::time::Duration> {
        let raw = self.poll_interval.as_deref()?.trim();
        if let Some(ms) = raw
            .strip_suffix("ms")
            .or_else(|| raw.strip_suffix("MS"))
            .and_then(|value| value.parse::<u64>().ok())
        {
            return (ms > 0).then(|| std::time::Duration::from_millis(ms));
        }
        self.poll_interval_secs()
            .map(std::time::Duration::from_secs)
    }

    /// Fold `other` into `self` for a profile merge. `override_mode`
    /// mirrors [`ProfileMode`]: fill only sets fields this profile leaves
    /// empty, override replaces any field `other` actually sets.
    pub(crate) fn merge_from(&mut self, other: &ClusterProfile, override_mode: bool) {
        macro_rules! merge_opt {
            ($($field:ident),+ $(,)?) => {$(
                if other.$field.is_some() && (override_mode || self.$field.is_none()) {
                    self.$field = other.$field.clone();
                }
            )+};
        }
        merge_opt!(
            backend,
            partition,
            account,
            walltime,
            max_submitted,
            max_array_size,
            poll_interval,
            volume
        );
        // `[cluster.placement]` is a whole block: fill keeps the workflow's
        // policy when it declares one; override replaces it wholesale.
        if other.placement.is_some() && (override_mode || self.placement.is_none()) {
            self.placement = other.placement.clone();
        }
        // Arrays replace wholesale in override mode, matching how
        // `deep_merge_value` treats arrays elsewhere in the profile merge.
        if !other.extra_args.is_empty() && (override_mode || self.extra_args.is_empty()) {
            self.extra_args = other.extra_args.clone();
        }
        if !other.environment_prefer.is_empty()
            && (override_mode || self.environment_prefer.is_empty())
        {
            self.environment_prefer = other.environment_prefer.clone();
        }
        // Maps mirror the scalar rule: override replaces the whole map when
        // the profile sets entries; fill adds only keys absent from the
        // workflow's own map.
        if !other.singularity_sifs.is_empty() {
            if override_mode {
                self.singularity_sifs = other.singularity_sifs.clone();
            } else {
                for (uri, path) in &other.singularity_sifs {
                    self.singularity_sifs
                        .entry(uri.clone())
                        .or_insert_with(|| path.clone());
                }
            }
        }
    }
}

/// A declared configuration parameter with optional metadata.
///
/// Declared in the `[config]` block of a `.oxoflow` file.  Every config key
/// becomes a CLI `--key` flag.  The declarative inline-table form adds
/// validation, help text, and type constraints:
///
/// ```toml
/// [config]
/// reference = "/data/hg38.fa"                 # bare string = default value
/// database  = { required = true, help = "BLAST database" }
/// threshold = { default = "1e-5" }
/// mode      = { default = "dna", choices = ["dna", "rna"] }
/// ```
///
/// Referenced in shells / inputs / outputs / `when` as `{config.key}`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConfigDef {
    /// Default value when not provided via CLI or profile.
    ///
    /// Scalars are accepted and stringified (`default = false` → `"false"`).
    /// Non-scalars are a hard error: silently keeping the raw table as the
    /// runtime value rendered TOML text into commands and made
    /// `when = "config.key"` gates truthy (audit finding C4).
    #[serde(default)]
    #[serde(deserialize_with = "deserialize_config_default")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,

    /// Whether this parameter must be set (via CLI, profile, or explicit config).
    #[serde(default)]
    pub required: bool,

    /// Human-readable help text shown in `--help`.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,

    /// Mask the value as `****` in logs, `--help`, and error output.
    #[serde(default)]
    pub sensitive: bool,

    /// Expected value type for validation.
    /// One of: `"string"`, `"int"`, `"float"`, `"bool"`, `"path"`.
    #[serde(default, rename = "type")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type_: Option<String>,

    /// Allowed values (requires `type = "string"`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,

    /// Numeric range `"min..max"` (requires `type = "int"` or `"float"`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,

    /// Path must exist on disk (requires `type = "path"`).
    #[serde(default)]
    pub must_exist: bool,
}

/// Deserialize a declarative `[config]` default from any TOML scalar.
///
/// The field is a string everywhere downstream (`{config.key}` interpolation,
/// `when` evaluation, `--key` validation), so booleans/integers/floats are
/// stringified rather than rejected. Arrays and tables have no scalar
/// representation and are refused — the previous silent fallback kept the raw
/// inline table as the runtime value, which injected TOML text into commands
/// and made gates truthy.
fn deserialize_config_default<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<toml::Value>::deserialize(deserializer)?;
    match value {
        None => Ok(None),
        Some(toml::Value::String(s)) => Ok(Some(s)),
        Some(toml::Value::Integer(i)) => Ok(Some(i.to_string())),
        Some(toml::Value::Float(f)) => Ok(Some(f.to_string())),
        Some(toml::Value::Boolean(b)) => Ok(Some(b.to_string())),
        Some(other) => Err(serde::de::Error::custom(format!(
            "config default must be a string, integer, float, or boolean (got {}); \
             declare arrays/tables as a plain [config] value instead",
            other.type_str()
        ))),
    }
}

/// A declared reference artifact — a pre-built index or data file.
///
/// References are declared in `[[references]]` blocks. The engine checks if the
/// output exists before execution, and auto-builds it using the declared build
/// command if missing. Built references are tracked in the checkpoint state so
/// they are not rebuilt on resume.
///
/// `build` accepts either a handwritten shell command or the name of a
/// built-in builder template from [`crate::references`]:
///
/// ```toml
/// [[references]]
/// name = "genome"
/// source = "refs/genome.fa"
/// output = "refs/genome.fa.fai"
/// build = "samtools_faidx"   # expands to a canonical `samtools faidx` command
/// threads = 2
/// ```
///
/// A `build` value that is a single bare identifier (no spaces, slashes, or
/// shell syntax) is treated as a template name; unknown names are rejected
/// during validation. Handwritten shell commands pass through unchanged.
///
/// Naming standard: name the primary reference `genome` (or `transcriptome`),
/// and derived indexes `genome_faidx`, `genome_bwa_index`, `genome_star_index`,
/// … Each reference's `name` becomes a keyed config value — `config.<name>`
/// is injected as the reference's `output` path — so rules reference the
/// artifact via `{config.genome}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferenceDef {
    /// Unique name for this reference — used for checkpoint tracking, and
    /// injected into `[config]` as `config.<name>` = `output` so rules can
    /// reference the artifact by name.
    pub name: String,

    /// Path to the source file (e.g., genome.fa) — used for freshness checks,
    /// and as `{input}` when `build` names a builder template.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,

    /// Path to the output artifact (index file or directory). Must be a path
    /// the build command actually creates — the engine skips the build when
    /// this path exists and rebuilds when it is missing.
    pub output: String,

    /// Shell command to build this reference from source, or the name of a
    /// built-in builder template (see [`crate::references`]).
    pub build: String,

    /// CPU threads for the build command.
    #[serde(default)]
    pub threads: Option<u32>,

    /// Memory limit for the build command.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,

    /// Environment that provides the build tool (e.g. `conda = "envs/bowtie2.yaml"`).
    /// Without it the build runs in the bare system shell — reference builds
    /// that need workflow tools (bowtie2-build, STAR genomeGenerate, …)
    /// must declare one, exactly like `[rules.environment]`.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<crate::rule::EnvironmentSpec>,

    /// Human-readable description.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// User-declared cost budget (issue #1400). This is enforcement on top of the
/// resource/cost ledger (issue #1371): the scheduler stops dispatching **new**
/// work once the accrued cost reaches `amount`, in `currency`.
///
/// It is *not* authoritative billing — the rates are declared by the operator
/// and applied to the ledger's measured CPU-seconds and GB-seconds. See
/// [`crate::cost_budget`] for the accrual formula.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CostBudget {
    /// The cap, in `currency`. Must be finite and `> 0`.
    #[serde(default)]
    pub amount: f64,
    /// ISO-ish currency label; compared for equality only. Must be non-empty.
    #[serde(default)]
    pub currency: String,
    /// Cost per accrued CPU-second, summed across executed rules.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_second_rate: Option<f64>,
    /// Cost per accrued GB-second (`max_rss_bytes / 1e9 * wall_time_secs`),
    /// summed across executed rules.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gb_second_rate: Option<f64>,
    /// What to do when a configured rate's input metric is missing for an
    /// executed rule: `"refuse"` (default) fails closed; `"report"` keeps
    /// scheduling but records the unbounded residual.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_unknown: Option<String>,
}

/// Resource budget constraints for the entire workflow.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ResourceBudget {
    /// Maximum total CPU threads across all running jobs.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_threads: Option<u32>,
    /// Maximum total memory across all running jobs.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_memory: Option<String>,
    /// Maximum total running jobs.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_jobs: Option<usize>,
    /// User-declared cost budget (issue #1400). `None` = no cost enforcement,
    /// and the dispatch loop does zero extra work.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_cost: Option<CostBudget>,
}

/// Effective local-execution ceilings after combining explicit CLI limits
/// with `[resource_budget]` (issue #1080 R2). `None` means auto-detect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EffectiveResourceCaps {
    pub max_threads: Option<u32>,
    pub max_memory_mb: Option<u64>,
}

impl ResourceBudget {
    /// Resolve the ceilings a LOCAL run must honor (issue #1080 R2).
    ///
    /// `[resource_budget]` is a hard, versioned cap: a larger CLI request
    /// is clamped, a tighter CLI request still wins, and a silent CLI
    /// inherits the budget. A zero or unreadable cap is an error — it
    /// could never run a rule, and the cluster path already refuses to
    /// treat an unreadable cap as "no cap".
    pub fn effective_caps(
        &self,
        cli_threads: Option<u32>,
        cli_memory_mb: Option<u64>,
    ) -> Result<EffectiveResourceCaps> {
        if self.max_threads == Some(0) {
            return Err(OxoFlowError::Config {
                message: "[resource_budget] max_threads = 0 can never run a rule — use a positive cap or remove it".to_string(),
            });
        }
        let budget_memory_mb = match self.max_memory.as_deref() {
            Some(raw) => {
                let mb = crate::scheduler::parse_memory_mb(raw).ok_or_else(|| {
                    OxoFlowError::Config {
                        message: format!(
                            "[resource_budget] max_memory = '{raw}' is not a memory figure — use e.g. 64G"
                        ),
                    }
                })?;
                if mb == 0 {
                    return Err(OxoFlowError::Config {
                        message: "[resource_budget] max_memory = 0 can never run a rule — use a positive cap or remove it".to_string(),
                    });
                }
                Some(mb)
            }
            None => None,
        };
        let max_threads = match (cli_threads, self.max_threads) {
            (Some(cli), Some(cap)) => Some(cli.min(cap)),
            (Some(cli), None) => Some(cli),
            (None, Some(cap)) => Some(cap),
            (None, None) => None,
        };
        let max_memory_mb = match (cli_memory_mb, budget_memory_mb) {
            (Some(cli), Some(cap)) => Some(cli.min(cap)),
            (Some(cli), None) => Some(cli),
            (None, Some(cap)) => Some(cap),
            (None, None) => None,
        };
        Ok(EffectiveResourceCaps {
            max_threads,
            max_memory_mb,
        })
    }
}

/// Runtime engine policies.
///
/// Most prominently the disk-pressure guard (issue #843): the engine
/// watches free space on the working directory's filesystem at
/// rule-completion boundaries and periodically while jobs run. Crossing
/// `min_free_disk` emits a WARN diagnostic; crossing `reclaim_free_disk`
/// additionally pauses new submissions and reclaims tombstone-eligible
/// outputs of completed temporary rules (regenerable on resume), aborting
/// only when even reclamation cannot free enough space.
///
/// Both thresholds use the shared memory-size syntax — `"5G"`, `"500M"`,
/// `"1T"` — where a bare number means MiB. Omitting the section (or both
/// keys) keeps today's behavior: one pre-run advisory check, no monitoring.
///
/// The section also carries scratch routing (issue #907), protected-tree
/// drift baselines (issue #935), the strict-placeholder gate (issue #1078),
/// and ready-rule dispatch ordering (issue #1089).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EngineConfig {
    /// Free-space floor. Dropping below it logs a WARN diagnostic
    /// (state-transition deduplicated — one warning per crossing, not per
    /// check). Accepts `T`/`G`/`M`/`K` suffixes; a bare number means MiB.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_free_disk: Option<String>,
    /// Reclaim threshold (must be >= `min_free_disk` when both are set).
    /// Below it, new rule submissions hold while completed temporary-rule
    /// outputs that all dependents no longer need are tombstoned and
    /// unlinked; the run aborts if space stays below `min_free_disk` after
    /// reclamation. Same syntax as `min_free_disk`.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reclaim_free_disk: Option<String>,
    /// Workflow-global scratch directory injected as `TMPDIR`/`TMP`/`TEMP`
    /// into every rule shell (issue #907, mirroring Nextflow's `NXF_TEMP`
    /// and Snakemake's `tmpdir` resource). Many bioinformatics tools cache
    /// heavily in the system temp directory and fail mid-run when it is
    /// small (common on servers where `/tmp` is a small tmpfs); pointing
    /// `tmp_dir` at a large data volume routes that traffic somewhere with
    /// room. Relative paths resolve against the workflow file's directory
    /// (the same anchor as file-backed environment specs); the directory is
    /// created on demand. Unset = rules inherit the ambient environment.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmp_dir: Option<String>,
    /// Placeholder gate (issue #1078 F2). Unset/`true` = the default and
    /// recommended behavior: a rendered command still carrying an engine
    /// placeholder (`{sample}`, `{meta.<col>}`, `{config.<key>}`,
    /// `{input…}`, `{output…}`) fails the rule BEFORE it spawns, because the
    /// shell would otherwise receive the literal brace token — the failure
    /// mode behind a per-sample rule silently running once. `false` restores
    /// the historical warning-only behavior for downstream workflows that
    /// need a migration window; the `OXO_FLOW_STRICT_PLACEHOLDERS=0`
    /// environment variable overrides this value per invocation.
    /// [`crate::config::resolve_placeholder_gate`] owns the resolution.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict_placeholders: Option<bool>,
    /// Directory trees whose contents are baseline-manifested and watched
    /// for out-of-band drift (issue #935, generalizing the #926 P0 input
    /// manifests from rule inputs to whole trees). Paths are relative to
    /// the workdir. At first observation the engine records size + mtime
    /// (+ content hash for files under `MANIFEST_HASH_MAX_BYTES`) for
    /// every file; each subsequent `plan`/`dry-run`/`run` preflight diffs
    /// the tree against that baseline and prints a loud
    /// `PROTECTED TREE DRIFT:` section when anything changed. `run`
    /// fails on drift unless `--allow-protected-drift` is passed. This is
    /// detection, not enforcement — the engine cannot intercept arbitrary
    /// out-of-band writes.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protected_data_trees: Option<Vec<String>>,

    /// Global remote input staging mode ("eager", "stream_fifo" / "stream", "passthrough").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staging_mode: Option<crate::storage::StagingMode>,

    /// Whether NUMA-aware node allocation and affinity wrapping are enabled.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numa_aware: Option<bool>,

    /// Tier 0 high-speed scratch directory (RAM disk or tmpfs, e.g. `/dev/shm`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier0_ram_scratch: Option<String>,

    /// Tier 1 local fast scratch directory (local NVMe SSD, e.g. `/mnt/nvme/scratch`).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier1_nvme_scratch: Option<String>,

    /// Tier 2 cluster shared scratch directory (Lustre / GPFS / BeeGFS / NFS).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier2_shared_scratch: Option<String>,

    /// Tie-break for ready-rule dispatch when effective priorities are equal
    /// (issue #1089). `"rule"` (default) sorts by instance name — the
    /// historical behaviour. `"sample"` sorts by the instance's fan-out
    /// binding (sample/group/pair) and then by the rule's declaration order
    /// in the workflow file, so all ready stages of one sample are
    /// dispatched before the next sample's. `priority` remains the primary
    /// key in both modes.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatch_order: Option<DispatchOrder>,

    /// Workflow-lock enforcement (issue #1399). `true` makes every run of
    /// this workflow verify `oxo-flow.lock` before executing and fail closed
    /// on a missing, stale, or malformed lock — the form that also covers
    /// web-spawned and queued runs, which shell out to the CLI. The CLI
    /// `run --locked` flag is the explicit per-invocation form and wins over
    /// this key. Unset/`false` = no lock is read and behavior is unchanged.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,

    /// Content-aware early cutoff. `true` skips a rule as up to date when it
    /// would run only because an upstream rule ran again, but every input is
    /// proven byte-identical to the recorded one, the rule itself is
    /// unchanged, and its recorded outputs are intact. Decided at dispatch
    /// time; anything that cannot be proven runs. Local runs only.
    /// Unset/`false` = every dependent of a rule that ran again runs too.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_aware_cutoff: Option<bool>,
}

impl EngineConfig {
    /// Declared protected-tree paths, or an empty slice when the section
    /// is absent / the key unset.
    pub fn protected_data_trees(&self) -> &[String] {
        self.protected_data_trees.as_deref().unwrap_or(&[])
    }
    /// Reject `protected_data_trees` entries that are not workdir-relative
    /// (issue #1764): an absolute path (`Path::join` would replace the
    /// workdir and snapshot `/etc`) or a `..` component (joined and walked
    /// as-is) escapes the run directory. Empty entries are left for the
    /// drift detectors' ignore-with-warning path so existing workflows that
    /// carry one keep loading.
    pub fn validate_protected_data_trees(&self) -> Result<()> {
        for entry in self.protected_data_trees() {
            if let Err(message) = validate_protected_tree_entry(entry) {
                return Err(OxoFlowError::Config { message });
            }
        }
        Ok(())
    }
    /// Resolved `(min_mb, reclaim_mb)` thresholds in MiB, or `None` when
    /// the section is absent or both keys are unset (zero behavior change).
    /// Invalid values are surfaced by [`WorkflowConfig::validate`], so this
    /// is only called on an already-validated config.
    pub fn disk_thresholds(&self) -> Option<(u64, u64)> {
        crate::scheduler::parse_memory_mb(self.min_free_disk.as_deref().unwrap_or("")).map(|min| {
            let reclaim = self
                .reclaim_free_disk
                .as_deref()
                .and_then(crate::scheduler::parse_memory_mb)
                .unwrap_or(min);
            (min, reclaim.max(min))
        })
    }
}

/// Lexical validation of one `[engine] protected_data_trees` entry (issue
/// #1764): the entry must be workdir-relative — no absolute path and no
/// `..` component. Leading `./` and a trailing `/` are accepted (the
/// detectors normalize them away). The ONE implementation shared by
/// `WorkflowConfig::validate` and both drift detectors (CLI + web), so the
/// config gate and the runtime skip can never drift apart.
pub fn validate_protected_tree_entry(entry: &str) -> std::result::Result<(), String> {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if Path::new(trimmed).is_absolute() {
        return Err(format!(
            "[engine] protected_data_trees entry '{entry}' must be workdir-relative \
             (absolute paths are not allowed)"
        ));
    }
    if Path::new(trimmed)
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!(
            "[engine] protected_data_trees entry '{entry}' must be workdir-relative \
             and must not contain '..'"
        ));
    }
    Ok(())
}

/// Normalize a `protected_data_trees` entry into its baseline key: trim
/// whitespace, strip a leading `./` (repeatedly) and a trailing `/`, so
/// `raw/`, `./raw/`, and `raw` share one baseline (issue #935 / #1764).
pub fn normalize_protected_tree_entry(entry: &str) -> String {
    let mut rel = entry.trim();
    while let Some(stripped) = rel.strip_prefix("./") {
        rel = stripped;
    }
    rel.trim_end_matches('/').to_string()
}

/// Resolve a `protected_data_trees` entry against `workdir`, refusing an
/// invalid entry (see [`validate_protected_tree_entry`]) or one whose
/// canonical form escapes the canonical workdir (issue #1764, belt and
/// braces for pre-existing checkpoints and symlinked trees — same
/// containment style as the web data analyzer).
///
/// The canonical check walks up to the nearest existing ancestor when the
/// tree does not exist yet, so a symlinked parent directory cannot redirect
/// the eventual walk outside the workdir. Returns `Err` with a message
/// naming the offending entry (never the resolved host path).
pub fn resolve_protected_tree_path(
    workdir: &Path,
    entry: &str,
) -> std::result::Result<std::path::PathBuf, String> {
    validate_protected_tree_entry(entry)?;
    let rel = normalize_protected_tree_entry(entry);
    if rel.is_empty() {
        return Err("empty path value".to_string());
    }
    let candidate = workdir.join(&rel);
    let canonical_workdir = std::fs::canonicalize(workdir).map_err(|_| {
        format!("protected tree '{entry}' cannot be checked: workdir is not accessible")
    })?;
    let mut probe = candidate.as_path();
    let resolved = loop {
        match std::fs::canonicalize(probe) {
            Ok(p) => break p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match probe.parent() {
                Some(parent) if parent != probe => probe = parent,
                _ => break candidate.clone(),
            },
            Err(_) => {
                return Err(format!("protected tree '{entry}' is not accessible"));
            }
        }
    };
    if !resolved.starts_with(&canonical_workdir) {
        return Err(format!(
            "protected tree '{entry}' resolves outside the workdir — symlinks that escape \
             the workdir are not followed"
        ));
    }
    Ok(candidate)
}

/// Reference database configuration for tracking versions and provenance.
///
/// Bioinformatics workflows often depend on reference databases (genome builds,
/// annotation databases, variant databases). This section tracks versions for
/// reproducibility.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReferenceDatabase {
    /// Database name (e.g., "GRCh38", "dbSNP", "ClinVar", "COSMIC").
    pub name: String,
    /// Version string (e.g., "p14", "b156", "v99").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// URL or path to the database.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Checksum of the database file for integrity verification.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    /// Date when this database version was downloaded/accessed.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accessed_date: Option<String>,
}

impl std::fmt::Display for ReferenceDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)?;
        if let Some(ref v) = self.version {
            write!(f, " v{v}")?;
        }
        Ok(())
    }
}

/// An experiment-control sample pair for comparative analysis workflows.
///
/// Each pair defines `{pair_id}`, `{experiment}`, and `{control}` wildcard
/// values.
///
/// Backward compatibility:
/// - `{tumor}` aliases `{experiment}`
/// - `{normal}` aliases `{control}`
///
/// Rules containing any of these wildcards in their `input`, `output`, or
/// `shell` fields are expanded once per pair.
///
/// # Example `.oxoflow` usage
///
/// ```toml
/// [[pairs]]
/// pair_id = "CASE_001"
/// experiment = "SAMPLE_EXP_01"
/// control    = "SAMPLE_CTRL_01"
/// experiment_type = "condition_a"
///
/// [[pairs]]
/// pair_id = "CASE_002"
/// experiment = "SAMPLE_EXP_02"
/// control    = "SAMPLE_CTRL_02"
/// ```
///
/// Pairs can be gated with a `when` condition (the same expression
/// language as rule `when`, evaluated against `config.*` and
/// Shared loader for the three tabular sidecar files (`ExperimentControlPair`,
/// `SampleGroup`, `SampleMetadata`): stat-first regular-file gate (issue #714,
/// pattern from #695/#706 — a FIFO's metadata length is 0, so the size gate
/// alone would pass and the read below would block forever), a 50 MB ceiling
/// against accidental binary input, and the file read. One implementation so
/// the gates can never drift apart again (they already did once).
fn read_tabular_file(path: &Path, label: &str) -> Result<String> {
    let metadata = std::fs::metadata(path).map_err(|e| OxoFlowError::Parse {
        path: path.to_path_buf(),
        message: format!("failed to read metadata for {} file: {}", label, e),
    })?;

    if !metadata.is_file() {
        return Err(OxoFlowError::Parse {
            path: path.to_path_buf(),
            message: format!("{} file is not a regular file", label),
        });
    }

    // 50MB limit to prevent OOM on accidental binary file input
    if metadata.len() > 50 * 1024 * 1024 {
        return Err(OxoFlowError::Parse {
            path: path.to_path_buf(),
            message: format!(
                "{} file is too large ({} bytes). Maximum allowed size is 50MB.",
                label,
                metadata.len()
            ),
        });
    }

    std::fs::read_to_string(path).map_err(|e| OxoFlowError::Parse {
        path: path.to_path_buf(),
        message: format!("failed to read {} file: {}", label, e),
    })
}

/// Shared extension dispatch for the tabular sidecar loaders; the per-type
/// error labels keep pointing at the file kind the user actually wrote.
/// Generic over the loader's return type so the metadata loader can share
/// the extension/read gates while returning a header-carrying
/// [`super::metadata::MetadataTable`] instead of a bare row list.
fn dispatch_tabular_format<T>(
    path: &Path,
    content: &str,
    label: &str,
    json: impl FnOnce(&str, &Path) -> Result<T>,
    csv: impl FnOnce(&str, &Path) -> Result<T>,
    tsv: impl FnOnce(&str, &Path) -> Result<T>,
) -> Result<T> {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    match extension {
        "json" => json(content, path),
        "csv" => csv(content, path),
        "tsv" | "txt" | "" => tsv(content, path),
        _ => Err(OxoFlowError::Parse {
            path: path.to_path_buf(),
            message: format!("unsupported {} file format: {}", label, extension),
        }),
    }
}

/// `file_exists(...)`): a pair whose condition is false is excluded from
/// wildcard fan-out — it declares no rule instances. This lets one static
/// `[[pairs]]` table serve profile-switched sample sets:
///
/// ```toml
/// [[pairs]]
/// pair_id = "EXTRA_001"
/// experiment = "SAMPLE_EXP_03"
/// when = "config.enable_extended_cohort"
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExperimentControlPair {
    /// Unique identifier for this pair (available as `{pair_id}`).
    pub pair_id: String,

    /// Experiment sample identifier (available as `{experiment}`).
    ///
    /// Backward-compatible TOML alias: `tumor`.
    #[serde(alias = "tumor")]
    pub experiment: String,

    /// Control sample identifier (available as `{control}`).
    ///
    /// When `None` (e.g., tumor-only CNV detection), `{control}` expands to
    /// an empty string. Rules should handle this via shell conditionals or
    /// declarative `[config]` entries.
    ///
    /// Backward-compatible TOML alias: `normal`.
    #[serde(default)]
    #[serde(alias = "normal")]
    pub control: Option<String>,

    /// Optional experiment type / cohort label (available as `{experiment_type}`).
    ///
    /// Backward-compatible TOML alias: `tumor_type`.
    #[serde(default)]
    #[serde(alias = "tumor_type")]
    pub experiment_type: Option<String>,

    /// Arbitrary key-value metadata; each key is available as a wildcard.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub metadata: HashMap<String, String>,

    /// Optional gate condition (rule-`when` expression language, evaluated
    /// against `config.*` / `file_exists(...)` at plan time). A pair whose
    /// condition is false is excluded from wildcard fan-out. Default: no
    /// gate — every pair expands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

/// Backward-compatible alias; prefer [`ExperimentControlPair`].
pub type TumorNormalPair = ExperimentControlPair;

impl ExperimentControlPair {
    /// Load pairs from a TSV, CSV, or JSON file.
    ///
    /// # File format
    ///
    /// **TSV** (tab-separated, header required):
    /// ```text
    /// pair_id    experiment    control    experiment_type
    /// CASE_001    EXP_01    CTRL_01    lung_adenocarcinoma
    /// CASE_002    EXP_02    CTRL_02    colorectal
    /// ```
    ///
    /// **CSV** (comma-separated):
    /// ```text
    /// pair_id,experiment,control,experiment_type
    /// CASE_001,EXP_01,CTRL_01,lung_adenocarcinoma
    /// ```
    ///
    /// **JSON**:
    /// ```json
    /// [
    ///   {"pair_id": "CASE_001", "experiment": "EXP_01", "control": "CTRL_01"},
    ///   {"pair_id": "CASE_002", "experiment": "EXP_02", "control": "CTRL_02"}
    /// ]
    /// ```
    pub fn load_from_file(path: &Path) -> Result<Vec<Self>> {
        let content = read_tabular_file(path, "pairs")?;
        dispatch_tabular_format(
            path,
            &content,
            "pairs",
            Self::parse_json,
            Self::parse_csv,
            Self::parse_tsv,
        )
    }

    /// Discover pairs from a wildcard pattern by scanning the filesystem.
    ///
    /// The pattern must contain `{pair_id}`, `{experiment}`, and `{control}` wildcards.
    /// oxo-flow scans matching files and extracts wildcard values from paths.
    ///
    /// # Example patterns
    ///
    /// - `aligned/{pair_id}/{experiment}_vs_{control}.bam`
    /// - `results/{pair_id}/mutect2_{experiment}_{control}.vcf.gz`
    ///
    /// For file `aligned/CASE_001/EXP_01_vs_CTRL_01.bam`, extracts:
    /// - pair_id = CASE_001
    /// - experiment = EXP_01
    /// - control = CTRL_01
    pub fn discover_from_pattern(pattern: &str, base_dir: &Path) -> Result<Vec<Self>> {
        use crate::wildcard::{extract_wildcards, pattern_to_regex};

        // Validate pattern contains required wildcards
        if !pattern.contains("{pair_id}")
            || !pattern.contains("{experiment}")
            || !pattern.contains("{control}")
        {
            return Err(OxoFlowError::Config {
                message: format!(
                    "pairs_pattern must contain {{pair_id}}, {{experiment}}, and {{control}}: {}",
                    pattern
                ),
            });
        }

        // Get wildcard names from pattern
        let wildcard_names = extract_wildcards(pattern);

        // Build regex from pattern for matching
        let re = pattern_to_regex(pattern)?;

        // Convert pattern to glob pattern for filesystem scanning
        let glob_pattern = pattern
            .replace("{pair_id}", "*")
            .replace("{experiment}", "*")
            .replace("{control}", "*")
            .replace("{experiment_type}", "*");

        let full_glob = if glob_pattern.starts_with('/') {
            glob_pattern
        } else {
            base_dir.join(&glob_pattern).to_string_lossy().to_string()
        };

        // Scan filesystem for matching files
        let mut pairs: Vec<Self> = Vec::new();
        let mut seen_pair_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

        for entry in glob::glob(&full_glob).map_err(|e| OxoFlowError::Config {
            message: format!("invalid glob pattern '{}': {}", full_glob, e),
        })? {
            let path = entry.map_err(|e| OxoFlowError::Config {
                message: format!("glob error: {}", e),
            })?;

            // Get relative path from base_dir for extraction; normalize `.`
            // on both sides because glob drops a leading `./` from matches
            // (issue #1671).
            let rel_path = crate::strip_prefix_normalized(&path, base_dir).unwrap_or(path);
            let path_str = rel_path.to_string_lossy();

            // Extract wildcard values from the path using regex
            if let Some(captures) = re.captures(&path_str) {
                let mut wildcards: HashMap<String, String> = HashMap::new();
                for name in &wildcard_names {
                    if let Some(m) = captures.name(name) {
                        wildcards.insert(name.clone(), m.as_str().to_string());
                    }
                }

                if let Some(pair_id) = wildcards.get("pair_id") {
                    // Skip duplicates (same pair_id)
                    if seen_pair_ids.contains(pair_id) {
                        continue;
                    }
                    seen_pair_ids.insert(pair_id.clone());

                    if let Some(experiment) = wildcards.get("experiment")
                        && let Some(control) = wildcards.get("control")
                    {
                        let pair = Self {
                            pair_id: pair_id.clone(),
                            experiment: experiment.clone(),
                            control: Some(control.clone()),
                            experiment_type: wildcards.get("experiment_type").cloned(),
                            metadata: HashMap::new(),
                            when: None,
                        };
                        pairs.push(pair);
                    }
                }
            }
        }

        if pairs.is_empty() {
            tracing::warn!(
                "pairs_pattern '{}' matched no files in {}",
                pattern,
                base_dir.display()
            );
        } else {
            tracing::info!(
                "Discovered {} pairs from pattern '{}'",
                pairs.len(),
                pattern
            );
        }

        Ok(pairs)
    }

    fn parse_json(content: &str, path: &Path) -> Result<Vec<Self>> {
        serde_json::from_str(content).map_err(|e| OxoFlowError::Parse {
            path: path.to_path_buf(),
            message: format!("invalid JSON pairs file: {}", e),
        })
    }

    fn parse_csv(content: &str, path: &Path) -> Result<Vec<Self>> {
        Self::parse_delimited(content, ',', path)
    }

    fn parse_tsv(content: &str, path: &Path) -> Result<Vec<Self>> {
        Self::parse_delimited(content, '\t', path)
    }

    fn parse_delimited(content: &str, delimiter: char, path: &Path) -> Result<Vec<Self>> {
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delimiter as u8)
            .has_headers(true)
            .trim(csv::Trim::All)
            .comment(Some(b'#'))
            .from_reader(content.as_bytes());

        let headers = reader
            .headers()
            .map_err(|e| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: format!("pairs file is empty or has invalid headers: {}", e),
            })?
            .clone();

        let col_index: HashMap<&str, usize> =
            headers.iter().enumerate().map(|(i, h)| (h, i)).collect();

        // Required columns
        let pair_id_col = col_index
            .get("pair_id")
            .ok_or_else(|| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: "pairs file missing 'pair_id' column".to_string(),
            })?;
        let experiment_col = col_index
            .get("experiment")
            .or_else(|| col_index.get("tumor"))
            .ok_or_else(|| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: "pairs file missing 'experiment' column (or 'tumor')".to_string(),
            })?;
        let control_col = col_index
            .get("control")
            .or_else(|| col_index.get("normal"))
            .ok_or_else(|| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: "pairs file missing 'control' column (or 'normal')".to_string(),
            })?;

        // Optional columns
        let experiment_type_col = col_index
            .get("experiment_type")
            .or(col_index.get("tumor_type"));

        let mut pairs = Vec::new();
        for (row_idx, result) in reader.records().enumerate() {
            let record = result.map_err(|e| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: format!("error parsing row {}: {}", row_idx + 2, e),
            })?;

            let mut metadata = HashMap::new();
            for (i, header) in headers.iter().enumerate() {
                // If it's not one of the standard columns, add to metadata
                if i != *pair_id_col
                    && i != *experiment_col
                    && i != *control_col
                    && experiment_type_col.is_none_or(|&j| i != j)
                {
                    metadata.insert(header.to_string(), record.get(i).unwrap_or("").to_string());
                }
            }

            let pair = Self {
                pair_id: record.get(*pair_id_col).unwrap_or("").to_string(),
                experiment: record.get(*experiment_col).unwrap_or("").to_string(),
                control: Some(record.get(*control_col).unwrap_or("").to_string()),
                experiment_type: experiment_type_col
                    .and_then(|&i| record.get(i).map(|s| s.to_string())),
                metadata,
                when: None,
            };
            pairs.push(pair);
        }

        Ok(pairs)
    }
}

/// A named group of samples for cohort-level analysis.
///
/// Rules containing `{group}` or `{sample}` wildcards are expanded for every
/// (group, sample) combination across all defined groups.
///
/// # Example `.oxoflow` usage
///
/// ```toml
/// [[sample_groups]]
/// name    = "control"
/// samples = ["S001", "S002"]
///
/// [[sample_groups]]
/// name    = "case"
/// samples = ["S003", "S004"]
/// ```
/// A named list of values for arbitrary parameter wildcards (`[[values]]`).
///
/// Rules referencing `{name}` or `{values.name}` (where `name` matches a
/// table) fan out once per value — a Cartesian expansion for assembler /
/// bin-parameter style parameterization that previously forced hand-written
/// per-value rules. Multiple tables combine orthogonally with each other
/// and with `[[pairs]]` / `[[sample_groups]]`.
///
/// # Example `.oxoflow` usage
///
/// ```toml
/// [[values]]
/// name   = "assembler"
/// values = ["spades", "megahit"]
///
/// [[values]]
/// name   = "k"
/// values = ["21", "33"]
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ValueGroup {
    /// Wildcard name, e.g. `assembler` — usable as `{assembler}` in rule
    /// inputs, outputs, shells, and `expand_inputs` patterns, or as
    /// `{values.assembler}` in the namespaced form.
    pub name: String,

    /// The values to fan out, e.g. `["spades", "megahit"]`.
    #[serde(default)]
    pub values: Vec<String>,

    /// Config-driven value list (issue #18 wave): `values_from = "config.x"`
    /// resolves the fan-out from a config key at expansion time — a string
    /// splits on commas (`"u1,u2"` → `["u1", "u2"]`), an array is used
    /// verbatim (the same semantics as `transform.split.values_from` and
    /// `expand_inputs.variables` config references). CLI `--arg x=u1,u2`
    /// or a profile then drives the fan-out without editing the workflow.
    /// Takes precedence over `values` when both are set; a missing key is a
    /// validation error naming the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values_from: Option<String>,
}

/// Instance-name suffix for a `[[values]]` combo: one `_name_value` segment
/// per referenced table in declaration order, e.g. `_assembler_spades_k_21`.
/// Values are sanitized for shell-safe, unambiguous instance names.
pub(crate) fn value_instance_suffix(
    combo: &crate::wildcard::WildcardValues,
    tables: &[&ValueGroup],
) -> String {
    let mut suffix = String::new();
    for table in tables {
        if let Some(value) = combo.get(&table.name) {
            suffix.push('_');
            suffix.push_str(&table.name);
            suffix.push('_');
            suffix.push_str(&crate::wildcard::sanitize_instance_value(value));
        }
    }
    suffix
}

/// Expand every file pattern (List / Map / Dir) with a wildcard combo,
/// preserving the collection structure. `{values.name}` placeholders are
/// resolved alongside bare `{name}` ones.
pub(crate) fn expand_rule_patterns(
    patterns: &FilePatterns,
    combo: &crate::wildcard::WildcardValues,
) -> FilePatterns {
    let expand_one = |p: &String| -> String {
        if crate::wildcard::has_wildcards(p) || crate::wildcard::contains_values_namespace(p) {
            crate::wildcard::expand_values_namespace(
                &crate::wildcard::expand_pattern(p, combo).unwrap_or_else(|_| p.clone()),
                combo,
            )
        } else {
            p.clone()
        }
    };
    match patterns {
        FilePatterns::List(v) => FilePatterns::List(v.iter().map(expand_one).collect()),
        FilePatterns::Map(m) => {
            FilePatterns::Map(m.iter().map(|(k, v)| (k.clone(), expand_one(v))).collect())
        }
        FilePatterns::Dir { path, pattern } => FilePatterns::Dir {
            path: expand_one(path),
            pattern: pattern.clone(),
        },
    }
}

/// Expand a shell template with a wildcard combo, resolving both the bare
/// `{name}` and namespaced `{values.name}` placeholder forms.
///
/// Fan-out expansion runs BEFORE the executor renderer, so it applies the
/// same `${...}` mask: otherwise `{sample}` inside `${q:-{sample}}` would
/// be baked at config time and the renderer's mask could never restore it
/// (round-3 R1).
pub(crate) fn expand_rule_shell(shell: &str, combo: &crate::wildcard::WildcardValues) -> String {
    crate::executor::placeholder_gate::map_shell_parameters(shell, |masked| {
        if crate::wildcard::has_wildcards(masked)
            || crate::wildcard::contains_values_namespace(masked)
        {
            crate::wildcard::expand_values_namespace(
                &crate::wildcard::expand_pattern(masked, combo)
                    .unwrap_or_else(|_| masked.to_string()),
                combo,
            )
        } else {
            masked.to_string()
        }
    })
}

/// Bake per-instance fan-out values into the free-text command fields
/// (issue #98): `script` plus the hook fields render through the same
/// execution-time placeholder pass as `shell`/`log`, and that pass never
/// sees pair/group/value/scatter names — so the values must be baked in
/// here. The `expand` closure matches the surrounding block's expansion
/// semantics (values-namespace-aware for the pair/group/value paths, plain
/// wildcard expansion for the scatter path).
///
/// The authored transform stage texts take the same substitution (issue
/// #1477): the generated map/combine rules are BUILT from `transform.map`
/// and `transform.combine.shell`, so a `{lane}`/`{values.lane}` reference
/// there must resolve exactly like the rule's own `shell` — otherwise a
/// values table referenced only from a transform stage never binds.
pub(crate) fn expand_command_text_fields(
    expanded: &mut crate::rule::Rule,
    source: &crate::rule::Rule,
    expand: impl Fn(&str) -> String,
) {
    expanded.script = source.script.as_deref().map(&expand);
    expanded.pre_exec = source.pre_exec.as_deref().map(&expand);
    expanded.on_success = source.on_success.as_deref().map(&expand);
    expanded.on_failure = source.on_failure.as_deref().map(&expand);
    if let Some(transform) = expanded.transform.as_mut() {
        expand_transform_stage_texts(transform, &expand);
    }
}

/// The placeholder the transform combine stage itself owns: the combine
/// generator replaces it with the generated chunk-output list. It is not a
/// fan-out binding there (E024's `CombineShell` surface), so instance
/// expansion must leave it untouched.
const COMBINE_CHUNKS_PLACEHOLDER: &str = "{chunks}";

/// Sentinel that hides [`COMBINE_CHUNKS_PLACEHOLDER`] from the expansion
/// pass. It contains no braces, so neither wildcard expansion nor
/// values-namespace expansion can rewrite it; it is restored verbatim
/// afterwards.
const COMBINE_CHUNKS_SENTINEL: &str = "__OXO_FLOW_COMBINE_CHUNKS__";

/// Sentinel hiding the transform's own `{split.by}` token from the
/// expansion pass. The map-stage per-chunk substitution runs AFTER fan-out
/// (`transform.map.replace("{split_by}", value)`); baking it here with a
/// same-named values combo would make that substitution a silent no-op. The
/// explicit `{values.<split_by>}` spelling is not affected.
const TRANSFORM_SPLIT_SENTINEL: &str = "__OXO_FLOW_TRANSFORM_SPLIT__";

/// Run `expand` over `text` while hiding `protected` tokens (each paired
/// with its brace-free sentinel), then restore them verbatim. The
/// sentinels contain no braces, so neither wildcard expansion nor
/// values-namespace expansion can rewrite them.
fn expand_protecting(
    text: &str,
    protected: &[(&str, &str)],
    expand: &impl Fn(&str) -> String,
) -> String {
    let mut guarded = text.to_string();
    for (token, sentinel) in protected {
        guarded = guarded.replace(token, sentinel);
    }
    let mut expanded = expand(&guarded);
    for (token, sentinel) in protected {
        expanded = expanded.replace(sentinel, token);
    }
    expanded
}

/// Bake a per-instance fan-out combo into the authored transform stage
/// texts (issue #1477), mirroring [`expand_command_text_fields`] for the
/// rule's own fields.
///
/// Two tokens are engine-owned in these stages and must survive the
/// expansion: the rule's own `{split.by}` (the map stage substitutes it per
/// chunk afterwards, so a same-named values table must not hijack it) and,
/// in the combine shell, the bare `{chunks}` (the generated chunk-output
/// list). The explicit `{values.<split_by>}` / `{values.chunks}` spellings
/// stay unambiguous and still expand to the bound value.
pub(crate) fn expand_transform_stage_texts(
    transform: &mut crate::rule::TransformConfig,
    expand: impl Fn(&str) -> String,
) {
    let split_by = transform.split.by.as_str();
    let split_token = format!("{{{split_by}}}");
    let split_guard: &[(&str, &str)] = if split_by.trim().is_empty() {
        &[]
    } else {
        &[(split_token.as_str(), TRANSFORM_SPLIT_SENTINEL)]
    };
    transform.map = expand_protecting(&transform.map, split_guard, &expand);
    if let Some(combine) = transform.combine.as_mut()
        && let Some(shell) = combine.shell.as_deref()
    {
        let mut guards: Vec<(&str, &str)> = split_guard.to_vec();
        guards.push((COMBINE_CHUNKS_PLACEHOLDER, COMBINE_CHUNKS_SENTINEL));
        combine.shell = Some(expand_protecting(shell, &guards, &expand));
    }
}

/// Name of the engine-created sample group holding `sample_pattern`
/// discovery results. Not a user-declared owner: pairing workflows
/// legitimately reference the discovered samples from `[[pairs]]`
/// (see [`WorkflowConfig::duplicate_sample_owners`]).
pub const AUTO_DISCOVERED_GROUP_NAME: &str = "auto-discovered";

/// A named collection of samples with optional metadata wildcards.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SampleGroup {
    /// Group name (available as `{group}`).
    pub name: String,

    /// Sample identifiers belonging to this group (each available as `{sample}`).
    #[serde(default)]
    pub samples: Vec<String>,

    /// Arbitrary key-value metadata for the group; each key is a wildcard.
    ///
    /// Sheet files (TSV/CSV) map every column other than `name`/`samples`
    /// into this table, so a `reads_layout` column fans out as `{reads_layout}`
    /// in paths/shell and `wildcard.reads_layout` in `when` (issue #283).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub metadata: HashMap<String, String>,
}

impl SampleGroup {
    /// Load sample groups from a TSV, CSV, or JSON file.
    ///
    /// # File format
    ///
    /// **TSV** (extra columns become group metadata wildcards — issue #283):
    /// ```text
    /// name    samples                 reads_layout
    /// control    CTRL_001,CTRL_002,CTRL_003    pe
    /// case    S001,S002,S003    ont
    /// ```
    ///
    /// **JSON**:
    /// ```json
    /// [
    ///   {"name": "control", "samples": ["CTRL_001", "CTRL_002"], "reads_layout": "pe"},
    ///   {"name": "case", "samples": ["S001", "S002"], "reads_layout": "ont"}
    /// ]
    /// ```
    pub fn load_from_file(path: &Path) -> Result<Vec<Self>> {
        let content = read_tabular_file(path, "sample_groups")?;
        dispatch_tabular_format(
            path,
            &content,
            "sample_groups",
            Self::parse_json,
            Self::parse_csv,
            Self::parse_tsv,
        )
    }

    fn parse_json(content: &str, path: &Path) -> Result<Vec<Self>> {
        serde_json::from_str(content).map_err(|e| OxoFlowError::Parse {
            path: path.to_path_buf(),
            message: format!("invalid JSON sample_groups file: {}", e),
        })
    }

    fn parse_csv(content: &str, path: &Path) -> Result<Vec<Self>> {
        Self::parse_delimited(content, ',', path)
    }

    fn parse_tsv(content: &str, path: &Path) -> Result<Vec<Self>> {
        Self::parse_delimited(content, '\t', path)
    }

    fn parse_delimited(content: &str, delimiter: char, path: &Path) -> Result<Vec<Self>> {
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delimiter as u8)
            .has_headers(true)
            .trim(csv::Trim::All)
            .comment(Some(b'#'))
            .from_reader(content.as_bytes());

        let headers = reader
            .headers()
            .map_err(|e| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: format!("sample_groups file is empty or has invalid headers: {}", e),
            })?
            .clone();

        let col_index: HashMap<&str, usize> =
            headers.iter().enumerate().map(|(i, h)| (h, i)).collect();

        // issue #430: the errors below are the most common first-contact
        // failure for new pipelines — enrich them with the schema contract
        // instead of just naming the missing column.
        let schema_hint = "sample_groups sheets require columns 'name' (group name) and \
                          'samples' (sample IDs); any other columns become group metadata. \
                          In CSV, a cell with comma-separated samples must be quoted: \"S1,S2\". \
                          Relative sheet paths resolve against the workflow directory, \
                          not the current working directory.";
        let name_col = col_index.get("name").ok_or_else(|| OxoFlowError::Parse {
            path: path.to_path_buf(),
            message: format!(
                "sample_groups file missing 'name' column\n  {schema_hint}\n  \
                 Expected header e.g.: name\tsamples\tcondition"
            ),
        })?;
        let samples_col = col_index
            .get("samples")
            .ok_or_else(|| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: format!(
                    "sample_groups file missing 'samples' column\n  {schema_hint}\n  \
                     Expected header e.g.: name\tsamples\tcondition"
                ),
            })?;

        // Reserved names must not reappear as sheet columns: the fan-out
        // inserts `group`/`sample` bindings first and metadata keys LAST,
        // so a `sample` column would silently override `{sample}` for every
        // row in the group (issue #283).
        for reserved in ["name", "samples", "group", "sample"] {
            if col_index.contains_key(reserved) && reserved != "name" && reserved != "samples" {
                return Err(OxoFlowError::Parse {
                    path: path.to_path_buf(),
                    message: format!(
                        "sample_groups file column '{reserved}' is reserved \
                         (it would shadow the {reserved} wildcard); rename it"
                    ),
                });
            }
        }

        // Every other column becomes group metadata: it fans out per
        // (group, sample) as bare `{key}` wildcards in paths/shell and
        // `wildcard.<key>` in `when` (issue #283 long-read dimension).
        let metadata_cols: Vec<(&str, usize)> = headers
            .iter()
            .enumerate()
            .filter(|(i, h)| *i != *name_col && *i != *samples_col && !h.is_empty())
            .map(|(i, h)| (h, i))
            .collect();

        let mut groups = Vec::new();
        for (row_idx, result) in reader.records().enumerate() {
            let record = result.map_err(|e| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: format!("error parsing row {}: {}", row_idx + 2, e),
            })?;

            // Samples can be comma-separated within the field
            let samples: Vec<String> = record
                .get(*samples_col)
                .unwrap_or("")
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            // Multi-file cells: a metadata value may carry several paths
            // (one FASTQ per flowcell) separated by whitespace or `;` —
            // normalized to space-joined so shell `cat {key}` splices
            // correctly and render_wildcard_value keeps them one token list.
            let mut metadata = HashMap::new();
            for (col, idx) in &metadata_cols {
                let raw = record.get(*idx).unwrap_or("").trim();
                if raw.is_empty() {
                    continue;
                }
                let normalized = raw
                    .split([';', '\t'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                metadata.insert((*col).to_string(), normalized);
            }

            let group = Self {
                name: record.get(*name_col).unwrap_or("").to_string(),
                samples,
                metadata,
            };
            groups.push(group);
        }

        Ok(groups)
    }
}

/// One row of the per-sample metadata table (`[workflow] metadata_file`).
///
/// The row's id must match the sample wildcard values (or a pair id /
/// experiment name in pair workflows); every other column is an arbitrary
/// key addressed as `{meta.<column>}`. The table is a LOOKUP — rows do not
/// define the sample set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SampleMetadata {
    /// Sample id (first column of the table).
    pub sample: String,

    /// Arbitrary column → value pairs.
    pub values: HashMap<String, String>,
}

impl SampleMetadata {
    /// Load the metadata table from a TSV, CSV, or JSON file.
    ///
    /// # File format
    ///
    /// **TSV/CSV** (first column = sample id, header required):
    /// ```text
    /// sample    endedness    adapters
    /// SE1    SE    AGATCGGAAG
    /// PE1    PE    CTGTCTCTTA
    /// ```
    ///
    /// **JSON** (array of objects; the `sample` key is the id):
    /// ```json
    /// [
    ///   {"sample": "SE1", "endedness": "SE", "adapters": "AGATCGGAAG"}
    /// ]
    /// ```
    ///
    /// The default id column/JSON key is `sample`; the first TSV/CSV column
    /// is the id when no column is literally named `sample` (legacy
    /// layout). A workflow declaring
    /// `[workflow.metadata_schema] id_column = "…"` uses
    /// [`Self::load_from_file_with_id_column`] instead.
    pub fn load_from_file(path: &Path) -> Result<Vec<Self>> {
        Self::load_from_file_mode(path, super::metadata::DEFAULT_ID_COLUMN, false)
    }

    /// [`Self::load_from_file`] honoring an explicit id column/key. The
    /// named column/key is STRICT: a TSV/CSV without that header fails
    /// instead of falling back to the first column.
    ///
    /// An empty id is a parse error naming the row — a row without an id is
    /// unreachable by `{meta.*}` lookup and silently dropping it hides a
    /// broken table.
    pub fn load_from_file_with_id_column(path: &Path, id_column: &str) -> Result<Vec<Self>> {
        Self::load_from_file_mode(path, id_column, true)
    }

    fn load_from_file_mode(path: &Path, id_column: &str, strict_id: bool) -> Result<Vec<Self>> {
        let table = Self::load_table_from_file_mode(path, id_column, strict_id)?;
        Ok(table
            .rows
            .into_iter()
            .map(|row| Self {
                sample: row.id,
                values: row.values.into_iter().collect(),
            })
            .collect())
    }

    /// Load the metadata table with its header and per-row source numbers —
    /// the representation the `[workflow.metadata_schema]` validator and the
    /// canonical digest consume (issue #1368).
    ///
    /// `id_column` names the TSV/CSV header column and the JSON object key.
    /// For the default `sample` id, a TSV/CSV whose header has no `sample`
    /// column keeps the historical first-column-is-the-id behavior; a
    /// non-default `id_column` must be present or the load fails naming the
    /// column and the headers that were declared.
    pub fn load_table_from_file(
        path: &Path,
        id_column: &str,
    ) -> Result<super::metadata::MetadataTable> {
        Self::load_table_from_file_mode(path, id_column, false)
    }

    /// [`Self::load_table_from_file`] with a STRICT id column: a TSV/CSV
    /// whose header does not declare `id_column` fails, even when
    /// `id_column` is the default `sample`. A workflow that declares
    /// `[workflow.metadata_schema]` uses this mode (issue #1368 review m1):
    /// opting into a contract must not silently bind ids from another
    /// column.
    pub fn load_table_from_file_strict(
        path: &Path,
        id_column: &str,
    ) -> Result<super::metadata::MetadataTable> {
        Self::load_table_from_file_mode(path, id_column, true)
    }

    fn load_table_from_file_mode(
        path: &Path,
        id_column: &str,
        strict_id: bool,
    ) -> Result<super::metadata::MetadataTable> {
        let content = read_tabular_file(path, "metadata")?;
        dispatch_tabular_format(
            path,
            &content,
            "metadata",
            |content, path| Self::parse_json_table(content, path, id_column),
            |content, path| Self::parse_delimited_table(content, path, ',', id_column, strict_id),
            |content, path| Self::parse_delimited_table(content, path, '\t', id_column, strict_id),
        )
    }

    fn parse_json_table(
        content: &str,
        path: &Path,
        id_column: &str,
    ) -> Result<super::metadata::MetadataTable> {
        let rows: Vec<toml::Value> =
            serde_json::from_str(content).map_err(|e| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: format!("invalid JSON metadata file: {}", e),
            })?;
        let mut parsed: Vec<super::metadata::MetadataRow> = Vec::with_capacity(rows.len());
        let mut columns: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for (index, row) in rows.into_iter().enumerate() {
            let data_row = index + 1;
            let toml::Value::Table(table) = row else {
                return Err(OxoFlowError::Parse {
                    path: path.to_path_buf(),
                    message: format!("metadata JSON row {data_row} must be an object"),
                });
            };
            let id = table
                .get(id_column)
                .map(|value| match value {
                    toml::Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            let id = id.trim().to_string();
            if id.is_empty() {
                return Err(OxoFlowError::Parse {
                    path: path.to_path_buf(),
                    message: format!(
                        "metadata JSON row {data_row} has a missing or empty '{id_column}' key — \
                         every row needs a non-empty id"
                    ),
                });
            }
            let mut values = std::collections::BTreeMap::new();
            for (key, value) in table {
                if key == id_column {
                    continue;
                }
                columns.insert(key.clone());
                let value = match value {
                    toml::Value::String(text) => text,
                    other => other.to_string(),
                };
                values.insert(key, value);
            }
            parsed.push(super::metadata::MetadataRow {
                row: Some(data_row),
                id,
                values,
            });
        }
        Ok(super::metadata::MetadataTable {
            id_column: id_column.to_string(),
            columns: columns.into_iter().collect(),
            rows: parsed,
        })
    }

    fn parse_delimited_table(
        content: &str,
        path: &Path,
        delimiter: char,
        id_column: &str,
        strict_id: bool,
    ) -> Result<super::metadata::MetadataTable> {
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delimiter as u8)
            .has_headers(true)
            .trim(csv::Trim::All)
            .comment(Some(b'#'))
            .from_reader(content.as_bytes());

        let headers = reader
            .headers()
            .map_err(|e| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: format!("metadata file is empty or has invalid headers: {}", e),
            })?
            .clone();
        if headers.is_empty() {
            return Err(OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: "metadata file has no columns".to_string(),
            });
        }

        // Resolve the id column by name; the default `sample` keeps the
        // historical first-column layout for older tables whose header does
        // not spell `sample`.
        let id_index = match headers.iter().position(|header| header == id_column) {
            Some(index) => index,
            None if !strict_id && id_column == super::metadata::DEFAULT_ID_COLUMN => 0,
            None => {
                let declared: Vec<&str> = headers.iter().collect();
                return Err(OxoFlowError::Parse {
                    path: path.to_path_buf(),
                    message: format!(
                        "metadata file is missing id column '{id_column}' — declared headers: {}. \
                         Set [workflow.metadata_schema] id_column to the header that holds the row id.",
                        declared.join(", ")
                    ),
                });
            }
        };

        let mut columns: std::collections::BTreeSet<String> = headers
            .iter()
            .enumerate()
            .filter(|(index, header)| *index != id_index && !header.is_empty())
            .map(|(_, header)| header.to_string())
            .collect();
        let mut parsed = Vec::new();
        for (row_idx, result) in reader.records().enumerate() {
            let data_row = row_idx + 1;
            let record = result.map_err(|e| OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: format!("error parsing metadata row {}: {}", data_row + 1, e),
            })?;
            let id = record.get(id_index).unwrap_or("").trim().to_string();
            if id.is_empty() {
                return Err(OxoFlowError::Parse {
                    path: path.to_path_buf(),
                    message: format!(
                        "metadata data row {data_row} has an empty id in column '{id_column}' — \
                         every row needs a non-empty id"
                    ),
                });
            }
            let mut values = std::collections::BTreeMap::new();
            for (index, header) in headers.iter().enumerate() {
                if index == id_index || header.is_empty() {
                    continue;
                }
                columns.insert(header.to_string());
                values.insert(
                    header.to_string(),
                    record.get(index).unwrap_or("").to_string(),
                );
            }
            parsed.push(super::metadata::MetadataRow {
                row: Some(data_row),
                id,
                values,
            });
        }
        Ok(super::metadata::MetadataTable {
            id_column: id_column.to_string(),
            columns: columns.into_iter().collect(),
            rows: parsed,
        })
    }
}

/// Wait strategy for a [`ResourceGroupConfig`] when the group is at capacity.
///
/// Mirrors the `wait` key of `[resource_groups.<name>]`. Only the two
/// schema-documented values are accepted; any other string is a parse error,
/// so a typo can never silently fall back to the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WaitPolicy {
    /// Default: a rule that needs a busy group parks in the FIFO wait loop
    /// until a slot frees.
    #[default]
    Queue,
    /// Fail fast: a rule that needs a group already at capacity errors out
    /// immediately instead of queueing.
    Fail,
}

/// Resource group configuration for limiting shared resources like API rate
/// limits or database connections.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ResourceGroupConfig {
    /// Maximum capacity of the resource (e.g., 10 for 10 concurrent connections).
    pub max: u32,
    /// Wait strategy when the group is at capacity: `queue` (default) parks the
    /// rule until a slot frees, `fail` errors the rule out immediately.
    #[serde(default)]
    pub wait: WaitPolicy,
}

/// Maximum distinct [`PlanWarning`] entries retained (and logged) at once
/// (issue #1625 review). Large fan-out cohorts can otherwise emit one W047
/// per dropped instance; further distinct drops beyond this cap are not
/// enumerated.
pub const MAX_PLAN_WARNINGS: usize = 100;

/// A warning recorded while expanding per-instance `when` gates
/// (issue #1625).
///
/// Currently only `W047`: a `wildcard.<key>` / `{meta.<column>}` gated
/// instance was dropped because its condition references a runtime file
/// atom (`file_exists(...)`, or a data-reading function whose stale
/// previous-run output is being regenerated) that cannot be decided at that
/// point. Drops happen during plan-time wildcard expansion, and also during
/// runtime `output_pattern` consumer instantiation (the message says which
/// phase). The warning makes the silent drop visible in `dry-run`/`run`
/// (stderr via `tracing::warn!` plus the additive `plan_warnings` JSON key).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PlanWarning {
    /// Stable diagnostic code (`W047`).
    pub code: String,
    /// Rule name the dropped instance came from (template name for a
    /// fanned-out rule).
    pub rule: String,
    /// Per-instance `wildcard.<key>` bindings referenced by the condition
    /// (`<unbound>` for a key with no binding in this combo).
    pub wildcard_context: BTreeMap<String, String>,
    /// Per-instance `{meta.<column>}` metadata values referenced by the
    /// condition (`<unbound>` when no metadata row defines the column).
    /// Kept separate from `wildcard_context` so distinct meta-selected drops
    /// do not collapse under warning deduplication.
    pub meta_context: BTreeMap<String, String>,
    /// The authored `when` condition.
    pub condition: String,
    /// Runtime file path(s) that could not be decided at that point —
    /// expanded concrete paths (e.g. `counts/S1.txt`, not the template
    /// `counts/{sample}.txt`). Negated missing targets are omitted
    /// (pre-creating them would close a `!file_exists(...)` gate), while a
    /// stale pending output read under `!` is included and described with
    /// pending-output (non-pre-create) wording. Pending outputs match
    /// concrete instantiated instance paths, never raw templates.
    pub missing_paths: Vec<String>,
    /// Rules declaring a matching output for the missing path(s), sorted;
    /// empty when no rule declares the file as an output (a dynamic
    /// side-effect flag).
    pub produced_by: Vec<String>,
    /// Human-readable warning message (also emitted via `tracing::warn!`),
    /// naming the rule, wildcard/meta context, condition, missing or pending
    /// path(s), phase (plan time or runtime instantiation), and the
    /// workaround (pre-create for ordinary missing inputs; pending outputs
    /// are regenerated by their producer and receive no pre-create wording).
    pub message: String,
    /// Concrete remediation.
    pub suggestion: String,
}

/// Complete workflow configuration parsed from an `.oxoflow` file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowConfig {
    /// Workflow metadata.
    pub workflow: WorkflowMeta,

    /// Configuration variables — every key is a CLI `--key` flag.
    ///
    /// Supports two forms:
    ///   key = "value"              → implicit default, simple string
    ///   key = { default = "…", … } → declared with metadata (see `config_meta`)
    ///
    /// Referenced in shells / inputs / outputs / `when` as `{config.key}`.
    #[serde(default)]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    #[serde(serialize_with = "serialize_sorted_map")]
    pub config: HashMap<String, toml::Value>,

    /// Metadata for declarative `[config]` entries — parsed from inline-table values.
    /// Only populated for keys using the `key = { default, required, … }` form.
    /// Simple `key = "value"` entries do NOT appear here.
    ///
    /// Never serialized: `config_meta` is derived state that `WorkflowConfig`
    /// deserialization does not accept (no `config_meta` top-level key exists
    /// in the .oxoflow format), so emitting it would produce output that
    /// fails reparse with E017. The `config` entry itself remains the source
    /// of truth for roundtrips.
    #[serde(default, skip_deserializing, skip_serializing)]
    pub config_meta: HashMap<String, ConfigDef>,

    /// Authored `[config]` entries exactly as deserialized, before any
    /// engine step rewrites them (declarative extraction, include merging,
    /// `metadata_file` rows, sample/pair list injection, reference-derived
    /// keys). `format_workflow` emits this snapshot so formatting
    /// round-trips user-authored input instead of baking derived state into
    /// the file (issues #1832, #1833). `None` for configs that were not
    /// parsed from source (e.g. deserialized or built in memory).
    #[serde(skip)]
    pub(crate) authored_config: Option<BTreeMap<String, toml::Value>>,

    /// Inline `[metadata]` rows exactly as authored (before `metadata_file`
    /// rows are merged). `format_workflow` emits this snapshot so rows
    /// loaded from an external file are never baked into the workflow
    /// source (issue #1833).
    #[serde(skip)]
    pub(crate) authored_metadata: Option<BTreeMap<String, BTreeMap<String, String>>>,

    /// Config keys injected by the engine rather than written by the user:
    /// reference keyed-config values (`config.<name>` = output) and
    /// reference_dir-derived paths. Catalog tooling (CLI `info`, the
    /// oxo-community drift gate) uses this to report only user-declared
    /// parameters. Run-time injections (samples_list / pairs_list /
    /// paired_pairs_* / samples_*) are covered separately by
    /// `is_engine_injected_key`.
    #[serde(skip)]
    pub(crate) injected_config_keys: BTreeSet<String>,

    /// O(1) rule-name → position index over `rules` (issue #1520 OPT-09),
    /// first occurrence per name — the same rule `get_rule`'s historical
    /// `iter().find()` scan returned. Expanded fan-out instances live in
    /// the same vector, so a 10k-instance cohort previously paid a
    /// 10k-element scan per lookup.
    ///
    /// Derived state, never serialized (same policy as
    /// `injected_config_keys`): the persisted `WorkflowConfig` bytes are
    /// unchanged, and deserialization leaves it empty until the next
    /// production mutator rebuilds it. Maintained by every mutator of the
    /// rule vector — the end of `parse` (after `resolve_rule_templates`
    /// renames), the end of `expand_wildcards`, the
    /// `expand_output_pattern_consumers` instantiation pass, and the
    /// checkpoint re-entry template restore. PRECONDITION: the
    /// `from_file_with_discovery_fallback` path performs further rule-vector
    /// mutations (include pushes, reference-builder injection, and a second
    /// in-place template rename at parse.rs's file branch) while the index
    /// is provably still empty — deserialization leaves `#[serde(skip)]`
    /// fields at `Default` and nothing rebuilds earlier in that pipeline.
    /// Any future early rebuild in `from_file` must be followed by a
    /// rebuild after those mutations. `rules` itself stays `pub`, so
    /// `get_rule` re-verifies the indexed position's name and degrades to
    /// the historical linear scan when the index is absent, stale in
    /// LENGTH, or was mutated out from under it — a bypass can cost time,
    /// and (only via external same-length in-place renames of pub fields,
    /// unreachable in-repo) ambiguity, never a fabricated answer.
    #[serde(skip)]
    pub(crate) rule_index: HashMap<String, usize>,

    /// Declared reference artifacts — pre-built indexes and data files.
    ///
    /// The engine auto-builds any reference whose output is missing, using
    /// the declared build command. Built references are tracked in the
    /// checkpoint and not rebuilt on resume.
    #[serde(default, rename = "references")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<ReferenceDef>,

    /// Base directory for reference files.
    ///
    /// When set, standard reference paths are auto-derived:
    /// - `reference_fasta` → `{reference_dir}/genome.fa`
    /// - `gene_annotation` → `{reference_dir}/genes.gtf`
    /// - `bwa_index` → `{reference_dir}/bwa/genome.fa`
    /// - `bowtie2_index` → `{reference_dir}/bowtie2/genome.fa`
    /// - `star_index` → `{reference_dir}/star`
    /// - `hisat2_index` → `{reference_dir}/hisat2/genome.fa`
    ///
    /// Explicit values in config override these defaults.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_dir: Option<String>,

    /// Default settings for all rules.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_defaults_empty")]
    pub defaults: Defaults,

    /// Report configuration.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<ReportConfig>,

    /// List of rules (pipeline steps).
    #[serde(default, rename = "rules")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,

    /// Plugin configuration for extending oxo-flow with custom types.
    #[serde(default, rename = "plugins")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugins: Option<crate::plugin::PluginsConfig>,

    /// Include directives for importing rules from other workflow files.
    #[serde(default, rename = "include")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub includes: Vec<IncludeDirective>,

    /// Citation information for reproducibility.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation: Option<CitationInfo>,

    /// Workflow-level webhook notifications (issue #227 item 1): the run
    /// path posts `workflow_started` / `workflow_completed` /
    /// `workflow_failed` events to the configured endpoint. Best-effort —
    /// a failing endpoint never fails the run.
    #[serde(default, rename = "webhook")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook: Option<crate::webhook::WebhookConfig>,

    /// Cluster execution profile.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cluster: Option<ClusterProfile>,

    /// Resource budget for the workflow.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_budget: Option<ResourceBudget>,

    /// Runtime engine policies (issue #843): currently disk-pressure
    /// monitoring thresholds. Absent section = zero behavior change.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<EngineConfig>,

    /// Named biological type specifications (`[types.<name>]`).
    #[serde(default, rename = "types")]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub types: BTreeMap<String, crate::types::BioTypeSpec>,

    /// Shared resource groups for limiting concurrent access to APIs or databases.
    #[serde(default, rename = "resource_groups")]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    #[serde(serialize_with = "serialize_sorted_map")]
    pub resource_groups: HashMap<String, ResourceGroupConfig>,

    /// Reference database versions used by this workflow.
    #[serde(default, rename = "reference_db")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reference_databases: Vec<ReferenceDatabase>,

    /// Named environment groups for sharing environments across rules.
    ///
    /// Rules can reference these via `env_group = "name"` instead of
    /// specifying `environment` directly.
    #[serde(default, rename = "env_groups")]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    #[serde(serialize_with = "serialize_sorted_map")]
    pub env_groups: HashMap<String, EnvironmentSpec>,

    /// Global wildcard constraints (regular expressions).
    /// Each key is a wildcard name, value is the regex pattern it must match.
    #[serde(default)]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    #[serde(serialize_with = "serialize_sorted_map")]
    pub wildcard_constraints: HashMap<String, String>,

    /// Experiment-control sample pairs for comparative analysis workflows.
    ///
    /// Rules containing `{experiment}`, `{control}`, or `{pair_id}` wildcards
    /// are expanded once per pair by [`WorkflowConfig::expand_wildcards`].
    ///
    /// Backward compatibility:
    /// - `{tumor}` aliases `{experiment}`
    /// - `{normal}` aliases `{control}`
    #[serde(default, rename = "pairs")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pairs: Vec<ExperimentControlPair>,

    /// Sample groups for cohort-level analysis.
    ///
    /// Rules containing `{group}` or `{sample}` wildcards are expanded for
    /// every (group, sample) combination by [`WorkflowConfig::expand_wildcards`].
    #[serde(default, rename = "sample_groups")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sample_groups: Vec<SampleGroup>,

    /// Per-sample metadata table (issue #227 item 2): sample id → column →
    /// value, loaded from `[workflow] metadata_file` at plan time. Rules
    /// address columns as `{meta.<column>}`, resolved per instance from
    /// the instance's sample-like binding (`{sample}`, or `{pair_id}` /
    /// experiment / control in pair workflows). A missing row or column
    /// renders as an empty string. Populated from `metadata_file` at plan
    /// time; a top-level `[metadata]` table in the workflow is also honored,
    /// and rows loaded from `metadata_file` overwrite inline rows with the
    /// same sample id.
    #[serde(default)]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    #[serde(serialize_with = "serialize_sorted_nested_string_map")]
    pub metadata: HashMap<String, HashMap<String, String>>,

    /// Engine-internal effective metadata table (issue #1368): every row a
    /// lookup can reach — file rows with their 1-based source row numbers,
    /// then inline-only rows — plus the columns any source declared. Built
    /// once at load (`parse` / `from_file`); the `[workflow.metadata_schema]`
    /// validator and the canonical digest read it. Never serialized — user
    /// TOML cannot set it.
    #[serde(skip)]
    pub(crate) metadata_table: Option<super::metadata::MetadataTable>,

    /// Canonical digest (`sha256:<hex>`) of the executed metadata contract
    /// plus effective rows (issue #1368), computed at load by
    /// [`super::metadata::digest_for`]. `None` when the workflow declares
    /// neither a metadata table nor a `[workflow.metadata_schema]`.
    ///
    /// Deliberately NOT serialized back into the `.oxoflow` document: the
    /// formatter's output must stay a re-parseable workflow, and a derived
    /// top-level key would require a whitelist entry users could then
    /// hand-write. The digest is recorded where it is evidence — the run
    /// checkpoint's provenance (`CheckpointState::metadata_digest`) — and
    /// exposed in the `validate --json` / `dry-run --json` documents.
    #[serde(skip)]
    pub metadata_digest: Option<String>,

    /// Named value lists for arbitrary parameter wildcards (`[[values]]`).
    ///
    /// Rules containing `{assembler}` or `{values.assembler}` (for a table
    /// named `assembler`) are expanded once per value combination by
    /// [`WorkflowConfig::expand_wildcards`], orthogonally with pairs and
    /// sample groups.
    #[serde(default, rename = "values")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<ValueGroup>,

    /// Engine-internal: the `[[values]]` bindings each expanded rule came
    /// from.
    ///
    /// Populated by [`WorkflowConfig::expand_wildcards`] (value fan-out)
    /// and consumed when resolving `expand_inputs` patterns per instance,
    /// so `{assembler}` binds to that instance's own value only. Never
    /// serialized — user TOML cannot set it.
    #[serde(skip)]
    pub expansion_values: HashMap<String, crate::wildcard::WildcardValues>,

    /// Populated by [`WorkflowConfig::expand_wildcards`] for BOTH fan-out
    /// branches that carry a combo: `[[pairs]]` and `[[sample_groups]]`
    /// (the full combo, including `pair_id`/`experiment`/`control`,
    /// `group`/`sample`, and every metadata column). Consumed when
    /// resolving `expand_inputs` patterns per instance, carried across a
    /// subsequent scatter rename, and unioned with `expansion_values` by
    /// [`WorkflowConfig::instance_bindings`] — the model the executor's
    /// substitution floor and the static E024 shadow check share. Never
    /// serialized — user TOML cannot set it.
    #[serde(skip)]
    pub expansion_pairs: HashMap<String, crate::wildcard::WildcardValues>,

    /// Engine-internal: concrete output paths of rule instances skipped by
    /// an instance-level `when` gate during expansion (issues #882/#883)
    /// — including deferred `output_pattern` consumer combos vetoed at
    /// runtime instantiation (issue #931 plan/run parity).
    ///
    /// When an instance fails its baked `when` condition, the instance
    /// never enters the DAG — but `materialize_expand_inputs` would still
    /// bake the absent paths into a consumer's `input` from the
    /// `expand_inputs` pattern, leaving a dead literal the shell trips
    /// over. A recorded path is dropped from the baked input list (with a
    /// warning) ONLY when no live final-DAG instance declares the same
    /// path (#931: complementary when-gated twins may declare identical
    /// outputs — the vetoed twin's record must not drop entries its live
    /// twin fulfills); the full provenance list survives in
    /// [`Rule::expand_inputs_baked`](crate::rule::Rule::expand_inputs_baked).
    /// Never serialized — user TOML cannot set it.
    #[serde(skip)]
    pub when_skipped_outputs: std::collections::HashSet<String>,

    /// Warnings from per-instance `when` expansion (issue #1625).
    ///
    /// Populated by [`WorkflowConfig::expand_wildcards`] (and the runtime
    /// `output_pattern` consumer projection) when a wildcard/meta-gated
    /// instance is dropped because a runtime file atom could not decide at
    /// that point — currently `W047`, recorded as [`PlanWarning`] and
    /// surfaced by `dry-run`/`run` (stderr and the additive
    /// `plan_warnings` JSON key). Cleared and rebuilt by
    /// [`WorkflowConfig::expand_wildcards`]; runtime `output_pattern`
    /// consumer instantiation appends (deduplicated) to the current set.
    /// Capped at [`MAX_PLAN_WARNINGS`] distinct entries. Never serialized
    /// into TOML.
    #[serde(skip)]
    pub plan_warnings: Vec<PlanWarning>,

    /// Dedupe index for [`Self::plan_warnings`] (issue #1625 review):
    /// O(1) duplicate suppression during expansion. Cleared with
    /// `plan_warnings` in `expand_wildcards`; retained across runtime
    /// `output_pattern` instantiation. Never serialized.
    #[serde(skip)]
    pub(crate) plan_warning_seen: std::collections::HashSet<PlanWarning>,

    /// Instance → template rule name for every fan-out expansion (issue #74
    /// phase 3): the cluster driver groups instances into job arrays by
    /// their TEMPLATE, never by guessing name suffixes. Never serialized.
    #[serde(skip)]
    pub expansion_templates: HashMap<String, String>,
    /// Instance name → canonical binding key for `output_pattern` consumer
    /// instances. Two distinct producer-domain combos can sanitize to the
    /// SAME instance name (`A-1` and `A_1` both render `A_1`); only a
    /// matching key makes a name collision idempotent (re-expansion), any
    /// other is a hard duplicate. Never serialized.
    #[serde(skip)]
    pub expansion_instance_combos: HashMap<String, String>,
    /// Resolved include contracts (issue #112 module slice): one entry per
    /// `[[include]]` that declares an interface. Never serialized.
    #[serde(skip)]
    pub include_contracts: Vec<ResolvedIncludeContract>,
    /// Rule → include-contract index provenance (which module a rule came
    /// from). Never serialized.
    #[serde(skip)]
    pub module_of: HashMap<String, usize>,
    /// Module name → its rule names (issue #112 elasticity: `--module`
    /// partial runs). Built at include resolution; never serialized.
    #[serde(skip)]
    pub module_rules: HashMap<String, Vec<String>>,
    /// Repo-include provenance (issue #899): one entry per `[[include]]`
    /// with `repo` set, recording the checkout's resolved HEAD SHA at
    /// parse time. Collected during include resolution, persisted into the
    /// checkpoint by the run command next to `workflow_git_sha`. Never
    /// serialized from TOML — user TOML cannot set it.
    #[serde(skip)]
    pub include_provenance: Vec<IncludeProvenance>,
    /// Every resolved include source with its content digest (issue #1399):
    /// local includes keyed by workflow-root-relative path, git modules by
    /// `repo@ref` plus the resolved HEAD SHA. The workflow lock pins this
    /// whole graph so an edited, added, or removed module is detectable
    /// offline. Collected during include resolution; never serialized from
    /// TOML.
    #[serde(skip)]
    pub include_sources: Vec<ResolvedIncludeSource>,

    /// Engine-internal: the sample names each expanded rule came from.
    ///
    /// Populated by [`WorkflowConfig::expand_wildcards`]: pair expansion
    /// records the experiment/control names, group expansion records the
    /// sample name. Used for per-sample input-readiness attribution
    /// (issue #63). Never serialized — user TOML cannot set it.
    #[serde(skip)]
    pub expansion_samples: HashMap<String, Vec<String>>,

    /// Pre-expansion rule templates, captured on the first `expand_wildcards`
    /// call — the source for checkpoint re-entry re-expansion (issue #78 P3).
    #[serde(skip)]
    pub rule_templates: Vec<Rule>,

    /// Engine-internal: set by a successful [`WorkflowConfig::expand_wildcards`]
    /// (issue #1470 review). The static E024 binding model reads it to tell
    /// authored rules (fan-out ahead: the declared-source branch model
    /// predicts the bindings) from expanded instances (fan-out done: the
    /// recorded per-instance bindings are the executor's truth). A dedicated
    /// flag instead of inferring it from `rule_templates.is_empty()`, which
    /// is an implementation detail of re-entry. Never serialized.
    #[serde(skip)]
    pub(crate) expanded: bool,

    /// Engine-internal: the directory `input_groups` patterns resolve
    /// against — the workflow file's parent, the same root
    /// `sample_pattern` discovery scans (issue #227 item 3). Set by
    /// [`WorkflowConfig::from_file`]; falls back to the current directory
    /// when unset. Never serialized — user TOML cannot set it.
    #[serde(skip)]
    pub(crate) base_dir: Option<std::path::PathBuf>,

    /// Engine-internal: the effective run workdir, set by the `run`
    /// command when it differs from [`Self::base_dir`] (issue #427).
    /// When set, relative `input_groups` disk-scan patterns emit
    /// workflow-absolute paths into `{input}` — rule shells run with cwd
    /// = workdir, so workflow-relative paths would not resolve from
    /// there. Producer-chain outputs are exempt (they are always
    /// workdir-relative). `None` (every other expand caller) keeps the
    /// historical raw-path emission. Never serialized — user TOML cannot
    /// set it.
    #[serde(skip)]
    pub runtime_workdir: Option<std::path::PathBuf>,

    /// Engine-internal: run workdir used to resolve relative runtime-reader
    /// `when` paths during wildcard expansion (issue #1669 review). Falls
    /// back to [`Self::base_dir`] when unset. Never serialized — user TOML
    /// cannot set it.
    #[serde(skip)]
    pub when_workdir: Option<std::path::PathBuf>,

    /// Engine-internal: runtime-discovered output fan-out (issue #227
    /// item 5). Fresh wildcard name → producer rule template, registered
    /// at plan time by [`WorkflowConfig::expand_wildcards`]. One producer
    /// per fresh wildcard (v1). Never serialized — user TOML cannot set it.
    #[serde(skip)]
    pub output_pattern_producers: HashMap<String, String>,

    /// Engine-internal: consumer rules whose inputs reference a fresh
    /// output_pattern wildcard — deferred to RUNTIME, when the producer's
    /// domain has been discovered. Populated at plan time by
    /// [`WorkflowConfig::expand_wildcards`]; drained by
    /// `expand_output_pattern_consumers`. Never serialized.
    #[serde(skip)]
    pub pending_output_pattern: Vec<Rule>,

    /// Engine-internal: per-producer-instance-name wildcard bindings
    /// contributed by runtime discovery — the accumulated domain union
    /// across producer instances. Consumed by
    /// `expand_output_pattern_consumers` (idempotent: contributed values
    /// are never re-processed). Never serialized.
    #[serde(skip)]
    pub discovered_output_patterns: BTreeMap<String, Vec<crate::wildcard::WildcardValues>>,
}

/// The text fields of a rule that may reference wildcards — the scan set
/// for fresh-wildcard (output_pattern) consumer detection (issue #227
/// item 5). Mirrors the field set `expand_wildcards` expands.
pub(crate) fn consumer_scan_text(rule: &Rule) -> Vec<String> {
    let mut text = Vec::new();
    text.extend(rule.input.iter().cloned());
    text.extend(rule.output.iter().cloned());
    text.extend(rule.expand_inputs.iter().map(|e| e.pattern.clone()));
    if let Some(ref shell) = rule.shell {
        text.push(shell.clone());
    }
    if let Some(ref when) = rule.when {
        text.push(when.clone());
    }
    text
}

// ---------------------------------------------------------------------------
// Type-state pattern for workflow lifecycle
// ---------------------------------------------------------------------------

/// Marker type for a parsed (but not validated) workflow.
#[derive(Debug, Clone)]
pub struct Parsed;

/// Marker type for a validated workflow.
#[derive(Debug, Clone)]
pub struct Validated;

/// Marker type for a workflow that is ready to execute.
#[derive(Debug, Clone)]
pub struct Ready;

/// Type-state wrapper for [`WorkflowConfig`] that enforces lifecycle transitions
/// at compile time: Parsed → Validated → Ready.
#[derive(Debug, Clone)]
pub struct WorkflowState<S> {
    pub config: WorkflowConfig,
    _state: std::marker::PhantomData<S>,
}

impl WorkflowState<Parsed> {
    /// Create a new parsed workflow state from a config.
    #[must_use]
    pub fn new(config: WorkflowConfig) -> Self {
        Self {
            config,
            _state: std::marker::PhantomData,
        }
    }

    /// Validate the workflow and transition to Validated state.
    pub fn validate(self) -> crate::Result<WorkflowState<Validated>> {
        self.config.validate()?;
        for rule in &self.config.rules {
            rule.validate()?;
        }
        Ok(WorkflowState {
            config: self.config,
            _state: std::marker::PhantomData,
        })
    }
}

impl WorkflowState<Validated> {
    /// Build the DAG and transition to Ready state.
    pub fn prepare(self) -> crate::Result<WorkflowState<Ready>> {
        let _dag = crate::dag::WorkflowDag::from_config(&self.config)?;
        Ok(WorkflowState {
            config: self.config,
            _state: std::marker::PhantomData,
        })
    }
}

impl<S> WorkflowState<S> {
    /// Access the underlying config.
    #[must_use]
    pub fn config(&self) -> &WorkflowConfig {
        &self.config
    }
}

/// Expand `{config.name}` placeholders in a path using provided config values.
pub fn expand_config_vars_in_path(path: &str, config: &HashMap<String, toml::Value>) -> String {
    // Stringify every value once, then expand to a fixed point so nested
    // `{config.x}` references resolve regardless of map iteration order.
    let stringified = crate::config_impact::config_placeholder_map(config);
    crate::executor::expand_to_fixed_point(path, &stringified, |value| value.to_owned())
}
