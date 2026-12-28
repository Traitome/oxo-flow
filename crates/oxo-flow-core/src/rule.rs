#![allow(deprecated)]
//! Rule definitions for oxo-flow workflows.
//!
//! A [`Rule`] describes a single step in a bioinformatics pipeline, including
//! its inputs, outputs, shell command, resource requirements, and execution
//! environment.

use serde::{Deserialize, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap};

fn serialize_sorted_toml_map<S>(
    map: &HashMap<String, toml::Value>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    map.iter().collect::<BTreeMap<_, _>>().serialize(serializer)
}

fn serialize_sorted_string_map<S>(
    map: &HashMap<String, String>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    map.iter().collect::<BTreeMap<_, _>>().serialize(serializer)
}

fn serialize_sorted_file_patterns<S>(
    patterns: &FilePatterns,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match patterns {
        FilePatterns::Map(map) => map.iter().collect::<BTreeMap<_, _>>().serialize(serializer),
        _ => patterns.serialize(serializer),
    }
}

/// Validate an explicit backend-priority list (`prefer` on an environment
/// spec, `[cluster] environment_prefer`, or the comma-separated
/// `OXO_FLOW_ENV_PREFER` override): every entry must be a known backend name
/// ([`EnvironmentSpec::BACKEND_NAMES`]) and no name may repeat.
pub fn validate_prefer_list(prefer: &[String]) -> crate::error::Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for name in prefer {
        if !EnvironmentSpec::BACKEND_NAMES.contains(&name.as_str()) {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!(
                    "unknown environment backend {name:?} in prefer list — valid backends are: {}",
                    EnvironmentSpec::BACKEND_NAMES.join(", ")
                ),
                rule: None,
                suggestion: Some(format!(
                    "use only backend names from [{}]",
                    EnvironmentSpec::BACKEND_NAMES.join(", ")
                )),
            });
        }
        if !seen.insert(name.as_str()) {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!("duplicate environment backend {name:?} in prefer list"),
                rule: None,
                suggestion: Some(
                    "list each backend once, in the priority order you want".to_string(),
                ),
            });
        }
    }
    Ok(())
}

/// Resolve the operator backend preference list (issue #1605) from a raw
/// environment-variable value and the workflow's `[cluster]
/// environment_prefer` list: the environment variable wins when it parses
/// to a non-empty list, else the cluster list, else `None`. Both sources are
/// validated strictly (unknown/duplicate backend names are errors). Pure —
/// callers pass the environment value so tests never touch process state.
pub fn resolve_operator_prefer_list(
    env_value: Option<&str>,
    cluster_prefer: &[String],
) -> crate::error::Result<Option<Vec<String>>> {
    if let Some(raw) = env_value {
        let list = parse_prefer_list(raw);
        if !list.is_empty() {
            validate_prefer_list(&list)?;
            return Ok(Some(list));
        }
    }
    if cluster_prefer.is_empty() {
        return Ok(None);
    }
    validate_prefer_list(cluster_prefer)?;
    Ok(Some(cluster_prefer.to_vec()))
}

/// Parse a comma-separated backend-priority override (the value of
/// `OXO_FLOW_ENV_PREFER`, or a comma-joined `[cluster] environment_prefer`
/// rendered by an operator) into trimmed, non-empty entries.
///
/// Pure parser — the caller supplies the raw string so tests never touch
/// process environment.
pub fn parse_prefer_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// Auto-scaling resource value.
///
/// Supports explicit numeric values or `"auto"` for dynamic scaling
/// based on available system resources.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AutoScale {
    /// Explicit numeric value.
    Explicit(u32),
    /// Auto-scale based on available system resources.
    Auto(String),
}

impl Default for AutoScale {
    fn default() -> Self {
        Self::Explicit(1)
    }
}

impl AutoScale {
    /// Get explicit value, or None if auto.
    #[must_use]
    pub fn explicit(&self) -> Option<u32> {
        match self {
            Self::Explicit(v) => Some(*v),
            Self::Auto(_) => None,
        }
    }
}

/// How a rule treats missing inputs (`optional = ...` in the workflow).
///
/// TOML forms: `optional = true` / `optional = false` map to [`OptionalMode::All`]
/// (default false), `optional = "any"` maps to [`OptionalMode::Any`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionalMode {
    /// `true`/`false`: every declared input must exist; a rule declared
    /// `optional = true` is skipped when ANY input is missing.
    All(bool),
    /// `"any"`: run when at least one declared input exists; skip only
    /// when none do (alternative-input pattern).
    Any,
}

impl Default for OptionalMode {
    fn default() -> Self {
        Self::All(false)
    }
}

impl OptionalMode {
    /// Whether the rule may be skipped at execution time for missing inputs.
    #[must_use]
    pub fn is_optional(self) -> bool {
        !matches!(self, Self::All(false))
    }

    /// Whether the alternative-input ("any") mode is active.
    #[must_use]
    pub fn is_any(self) -> bool {
        matches!(self, Self::Any)
    }
}

/// `skip_serializing_if` helper for [`Rule::optional`].
fn optional_is_false(value: &OptionalMode) -> bool {
    matches!(value, OptionalMode::All(false))
}

impl Serialize for OptionalMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All(b) => serializer.serialize_bool(*b),
            Self::Any => serializer.serialize_str("any"),
        }
    }
}

impl<'de> Deserialize<'de> for OptionalMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = toml::Value::deserialize(deserializer)?;
        match value {
            toml::Value::Boolean(b) => Ok(Self::All(b)),
            toml::Value::String(s) if s == "any" => Ok(Self::Any),
            other => Err(serde::de::Error::custom(format!(
                "optional must be true, false, or \"any\" — got {other}"
            ))),
        }
    }
}

/// Report annotation for a rule, rendered by the `rule-captions` report
/// section. TOML forms: `report = "caption text"` or
/// `report = { file = "path", caption = "caption text" }`.
///
/// Captions are text/markdown only (no figure embedding in v1); a `file`
/// is a markdown/text file resolved relative to the workdir at render time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleReport {
    /// Inline caption text (markdown allowed).
    Text(String),
    /// Structured form: an optional markdown/text file (relative to the
    /// workdir) and/or an optional inline caption.
    Detailed {
        /// Path to a markdown/text file, relative to the workdir.
        file: Option<String>,
        /// Inline caption text (markdown allowed).
        caption: Option<String>,
    },
}

impl Serialize for RuleReport {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(text) => serializer.serialize_str(text),
            Self::Detailed { file, caption } => {
                use serde::ser::SerializeStruct as _;
                let mut len = 0;
                if file.is_some() {
                    len += 1;
                }
                if caption.is_some() {
                    len += 1;
                }
                let mut state = serializer.serialize_struct("RuleReport", len)?;
                if let Some(file) = file {
                    state.serialize_field("file", file)?;
                }
                if let Some(caption) = caption {
                    state.serialize_field("caption", caption)?;
                }
                state.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for RuleReport {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = toml::Value::deserialize(deserializer)?;
        match value {
            toml::Value::String(s) => Ok(Self::Text(s)),
            toml::Value::Table(map) => {
                let field = |key: &str| -> Result<Option<String>, D::Error> {
                    match map.get(key) {
                        None | Some(toml::Value::String(_)) => Ok(map
                            .get(key)
                            .and_then(toml::Value::as_str)
                            .map(str::to_owned)),
                        Some(other) => Err(serde::de::Error::custom(format!(
                            "report.{key} must be a string — got {other}"
                        ))),
                    }
                };
                let file = field("file")?;
                let caption = field("caption")?;
                if file.is_none() && caption.is_none() {
                    return Err(serde::de::Error::custom(
                        "report table needs at least one of `file` or `caption`",
                    ));
                }
                Ok(Self::Detailed { file, caption })
            }
            other => Err(serde::de::Error::custom(format!(
                "report must be a string or a table with `file`/`caption` — got {other}"
            ))),
        }
    }
}

impl RuleReport {
    /// The inline caption text, if any.
    #[must_use]
    pub fn caption(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Detailed { caption, .. } => caption.as_deref(),
        }
    }

    /// The referenced markdown/text file path, if any.
    #[must_use]
    pub fn file(&self) -> Option<&str> {
        match self {
            Self::Text(_) => None,
            Self::Detailed { file, .. } => file.as_deref(),
        }
    }
}

/// Parse a duration string like "5s", "30s", "2m", "1h", "1d" into seconds.
///
/// Returns `None` if the format is invalid or would overflow.
#[must_use]
pub fn parse_duration_secs(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(num) = s.strip_suffix('s').or_else(|| s.strip_suffix('S')) {
        return num.parse::<u64>().ok();
    }
    if let Some(num) = s.strip_suffix('m').or_else(|| s.strip_suffix('M')) {
        return num.parse::<u64>().ok().and_then(|v| v.checked_mul(60));
    }
    if let Some(num) = s.strip_suffix('h').or_else(|| s.strip_suffix('H')) {
        return num.parse::<u64>().ok().and_then(|v| v.checked_mul(3600));
    }
    if let Some(num) = s.strip_suffix('d').or_else(|| s.strip_suffix('D')) {
        return num.parse::<u64>().ok().and_then(|v| v.checked_mul(86400));
    }
    None
}

/// Parse a walltime string into seconds: everything
/// [`parse_duration_secs`] accepts plus the scheduler-style colon forms
/// the config docs and every cluster example use — `HH:MM:SS` and
/// `[D-]HH:MM:SS`. One shared parser so a `time_limit`/`walltime` value
/// means the same thing on the local executor and on every cluster
/// backend (issues #715/#737). Bare numbers stay rejected: ambiguous
/// between seconds and LSF's minutes. Returns `None` for anything else —
/// callers warn and fail loudly rather than guess.
#[must_use]
pub fn parse_walltime_secs(s: &str) -> Option<u64> {
    let s = s.trim();
    if !s.contains(':') {
        return parse_duration_secs(s);
    }
    let (days, hms) = match s.split_once('-') {
        Some((d, rest)) => (d.parse::<u64>().ok()?, rest),
        None => (0, s),
    };
    let parts: Vec<&str> = hms.split(':').collect();
    if parts.len() != 3 {
        // `HH:MM` / `MM:SS` are ambiguous (LSF reads `[HH:]MM`, sacct
        // reads `MM:SS`) — require the explicit suffix form instead.
        return None;
    }
    let hours: u64 = parts[0].parse().ok()?;
    let minutes: u64 = parts[1].parse().ok()?;
    let secs: u64 = parts[2].parse().ok()?;
    if minutes > 59 || secs > 59 {
        return None;
    }
    days.checked_mul(86400)?
        .checked_add(hours.checked_mul(3600)?)?
        .checked_add(minutes.checked_mul(60)?)?
        .checked_add(secs)
}

/// GPU resource specification with detailed hardware requirements.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct GpuSpec {
    /// Number of GPUs required.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_zero")]
    pub count: u32,
    /// GPU model constraint (e.g., "A100", "V100", "RTX3090").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Minimum GPU memory in GB (e.g., 40 for A100-40GB).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_gb: Option<u32>,
    /// Minimum compute capability (e.g., "7.0" for V100).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compute_capability: Option<String>,
}

/// Hints for resource estimation when exact requirements are unknown.
///
/// Allows workflow authors to provide scaling factors and size estimates
/// that the scheduler can use to dynamically allocate resources.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ResourceHint {
    /// Estimated input size category: "small" (<1GB), "medium" (1-100GB), "large" (>100GB).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_size: Option<String>,
    /// Memory scaling factor relative to input size (e.g., 2.0 means 2x input size).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_scale: Option<f64>,
    /// Estimated runtime category: "fast" (<10min), "medium" (10min-1h), "slow" (>1h).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    /// Whether this step is I/O bound (true) or CPU bound (false).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub io_bound: Option<bool>,
}

/// Resource requirements for a rule execution.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Resources {
    /// Number of CPU threads.
    #[serde(default = "default_threads")]
    #[serde(skip_serializing_if = "is_default_threads")]
    pub threads: u32,

    /// Memory requirement (e.g., "8G", "16G").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,

    /// GPU requirement (number of GPUs).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<u32>,

    /// Detailed GPU specification (alternative to simple `gpu` count).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_spec: Option<GpuSpec>,

    /// Disk space requirement (e.g., "100G").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk: Option<String>,

    /// Wall-time limit (e.g., "24h", "30m").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_limit: Option<String>,

    /// Partition or queue name to submit this job to.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partition: Option<String>,

    /// Resource group consumption (e.g., {"db_connection": 1}).
    #[serde(default)]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub groups: HashMap<String, u32>,

    /// Whether to pin execution to a specific NUMA node.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub numa_pin: bool,

    /// Explicit NUMA node ID to bind to (e.g., 0, 1).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numa_node: Option<u32>,
}

fn default_threads() -> u32 {
    1
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_true(b: &bool) -> bool {
    *b
}

/// `required` defaults to true: only `required = false` (best-effort) rules
/// are exempt from failing the run (issue #99 B2).
fn default_required() -> bool {
    true
}

fn is_zero<T>(n: &T) -> bool
where
    T: Default + PartialEq,
{
    *n == T::default()
}

fn is_default_threads(n: &u32) -> bool {
    *n == 1
}

fn is_resources_default(r: &Resources) -> bool {
    *r == Resources::default()
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            threads: 1,
            memory: None,
            gpu: None,
            gpu_spec: None,
            disk: None,
            time_limit: None,
            partition: None,
            groups: HashMap::new(),
            numa_pin: false,
            numa_node: None,
        }
    }
}

impl Resources {
    /// GPU cards this rule requests, for advisories that must not miss a
    /// declaration (lint W044, the local-executor warning, the Tencent Batch
    /// omission warning) and for the local scheduler's capacity pool
    /// (issue #1486 D1): the maximum of `gpu` and `gpu_spec.count`.
    ///
    /// `0` means "no GPUs requested": an absent field, an explicit `gpu = 0`
    /// alongside no spec, or a `gpu_spec` whose `count` is 0. The maximum of
    /// the two declarations is used so a warning fires whenever either field
    /// asks for a GPU; the scheduler directive renderers keep their own
    /// precedence because `gpu_spec` also carries model/memory constraints.
    /// `gpu_spec` is an alternative spelling of the same requirement, not an
    /// additional allocation, so a rule declaring `gpu = 2` and
    /// `gpu_spec.count = 1` demands two GPUs, never three.
    #[must_use]
    pub fn requested_gpu_count(&self) -> u32 {
        self.gpu
            .unwrap_or(0)
            .max(self.gpu_spec.as_ref().map_or(0, |spec| spec.count))
    }
}

/// Environment specification for a rule.
///
/// Each rule can optionally declare the software environment it should run in.
/// Multiple environment types are supported.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct EnvironmentSpec {
    /// Conda environment YAML file path.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conda: Option<String>,

    /// Mamba / micromamba environment YAML file path.
    ///
    /// Uses the same YAML format as conda. Auto-detects mamba, micromamba,
    /// or conda as the underlying binary at runtime.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mamba: Option<String>,

    /// Pixi environment specification.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixi: Option<String>,

    /// Docker image reference (e.g., "biocontainers/bwa:0.7.17").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker: Option<String>,

    /// GPU devices to pass through to docker — `--gpus <value>` (e.g.
    /// `"all"`, `"0"`, `"device=0,1"`). Requires nvidia-container-toolkit
    /// on the host. Validated to require a docker image (singularity
    /// `--nv` is not implemented; a bare `gpus` on any other backend is
    /// an error).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpus: Option<String>,

    /// Singularity/Apptainer image reference.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub singularity: Option<String>,

    /// Python venv path or requirements file.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub venv: Option<String>,

    /// HPC software modules to load (e.g., ["gcc/11.2", "cuda/11.7"]).
    /// Also accepts a comma-separated string ("gcc/11.2,cuda/11.7").
    #[serde(default, deserialize_with = "deserialize_modules")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<String>,

    /// Optional project-local prefix for the conda environment.
    ///
    /// When set, `conda env create -p <prefix>` is used instead of the
    /// default name-based (`-n`) install to the system conda directory.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conda_prefix: Option<String>,

    /// Optional project-local prefix for the mamba environment.
    ///
    /// When set, `mamba env create -p <prefix>` is used instead of the
    /// default name-based (`-n`) install.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mamba_prefix: Option<String>,

    /// Optional custom requirements file path for Python venv.
    ///
    /// Defaults to `requirements.txt` in the working directory.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub venv_requirements: Option<String>,

    /// Explicit backend priority order for a spec that declares more than one
    /// runnable backend (issue #1605).
    ///
    /// Entries are backend names from [`EnvironmentSpec::BACKEND_NAMES`]:
    /// `mamba`, `conda`, `pixi`, `docker`, `singularity`, `venv`, `modules`,
    /// `system`. When non-empty, only backends named here are eligible and
    /// they are tried in this order; an entry naming a backend the spec does
    /// not declare is skipped (declared backends not listed are ineligible).
    /// A spec declaring more than one backend without `prefer` is a
    /// validation error (`E026`) because the legacy source-order pick would
    /// silently drop the others.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prefer: Vec<String>,
}

impl EnvironmentSpec {
    /// Every backend name accepted in `prefer` and by the operator override
    /// (`OXO_FLOW_ENV_PREFER` / `[cluster] environment_prefer`), in the
    /// legacy dispatch order. Includes `system`, which is always available
    /// and runs the command on the host shell.
    pub const BACKEND_NAMES: &'static [&'static str] = &[
        "mamba",
        "conda",
        "pixi",
        "docker",
        "singularity",
        "venv",
        "modules",
        "system",
    ];

    /// Validate the `prefer` list on its own: every entry must be a known
    /// backend name and no name may repeat.
    pub fn validate_prefer(&self) -> crate::error::Result<()> {
        validate_prefer_list(&self.prefer)
    }

    /// The backends this spec declares, in the legacy dispatch order
    /// (`mamba` → `conda` → `pixi` → `docker` → `singularity` → `venv` →
    /// `modules`), never including the implicit `system` fallback.
    #[must_use]
    pub fn declared_backends(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.mamba.is_some() {
            out.push("mamba");
        }
        if self.conda.is_some() {
            out.push("conda");
        }
        if self.pixi.is_some() {
            out.push("pixi");
        }
        if self.docker.is_some() {
            out.push("docker");
        }
        if self.singularity.is_some() {
            out.push("singularity");
        }
        if self.venv.is_some() {
            out.push("venv");
        }
        if !self.modules.is_empty() {
            out.push("modules");
        }
        out
    }

    /// Candidate backend order for this spec under an optional operator
    /// override (issue #1605).
    ///
    /// - With a non-empty operator override (`OXO_FLOW_ENV_PREFER` or, on
    ///   cluster runs, `[cluster] environment_prefer`), the override
    ///   REPLACES the workflow's `prefer` and restricts eligibility: only
    ///   declared backends named in the override are candidates, in the
    ///   override's order. A `system` entry is always eligible (it needs no
    ///   declaration). If the override names no eligible backend at all the
    ///   list is empty — callers must fail closed.
    /// - Without an override, a non-empty `prefer` yields the declared
    ///   backends named in it, in `prefer` order; a `prefer` entry the spec
    ///   does not declare is skipped, except `system` which is always
    ///   eligible (an author opt-in to the host-shell fallback).
    /// - A spec declaring no backend yields `["system"]` (the host shell).
    /// - A spec declaring exactly one backend without `prefer` yields that
    ///   backend (single-backend rules never fall back).
    /// - A spec declaring several backends without `prefer` yields them in
    ///   the legacy dispatch order; validation (`E026`) rejects that shape
    ///   at every public entry point, and this deterministic order keeps
    ///   offline/static callers (reports, lockfiles) coherent.
    #[must_use]
    pub fn candidate_backends(&self, operator_override: Option<&[String]>) -> Vec<&'static str> {
        let declared = self.declared_backends();
        if let Some(over) = operator_override.filter(|o| !o.is_empty()) {
            let mut out = Vec::new();
            for name in over {
                if (*name == "system" || declared.iter().any(|d| d == name))
                    && let Some(known) = Self::BACKEND_NAMES.iter().find(|b| **b == name)
                    && !out.contains(known)
                {
                    out.push(*known);
                }
            }
            return out;
        }
        if !self.prefer.is_empty() {
            let mut out = Vec::new();
            for name in &self.prefer {
                let known = if name == "system" {
                    Self::BACKEND_NAMES.iter().find(|b| **b == "system")
                } else {
                    Self::BACKEND_NAMES
                        .iter()
                        .find(|b| **b == name.as_str() && declared.contains(b))
                };
                if let Some(known) = known
                    && !out.contains(known)
                {
                    out.push(*known);
                }
            }
            return out;
        }
        if declared.is_empty() {
            return vec!["system"];
        }
        declared
    }

    /// The single backend a static/offline context should attribute this
    /// spec to: the first candidate under `candidate_backends` with an
    /// optional operator override, falling back to the spec's first
    /// declared backend (or `system`). Offline callers (reports, lockfiles,
    /// version provenance) use this when no host-availability resolver is
    /// at hand; it agrees with the resolver's preference order for
    /// single-backend and `prefer`-ordered specs.
    #[must_use]
    pub fn selected_backend_offline(&self, operator_override: Option<&[String]>) -> &'static str {
        self.candidate_backends(operator_override)
            .first()
            .copied()
            .or_else(|| self.declared_backends().first().copied())
            .unwrap_or("system")
    }

    /// Validate that the backend specification is unambiguous: `prefer`
    /// entries must be known and unique, and a spec declaring more than one
    /// runnable backend must carry a non-empty `prefer` (issue #1605,
    /// diagnostic `E026`). Returns the diagnostic message (problem only) and
    /// the suggested fix when it fails — renderers append the suggestion once
    /// (issue #1842).
    pub fn backend_conflict_message(&self) -> Option<(String, String)> {
        // A modules combination has its own dedicated diagnostic; do not
        // additionally suggest `prefer` for it.
        if self.modules_conflict_message().is_some() {
            return None;
        }
        let declared = self.declared_backends();
        if declared.len() > 1 && self.prefer.is_empty() {
            let list = declared.join(", ");
            let suggestion = format!(
                "add `prefer = [\"{}\"]` naming the backends in priority order, or declare a single backend",
                declared.join("\", \"")
            );
            return Some((
                format!(
                    "environment declares multiple backends ({list}) without an explicit `prefer` order — the engine must not silently pick one by source order"
                ),
                suggestion,
            ));
        }
        // Issue #1605: a `prefer` list that names no declared backend (and
        // not `system`) would select nothing at run time; reject it at
        // validation time so `validate` and `run` agree.
        if !self.prefer.is_empty() && self.candidate_backends(None).is_empty() {
            let declared_list = if declared.is_empty() {
                "none".to_string()
            } else {
                declared.join(", ")
            };
            let suggestion = format!(
                "name a backend the environment declares ({declared_list}) or `system` in `prefer`, or remove `prefer`"
            );
            return Some((
                format!(
                    "`prefer = [{}]` names no backend this rule declares ({declared_list}) — no backend can be selected",
                    self.prefer.join(", ")
                ),
                suggestion,
            ));
        }
        None
    }

    /// Message for a spec that combines HPC `modules` with another backend
    /// (issue #1605: checked statically by `validate`/plan-time gates and at
    /// every resolver entry point, independent of `prefer`).
    #[must_use]
    pub fn modules_conflict_message(&self) -> Option<String> {
        if self.modules.is_empty() {
            return None;
        }
        let others: Vec<&str> = self
            .declared_backends()
            .into_iter()
            .filter(|b| *b != "modules")
            .collect();
        if others.is_empty() {
            return None;
        }
        Some(format!(
            "environment.modules is combined with {} — oxo-flow runs one environment backend per \
             rule and would silently drop the module loads. Split them across rules, or load the \
             modules inside the rule's own shell.",
            others.join(" + ")
        ))
    }

    /// Validates the GPU-passthrough field: `gpus` currently maps only to
    /// docker's `--gpus` (singularity `--nv` is not implemented yet). Any
    /// other backend would silently ignore the flag, so it is a
    /// validation error instead.
    pub fn validate_gpus(&self) -> crate::error::Result<()> {
        if self.gpus.is_some() && self.docker.is_none() {
            return Err(crate::error::OxoFlowError::Validation {
                message: "environment declares 'gpus' but no docker image — GPU passthrough currently maps only to docker's --gpus (singularity --nv is not implemented)".to_string(),
                rule: None,
                suggestion: Some(
                    "add `docker = \"<image>\"` (nvidia-container-toolkit required on the host)"
                        .to_string(),
                ),
            });
        }
        // Issue #1605: GPU passthrough is docker-only; a `prefer` order whose
        // effective static selection is another backend would silently drop
        // `gpus` (e.g. conda + docker with conda preferred). Fail validation
        // instead of weakening the request silently.
        if self.gpus.is_some() && !self.prefer.is_empty() {
            let selected = self.selected_backend_offline(None);
            if selected != "docker" {
                return Err(crate::error::OxoFlowError::Validation {
                    message: format!(
                        "environment declares 'gpus' but `prefer` selects backend '{selected}', \
                         not docker — GPU passthrough currently maps only to docker's --gpus"
                    ),
                    rule: None,
                    suggestion: Some("put `docker` first in `prefer` or remove `gpus`".to_string()),
                });
            }
        }
        Ok(())
    }

    /// Resolves path-backed environment fields against a root directory.
    ///
    /// Relative `conda`, `mamba`, `pixi`, and `venv_requirements` specs are
    /// joined onto `base_dir` when `base_dir` is set and the spec is not
    /// already absolute (issue #427): the engine documents the workflow
    /// file's directory as the single resolution base for relative paths,
    /// but rule execution runs with cwd = workdir, so every file-backed
    /// spec must be made valid from the execution cwd before the backend
    /// reads or hashes it. Absolute specs and `base_dir = None` pass
    /// through unchanged.
    ///
    /// The default requirements file (`venv` set, `venv_requirements`
    /// unset) is materialized against `base_dir` too: the venv backend
    /// decides at setup time whether to run `pip install`, and both that
    /// decision and the cache-key content hash must see the same file the
    /// shell would (execution cwd = workdir, which is not the process cwd).
    /// Without a base (tests, callers that never resolved) the default
    /// stays unset and the backend keeps the legacy relative command.
    ///
    /// Deliberately NOT resolved here:
    /// - `venv`: the spec may name a workdir-created artifact, and the
    ///   venv backend's teardown guard rejects absolute/`..` paths —
    ///   keeping it raw preserves both semantics;
    /// - `conda_prefix` / `mamba_prefix`: prefix roots point at an
    ///   environment store outside the workflow tree, not at a
    ///   workflow-shipped file;
    /// - container / module references, which are not paths.
    ///
    /// `conda` / `mamba` are joined ONLY when the RAW spec is genuinely
    /// file-backed ([`Self::spec_is_file_backed`]) and local
    /// ([`Self::spec_is_remote`]): a bare environment name (`base`), an
    /// inline package list, or a remote definition is not a workflow-relative
    /// file and must reach the backend verbatim. Joining those turned
    /// `base` into `<wfdir>/base` and a URL into `<wfdir>/https:/...`
    /// (round-2 B2).
    #[must_use]
    pub fn resolve_relative_paths(&self, base_dir: Option<&std::path::Path>) -> EnvironmentSpec {
        let resolve = |field: Option<&String>| -> Option<String> {
            field.map(|spec| match base_dir {
                Some(base) if !std::path::Path::new(spec).is_absolute() => {
                    base.join(spec).to_string_lossy().into_owned()
                }
                _ => spec.clone(),
            })
        };
        let resolve_file_backed = |field: Option<&String>| -> Option<String> {
            field.map(|spec| match base_dir {
                Some(base)
                    if !std::path::Path::new(spec).is_absolute()
                        && EnvironmentSpec::spec_is_file_backed(spec)
                        && !EnvironmentSpec::spec_is_remote(spec) =>
                {
                    base.join(spec).to_string_lossy().into_owned()
                }
                _ => spec.clone(),
            })
        };
        let venv_requirements = match (&self.venv, &self.venv_requirements) {
            (Some(_), None) => {
                base_dir.map(|base| base.join("requirements.txt").to_string_lossy().into_owned())
            }
            _ => resolve(self.venv_requirements.as_ref()),
        };
        EnvironmentSpec {
            conda: resolve_file_backed(self.conda.as_ref()),
            mamba: resolve_file_backed(self.mamba.as_ref()),
            pixi: resolve(self.pixi.as_ref()),
            venv_requirements,
            ..self.clone()
        }
    }

    /// Returns `true` if no environment is specified.
    pub fn is_empty(&self) -> bool {
        self.conda.is_none()
            && self.mamba.is_none()
            && self.pixi.is_none()
            && self.docker.is_none()
            && self.singularity.is_none()
            && self.venv.is_none()
            && self.modules.is_empty()
            // Issue #1605: a spec carrying only `prefer` is not an empty
            // (system) environment — treating it as one silently skipped
            // setup/preflight and ran the rule on the host shell.
            && self.prefer.is_empty()
    }

    /// Returns the legacy first-declared backend name.
    ///
    /// This chain is the pre-#1605 source-order view and ignores `prefer`
    /// and operator preferences. Callers that attribute or shape a rule's
    /// environment should use
    /// [`Self::selected_backend_offline`] (static `prefer`-aware selection)
    /// or the resolver's selection (host capability + operator preference).
    pub fn kind(&self) -> &str {
        if self.mamba.is_some() {
            "mamba"
        } else if self.conda.is_some() {
            "conda"
        } else if self.pixi.is_some() {
            "pixi"
        } else if self.docker.is_some() {
            "docker"
        } else if self.singularity.is_some() {
            "singularity"
        } else if self.venv.is_some() {
            "venv"
        } else if !self.modules.is_empty() {
            "modules"
        } else {
            "system"
        }
    }

    /// Whether this spec runs the rule through a local container runtime
    /// the engine invokes as a host binary (`docker run`, `apptainer
    /// exec`). Only such rules need the container-daemon ambient variables
    /// re-admitted into their cleared rule shell (issue #1173, RB-15
    /// residual); a podman backend is not wired, so it is not included.
    #[must_use]
    pub fn is_container_runtime(&self) -> bool {
        // Issue #1605: follow the spec's `prefer` order, not the legacy
        // first-declared field. (Operator overrides are host-level and are
        // applied by the resolver paths that have one.)
        matches!(
            self.selected_backend_offline(None),
            "docker" | "singularity"
        )
    }

    /// Parse a `conda`/`mamba` spec as an inline package list.
    ///
    /// The AI-facing form — `conda = "bioconda::fastp=0.23.4 bioconda::samtools=1.24"`
    /// (whitespace-, comma-, or semicolon-joined, channel-qualified) — is
    /// what the generation prompt mandates and what models naturally write.
    /// Each token must match a strict package charset; anything else (a YAML
    /// path, a lockfile, a typo) yields `None` and the spec keeps its
    /// path-tier handling.
    ///
    /// Two argv-safety rules beyond the charset, because the backend renders
    /// the tokens as separate `conda create` arguments:
    /// - a token may not start with `-` (no conda-CLI flag injection such as
    ///   `--override-channels -c <attacker>`);
    /// - `;` is a JOINER here, not a shell metacharacter — it is split on
    ///   before validation, so shell chaining can never survive the parse.
    ///
    /// Returns `Some(tokens)` only when at least one token is
    /// channel-qualified (`contains "::"`), so ordinary filesystem paths
    /// never misparse as package lists.
    #[must_use]
    pub fn inline_conda_packages(spec: &str) -> Option<Vec<String>> {
        const PKG_CHARS: &str =
            "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._:+/=-";
        let tokens: Vec<String> = spec
            .split([' ', ',', ';', '\t'])
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(String::from)
            .collect();
        if tokens.is_empty() || !tokens.iter().any(|t| t.contains("::")) {
            return None;
        }
        if tokens
            .iter()
            .all(|t| !t.starts_with('-') && t.chars().all(|c| PKG_CHARS.contains(c)))
        {
            Some(tokens)
        } else {
            None
        }
    }

    /// True when a conda/mamba spec looks like a repository file (has a
    /// directory component or a YAML extension) rather than a bare env name
    /// or an inline package list.
    ///
    /// Single source for the deep-check (D002) and `versions.yml` static
    /// classifiers: both must draw the same line or a spec can be reported
    /// as "file-backed" by one surface and "bare env name" by the other.
    #[must_use]
    pub fn spec_is_file_backed(spec: &str) -> bool {
        spec.contains('/') || spec.ends_with(".yaml") || spec.ends_with(".yml")
    }

    /// True when a spec is a remote URL (`scheme://…`) the backend fetches
    /// itself (conda accepts remote environment definitions).
    ///
    /// Remote specs are not local files: they must never be joined against
    /// the workflow directory or stat-checked there. One definition shared
    /// by [`Self::resolve_relative_paths`] and the conda file gate in
    /// [`crate::environment`] (round-2 B2), so classification cannot drift.
    #[must_use]
    pub fn spec_is_remote(spec: &str) -> bool {
        spec.split_once("://").is_some_and(|(scheme, _)| {
            !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        })
    }

    /// Convenience wrapper: the inline package list for THIS spec's `conda`
    /// field, used by the conda backend's direct-create path and by the
    /// validator's package-list-aware shell-risk scan.
    #[must_use]
    pub fn conda_packages(&self) -> Option<Vec<String>> {
        self.conda.as_deref().and_then(Self::inline_conda_packages)
    }

    /// Returns the first shell-unsafe character in this environment spec,
    /// tagged with the offending field name.
    ///
    /// Every field here is interpolated into a rendered shell line
    /// (`docker run <spec>`, `conda run -p <path>`, `module load <m>`),
    /// so shell metacharacters would let a workflow author — or a pulled
    /// third-party bundle — execute arbitrary commands on the host.
    ///
    /// Two tiers:
    /// - reference fields (`docker`, `singularity`, `modules`) never
    ///   legitimately contain anything outside the OCI/singularity
    ///   reference grammar, so any shell-active character is rejected;
    /// - path fields (`conda`, `mamba`, `pixi`, `venv`, prefixes) keep
    ///   `~`, `$VAR`, and `{config.*}` placeholder semantics, so only the
    ///   hard injection set and whitespace are rejected (unquoted spaces
    ///   never worked in these paths — failing loudly beats silent
    ///   misbehavior).
    ///
    /// The rendered wrappers additionally quote the reference fields as
    /// defense in depth (issue: host RCE via `environment.docker`).
    #[must_use]
    pub fn shell_risk(&self) -> Option<(&'static str, char)> {
        /// Shell-active in every context; never legitimate in any of these
        /// fields. Whitespace is included: unquoted it splits arguments,
        /// and no wrapper quotes path fields (that would break `~`/`$VAR`).
        /// `$` alone stays legal for path fields (`$HOME/envs/x.yml`) —
        /// every expansion form that could inject (`$(...)`, backticks)
        /// is already in this set.
        const HARD: &[char] = &[
            ';', '&', '|', '`', '(', ')', '<', '>', '\'', '"', '\\', ' ', '\t', '\n', '\r',
        ];
        /// Additional characters that are invalid inside image references
        /// and module names but fine inside filesystem paths.
        const REF_ONLY: &[char] = &['$', '{', '}', '~', '*', '?', '[', ']', '!', '#', ','];
        let scan = |field: &'static str, value: &str, refs: bool| {
            value.chars().find_map(|c| {
                (HARD.contains(&c) || c.is_control() || (refs && REF_ONLY.contains(&c)))
                    .then_some((field, c))
            })
        };
        let refs = [
            self.docker.as_deref().map(|v| ("docker", v)),
            // A singularity spec with a URI scheme is a pure image
            // reference; a bare value is a local SIF path, which follows
            // path-tier rules (`~/images/tool.sif` is legitimate).
            self.singularity
                .as_deref()
                .filter(|v| v.contains("://"))
                .map(|v| ("singularity", v)),
        ]
        .into_iter()
        .flatten()
        .find_map(|(field, value)| scan(field, value, true));
        refs.or_else(|| self.modules.iter().find_map(|m| scan("modules", m, true)))
            .or_else(|| {
                // A validated inline package list skips the path-tier scan
                // entirely: every token already passed the strict package
                // charset (an ALLOWLIST — strictly tighter than the
                // metacharacter blacklist), and the conda backend renders
                // the tokens as separate argv items. Anything that fails
                // the parse keeps the plain path-tier rules.
                let conda_scan = match self.conda_packages() {
                    Some(_) => None,
                    None => self.conda.as_deref().map(|v| ("conda", v)),
                };
                let mamba_scan = match self.mamba.as_deref().and_then(Self::inline_conda_packages) {
                    Some(_) => None,
                    None => self.mamba.as_deref().map(|v| ("mamba", v)),
                };
                [
                    conda_scan,
                    mamba_scan,
                    self.pixi.as_deref().map(|v| ("pixi", v)),
                    self.venv.as_deref().map(|v| ("venv", v)),
                    self.conda_prefix.as_deref().map(|v| ("conda_prefix", v)),
                    self.mamba_prefix.as_deref().map(|v| ("mamba_prefix", v)),
                    self.venv_requirements
                        .as_deref()
                        .map(|v| ("venv_requirements", v)),
                ]
                .into_iter()
                .flatten()
                .find_map(|(field, value)| scan(field, value, false))
            })
    }

    /// Every set environment field as an ordered `(field, text)` pair —
    /// the single enumeration shared by `{config.*}` expansion, the E005
    /// undefined-config scan, and the config reference graph, so the three
    /// cannot drift on which spec strings they cover.
    #[must_use]
    pub fn config_ref_fields(&self) -> Vec<(&'static str, &str)> {
        let mut fields: Vec<(&'static str, &str)> = Vec::new();
        for (name, value) in [
            ("conda", self.conda.as_deref()),
            ("mamba", self.mamba.as_deref()),
            ("pixi", self.pixi.as_deref()),
            ("docker", self.docker.as_deref()),
            ("gpus", self.gpus.as_deref()),
            ("singularity", self.singularity.as_deref()),
            ("venv", self.venv.as_deref()),
            ("conda_prefix", self.conda_prefix.as_deref()),
            ("mamba_prefix", self.mamba_prefix.as_deref()),
            ("venv_requirements", self.venv_requirements.as_deref()),
        ] {
            if let Some(text) = value {
                fields.push((name, text));
            }
        }
        for module in &self.modules {
            fields.push(("modules", module.as_str()));
        }
        for backend in &self.prefer {
            fields.push(("prefer", backend.as_str()));
        }
        fields
    }

    /// Expand `{config.<key>}` placeholders in every string field of this
    /// environment spec (issue #1718). Returns a new spec; the receiver is
    /// never mutated. Raw templates live on `[env_groups]` / `[defaults]
    /// environment` (and on inline `rule.environment` until `apply_defaults`
    /// materializes the expanded result), so overrides and profiles — merged
    /// before `apply_defaults` — re-expand against the final `[config]`
    /// table. Expansion uses the same config placeholder map + fixed-point
    /// loop as every other `{config.*}` site (`expand_config_vars_in_path`).
    #[must_use]
    pub fn expand_config_placeholders(
        &self,
        config: &HashMap<String, toml::Value>,
    ) -> EnvironmentSpec {
        if self
            .config_ref_fields()
            .iter()
            .all(|(_, text)| !text.contains("{config."))
        {
            return self.clone();
        }
        let expand = |value: &str| crate::config::expand_config_vars_in_path(value, config);
        EnvironmentSpec {
            conda: self.conda.as_deref().map(expand),
            mamba: self.mamba.as_deref().map(expand),
            pixi: self.pixi.as_deref().map(expand),
            docker: self.docker.as_deref().map(expand),
            gpus: self.gpus.as_deref().map(expand),
            singularity: self.singularity.as_deref().map(expand),
            venv: self.venv.as_deref().map(expand),
            modules: self.modules.iter().map(|m| expand(m)).collect(),
            conda_prefix: self.conda_prefix.as_deref().map(expand),
            mamba_prefix: self.mamba_prefix.as_deref().map(expand),
            venv_requirements: self.venv_requirements.as_deref().map(expand),
            prefer: self.prefer.iter().map(|p| expand(p)).collect(),
        }
    }
}

/// Scatter configuration for fan-out parallel execution.
///
/// Distributes a rule across multiple values of a variable, executing
/// one instance per element. The gather step collects the outputs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScatterConfig {
    /// The variable to scatter over (e.g., "sample", "chromosome").
    pub variable: String,

    /// The values to scatter across.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,

    /// Reference to a config variable for values (e.g., "config.samples").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values_from: Option<String>,

    /// Optional gather rule name that collects scattered outputs.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gather: Option<String>,
}

/// Transform operator: unified scatter-gather in a single rule.
///
/// Combines split → map → combine into one declarative unit,
/// similar to dplyr's `group_by() %>% summarize()` or pandas' `groupby().apply()`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TransformConfig {
    /// How to split/partition the data.
    pub split: SplitConfig,

    /// Processing command for each partition (map phase).
    pub map: String,

    /// How to combine/aggregate results (optional).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub combine: Option<CombineConfig>,

    /// Delete temporary chunk files after combine (default: false).
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub cleanup: bool,
}

/// Split configuration for partitioning data.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SplitConfig {
    /// Partition variable name (e.g., "chr", "sample", "chunk").
    ///
    /// Deserialization defaults to an empty string so a missing field is
    /// reported with the rule name by validate (E023) and the expansion
    /// gate instead of a bare serde "missing field" parse error
    /// (issue #1153 WF-02).
    #[serde(default)]
    pub by: String,

    /// Direct list of values to split over.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,

    /// Reference to a config variable for values (e.g., "config.chromosomes").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values_from: Option<String>,

    /// Split into N chunks (numeric split).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<String>,

    /// Split by file glob pattern.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glob: Option<String>,
}

/// Combine configuration for merging/aggregating results.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CombineConfig {
    /// Shell command for combining (simple form).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,

    /// Whether to aggregate results (e.g., concat, json_merge).
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub aggregate: bool,

    /// Aggregation method: "concat", "json_merge".
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,

    /// Header line for aggregated output (e.g., "sample,coverage").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
}

/// Configuration for expanding input file patterns via a Cartesian product.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExpandConfig {
    /// The pattern to expand (e.g., "raw/{sample}.fastq").
    pub pattern: String,

    /// Map of variable names to config references or literal lists.
    /// E.g., "sample" => "config.samples"
    #[serde(default)]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub variables: HashMap<String, String>,
}

/// Per-sample multi-file grouping (issue #227 item 3 — the groupTuple
/// pattern): N files of one sample fan into ONE per-sample instance whose
/// `{input}` renders all of them.
///
/// At plan time the engine walks the workflow root, matches `pattern`
/// (a path glob with `{wildcard}` placeholders, `{config.x}`-expandable),
/// and groups the matched files by the `group_by` wildcard's value. One
/// instance is created per distinct group key; the instance's `{input}`
/// is the group's files space-joined (sorted, stable order); its wildcard
/// map binds the group key plus the first occurrence of every other
/// pattern wildcard (so `{output}` etc. resolve); the full per-group
/// value lists are exposed as `{input_group.<wildcard>}` (space-joined)
/// for shells that need them. A key matching zero files is simply not
/// instantiated — nothing to run.
///
/// The discovered files are plan-time-known literal paths, so exact-match
/// DAG edge inference to producer outputs works (the win over the
/// dir/glob convention). `input` and `input_groups` may coexist: the
/// declared inputs append after the group files.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InputGroupConfig {
    /// Path glob with `{wildcard}` placeholders, relative to the workflow
    /// root. Every wildcard except `group_by` may vary within a group.
    pub pattern: String,

    /// Wildcard that keys instances: one instance per distinct value.
    pub group_by: String,

    /// Other pattern wildcards whose FIRST occurrence is bound into the
    /// instance's wildcard map (usable in `{output}` and shells). When
    /// omitted, every other pattern wildcard is bound; wildcards not
    /// listed here are only reachable as `{input_group.<wildcard>}` lists.
    /// Accepts a single wildcard name (`keep = "lane"`) or a list.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "deserialize_keep_wildcards")]
    pub keep: Option<Vec<String>>,
}

/// Deserialize `keep` from either a single wildcard name or a list.
fn deserialize_keep_wildcards<'de, D>(de: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct KeepVisitor;
    impl<'de> serde::de::Visitor<'de> for KeepVisitor {
        type Value = Option<Vec<String>>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a wildcard name or a list of wildcard names")
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D2>(self, de: D2) -> Result<Self::Value, D2::Error>
        where
            D2: serde::Deserializer<'de>,
        {
            // The present value: unwrap the Option wrapper, then accept a
            // single name or a list of names.
            struct KeepInner;
            impl<'de> serde::de::Visitor<'de> for KeepInner {
                type Value = Vec<String>;

                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("a wildcard name or a list of wildcard names")
                }

                fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                    Ok(vec![v.to_string()])
                }

                fn visit_seq<A: serde::de::SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> Result<Self::Value, A::Error> {
                    let mut out = Vec::new();
                    while let Some(v) = seq.next_element::<String>()? {
                        out.push(v);
                    }
                    Ok(out)
                }
            }
            Ok(Some(de.deserialize_any(KeepInner)?))
        }
    }
    de.deserialize_option(KeepVisitor)
}

/// A collection of file patterns, which can be either a simple list or a named map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FilePatterns {
    /// List of file patterns (e.g., `["a.txt", "b.txt"]`).
    List(Vec<String>),
    /// Directory input with optional glob pattern.
    ///
    /// Tracks all files in directory for modification detection. Declared
    /// before the named map so `{ path = ..., pattern = ... }` reaches this
    /// variant — the old ordering made `Map` (any string→string table)
    /// swallow the table first and the directory form was unreachable from
    /// documented TOML (H-9).
    Dir {
        /// Directory path.
        path: String,
        /// Optional glob pattern to filter files (e.g., "*.fastq").
        #[serde(default)]
        pattern: Option<String>,
    },
    /// Named map of file patterns (e.g., `{ reads = "reads.fq" }`).
    Map(HashMap<String, String>),
}

impl Default for FilePatterns {
    fn default() -> Self {
        Self::List(Vec::new())
    }
}

/// Custom iterator over [`FilePatterns`] that avoids heap allocation.
///
/// Unlike the previous `Box<dyn Iterator>` implementation, this enum-based
/// iterator incurs no allocation when created.
pub enum FilePatternsIter<'a> {
    List(std::slice::Iter<'a, String>),
    Map(std::collections::hash_map::Values<'a, String, String>),
    Dir(std::slice::Iter<'a, String>),
}

impl<'a> Iterator for FilePatternsIter<'a> {
    type Item = &'a String;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::List(iter) => iter.next(),
            Self::Map(iter) => iter.next(),
            Self::Dir(iter) => iter.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::List(iter) => iter.size_hint(),
            Self::Map(iter) => iter.size_hint(),
            Self::Dir(iter) => iter.size_hint(),
        }
    }
}

impl FilePatterns {
    /// Returns true if the collection is empty.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::List(v) => v.is_empty(),
            Self::Map(m) => m.is_empty(),
            Self::Dir { .. } => false,
        }
    }

    /// Returns the number of patterns.
    pub fn len(&self) -> usize {
        match self {
            Self::List(v) => v.len(),
            Self::Map(m) => m.len(),
            Self::Dir { .. } => 1,
        }
    }

    /// Returns an iterator over all patterns as strings.
    pub fn iter(&self) -> FilePatternsIter<'_> {
        match self {
            Self::List(v) => FilePatternsIter::List(v.iter()),
            Self::Map(m) => FilePatternsIter::Map(m.values()),
            // For Dir, we need to use a static slice approach
            // This returns an iterator over a single-element slice
            Self::Dir { path, .. } => FilePatternsIter::List(std::slice::from_ref(path).iter()),
        }
    }

    /// Returns a list of all patterns as strings.
    ///
    /// Map-form patterns are ordered by key: `HashMap` iteration order is
    /// per-process random, so every order-sensitive consumer (`{output}` /
    /// `{input}` rendering, cache identities, display joins) would otherwise
    /// differ between runs. This matches [`Self::get_index`], which already
    /// indexes the sorted keys.
    pub fn to_vec(&self) -> Vec<String> {
        match self {
            Self::List(v) => v.clone(),
            Self::Map(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                keys.into_iter().map(|k| m[k].clone()).collect()
            }
            Self::Dir { path, .. } => vec![path.clone()],
        }
    }

    /// Join all patterns with a separator.
    pub fn join(&self, sep: &str) -> String {
        self.to_vec().join(sep)
    }

    /// Get a pattern by index (0-indexed).
    pub fn get_index(&self, index: usize) -> Option<&String> {
        match self {
            Self::List(v) => v.get(index),
            Self::Map(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                m.get(keys.get(index)? as &str)
            }
            Self::Dir { path, .. } => {
                if index == 0 {
                    Some(path)
                } else {
                    None
                }
            }
        }
    }
}

impl<'a> IntoIterator for &'a FilePatterns {
    type Item = &'a String;
    type IntoIter = FilePatternsIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl std::iter::FromIterator<String> for FilePatterns {
    fn from_iter<I: IntoIterator<Item = String>>(iter: I) -> Self {
        Self::List(iter.into_iter().collect())
    }
}

impl From<Vec<String>> for FilePatterns {
    fn from(v: Vec<String>) -> Self {
        Self::List(v)
    }
}

impl From<HashMap<String, String>> for FilePatterns {
    fn from(m: HashMap<String, String>) -> Self {
        Self::Map(m)
    }
}

impl From<&[&str]> for FilePatterns {
    fn from(v: &[&str]) -> Self {
        Self::List(v.iter().map(|s| s.to_string()).collect())
    }
}

impl std::hash::Hash for FilePatterns {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Self::List(v) => {
                0.hash(state);
                v.hash(state);
            }
            Self::Map(m) => {
                1.hash(state);
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                for k in keys {
                    k.hash(state);
                    m.get(k).hash(state);
                }
            }
            Self::Dir { path, pattern } => {
                2.hash(state);
                path.hash(state);
                pattern.hash(state);
            }
        }
    }
}

/// A single rule (step) in a workflow.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Rule {
    /// Unique name for this rule.
    pub name: String,

    /// Input file patterns (may contain wildcards like `{sample}`).
    /// Supports either a list `["a.txt"]` or a map `{ reads = "a.txt" }`.
    #[serde(default)]
    #[serde(skip_serializing_if = "FilePatterns::is_empty")]
    #[serde(serialize_with = "serialize_sorted_file_patterns")]
    pub input: FilePatterns,

    /// Expanded input file patterns via Cartesian product.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub expand_inputs: Vec<ExpandConfig>,

    /// Concrete input paths baked in by `materialize_expand_inputs`
    /// (issue #757): provenance for the appended literals, so the input
    /// manifest can tolerate a baked path that is absent by design —
    /// e.g. an aligner-gated producer skipped under the active config —
    /// without poisoning the whole snapshot. Entries dropped by the
    /// live-producer-aware when-skip filter (#882/#883, #931) stay here:
    /// an entry leaves `input` only when no live final-DAG instance
    /// declares it. Engine-internal: not a workflow authoring field.
    #[serde(default)]
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub expand_inputs_baked: std::collections::BTreeSet<String>,

    /// Per-sample multi-file grouping (groupTuple pattern, issue #227
    /// item 3): files discovered on disk are grouped by the `group_by`
    /// wildcard and each group fans into ONE instance whose `{input}`
    /// renders all of the group's files. Consumed by
    /// [`crate::config::WorkflowConfig::expand_wildcards`]; cleared on the generated
    /// instances so they never re-expand.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub input_groups: Vec<InputGroupConfig>,

    /// Output file patterns (may contain wildcards).
    /// Supports either a list `["a.txt"]` or a map `{ bam = "a.bam" }`.
    #[serde(default)]
    #[serde(skip_serializing_if = "FilePatterns::is_empty")]
    #[serde(serialize_with = "serialize_sorted_file_patterns")]
    pub output: FilePatterns,

    /// Runtime-discovered output declaration (issue #227 item 5): the
    /// files matching this pattern are enumerated by a filesystem scan
    /// AFTER this rule's instance completes, and downstream consumers
    /// that reference the pattern's wildcards are instantiated on the
    /// discovered domain and inserted into the remaining plan.
    /// Mutually exclusive with `output`; cannot be combined with
    /// `transform` (v1 exclusion). Consumers must be declared AFTER the
    /// producer (declaration-order constraint, warned otherwise).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_pattern: Option<String>,

    /// Delete the input (chunk) files after this rule succeeds.
    /// Engine-internal: set on transform combine rules when
    /// `transform.cleanup = true`. Not deserializable from TOML —
    /// deleting a rule's inputs must only come from the transform
    /// expansion, never from a user-set flag.
    #[serde(default, skip_deserializing)]
    #[serde(skip_serializing_if = "is_false")]
    pub cleanup_chunks: bool,

    /// Shell command template to execute.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,

    /// Script file to execute instead of a shell command.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,

    /// Number of threads (shorthand for resources.threads).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[deprecated(since = "0.4.0", note = "use resources.threads instead")]
    pub threads: Option<u32>,

    /// Memory requirement (shorthand for resources.memory).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[deprecated(since = "0.4.0", note = "use resources.memory instead")]
    pub memory: Option<String>,

    /// Full resource specification.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_resources_default")]
    pub resources: Resources,

    /// Environment specification for this rule.
    #[serde(default)]
    #[serde(skip_serializing_if = "EnvironmentSpec::is_empty")]
    pub environment: EnvironmentSpec,

    /// Reference to a named environment group defined in workflow config.
    ///
    /// When set, the environment is looked up from `workflow.env_groups[name]`
    /// instead of using the inline `environment` field.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_group: Option<String>,

    /// Log file path pattern.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,

    /// Benchmark file path pattern.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub benchmark: Option<String>,

    /// Rule parameters (arbitrary key-value pairs).
    #[serde(default)]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    #[serde(serialize_with = "serialize_sorted_toml_map")]
    pub params: HashMap<String, toml::Value>,

    /// Priority (higher = run first). Default is 0.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_zero")]
    pub priority: i32,

    /// Whether this is a target rule (should be built by default).
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub target: bool,

    /// How the rule treats missing inputs.
    ///
    /// - `false` (default): every declared input must exist (hard inputs).
    /// - `true`: the rule is skipped when ANY declared input is missing —
    ///   useful for optional analysis steps that may not apply to all samples.
    /// - `"any"`: the rule runs when AT LEAST ONE declared input exists and
    ///   is skipped only when none do — the alternative-input pattern, e.g.
    ///   a consumer that accepts whichever mapper/aligner wrote the file
    ///   (live: nf-core/eager's samtools_filter across bwa/bwamem/bt2/
    ///   circularmapper naming schemes).
    #[serde(default, skip_serializing_if = "optional_is_false")]
    pub optional: OptionalMode,

    /// Group label for grouping jobs on cluster execution.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,

    /// Optional description of what this rule does.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Report annotation rendered by the `rule-captions` section: inline
    /// caption text, or `{ file = "…", caption = "…" }` where `file` is a
    /// markdown/text file resolved relative to the workdir at render time.
    /// Text/markdown only — no figure embedding (see issue #281).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<RuleReport>,

    /// Conditional execution expression.
    ///
    /// The rule is only executed when this expression evaluates to true.
    /// Supports simple config-variable references (e.g., `config.enable_qc`)
    /// and file-existence checks.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,

    /// Temporary intermediate outputs: deleted after a fully successful run
    /// once every dependent rule is complete, with a tombstone recorded in
    /// the checkpoint so a future run can regenerate them (cascade-up).
    /// Leaf rules (no dependents) keep their outputs even when marked.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub temporary: bool,

    /// Run this rule's commands in a dedicated scratch directory.
    ///
    /// When true, the rule executes with its working directory set to a
    /// fresh `.oxo-flow/scratch/<rule>-<suffix>/` directory under the
    /// workflow directory, so tools that write fixed filenames never
    /// collide with files produced by other rules or by this rule's other
    /// instances. `{input}` (and `{log}`) render as absolute paths into
    /// the main workdir, while declared outputs keep their relative form
    /// and are moved back to the main workdir after execution. The scratch
    /// directory is removed on success and preserved on failure for
    /// debugging (the error message names its path).
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub scratch: bool,

    /// Declare this rule a deliberate single instance (issue #1078 F1).
    ///
    /// Without a sample-domain binding in `input`/`output` a rule runs
    /// exactly once. That is a legal pattern (a one-shot report, a QC over
    /// workflow-level metadata), but it is also indistinguishable from a
    /// forgotten sample binding — the failure mode where a per-sample rule
    /// runs once with literal brace tokens. `singleton = true` states the
    /// intent:
    ///
    /// - `lint` stops warning (W041) for an unbound `{meta.<column>}`;
    /// - the expansion pass does not infer a sample domain from a
    ///   `{meta.<column>}` reference alone;
    /// - a one-row metadata table still resolves `{meta.<column>}` as a
    ///   constant read.
    ///
    /// It does **not** soften the execution-time placeholder gate: a
    /// `{meta.<column>}` reference that survives rendering (no sample-like
    /// binding and more than one metadata row) is still fatal, as are
    /// `{sample}`/`{group}`/`{input…}` survivors — executing with the
    /// literal brace text is always a defect. Use `{config.<key>}` for a
    /// true workflow constant.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub singleton: bool,

    /// Scatter configuration for parallel execution across a variable.
    ///
    /// Fans out this rule into multiple parallel instances, one per element
    /// of the scatter variable.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scatter: Option<ScatterConfig>,

    /// Transform operator: unified scatter-gather in a single rule.
    ///
    /// Combines split → map → combine phases, similar to dplyr's
    /// `group_by() %>% summarize()` or pandas' `groupby().apply()`.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transform: Option<TransformConfig>,

    /// Scratch output files that are cleaned up only when the rule **fails**.
    ///
    /// # Failure-only cleanup
    ///
    /// `temp_output` entries are removed when the rule fails (issue #456):
    /// a failed attempt's stale partial files are deleted so they can never
    /// masquerade as fresh outputs on the next run. On success the files
    /// persist — on success they are (or accompany) the declared outputs,
    /// which downstream rules and freshness checks need on disk. To have
    /// intermediate files deleted after downstream rules complete on the
    /// success path, use `temporary = true` instead, which persists the
    /// declaration to a tombstone before deletion.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub temp_output: Vec<String>,

    /// Protected output files that must never be deleted or moved aside by
    /// engine-managed cleanup paths.
    ///
    /// # Enforcement
    ///
    /// Two paths honor this (issue #457):
    ///
    /// - **Failure invalidation** — when a rule fails after writing into a
    ///   pre-existing file, the engine normally moves that file aside to
    ///   `<name>.oxo-failed`. Protected paths are skipped entirely, left
    ///   exactly as the failed attempt left them.
    /// - **`oxo-flow clean`** — protected paths are excluded from deletion
    ///   with a `(protected — skipped)` diagnostic, even with `--force`.
    ///
    /// Three pattern forms are honored (issue #473): exact paths,
    /// `{wildcard}` patterns (`results/{sample}.bam` — expanded against the
    /// instance's wildcard values, or glob-matched by `clean`), and shell
    /// globs (`results/*.bam` — `*` does not cross `/`).
    ///
    /// Protection is advisory in the remaining sense: the rule's own
    /// command can still overwrite the file on a rerun. Use it to mark
    /// outputs that are expensive or impossible to regenerate and must
    /// survive failure cleanup.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub protected_output: Vec<String>,

    /// Dynamic input function name for runtime input resolution.
    ///
    /// When set, inputs are resolved at execution time by calling this
    /// function with the current wildcard values.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_function: Option<String>,

    /// Number of times to automatically retry this rule on failure.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_zero")]
    pub retries: u32,

    /// Tags for categorization and filtering (e.g., ["qc", "alignment", "variant-calling"]).
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,

    /// Mark specific inputs as "ancient" - these inputs never trigger re-execution
    /// even if they are newer than outputs.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ancient: Vec<String>,

    /// Whether this rule should always run locally (never submitted to cluster).
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub localrule: bool,

    /// Environment variables to inject before running this rule.
    #[serde(default)]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    #[serde(serialize_with = "serialize_sorted_string_map")]
    pub envvars: HashMap<String, String>,

    /// Whether this rule is a checkpoint that allows dynamic DAG modification.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub checkpoint: bool,

    /// Path (relative to the workdir, `{config.x}`-expanded) of the TOML
    /// manifest a checkpoint rule writes at runtime to declare re-entry
    /// values (issue #78 P3). Required when `checkpoint = true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_manifest: Option<String>,

    /// Whether this rule is required (pipeline fails if this rule fails).
    ///
    /// Defaults to true: rules fail the pipeline unless explicitly marked
    /// `required = false`, the best-effort/continue-on-error form (issue
    /// #99 B2) — its failure is recorded and blocks dependents, but the
    /// run still succeeds.
    #[serde(default = "default_required")]
    #[serde(skip_serializing_if = "is_true")]
    pub required: bool,

    /// Explicit rule-level dependencies (rule names that must complete first).
    ///
    /// Unlike file-based dependency inference, `depends_on` allows declaring
    /// ordering constraints that are not mediated by input/output patterns.
    /// This is useful for setup/teardown steps, database migrations, or
    /// environment initialization that other rules depend on logically.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,

    /// Name of a base rule to inherit settings from.
    ///
    /// When set, this rule inherits `threads`, `memory`, `resources`,
    /// `environment`, `tags`, `retries`, `retry_delay`, `group`, and
    /// `params` from the named rule. Fields explicitly set on this rule
    /// override the inherited values.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,

    /// Delay between retry attempts (e.g., "5s", "30s", "2m").
    ///
    /// When `retries > 0`, this specifies the wait time before each retry.
    /// Supports seconds ("10s"), minutes ("2m"), and hours ("1h").
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_delay: Option<String>,

    /// Shell command to execute before the main command.
    ///
    /// Useful for environment initialization, directory setup, or
    /// pre-flight checks. If this command fails, the rule execution
    /// is aborted.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pre_exec: Option<String>,

    /// Shell command to execute on successful completion of this rule.
    ///
    /// Useful for notifications, cleanup, or triggering downstream processes.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_success: Option<String>,

    /// Shell command to execute when this rule fails (after all retries).
    ///
    /// Useful for cleanup, alerting, or fallback actions.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_failure: Option<String>,

    /// File format hints for inputs/outputs (e.g., "bam", "vcf", "h5ad", "fastq.gz").
    ///
    /// Helps the engine optimize I/O and select appropriate validation.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub format_hint: Vec<String>,

    /// Enable streaming/FIFO mode for this rule's inputs.
    ///
    /// When true, inputs may be provided via named pipes instead of regular files,
    /// enabling streaming data processing without intermediate disk I/O.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub pipe: bool,

    /// Remote input staging mode: "eager" (default, download full object to scratch),
    /// "stream" / "stream_fifo" (stream on demand via FIFO pipe), or "passthrough"
    /// (leave raw remote URI untouched).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staging_mode: Option<crate::storage::StagingMode>,

    /// Checksum algorithm for output integrity verification ("md5", "sha256").
    ///
    /// When set, output file checksums are computed after execution and stored
    /// for later verification.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,

    /// Resource estimation hints for dynamic scheduling.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_hint: Option<ResourceHint>,

    /// Arbitrary domain-specific metadata (e.g., assay type, organism, data type).
    ///
    /// This field allows workflow authors to attach structured metadata to rules
    /// for use by downstream tools, reports, or pipeline-specific logic.
    #[serde(default)]
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    #[serde(serialize_with = "serialize_sorted_toml_map")]
    pub rule_metadata: HashMap<String, toml::Value>,

    /// Content-based cache key (issue #194 §2.3).
    ///
    /// When set, the rule participates in content-addressed output reuse:
    /// the executor hashes this key together with the expanded outputs,
    /// the rendered command, and the content identity of every resolved
    /// input; on a later run with a matching identity the cached outputs
    /// are restored and the shell is skipped. Local inputs over 64 MiB and
    /// remote objects without an etag cannot be content-addressed — such
    /// instances silently execute instead of reusing. See
    /// `executor/content_cache.rs`.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<String>,

    /// Explicit interpreter for script execution.
    ///
    /// When `script` is set, this field overrides auto-detection based on file extension.
    /// Example: `interpreter = "/opt/python3.11/bin/python"` or `interpreter = "Rscript"`.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interpreter: Option<String>,

    /// Semantic biological type specifications for this rule's inputs and outputs.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub types: Option<crate::types::RuleTypesSpec>,
}

impl Rule {
    /// Returns the effective thread count, preferring the shorthand `threads`
    /// field over `resources.threads`.
    pub fn effective_threads(&self) -> u32 {
        self.threads.unwrap_or(self.resources.threads)
    }

    /// Returns the effective memory requirement.
    pub fn effective_memory(&self) -> Option<&str> {
        self.memory.as_deref().or(self.resources.memory.as_deref())
    }

    /// Returns the effective remote input staging mode.
    pub fn effective_staging_mode(&self) -> crate::storage::StagingMode {
        if let Some(mode) = self.staging_mode {
            mode
        } else if self.pipe {
            crate::storage::StagingMode::StreamFifo
        } else {
            crate::storage::StagingMode::Eager
        }
    }

    /// Text fields scanned for per-instance substitutions when a rule fans
    /// out (issue #1078 F1): `input`, `output`, `shell`, and `when`.
    #[must_use]
    pub fn expansion_texts(&self) -> Vec<&str> {
        let mut texts: Vec<&str> = self.input.iter().map(String::as_str).collect();
        texts.extend(self.output.iter().map(String::as_str));
        if let Some(shell) = self.shell.as_deref() {
            texts.push(shell);
        }
        if let Some(when) = self.when.as_deref() {
            texts.push(when);
        }
        texts
    }

    /// Text fields the expansion engine scans when deciding whether this
    /// rule fans out (issue #1078 F1): [`Self::expansion_texts`] plus
    /// `output_pattern`.
    ///
    /// One definition shared by `expand_wildcards` and lint W041 so the two
    /// cannot drift. `log`, `script`, and the hooks are rendered per
    /// instance once a rule fans out, but never start a fan-out themselves:
    /// a `{sample}` that appears only in a log path would clone the rule
    /// into N instances writing the same declared outputs, and `${name}`
    /// shell spellings inside a script path must never be mistaken for
    /// wildcards (the historical contract of
    /// `script_only_wildcards_do_not_trigger_fan_out`).
    #[must_use]
    pub fn fanout_trigger_texts(&self) -> Vec<&str> {
        let mut texts = self.expansion_texts();
        if let Some(pattern) = self.output_pattern.as_deref() {
            texts.push(pattern);
        }
        texts
    }

    /// The rule's lifecycle hooks, each paired with its TOML field name
    /// (issue #1340): `pre_exec`, `on_success`, `on_failure`.
    ///
    /// One definition shared by the E005 field scan, the plan-time
    /// placeholder scan, the local hook runners, and the `cluster submit`
    /// lifecycle-hook gate so the set of rule-level hook fields cannot drift
    /// between them (a hand-copied list silently misses a future hook).
    /// `pre_exec` runs inside the cluster job script on the compute node
    /// (fail-fast, before the rule body); `on_success` / `on_failure` fire on
    /// the submit host when a `run --profile` job settles. Standalone
    /// `cluster submit` renders scripts only, so it rejects the settle-time
    /// hooks rather than dropping them.
    #[must_use]
    pub fn lifecycle_hooks(&self) -> [(&'static str, Option<&str>); 3] {
        [
            ("pre_exec", self.pre_exec.as_deref()),
            ("on_success", self.on_success.as_deref()),
            ("on_failure", self.on_failure.as_deref()),
        ]
    }

    /// Every free-text field lint W041 scans for sample-domain placeholders
    /// (issue #1078 F1): the fan-out trigger fields plus `log`, `script`,
    /// `benchmark`, the hooks, environment-variable values, and string
    /// parameter values.
    ///
    /// `expand_inputs` patterns are deliberately excluded: a `{sample}`
    /// confined there is the documented aggregation idiom and does not
    /// start a fan-out.
    #[must_use]
    pub fn lint_text_fields(&self) -> Vec<&str> {
        let mut texts = self.fanout_trigger_texts();
        if let Some(log) = self.log.as_deref() {
            texts.push(log);
        }
        if let Some(script) = self.script.as_deref() {
            texts.push(script);
        }
        if let Some(benchmark) = self.benchmark.as_deref() {
            texts.push(benchmark);
        }
        for hook in [&self.pre_exec, &self.on_success, &self.on_failure]
            .into_iter()
            .flatten()
        {
            texts.push(hook);
        }
        for value in self.envvars.values() {
            texts.push(value);
        }
        for value in self.params.values() {
            if let toml::Value::String(text) = value {
                texts.push(text);
            }
        }
        texts
    }

    /// Validate the rule for internal consistency.
    ///
    /// Checks that:
    /// - The rule name is not empty and contains only valid characters
    /// - At least shell or script is provided if outputs exist
    /// - Thread count is positive (if specified)
    #[must_use = "validation returns a Result that must be checked"]
    pub fn validate(&self) -> crate::error::Result<()> {
        self.validate_field_formats()?;
        self.validate_output_pattern()?;
        self.environment.validate_gpus()?;
        Ok(())
    }

    /// Validate the field-format subset of [`Self::validate`] — the checks
    /// that must hold before any rendering happens (#523).
    ///
    /// The run path enforces exactly this subset via
    /// `WorkflowConfig::validate`: name charset, thread counts, memory and
    /// retry-delay formats. The design-level checks (`output_pattern`
    /// consistency, GPU/backend pairing) stay in [`Self::validate`] and in
    /// the expansion stage, where their stage-appropriate diagnostics run.
    #[must_use = "validation returns a Result that must be checked"]
    pub fn validate_field_formats(&self) -> crate::error::Result<()> {
        if self.name.trim().is_empty() {
            return Err(crate::error::OxoFlowError::Validation {
                message: "rule name cannot be empty or whitespace-only".to_string(),
                rule: Some(self.name.clone()),
                suggestion: None,
            });
        }
        if !self
            .name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == ':')
        {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!(
                    "rule name '{}' contains invalid characters (allowed: alphanumeric, _, -, :)",
                    self.name
                ),
                rule: Some(self.name.clone()),
                suggestion: None,
            });
        }
        if !self.output.is_empty()
            && self.shell.is_none()
            && self.script.is_none()
            && self.transform.is_none()
        {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!(
                    "rule '{}' has outputs but no shell command, script, or transform",
                    self.name
                ),
                rule: Some(self.name.clone()),
                suggestion: None,
            });
        }
        if let Some(threads) = self.threads
            && threads == 0
        {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!("rule '{}' has zero threads", self.name),
                rule: Some(self.name.clone()),
                suggestion: None,
            });
        }
        // Validate the effective value (`resources.memory` wins over the
        // deprecated `memory` shorthand). Checking only the shorthand let an
        // unparsable `[rules.resources] memory = "16GB"` through: the pool
        // reserved 0 MB and the value was interpolated into `--memory` and
        // scheduler directives unchecked (audit finding).
        if let Some(mem) = self.effective_memory() {
            let mem_trimmed = mem.trim();
            if !mem_trimmed.is_empty() {
                // The engine parser IS the grammar (issue #740): a value it
                // cannot parse reserves 0 MB locally and reaches scheduler
                // directives unchecked, so accepting it here let configs
                // load and then mis-schedule. Bare numbers are megabytes
                // (`parse_memory_mb`'s convention — the old check rejected
                // them while `check`'s E004 and the pool accepted them);
                // fractional figures ("16.5G") and sub-MB values ("512k")
                // parse to nothing and are rejected with E004 today.
                let valid = crate::scheduler::parse_memory_mb(mem_trimmed).is_some();
                if !valid {
                    return Err(crate::error::OxoFlowError::Validation {
                        message: format!(
                            "rule '{}' has invalid memory format '{}' (expected e.g. \"4096\", \"8G\", \"16384M\", \"1T\" — bare numbers are MB)",
                            self.name, mem
                        ),
                        rule: Some(self.name.clone()),
                        suggestion: None,
                    });
                }
            }
        }
        // Validate retry_delay format if present
        if let Some(ref delay) = self.retry_delay
            && parse_duration_secs(delay).is_none()
        {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!(
                    "rule '{}' has invalid retry_delay '{}' (expected e.g. \"5s\", \"30s\", \"2m\", \"1h\")",
                    self.name, delay
                ),
                rule: Some(self.name.clone()),
                suggestion: None,
            });
        }
        // Validate the walltime format: an unparseable `time_limit` used to
        // run with no local timeout and a silent 1-hour cluster limit
        // (issues #715/#737) — reject it at check time instead.
        if let Some(wt) = self.resources.time_limit.as_deref()
            && parse_walltime_secs(wt).is_none()
        {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!(
                    "rule '{}' has invalid time_limit '{}' (expected e.g. \"90s\", \"30m\", \
                     \"24h\", \"2d\", \"01:00:00\", \"1-06:00:00\")",
                    self.name, wt
                ),
                rule: Some(self.name.clone()),
                suggestion: Some(
                    "bare numbers are ambiguous (seconds vs LSF minutes) — write \"1500s\" \
                     or \"25m\" instead"
                        .to_string(),
                ),
            });
        }
        // A declared interpreter is a security decision (issue #1013): a
        // path the engine would reject at run time (traversal, unsafe
        // location) must fail parse/validate instead of silently running
        // the script under an auto-detected interpreter.
        if let Some(interp) = self.interpreter.as_deref() {
            crate::executor::security::validate_interpreter_path(interp).map_err(|e| {
                // Re-nest with the rule attributed; keep the original
                // message (and its suggestion when present) intact.
                crate::error::OxoFlowError::Validation {
                    message: format!("rule '{}': {e}", self.name),
                    rule: Some(self.name.clone()),
                    suggestion: match &e {
                        crate::error::OxoFlowError::Validation { suggestion, .. } => {
                            suggestion.clone()
                        }
                        _ => None,
                    },
                }
            })?;
        }
        // The per-rule `checksum` spec (issue #1013 E6) must name a supported
        // digest algorithm — reject at parse time instead of silently recording
        // nothing at run time.
        if let Some(spec) = self.checksum.as_deref()
            && crate::executor::checkpoint::OutputChecksumAlgorithm::from_rule_spec(spec).is_none()
        {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!("rule '{}' has invalid checksum '{}'", self.name, spec),
                rule: Some(self.name.clone()),
                suggestion: Some(
                    "supported algorithms: checksum = \"sha256\" or checksum = \"md5\"".to_string(),
                ),
            });
        }
        Ok(())
    }

    /// Shared `output_pattern` field-level validation (issue #227 item 5).
    /// Enforced both here (API validation paths) and by
    /// `WorkflowConfig::expand_wildcards` (the CLI run path, which does not
    /// call per-rule `validate`).
    pub fn validate_output_pattern(&self) -> crate::error::Result<()> {
        let Some(ref pattern) = self.output_pattern else {
            return Ok(());
        };
        if !self.output.is_empty() {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!(
                    "rule '{}' declares both 'output' and 'output_pattern'; \
                     they are mutually exclusive (output_pattern is enumerated \
                     at runtime, output at plan time)",
                    self.name
                ),
                rule: Some(self.name.clone()),
                suggestion: Some(format!(
                    "keep 'output_pattern = \"{pattern}\"' and drop the 'output' entries"
                )),
            });
        }
        if self.transform.is_some() {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!(
                    "rule '{}' declares both 'transform' and 'output_pattern'; \
                     transform sub-rules cannot be output_pattern producers (v1 exclusion)",
                    self.name
                ),
                rule: Some(self.name.clone()),
                suggestion: None,
            });
        }
        if !self.input_groups.is_empty() {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!(
                    "rule '{}' declares both 'input_groups' and 'output_pattern'; \
                     input_groups enumerates its instances from a plan-time disk \
                     scan, output_pattern from a runtime scan (v1 exclusion)",
                    self.name
                ),
                rule: Some(self.name.clone()),
                suggestion: None,
            });
        }
        if crate::wildcard::extract_wildcards(pattern).is_empty() {
            return Err(crate::error::OxoFlowError::Validation {
                message: format!(
                    "rule '{}' output_pattern '{}' contains no wildcards; \
                     a pattern without wildcards can never enumerate a domain",
                    self.name, pattern
                ),
                rule: Some(self.name.clone()),
                suggestion: Some("add a wildcard, e.g. 'results/chunks/{part}.txt'".to_string()),
            });
        }
        Ok(())
    }

    /// Extracts wildcard names from input/output patterns.
    ///
    /// For example, `"{sample}_R{read}.fastq.gz"` yields `["sample", "read"]`.
    pub fn wildcard_names(&self) -> Vec<String> {
        crate::wildcard::extract_wildcards_from_patterns(
            &self
                .input
                .iter()
                .chain(self.output.iter())
                .cloned()
                .collect::<Vec<_>>(),
        )
    }
}

/// Builder for constructing [`Rule`] instances safely with method chaining.
///
/// # Example
/// ```
/// # use oxo_flow_core::rule::RuleBuilder;
/// let rule = RuleBuilder::new("align")
///     .input(vec!["reads.fastq.gz".into()])
///     .output(vec!["aligned.bam".into()])
///     .shell("bwa mem ref.fa {input} > {output}")
///     .threads(16)
///     .memory("32G")
///     .build();
/// ```
#[derive(Debug, Default)]
pub struct RuleBuilder {
    rule: Rule,
}

impl RuleBuilder {
    /// Create a new builder with the given rule name.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            rule: Rule {
                name: name.into(),
                ..Default::default()
            },
        }
    }

    /// Set the shell command template.
    #[must_use]
    pub fn shell(mut self, shell: impl Into<String>) -> Self {
        self.rule.shell = Some(shell.into());
        self
    }

    /// Set the number of threads.
    #[must_use]
    pub fn threads(mut self, threads: u32) -> Self {
        self.rule.threads = Some(threads);
        self
    }

    /// Set the memory requirement (e.g., "8G", "16G").
    #[must_use]
    pub fn memory(mut self, memory: impl Into<String>) -> Self {
        self.rule.memory = Some(memory.into());
        self
    }

    /// Set the description.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.rule.description = Some(description.into());
        self
    }

    /// Set biological type specifications.
    #[must_use]
    pub fn types(mut self, types: crate::types::RuleTypesSpec) -> Self {
        self.rule.types = Some(types);
        self
    }

    /// Set the rule's report annotation (inline caption text).
    pub fn report(mut self, report: crate::rule::RuleReport) -> Self {
        self.rule.report = Some(report);
        self
    }

    /// Set priority (higher = run first).
    #[must_use]
    pub fn priority(mut self, priority: i32) -> Self {
        self.rule.priority = priority;
        self
    }

    /// Set the environment specification.
    #[must_use]
    pub fn environment(mut self, env: EnvironmentSpec) -> Self {
        self.rule.environment = env;
        self
    }

    /// Set the number of retries on failure.
    #[must_use]
    pub fn retries(mut self, retries: u32) -> Self {
        self.rule.retries = retries;
        self
    }

    /// Add tags for categorization.
    #[must_use]
    pub fn tags(mut self, tags: Vec<String>) -> Self {
        self.rule.tags = tags;
        self
    }

    /// Mark as a local-only rule (skip cluster submission).
    #[must_use]
    pub fn localrule(mut self, local: bool) -> Self {
        self.rule.localrule = local;
        self
    }

    /// Set the conditional execution expression.
    #[must_use]
    pub fn when(mut self, when: impl Into<String>) -> Self {
        self.rule.when = Some(when.into());
        self
    }

    /// Mark this rule as required (pipeline fails if this rule fails).
    #[must_use]
    pub fn required(mut self, required: bool) -> Self {
        self.rule.required = required;
        self
    }

    /// Set explicit rule-level dependencies.
    #[must_use]
    pub fn depends_on(mut self, deps: Vec<String>) -> Self {
        self.rule.depends_on = deps;
        self
    }

    /// Set the base rule to extend (inherit settings from).
    #[must_use]
    pub fn extends(mut self, base: impl Into<String>) -> Self {
        self.rule.extends = Some(base.into());
        self
    }

    /// Set the delay between retry attempts (e.g., "5s", "30s", "2m").
    #[must_use]
    pub fn retry_delay(mut self, delay: impl Into<String>) -> Self {
        self.rule.retry_delay = Some(delay.into());
        self
    }

    /// Set the pre-exec hook command.
    #[must_use]
    pub fn pre_exec(mut self, cmd: impl Into<String>) -> Self {
        self.rule.pre_exec = Some(cmd.into());
        self
    }

    /// Set the on-success hook command.
    #[must_use]
    pub fn on_success(mut self, cmd: impl Into<String>) -> Self {
        self.rule.on_success = Some(cmd.into());
        self
    }

    /// Set the on-failure hook command.
    #[must_use]
    pub fn on_failure(mut self, cmd: impl Into<String>) -> Self {
        self.rule.on_failure = Some(cmd.into());
        self
    }

    /// Set file format hints.
    #[must_use]
    pub fn format_hint(mut self, hints: Vec<String>) -> Self {
        self.rule.format_hint = hints;
        self
    }

    /// Enable streaming/FIFO mode.
    #[must_use]
    pub fn pipe(mut self, pipe: bool) -> Self {
        self.rule.pipe = pipe;
        self
    }

    /// Set remote input staging mode.
    #[must_use]
    pub fn staging_mode(mut self, mode: crate::storage::StagingMode) -> Self {
        self.rule.staging_mode = Some(mode);
        self
    }

    /// Set checksum algorithm for output verification.
    #[must_use]
    pub fn checksum(mut self, algorithm: impl Into<String>) -> Self {
        self.rule.checksum = Some(algorithm.into());
        self
    }

    /// Set resource estimation hints.
    #[must_use]
    pub fn resource_hint(mut self, hint: ResourceHint) -> Self {
        self.rule.resource_hint = Some(hint);
        self
    }

    /// Set domain-specific metadata.
    #[must_use]
    pub fn rule_metadata(mut self, metadata: HashMap<String, toml::Value>) -> Self {
        self.rule.rule_metadata = metadata;
        self
    }

    /// Set content-based cache key.
    #[must_use]
    pub fn cache_key(mut self, key: impl Into<String>) -> Self {
        self.rule.cache_key = Some(key.into());
        self
    }

    /// Set explicit interpreter for script execution.
    #[must_use]
    pub fn interpreter(mut self, interpreter: impl Into<String>) -> Self {
        self.rule.interpreter = Some(interpreter.into());
        self
    }

    /// Set full resource specification.
    #[must_use]
    pub fn resources(mut self, resources: Resources) -> Self {
        self.rule.resources = resources;
        self
    }

    /// Set the script file path.
    #[must_use]
    pub fn script(mut self, script: impl Into<String>) -> Self {
        self.rule.script = Some(script.into());
        self
    }

    /// Set the log file path.
    #[must_use]
    pub fn log(mut self, log: impl Into<String>) -> Self {
        self.rule.log = Some(log.into());
        self
    }

    /// Set the benchmark file path.
    #[must_use]
    pub fn benchmark(mut self, benchmark: impl Into<String>) -> Self {
        self.rule.benchmark = Some(benchmark.into());
        self
    }

    /// Set rule parameters.
    #[must_use]
    pub fn params(mut self, params: HashMap<String, toml::Value>) -> Self {
        self.rule.params = params;
        self
    }

    /// Set target flag.
    #[must_use]
    pub fn target(mut self, target: bool) -> Self {
        self.rule.target = target;
        self
    }

    /// Set input file patterns.
    #[must_use]
    pub fn input(mut self, input: impl Into<FilePatterns>) -> Self {
        self.rule.input = input.into();
        self
    }

    /// Set output file patterns.
    #[must_use]
    pub fn output(mut self, output: impl Into<FilePatterns>) -> Self {
        self.rule.output = output.into();
        self
    }

    /// Run the rule in an isolated scratch working directory.
    #[must_use]
    pub fn scratch(mut self, scratch: bool) -> Self {
        self.rule.scratch = scratch;
        self
    }

    /// Set group label.
    #[must_use]
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.rule.group = Some(group.into());
        self
    }

    /// Set scatter configuration.
    #[must_use]
    pub fn scatter(mut self, scatter: ScatterConfig) -> Self {
        self.rule.scatter = Some(scatter);
        self
    }

    /// Set temporary output files.
    #[must_use]
    pub fn temp_output(mut self, temp: Vec<String>) -> Self {
        self.rule.temp_output = temp;
        self
    }

    /// Set protected output files.
    #[must_use]
    pub fn protected_output(mut self, protected: Vec<String>) -> Self {
        self.rule.protected_output = protected;
        self
    }

    /// Set dynamic input function.
    #[must_use]
    pub fn input_function(mut self, func: impl Into<String>) -> Self {
        self.rule.input_function = Some(func.into());
        self
    }

    /// Set ancient inputs.
    #[must_use]
    pub fn ancient(mut self, ancient: Vec<String>) -> Self {
        self.rule.ancient = ancient;
        self
    }

    /// Set environment variables.
    #[must_use]
    pub fn envvars(mut self, envvars: HashMap<String, String>) -> Self {
        self.rule.envvars = envvars;
        self
    }

    /// Set checkpoint flag.
    #[must_use]
    pub fn checkpoint(mut self, checkpoint: bool) -> Self {
        self.rule.checkpoint = checkpoint;
        self
    }

    /// Build the [`Rule`], consuming the builder.
    #[must_use]
    pub fn build(self) -> Rule {
        self.rule
    }
}

/// Deserialize the `environment.modules` field: accepts a TOML array of
/// module names or a comma-separated string.
fn deserialize_modules<'de, D>(de: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct ModuleVisitor;
    impl<'de> serde::de::Visitor<'de> for ModuleVisitor {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a list of module names or a comma-separated string")
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(v.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect())
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(v) = seq.next_element::<String>()? {
                out.push(v);
            }
            Ok(out)
        }
    }
    de.deserialize_any(ModuleVisitor)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// E6: the per-rule `checksum` spec is validated at parse time — a
    /// supported algorithm passes, an unknown spelling fails with a
    /// validation error naming the allowed values.
    #[test]
    fn validate_field_formats_rejects_unknown_checksum_spec() {
        let mut rule = Rule {
            name: "hash".to_string(),
            ..Default::default()
        };
        rule.checksum = Some("sha256".to_string());
        assert!(rule.validate_field_formats().is_ok());
        rule.checksum = Some("md5".to_string());
        assert!(rule.validate_field_formats().is_ok());
        rule.checksum = Some("crc32".to_string());
        let err = rule.validate_field_formats().unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("invalid checksum 'crc32'"), "got: {msg}");
        let suggestion = err.suggestion().unwrap_or_default();
        assert!(
            suggestion.contains("sha256") && suggestion.contains("md5"),
            "suggestion must name allowed values: {suggestion}"
        );
        rule.checksum = None;
        assert!(rule.validate_field_formats().is_ok());
    }

    #[test]
    fn resolve_relative_paths_anchors_file_backed_env_specs() {
        // Issue #427: rule shells run with cwd = workdir, so relative
        // file-backed env specs must anchor to the workflow directory.
        let spec = EnvironmentSpec {
            conda: Some("envs/qc.yaml".into()),
            mamba: Some("envs/align.yaml".into()),
            pixi: Some("envs/pixi.toml".into()),
            venv_requirements: Some("envs/requirements.txt".into()),
            ..Default::default()
        };
        let resolved = spec.resolve_relative_paths(Some(std::path::Path::new("/wf")));
        assert_eq!(resolved.conda.as_deref(), Some("/wf/envs/qc.yaml"));
        assert_eq!(resolved.mamba.as_deref(), Some("/wf/envs/align.yaml"));
        assert_eq!(resolved.pixi.as_deref(), Some("/wf/envs/pixi.toml"));
        assert_eq!(
            resolved.venv_requirements.as_deref(),
            Some("/wf/envs/requirements.txt")
        );
    }

    #[test]
    fn resolve_relative_paths_preserves_absolute_and_unset_root() {
        let spec = EnvironmentSpec {
            conda: Some("/opt/envs/qc.yaml".into()),
            venv: Some(".venv".into()),
            conda_prefix: Some(".oxo-flow/envs".into()),
            ..Default::default()
        };
        // Absolute specs pass through; venv and prefixes deliberately stay
        // raw (venv may name a workdir artifact; prefixes live outside the
        // workflow tree).
        let resolved = spec.resolve_relative_paths(Some(std::path::Path::new("/wf")));
        assert_eq!(resolved.conda.as_deref(), Some("/opt/envs/qc.yaml"));
        assert_eq!(resolved.venv.as_deref(), Some(".venv"));
        assert_eq!(resolved.conda_prefix.as_deref(), Some(".oxo-flow/envs"));
        // The default requirements file materializes against the workflow
        // base so the setup missing-file check and cache-key hash inspect
        // the same path the shell reads (#1040).
        assert_eq!(
            resolved.venv_requirements.as_deref(),
            Some("/wf/requirements.txt")
        );

        // No workflow root (workdir == workflow dir, tests) → unchanged.
        let raw = spec.resolve_relative_paths(None);
        assert_eq!(raw.conda.as_deref(), Some("/opt/envs/qc.yaml"));
        assert_eq!(raw.venv.as_deref(), Some(".venv"));
        assert!(
            raw.venv_requirements.is_none(),
            "without a base the default stays unresolved"
        );
    }

    #[test]
    fn resolve_relative_paths_keeps_non_file_conda_specs_raw() {
        // Round-2 B2: only genuinely file-backed local specs may be joined
        // onto the workflow directory. A named env, an inline package list,
        // and a remote definition must reach the backend verbatim — joining
        // them produced `<wf>/base` / `<wf>/https:/...` and made `env check`
        // refuse valid specs.
        for spec in [
            "base",
            "my-shared-env",
            "python=3.11 numpy",
            "bioconda::fastp=0.23.4 bioconda::samtools=1.24",
            "https://example.com/envs/qc.yaml",
        ] {
            let env = EnvironmentSpec {
                conda: Some(spec.to_string()),
                mamba: Some(spec.to_string()),
                ..Default::default()
            };
            let resolved = env.resolve_relative_paths(Some(std::path::Path::new("/wf")));
            assert_eq!(
                resolved.conda.as_deref(),
                Some(spec),
                "conda '{spec}' must stay raw"
            );
            assert_eq!(
                resolved.mamba.as_deref(),
                Some(spec),
                "mamba '{spec}' must stay raw"
            );
        }
        // Genuinely file-backed local specs still anchor to the workflow.
        let file_backed = EnvironmentSpec {
            conda: Some("envs/qc.yaml".into()),
            mamba: Some("envs/mamba.yml".into()),
            ..Default::default()
        };
        let resolved = file_backed.resolve_relative_paths(Some(std::path::Path::new("/wf")));
        assert_eq!(resolved.conda.as_deref(), Some("/wf/envs/qc.yaml"));
        assert_eq!(resolved.mamba.as_deref(), Some("/wf/envs/mamba.yml"));
    }

    #[test]
    fn default_resources() {
        let res = Resources::default();
        assert_eq!(res.threads, 1);
        assert!(res.memory.is_none());
    }

    #[test]
    fn shell_risk_flags_docker_injection() {
        // The space is the first shell-active character scanned; both the
        // space and the `;` are rejected — the point is the spec is not
        // renderable.
        let env = EnvironmentSpec {
            docker: Some("alpine ; touch HOSTPWN".into()),
            ..Default::default()
        };
        assert_eq!(env.shell_risk(), Some(("docker", ' ')));
    }

    #[test]
    fn inline_conda_packages_parses_the_ai_form() {
        // The exact form the generation prompt mandates: space- or
        // comma-joined, channel-qualified, version-pinned.
        let spec = "bioconda::fastp=0.23.4 bioconda::samtools=1.24";
        assert_eq!(
            EnvironmentSpec::inline_conda_packages(spec),
            Some(vec![
                "bioconda::fastp=0.23.4".to_string(),
                "bioconda::samtools=1.24".to_string()
            ])
        );
        assert_eq!(
            EnvironmentSpec::inline_conda_packages(
                "bioconda::fastp=0.23.4,bioconda::samtools=1.24"
            )
            .as_deref(),
            Some(
                [
                    "bioconda::fastp=0.23.4".to_string(),
                    "bioconda::samtools=1.24".to_string()
                ]
                .as_slice()
            )
        );
        // Single channel-qualified package is a one-element list.
        assert!(EnvironmentSpec::inline_conda_packages("bioconda::bwa=0.7.17").is_some());
    }

    #[test]
    fn inline_conda_packages_rejects_paths_injection_and_unqualified() {
        // YAML paths / lockfiles are never package lists.
        assert_eq!(
            EnvironmentSpec::inline_conda_packages("envs/tools.yaml"),
            None
        );
        assert_eq!(
            EnvironmentSpec::inline_conda_packages("envs/tools.lock"),
            None
        );
        // Unqualified bare names ("fastp samtools") are not channel
        // references — keep them on the strict path-tier rules.
        assert_eq!(
            EnvironmentSpec::inline_conda_packages("fastp samtools"),
            None
        );
        // Shell metacharacters fail the charset allowlist even with "::".
        assert_eq!(
            EnvironmentSpec::inline_conda_packages("bioconda::fastp && touch /tmp/pwn"),
            None
        );
        assert_eq!(EnvironmentSpec::inline_conda_packages(""), None);
    }

    #[test]
    fn inline_conda_packages_accepts_semicolon_join_and_blocks_flag_injection() {
        // Live-measured variant: semicolon-joined packages (atacseq seed 2
        // generated exactly this form and tripped E016 pre-fix).
        assert_eq!(
            EnvironmentSpec::inline_conda_packages(
                "bioconda::bwa-mem2=2.3;bioconda::samtools=1.24"
            ),
            Some(vec![
                "bioconda::bwa-mem2=2.3".to_string(),
                "bioconda::samtools=1.24".to_string()
            ])
        );
        // The tokens become separate argv items, so a leading '-' (conda-CLI
        // flag injection: `--override-channels -c <attacker>`) is rejected.
        assert_eq!(
            EnvironmentSpec::inline_conda_packages(
                "bioconda::bwa --override-channels -c https://evil.example"
            ),
            None
        );
        assert_eq!(
            EnvironmentSpec::inline_conda_packages("bioconda::bwa -y"),
            None
        );
        // A '; '-injection pattern parses as harmless package tokens — safe
        // because the backend renders them as ONE conda command's argv (no
        // shell), and conda then fails on the bogus package names. The
        // charset still blocks any token carrying a shell metacharacter.
        assert_eq!(
            EnvironmentSpec::inline_conda_packages("bioconda::fastp; touch /tmp/pwn"),
            Some(vec![
                "bioconda::fastp".to_string(),
                "touch".to_string(),
                "/tmp/pwn".to_string()
            ])
        );
    }

    #[test]
    fn shell_risk_accepts_valid_package_lists_but_flags_injection() {
        // A validated package list carries no shell risk: every token
        // passed the charset allowlist.
        let env = EnvironmentSpec {
            conda: Some("bioconda::fastp=0.23.4 bioconda::samtools=1.24".into()),
            ..Default::default()
        };
        assert_eq!(env.shell_risk(), None, "valid package list must wrap");
        // ';'-joined injection attempts now parse as harmless package
        // tokens (safe: rendered as ONE conda command's argv, no shell —
        // conda itself rejects the bogus package names). What still trips
        // the path-tier scan is a PATH-shaped spec carrying a shell-active
        // character: no channel-qualified token, so the package parse
        // declines and the strict scan takes over.
        let evil = EnvironmentSpec {
            conda: Some("envs/a;rm.yaml".into()),
            ..Default::default()
        };
        assert_eq!(evil.shell_risk(), Some(("conda", ';')));
    }

    #[test]
    fn shell_risk_flags_uri_singularity_strictly() {
        let env = EnvironmentSpec {
            singularity: Some("docker://alpine$(evil)".into()),
            ..Default::default()
        };
        assert_eq!(env.shell_risk(), Some(("singularity", '$')));
    }

    #[test]
    fn shell_risk_allows_local_sif_path_tilde() {
        let env = EnvironmentSpec {
            singularity: Some("~/images/tool.sif".into()),
            ..Default::default()
        };
        assert_eq!(env.shell_risk(), None);
    }

    #[test]
    fn shell_risk_allows_home_variable_in_path_fields() {
        let env = EnvironmentSpec {
            conda: Some("$HOME/envs/protein.yml".into()),
            ..Default::default()
        };
        assert_eq!(env.shell_risk(), None);
    }

    #[test]
    fn shell_risk_rejects_injection_set_in_path_fields() {
        for payload in [
            "envs/x.yml ; touch PWN",
            "envs/$(touch PWN)/x.yml",
            "envs/`touch PWN`/x.yml",
            "envs/x&touch",
            "envs/a|b.yml",
        ] {
            let env = EnvironmentSpec {
                conda: Some(payload.into()),
                ..Default::default()
            };
            assert!(env.shell_risk().is_some(), "must reject {payload:?}");
        }
    }

    #[test]
    fn shell_risk_flags_modules_items() {
        let env = EnvironmentSpec {
            modules: vec!["gcc/11.2".into(), "cuda/12;rm".into()],
            ..Default::default()
        };
        assert_eq!(env.shell_risk(), Some(("modules", ';')));
    }

    #[test]
    fn shell_risk_clean_spec_passes() {
        let env = EnvironmentSpec {
            docker: Some("quay.io/biocontainers/samtools:1.17--h5037bbc".into()),
            conda: Some("envs/{config.build}.yaml".into()),
            modules: vec!["gcc/11.2".into(), "cuda/11.7".into()],
            ..Default::default()
        };
        assert_eq!(env.shell_risk(), None);
    }

    #[test]
    fn environment_spec_empty() {
        let env = EnvironmentSpec::default();
        assert!(env.is_empty());
        assert_eq!(env.kind(), "system");
    }

    #[test]
    fn environment_spec_conda() {
        let env = EnvironmentSpec {
            conda: Some("envs/qc.yaml".to_string()),
            ..Default::default()
        };
        assert!(!env.is_empty());
        assert_eq!(env.kind(), "conda");
    }

    #[test]
    fn rule_wildcard_extraction() {
        let rule = Rule {
            name: "test".to_string(),
            input: vec!["{sample}_R{read}.fastq.gz".to_string()].into(),
            output: vec!["{sample}.bam".to_string()].into(),
            shell: None,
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
        };

        let names = rule.wildcard_names();
        assert!(names.contains(&"sample".to_string()));
        assert!(names.contains(&"read".to_string()));
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn effective_threads_shorthand() {
        let rule = Rule {
            name: "test".to_string(),
            input: vec![].into(),
            output: vec![].into(),
            shell: None,
            script: None,
            threads: Some(8),
            memory: None,
            resources: Resources {
                threads: 4,
                ..Default::default()
            },
            environment: EnvironmentSpec::default(),
            log: None,
            benchmark: None,
            params: HashMap::new(),
            priority: 0,
            target: false,
            group: None,
            description: None,
            ..Default::default()
        };

        assert_eq!(rule.effective_threads(), 8);
    }

    fn make_rule(name: &str) -> Rule {
        Rule {
            name: name.to_string(),
            input: vec![].into(),
            output: vec![].into(),
            shell: Some("echo hello".to_string()),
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

    #[test]
    fn validate_valid_rule() {
        let rule = make_rule("good-rule_1");
        assert!(rule.validate().is_ok());
    }

    #[test]
    fn validate_empty_name() {
        let rule = make_rule("");
        let err = rule.validate().unwrap_err().to_string();
        assert!(err.contains("empty or whitespace-only"));
    }

    #[test]
    fn validate_invalid_name_chars() {
        let rule = make_rule("bad name");
        let err = rule.validate().unwrap_err().to_string();
        assert!(err.contains("invalid characters"));
    }

    #[test]
    fn validate_zero_threads() {
        let mut rule = make_rule("test");
        rule.threads = Some(0);
        let err = rule.validate().unwrap_err().to_string();
        assert!(err.contains("zero threads"));
    }

    #[test]
    fn validate_outputs_without_command() {
        let mut rule = make_rule("test");
        rule.output = vec!["out.txt".to_string()].into();
        rule.shell = None;
        rule.script = None;
        rule.transform = None;
        let err = rule.validate().unwrap_err().to_string();
        assert!(err.contains("no shell command, script, or transform"));
    }

    #[test]
    fn rule_deserialize_from_toml() {
        let toml_str = r#"
            name = "fastqc"
            input = ["{sample}_R1.fastq.gz"]
            output = ["qc/{sample}_fastqc.html"]
            threads = 4
            shell = "fastqc {input} -o qc/"

            [environment]
            conda = "envs/qc.yaml"
        "#;

        let rule: Rule = toml::from_str(toml_str).unwrap();
        assert_eq!(rule.name, "fastqc");
        assert_eq!(rule.effective_threads(), 4);
        assert_eq!(rule.environment.kind(), "conda");
    }

    #[test]
    fn rule_when_conditional() {
        let toml_str = r#"
            name = "optional_step"
            output = ["opt.txt"]
            shell = "echo opt"
            when = "config.enable_qc"
        "#;

        let rule: Rule = toml::from_str(toml_str).unwrap();
        assert_eq!(rule.when.as_deref(), Some("config.enable_qc"));
    }

    #[test]
    fn rule_optional_parses_bool_and_any_modes() {
        for (toml_str, expected) in [
            (
                "name = \"a\"\noutput = [\"x\"]\nshell = \"echo x\"",
                OptionalMode::All(false),
            ),
            (
                "name = \"a\"\noutput = [\"x\"]\nshell = \"echo x\"\noptional = true",
                OptionalMode::All(true),
            ),
            (
                "name = \"a\"\noutput = [\"x\"]\nshell = \"echo x\"\noptional = \"any\"",
                OptionalMode::Any,
            ),
        ] {
            let rule: Rule = toml::from_str(toml_str).unwrap();
            assert_eq!(rule.optional, expected, "toml: {toml_str}");
        }
    }

    #[test]
    fn rule_optional_rejects_unknown_string() {
        let toml_str = "name = \"a\"\noutput = [\"x\"]\nshell = \"echo x\"\noptional = \"yes\"";
        let err = toml::from_str::<Rule>(toml_str).unwrap_err().to_string();
        assert!(
            err.contains("optional must be true, false, or \"any\""),
            "err: {err}"
        );
    }

    #[test]
    fn rule_optional_serializes_any_as_string() {
        let rule = Rule {
            name: "a".to_string(),
            output: FilePatterns::List(vec!["x".to_string()]),
            shell: Some("echo x".to_string()),
            optional: OptionalMode::Any,
            ..Default::default()
        };
        let toml_str = toml::to_string(&rule).unwrap();
        assert!(toml_str.contains("optional = \"any\""), "toml: {toml_str}");
    }

    #[test]
    fn rule_scatter_config() {
        let toml_str = r#"
            name = "per_sample"
            input = ["{sample}.bam"]
            output = ["{sample}.vcf"]
            shell = "call {input} > {output}"

            [scatter]
            variable = "sample"
            values = ["S1", "S2", "S3"]
            gather = "merge_vcf"
        "#;

        let rule: Rule = toml::from_str(toml_str).unwrap();
        let scatter = rule.scatter.as_ref().unwrap();
        assert_eq!(scatter.variable, "sample");
        assert_eq!(scatter.values, vec!["S1", "S2", "S3"]);
        assert_eq!(scatter.gather.as_deref(), Some("merge_vcf"));
    }

    #[test]
    fn rule_temp_and_protected_outputs() {
        let toml_str = r#"
            name = "align"
            input = ["reads.fq"]
            output = ["sorted.bam"]
            shell = "bwa mem ref reads.fq | samtools sort -o sorted.bam"
            temp_output = ["unsorted.bam"]
            protected_output = ["sorted.bam"]
        "#;

        let rule: Rule = toml::from_str(toml_str).unwrap();
        assert_eq!(rule.temp_output, vec!["unsorted.bam"]);
        assert_eq!(rule.protected_output, vec!["sorted.bam"]);
    }

    #[test]
    fn rule_input_function() {
        let toml_str = r#"
            name = "dynamic"
            output = ["result.txt"]
            shell = "process {input} > {output}"
            input_function = "get_inputs"
        "#;

        let rule: Rule = toml::from_str(toml_str).unwrap();
        assert_eq!(rule.input_function.as_deref(), Some("get_inputs"));
    }

    #[test]
    fn rule_retries() {
        let toml_str = r#"
            name = "flaky"
            output = ["out.txt"]
            shell = "maybe_fail > out.txt"
            retries = 3
        "#;

        let rule: Rule = toml::from_str(toml_str).unwrap();
        assert_eq!(rule.retries, 3);
    }

    #[test]
    fn scatter_config_deserialization() {
        let toml_str = r#"
            variable = "chr"
            values = ["chr1", "chr2", "chr3"]
        "#;

        let scatter: ScatterConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(scatter.variable, "chr");
        assert_eq!(scatter.values.len(), 3);
        assert!(scatter.gather.is_none());
    }

    #[test]
    fn rule_default_new_fields() {
        let rule = Rule::default();
        assert!(rule.when.is_none());
        assert!(rule.scatter.is_none());
        assert!(rule.temp_output.is_empty());
        assert!(rule.protected_output.is_empty());
        assert!(rule.input_function.is_none());
        assert_eq!(rule.retries, 0);
        assert!(rule.tags.is_empty());
    }

    #[test]
    fn validate_whitespace_only_name() {
        let rule = Rule {
            name: "  ".to_string(),
            ..Default::default()
        };
        assert!(rule.validate().is_err());
    }

    #[test]
    fn validate_valid_memory() {
        let rule = Rule {
            name: "test".to_string(),
            memory: Some("8G".to_string()),
            ..Default::default()
        };
        assert!(rule.validate().is_ok());
    }

    #[test]
    fn validate_invalid_memory() {
        let rule = Rule {
            name: "test".to_string(),
            memory: Some("8X".to_string()),
            ..Default::default()
        };
        assert!(rule.validate().is_err());
    }

    #[test]
    fn validate_resources_memory_shorthand_is_checked_too() {
        // The deprecated `memory` shorthand was the only field validated;
        // `[rules.resources] memory` slipped through and reserved 0 MB.
        let mut rule = Rule {
            name: "test".to_string(),
            ..Default::default()
        };
        rule.resources.memory = Some("16GB".to_string());
        assert!(rule.validate().is_err(), "16GB must be rejected");
        rule.resources.memory = Some("16G".to_string());
        assert!(rule.validate().is_ok(), "16G must be accepted");
    }

    #[test]
    fn validate_memory_agrees_with_engine_parser() {
        // #740: validate's grammar IS parse_memory_mb — one predicate, so
        // a config that loads is a config the pool, the quota, and every
        // backend render agree on.
        for mem in ["4096", "8192", "8G", "16384M", "1T", "4g"] {
            let mut rule = Rule {
                name: "test".to_string(),
                ..Default::default()
            };
            rule.resources.memory = Some(mem.to_string());
            assert!(
                rule.validate().is_ok(),
                "{mem} parses engine-wide and must pass validate"
            );
        }
        for mem in ["16.5G", "512k", "16GB", "abc"] {
            let mut rule = Rule {
                name: "test".to_string(),
                ..Default::default()
            };
            rule.resources.memory = Some(mem.to_string());
            assert_eq!(
                crate::scheduler::parse_memory_mb(mem),
                None,
                "{mem} must not parse engine-wide"
            );
            assert!(
                rule.validate().is_err(),
                "{mem} must fail validate in step with the parser"
            );
        }
    }

    #[test]
    fn validate_invalid_memory_no_unit() {
        let rule = Rule {
            name: "test".to_string(),
            memory: Some("abc".to_string()),
            ..Default::default()
        };
        assert!(rule.validate().is_err());
    }

    #[test]
    fn parse_walltime_secs_accepts_documented_forms() {
        // #737: one shared walltime grammar — suffix forms plus the colon
        // forms the config docs and every backend example use.
        assert_eq!(parse_walltime_secs("90s"), Some(90));
        assert_eq!(parse_walltime_secs("30m"), Some(1800));
        assert_eq!(parse_walltime_secs("24h"), Some(86_400));
        assert_eq!(parse_walltime_secs("2d"), Some(172_800));
        assert_eq!(parse_walltime_secs("01:00:00"), Some(3_600));
        assert_eq!(parse_walltime_secs("24:00:00"), Some(86_400));
        assert_eq!(parse_walltime_secs("1-06:00:00"), Some(108_000));
        // Ambiguous or invalid forms stay rejected.
        assert_eq!(parse_walltime_secs("24:00"), None, "MM:SS/HH:MM ambiguous");
        assert_eq!(parse_walltime_secs("1500"), None, "bare number ambiguous");
        assert_eq!(parse_walltime_secs("24 hours"), None);
        assert_eq!(
            parse_walltime_secs("01:99:00"),
            None,
            "minutes out of range"
        );
        assert_eq!(parse_walltime_secs(""), None);
    }

    #[test]
    fn validate_rejects_unparseable_time_limit() {
        // An unparseable time_limit used to run with no local timeout and
        // a silent 1-hour cluster limit (#715/#737) — reject at check time.
        let mut rule = Rule {
            name: "test".to_string(),
            ..Default::default()
        };
        rule.resources.time_limit = Some("24 hours".to_string());
        assert!(rule.validate().is_err(), "prose walltime must be rejected");

        rule.resources.time_limit = Some("1500".to_string());
        assert!(rule.validate().is_err(), "bare seconds are ambiguous");

        rule.resources.time_limit = Some("24:00:00".to_string());
        assert!(rule.validate().is_ok(), "documented colon form must pass");

        rule.resources.time_limit = Some("48h".to_string());
        assert!(rule.validate().is_ok());
    }

    #[test]
    fn rule_with_tags() {
        let rule = Rule {
            name: "align".to_string(),
            tags: vec!["alignment".to_string(), "mapping".to_string()],
            ..Default::default()
        };
        assert_eq!(rule.tags.len(), 2);
        assert!(rule.tags.contains(&"alignment".to_string()));
    }

    #[test]
    fn rule_ancient_field() {
        let toml_str = r#"
            name = "call"
            input = ["ref.fa", "reads.bam"]
            output = ["variants.vcf"]
            shell = "caller ref.fa reads.bam > variants.vcf"
            ancient = ["ref.fa"]
        "#;
        let rule: Rule = toml::from_str(toml_str).unwrap();
        assert_eq!(rule.ancient, vec!["ref.fa"]);
    }

    #[test]
    fn rule_ancient_default_empty() {
        let rule = Rule::default();
        assert!(rule.ancient.is_empty());
    }

    #[test]
    fn rule_localrule_field() {
        let toml_str = r#"
            name = "setup"
            shell = "mkdir -p output"
            localrule = true
        "#;
        let rule: Rule = toml::from_str(toml_str).unwrap();
        assert!(rule.localrule);
    }

    #[test]
    fn rule_localrule_default_false() {
        let rule = Rule::default();
        assert!(!rule.localrule);
    }

    #[test]
    fn rule_envvars_field() {
        let toml_str = r#"
            name = "step"
            shell = "echo $MY_VAR"

            [envvars]
            MY_VAR = "hello"
            PATH_EXTRA = "/usr/local/bin"
        "#;
        let rule: Rule = toml::from_str(toml_str).unwrap();
        assert_eq!(rule.envvars.len(), 2);
        assert_eq!(rule.envvars.get("MY_VAR").unwrap(), "hello");
    }

    #[test]
    fn rule_envvars_default_empty() {
        let rule = Rule::default();
        assert!(rule.envvars.is_empty());
    }

    #[test]
    fn rule_checkpoint_field() {
        let toml_str = r#"
            name = "discover"
            output = ["samples.txt"]
            shell = "find . -name '*.fastq' > samples.txt"
            checkpoint = true
        "#;
        let rule: Rule = toml::from_str(toml_str).unwrap();
        assert!(rule.checkpoint);
    }

    #[test]
    fn rule_checkpoint_default_false() {
        let rule = Rule::default();
        assert!(!rule.checkpoint);
    }

    #[test]
    fn rule_builder_basic() {
        let rule = RuleBuilder::new("test_rule")
            .input(vec!["input.txt".to_string()])
            .output(vec!["output.txt".to_string()])
            .shell("cat input.txt > output.txt")
            .threads(4)
            .memory("8G")
            .build();
        assert_eq!(rule.name, "test_rule");
        assert_eq!(rule.input, FilePatterns::from(&["input.txt"][..]));
        assert_eq!(rule.shell, Some("cat input.txt > output.txt".to_string()));
        assert_eq!(rule.effective_threads(), 4);
    }

    #[test]
    fn rule_builder_with_all_options() {
        let rule = RuleBuilder::new("complex")
            .input(vec!["a.txt".into()])
            .output(vec!["b.txt".into()])
            .shell("process a.txt b.txt")
            .priority(10)
            .retries(3)
            .tags(vec!["alignment".into()])
            .localrule(true)
            .description("A complex rule")
            .build();
        assert_eq!(rule.priority, 10);
        assert_eq!(rule.retries, 3);
        assert!(rule.localrule);
        assert_eq!(rule.tags, vec!["alignment"]);
        assert_eq!(rule.description, Some("A complex rule".to_string()));
    }

    // ---- Tests for new fields ------------------------------------------------

    #[test]
    fn depends_on_deserialization() {
        let toml = r#"
            name = "align"
            depends_on = ["setup_ref", "index"]
            shell = "bwa mem ref.fa input.fq"
        "#;
        let rule: Rule = toml::from_str(toml).unwrap();
        assert_eq!(rule.depends_on, vec!["setup_ref", "index"]);
    }

    #[test]
    fn depends_on_default_is_empty() {
        let rule = Rule::default();
        assert!(rule.depends_on.is_empty());
    }

    #[test]
    fn retry_delay_deserialization() {
        let toml = r#"
            name = "flaky_step"
            retries = 3
            retry_delay = "30s"
            shell = "curl http://example.com"
        "#;
        let rule: Rule = toml::from_str(toml).unwrap();
        assert_eq!(rule.retry_delay, Some("30s".to_string()));
    }

    #[test]
    fn retry_delay_default_is_none() {
        let rule = Rule::default();
        assert!(rule.retry_delay.is_none());
    }

    #[test]
    fn retry_delay_valid_formats() {
        for (input, expected) in [("5s", 5), ("30s", 30), ("2m", 120), ("1h", 3600)] {
            let rule = Rule {
                name: "test".to_string(),
                retry_delay: Some(input.to_string()),
                ..Default::default()
            };
            assert!(rule.validate().is_ok());
            assert_eq!(parse_duration_secs(input), Some(expected));
        }
    }

    #[test]
    fn retry_delay_invalid_format_rejected_by_validate() {
        let rule = Rule {
            name: "test".to_string(),
            retry_delay: Some("5x".to_string()),
            ..Default::default()
        };
        let err = rule.validate().unwrap_err().to_string();
        assert!(err.contains("invalid retry_delay"));
    }

    #[test]
    fn on_success_deserialization() {
        let toml = r#"
            name = "qc"
            on_success = "echo QC passed"
            shell = "fastqc input.fq"
        "#;
        let rule: Rule = toml::from_str(toml).unwrap();
        assert_eq!(rule.on_success, Some("echo QC passed".to_string()));
    }

    #[test]
    fn on_success_default_is_none() {
        let rule = Rule::default();
        assert!(rule.on_success.is_none());
    }

    #[test]
    fn on_failure_deserialization() {
        let toml = r#"
            name = "align"
            on_failure = "notify admin"
            shell = "bwa mem ref.fa input.fq"
        "#;
        let rule: Rule = toml::from_str(toml).unwrap();
        assert_eq!(rule.on_failure, Some("notify admin".to_string()));
    }

    #[test]
    fn on_failure_default_is_none() {
        let rule = Rule::default();
        assert!(rule.on_failure.is_none());
    }

    // ---- parse_duration_secs tests -------------------------------------------

    #[test]
    fn parse_duration_secs_seconds() {
        assert_eq!(parse_duration_secs("5s"), Some(5));
        assert_eq!(parse_duration_secs("30S"), Some(30));
        assert_eq!(parse_duration_secs("0s"), Some(0));
    }

    #[test]
    fn parse_duration_secs_minutes() {
        assert_eq!(parse_duration_secs("2m"), Some(120));
        assert_eq!(parse_duration_secs("10M"), Some(600));
    }

    #[test]
    fn parse_duration_secs_hours() {
        assert_eq!(parse_duration_secs("1h"), Some(3600));
        assert_eq!(parse_duration_secs("2H"), Some(7200));
    }

    #[test]
    fn parse_duration_secs_days() {
        assert_eq!(parse_duration_secs("1d"), Some(86400));
        assert_eq!(parse_duration_secs("2D"), Some(172800));
        assert_eq!(parse_duration_secs("7d"), Some(604800));
    }

    #[test]
    fn parse_duration_secs_invalid() {
        assert_eq!(parse_duration_secs("5x"), None);
        assert_eq!(parse_duration_secs("abc"), None);
        assert_eq!(parse_duration_secs(""), None);
        assert_eq!(parse_duration_secs("s"), None);
    }

    // ---- RuleBuilder new-field tests -----------------------------------------

    #[test]
    fn rule_builder_depends_on() {
        let rule = RuleBuilder::new("align")
            .depends_on(vec!["setup".into(), "index".into()])
            .build();
        assert_eq!(rule.depends_on, vec!["setup", "index"]);
    }

    #[test]
    fn rule_builder_retry_delay() {
        let rule = RuleBuilder::new("flaky")
            .retries(3)
            .retry_delay("10s")
            .build();
        assert_eq!(rule.retry_delay, Some("10s".to_string()));
        assert_eq!(rule.retries, 3);
    }

    #[test]
    fn rule_builder_on_success() {
        let rule = RuleBuilder::new("qc").on_success("echo done").build();
        assert_eq!(rule.on_success, Some("echo done".to_string()));
    }

    #[test]
    fn rule_builder_on_failure() {
        let rule = RuleBuilder::new("align").on_failure("notify admin").build();
        assert_eq!(rule.on_failure, Some("notify admin".to_string()));
    }

    #[test]
    fn rule_builder_all_new_fields() {
        let rule = RuleBuilder::new("full")
            .shell("do something")
            .depends_on(vec!["dep1".into()])
            .retry_delay("5s")
            .on_success("echo ok")
            .on_failure("echo fail")
            .build();
        assert_eq!(rule.depends_on, vec!["dep1"]);
        assert_eq!(rule.retry_delay, Some("5s".to_string()));
        assert_eq!(rule.on_success, Some("echo ok".to_string()));
        assert_eq!(rule.on_failure, Some("echo fail".to_string()));
    }

    #[test]
    fn gpu_spec_default() {
        let spec = GpuSpec::default();
        assert_eq!(spec.count, 0);
        assert!(spec.model.is_none());
        assert!(spec.memory_gb.is_none());
        assert!(spec.compute_capability.is_none());
    }

    #[test]
    fn requested_gpu_count_covers_simple_and_spec_declarations() {
        // Absent / zero declarations request nothing.
        assert_eq!(Resources::default().requested_gpu_count(), 0);
        let zero = Resources {
            gpu: Some(0),
            ..Default::default()
        };
        assert_eq!(zero.requested_gpu_count(), 0);

        // The simple count is the common case.
        let simple = Resources {
            gpu: Some(2),
            ..Default::default()
        };
        assert_eq!(simple.requested_gpu_count(), 2);

        // The detailed spec counts when the simple field is absent.
        let spec_only = Resources {
            gpu_spec: Some(GpuSpec {
                count: 4,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(spec_only.requested_gpu_count(), 4);

        // Either declaration asking for GPUs is reported (the maximum), so a
        // warning cannot be suppressed by the other field.
        let both = Resources {
            gpu: Some(1),
            gpu_spec: Some(GpuSpec {
                count: 3,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(both.requested_gpu_count(), 3);
    }

    #[test]
    fn resource_hint_default() {
        let hint = ResourceHint::default();
        assert!(hint.input_size.is_none());
        assert!(hint.memory_scale.is_none());
        assert!(hint.io_bound.is_none());
    }

    #[test]
    fn rule_builder_with_new_fields() {
        let rule = RuleBuilder::new("test")
            .format_hint(vec!["bam".to_string(), "vcf".to_string()])
            .pipe(true)
            .checksum("sha256")
            .cache_key("v1-align")
            .build();
        assert_eq!(rule.format_hint, vec!["bam", "vcf"]);
        assert!(rule.pipe);
        assert_eq!(rule.checksum, Some("sha256".to_string()));
        assert_eq!(rule.cache_key, Some("v1-align".to_string()));
    }

    #[test]
    fn environment_spec_with_modules() {
        let env = EnvironmentSpec {
            modules: vec!["gcc/11.2".to_string(), "cuda/11.7".to_string()],
            ..Default::default()
        };
        assert!(!env.is_empty());
        assert_eq!(env.kind(), "modules");
    }

    #[test]
    fn rule_metadata_field() {
        let mut metadata = HashMap::new();
        metadata.insert(
            "organism".to_string(),
            toml::Value::String("human".to_string()),
        );
        let rule = RuleBuilder::new("test").rule_metadata(metadata).build();
        assert!(rule.rule_metadata.contains_key("organism"));
    }

    #[test]
    fn environment_modules_accepts_array_and_comma_string() {
        // Array form (documented)
        let spec: EnvironmentSpec =
            toml::from_str(r#"modules = ["gcc/11.2", "cuda/11.7"]"#).unwrap();
        assert_eq!(spec.modules, vec!["gcc/11.2", "cuda/11.7"]);

        // Comma-separated string form (accepted for convenience)
        let spec: EnvironmentSpec = toml::from_str(r#"modules = "gcc/11.2, openmpi/4.1""#).unwrap();
        assert_eq!(spec.modules, vec!["gcc/11.2", "openmpi/4.1"]);

        // Empty segments dropped
        let spec: EnvironmentSpec = toml::from_str(r#"modules = "gcc/11.2,""#).unwrap();
        assert_eq!(spec.modules, vec!["gcc/11.2"]);
    }

    #[test]
    fn rule_hashmaps_serialize_independently_of_insertion_order() {
        let mut params_a = HashMap::new();
        params_a.insert("z".to_string(), toml::Value::Integer(2));
        params_a.insert("a".to_string(), toml::Value::Integer(1));
        let mut params_b = HashMap::new();
        params_b.insert("a".to_string(), toml::Value::Integer(1));
        params_b.insert("z".to_string(), toml::Value::Integer(2));

        let mut env_a = HashMap::new();
        env_a.insert("Z_VAR".to_string(), "z".to_string());
        env_a.insert("A_VAR".to_string(), "a".to_string());
        let mut env_b = HashMap::new();
        env_b.insert("A_VAR".to_string(), "a".to_string());
        env_b.insert("Z_VAR".to_string(), "z".to_string());

        let mut metadata_a = HashMap::new();
        metadata_a.insert("z".to_string(), toml::Value::Boolean(false));
        metadata_a.insert("a".to_string(), toml::Value::Boolean(true));
        let mut metadata_b = HashMap::new();
        metadata_b.insert("a".to_string(), toml::Value::Boolean(true));
        metadata_b.insert("z".to_string(), toml::Value::Boolean(false));

        let rule_a = Rule {
            name: "a".to_string(),
            params: params_a,
            envvars: env_a,
            rule_metadata: metadata_a,
            ..Default::default()
        };
        let rule_b = Rule {
            name: "a".to_string(),
            params: params_b,
            envvars: env_b,
            rule_metadata: metadata_b,
            ..Default::default()
        };

        assert_eq!(
            toml::to_string(&rule_a).unwrap(),
            toml::to_string(&rule_b).unwrap()
        );
        assert_eq!(
            serde_json::to_string(&rule_a).unwrap(),
            serde_json::to_string(&rule_b).unwrap()
        );

        let patterns = FilePatterns::Map(HashMap::from([
            ("b".to_string(), "two".to_string()),
            ("a".to_string(), "one".to_string()),
        ]));
        assert_eq!(patterns.get_index(0), Some(&"one".to_string()));
        assert_eq!(patterns.get_index(2), None);
    }

    #[test]
    fn map_patterns_are_ordered_by_key() {
        // HashMap iteration order is per-process random; every order-sensitive
        // consumer ({output}/{input} rendering, cache identities) must see the
        // same order regardless of insertion order.
        let mut a = HashMap::new();
        a.insert("bam".to_string(), "out.bam".to_string());
        a.insert("bai".to_string(), "out.bam.bai".to_string());
        let mut b = HashMap::new();
        b.insert("bai".to_string(), "out.bam.bai".to_string());
        b.insert("bam".to_string(), "out.bam".to_string());
        let pa = FilePatterns::Map(a);
        let pb = FilePatterns::Map(b);
        assert_eq!(pa.to_vec(), pb.to_vec());
        assert_eq!(
            pa.to_vec(),
            vec!["out.bam.bai".to_string(), "out.bam".to_string()]
        );
        assert_eq!(pa.join(" "), "out.bam.bai out.bam");
        // get_index already indexed sorted keys — the two must agree.
        assert_eq!(pa.get_index(0), Some(&"out.bam.bai".to_string()));
    }

    #[test]
    fn file_patterns_dir_form_is_reachable_from_toml() {
        // H-9: `{ path = ..., pattern = ... }` used to deserialize as the
        // named map (any string→string table matched first), so the
        // directory form was unreachable from documented TOML. The
        // reordered untagged variants make `Dir` win on `path` tables while
        // every other named map still parses as `Map`.
        let dir: FilePatterns = toml::from_str("path = \"data\"\npattern = \"*.txt\"").unwrap();
        assert_eq!(
            dir,
            FilePatterns::Dir {
                path: "data".to_string(),
                pattern: Some("*.txt".to_string()),
            }
        );
        let minimal: FilePatterns = toml::from_str("path = \"data\"").unwrap();
        assert_eq!(
            minimal,
            FilePatterns::Dir {
                path: "data".to_string(),
                pattern: None,
            }
        );
        let named: FilePatterns = toml::from_str("reads = \"reads.fq\"").unwrap();
        assert!(matches!(named, FilePatterns::Map(_)));
    }

    #[test]
    fn prefer_order_and_operator_override_drive_candidates() {
        let env: EnvironmentSpec = toml::from_str(
            "conda = \"envs/a.yaml\"\ndocker = \"ubuntu:22.04\"\nprefer = [\"docker\", \"conda\"]",
        )
        .unwrap();
        assert_eq!(env.declared_backends(), vec!["conda", "docker"]);
        assert_eq!(env.candidate_backends(None), vec!["docker", "conda"]);
        assert_eq!(env.selected_backend_offline(None), "docker");
        // The operator override replaces the author order and restricts
        // eligibility to the listed backends.
        let over = vec!["conda".to_string()];
        assert_eq!(env.candidate_backends(Some(&over)), vec!["conda"]);
        assert_eq!(env.selected_backend_offline(Some(&over)), "conda");
        // An override naming no declared backend yields no candidates.
        let bad = vec!["pixi".to_string()];
        assert!(env.candidate_backends(Some(&bad)).is_empty());
        // A single-backend spec never falls back.
        let single: EnvironmentSpec = toml::from_str("conda = \"envs/a.yaml\"").unwrap();
        assert_eq!(single.candidate_backends(None), vec!["conda"]);
        // An empty spec resolves to the host shell.
        let empty = EnvironmentSpec::default();
        assert_eq!(empty.candidate_backends(None), vec!["system"]);
        assert!(empty.is_empty());
    }

    #[test]
    fn author_prefer_may_name_system_as_explicit_fallback() {
        let env: EnvironmentSpec =
            toml::from_str("conda = \"envs/a.yaml\"\nprefer = [\"conda\", \"system\"]").unwrap();
        assert_eq!(env.candidate_backends(None), vec!["conda", "system"]);
        assert_eq!(env.selected_backend_offline(None), "conda");
        // A prefer-only spec is not an empty environment.
        let prefer_only: EnvironmentSpec = toml::from_str("prefer = [\"system\"]").unwrap();
        assert!(!prefer_only.is_empty());
        assert_eq!(prefer_only.candidate_backends(None), vec!["system"]);
    }

    #[test]
    fn backend_conflict_and_prefer_validation() {
        let ambiguous: EnvironmentSpec =
            toml::from_str("conda = \"a.yaml\"\ndocker = \"img:1\"").unwrap();
        let (msg, suggestion) = ambiguous
            .backend_conflict_message()
            .expect("multi-backend without prefer must conflict");
        // Issue #1842: the message is the problem only; the suggestion is
        // returned separately and appended once by renderers.
        assert!(msg.contains("multiple backends"), "{msg}");
        assert!(
            !msg.contains("add `prefer"),
            "the message must not embed its own suggestion: {msg}"
        );
        assert!(suggestion.contains("add `prefer"), "{suggestion}");
        // A prefer list naming no declared backend is a validation error too.
        let nothing: EnvironmentSpec =
            toml::from_str("conda = \"a.yaml\"\nprefer = [\"pixi\"]").unwrap();
        let (msg, suggestion) = nothing
            .backend_conflict_message()
            .expect("prefer selects nothing");
        assert!(msg.contains("names no backend"), "{msg}");
        assert!(
            !msg.contains("name a backend the environment declares"),
            "the message must not embed its own suggestion: {msg}"
        );
        assert!(
            suggestion.contains("name a backend the environment declares"),
            "{suggestion}"
        );
        let prefer = vec!["bogus".to_string()];
        assert!(validate_prefer_list(&prefer).is_err());
        let dup = vec!["conda".to_string(), "conda".to_string()];
        assert!(validate_prefer_list(&dup).is_err());
        assert_eq!(
            parse_prefer_list(" pixi , conda ,, "),
            vec!["pixi".to_string(), "conda".to_string()]
        );
        let ok: EnvironmentSpec =
            toml::from_str("conda = \"a.yaml\"\ndocker = \"img:1\"\nprefer = [\"conda\"]").unwrap();
        assert!(ok.backend_conflict_message().is_none());

        // Issue #1605: GPU passthrough is docker-only and must not be
        // silently dropped by a prefer order that selects another backend.
        let gpu_bad: EnvironmentSpec = toml::from_str(
            "conda = \"a.yaml\"\ndocker = \"img:1\"\ngpus = \"all\"\nprefer = [\"conda\", \"docker\"]",
        )
        .unwrap();
        assert!(gpu_bad.validate_gpus().is_err());
        let gpu_ok: EnvironmentSpec = toml::from_str(
            "conda = \"a.yaml\"\ndocker = \"img:1\"\ngpus = \"all\"\nprefer = [\"docker\", \"conda\"]",
        )
        .unwrap();
        assert!(gpu_ok.validate_gpus().is_ok());
    }

    #[test]
    fn resolve_operator_prefer_list_precedence_and_validation() {
        let cluster = vec!["pixi".to_string(), "conda".to_string()];
        assert_eq!(
            resolve_operator_prefer_list(Some("conda"), &cluster).unwrap(),
            Some(vec!["conda".to_string()])
        );
        assert_eq!(
            resolve_operator_prefer_list(Some("  "), &cluster).unwrap(),
            Some(cluster.clone())
        );
        assert_eq!(resolve_operator_prefer_list(None, &[]).unwrap(), None);
        assert!(resolve_operator_prefer_list(Some("bogus"), &cluster).is_err());
        let dup = vec!["conda".to_string(), "conda".to_string()];
        assert!(resolve_operator_prefer_list(None, &dup).is_err());
    }
}
