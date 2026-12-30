//! Config-change impact analysis: precise checkpoint invalidation (issue
//! #62, refined by issue #198).
//!
//! When a workflow is re-run with changed config values, only the rules that
//! reference the changed keys — plus their DAG downstream — are invalidated.
//! Rules whose structure (shell, inputs, …) changed are detected the same way
//! via per-rule fingerprints. Everything else keeps hitting the checkpoint.
//!
//! Since #198 the reference channels are weighted differently:
//!
//! - A key interpolated into shell/script/IO/envvars/params (`{config.<key>}`)
//!   always invalidates — the changed value bakes into what runs.
//! - A key referenced only inside a `when` condition invalidates ONLY when
//!   the gate's truth value flips under the new config. A gate that stays
//!   true (or false) leaves completed outputs valid, so flag toggles no
//!   longer re-run hours-long chains whose inputs and commands are identical.
//!
//! Two complementary mechanisms, with a strict correctness invariant: the
//! invalidation direction is monotone-safe. Over-invalidation wastes compute;
//! under-invalidation silently reuses stale outputs, which is the bug this
//! module exists to prevent.

use crate::config::ReferenceDef;
use crate::dag::WorkflowDag;
use crate::executor::checkpoint::CheckpointState;
use crate::executor::process::evaluate_condition_with_workdir_and_base_dir;
use crate::rule::{FilePatterns, Rule};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// `{config.<key>}` — execution-time interpolation channels
/// (shell/script/IO/…). Compiled once: the scan runs per rule and per
/// reference fingerprint.
static CONFIG_BRACED_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\{config\.([^}]+)\}").expect("valid braced regex"));

/// Bare `config.<key>` — `when` conditions (evaluator syntax, no braces).
static CONFIG_BARE_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"config\.([A-Za-z0-9_.-]+)").expect("valid bare regex"));

/// Engine-injected config keys that churn on every run (rewritten by
/// `--samples`/`--sample`, sample discovery, and pair consolidation).
/// Excluded from the change-triggering diff to avoid spurious invalidation
/// storms: they only affect rule-set membership, which is self-healing.
///
/// The injected keys only — the old `samples_` PREFIX match swallowed
/// user-declared keys like `samples_dir` (#533): a
/// `{config.samples_dir}` interpolation in shell/inputs expands at
/// execution time and is caught by NOTHING else, so completed rules were
/// reused against the old directory after a change. The per-group list
/// keys (`samples_<group>`, injected by samples.rs) remain exempt via the
/// declared-group registry — a user key does not match any group name and
/// stays diff-visible. The paired-pair subset keys (#881,
/// paired_pairs_list/paired_pairs_count) are derived from the `[[pairs]]`
/// declarations and follow the same exemption: they change exactly when
/// pairs_list does.
pub fn is_engine_injected_key(key: &str) -> bool {
    is_engine_injected_key_with(key, &[])
}

/// Config-aware variant: `group_names` are the declared
/// `[[sample_groups]]` names, deciding which `samples_<name>` keys are
/// engine-injected.
pub fn is_engine_injected_key_with(key: &str, group_names: &[&str]) -> bool {
    if matches!(key, "samples_list" | "pairs_list")
        || key == crate::config::PAIRED_PAIRS_LIST_KEY
        || key == crate::config::PAIRED_PAIRS_COUNT_KEY
    {
        return true;
    }
    if let Some(group) = key.strip_prefix("samples_") {
        return group_names.contains(&group);
    }
    false
}

fn engine_group_names(config: Option<&crate::config::WorkflowConfig>) -> Vec<String> {
    config
        .map(|c| c.sample_groups.iter().map(|g| g.name.clone()).collect())
        .unwrap_or_default()
}

fn is_engine_injected_key_in(key: &str, config: Option<&crate::config::WorkflowConfig>) -> bool {
    let group_names = engine_group_names(config);
    let refs: Vec<&str> = group_names.iter().map(|s| s.as_str()).collect();
    is_engine_injected_key_with(key, &refs)
}

/// Canonical string form of a config value.
///
/// Must match the expansion semantics used at execution time
/// (`wildcard_values` construction in the CLI: `String(s) → s`, other values
/// via `to_string()`), so that comparison semantics and expansion semantics
/// agree.
pub fn config_value_string(value: &toml::Value) -> String {
    match value {
        toml::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The `config.{key}` → stringified-value needle map every `{config.*}`
/// expansion site resolves against (`expand_to_fixed_point`,
/// `WorkflowDag::from_rules_with_config`). Same stringification as
/// [`config_value_string`]: strings verbatim, other values via their TOML
/// display form.
pub fn config_placeholder_map(
    config: &std::collections::HashMap<String, toml::Value>,
) -> std::collections::HashMap<String, String> {
    config
        .iter()
        .map(|(key, value)| (format!("config.{key}"), config_value_string(value)))
        .collect()
}

/// Canonical snapshot form of a config value.
///
/// Sensitive values (declared via `config_meta`) are stored as a SHA-256
/// digest so secrets never land in `checkpoint.json` in plaintext. Change
/// detection still works: both sides are hashed before comparison.
pub fn snapshot_value(value: &toml::Value, sensitive: bool) -> String {
    let canonical = config_value_string(value);
    if sensitive {
        digest_config_value(&canonical)
    } else {
        canonical
    }
}

/// SHA-256 `sha256:<hex>` of a config value's canonical string — the digest
/// form sensitive snapshot values carry. Shared by the checkpoint snapshot
/// and the workflow lock's credential-shaped keys (issue #1399).
#[must_use]
pub fn digest_config_value(canonical: &str) -> String {
    format!(
        "sha256:{}",
        hex::encode(Sha256::digest(canonical.as_bytes()))
    )
}

/// The complete set of sensitive `[config]` key NAMES: the caller-supplied
/// set plus every key the workflow itself declares `sensitive = true`
/// (issue #1719). Callers normally pass `WorkflowConfig::sensitive_config_keys`
/// already; the union keeps snapshot hashing and masking complete even when a
/// caller passes only part of the set.
fn effective_sensitive_keys(
    sensitive_keys: &HashSet<String>,
    config: Option<&crate::config::WorkflowConfig>,
) -> HashSet<String> {
    let mut keys = sensitive_keys.clone();
    if let Some(config) = config {
        keys.extend(config.sensitive_config_keys());
    }
    keys
}

/// Non-empty canonical values of the sensitive `[config]` keys, for masking
/// environment summaries before they are persisted or shown (issue #1719).
/// A rule's materialized `environment` has `{config.<key>}` placeholders
/// already expanded (`apply_defaults`), so a `sensitive = true` value can be
/// baked into the spec text; masking by value keeps the secret out of
/// `checkpoint.rule_environment_summary` and the `old → new` detail line.
fn sensitive_config_values(
    current: &HashMap<String, toml::Value>,
    sensitive_keys: &HashSet<String>,
    config: Option<&crate::config::WorkflowConfig>,
) -> Vec<String> {
    let keys = effective_sensitive_keys(sensitive_keys, config);
    let mut values: Vec<String> = keys
        .iter()
        .filter_map(|key| current.get(key))
        .map(config_value_string)
        .filter(|value| !value.is_empty())
        .collect();
    values.sort_unstable();
    values.dedup();
    values
}

/// Maps each config key to the rules that reference it, split by channel.
///
/// The two channels have very different invalidation semantics (issue #198):
///
/// - **Interpolation** (`{config.<key>}` inside shell/script/IO/envvars/
///   params): the changed value bakes into the command or paths — the rule
///   MUST re-run.
/// - **`when` gate** (bare `config.<key>` inside the condition text): the
///   key only steers WHETHER the rule runs. If the gate's truth value is
///   unchanged under the new config and the inputs are untouched, the
///   completed output is still exactly what the new run would produce — it
///   can be reused from the checkpoint instead of invalidated.
pub struct ConfigReferenceGraph {
    /// Key → rules interpolating `{config.<key>}` at execution time
    /// (shell/script/IO/envvars/params).
    interp_key_rules: HashMap<String, HashSet<String>>,
    /// Key → rules mentioning bare `config.<key>` inside `when`.
    when_key_rules: HashMap<String, HashSet<String>>,
}

impl ConfigReferenceGraph {
    /// Build the reference graph by scanning the post-expansion rules.
    ///
    /// Expansion-time channels (`transform.split`, `scatter`, `expand_inputs`)
    /// are intentionally NOT scanned: their values bake into concrete rule
    /// strings during expansion, so a change to them changes the expanded
    /// rule (input list, shell) and is caught by the rule fingerprint.
    pub fn from_rules(rules: &[Rule]) -> Self {
        // `{config.<key>}` — execution-time channels (shell/script/IO/…).
        let braced = &*CONFIG_BRACED_RE;
        // Bare `config.<key>` — `when` conditions (evaluator syntax, no braces).
        let bare = &*CONFIG_BARE_RE;

        let mut interp_key_rules: HashMap<String, HashSet<String>> = HashMap::new();
        let mut when_key_rules: HashMap<String, HashSet<String>> = HashMap::new();
        for rule in rules {
            for text in braced_texts(rule) {
                for cap in braced.captures_iter(&text) {
                    interp_key_rules
                        .entry(cap[1].to_string())
                        .or_default()
                        .insert(rule.name.clone());
                }
            }
            if let Some(ref when) = rule.when {
                for cap in bare.captures_iter(when) {
                    when_key_rules
                        .entry(cap[1].to_string())
                        .or_default()
                        .insert(rule.name.clone());
                }
            }
        }
        Self {
            interp_key_rules,
            when_key_rules,
        }
    }

    /// All rules interpolating any of the given keys into their execution
    /// surface (conservative invalidation: the value changed what runs).
    pub fn interpolating_rules_referencing<'a>(
        &self,
        keys: impl IntoIterator<Item = &'a str>,
    ) -> HashSet<String> {
        let mut rules = HashSet::new();
        for key in keys {
            if let Some(referencing) = self.interp_key_rules.get(key) {
                rules.extend(referencing.iter().cloned());
            }
        }
        rules
    }

    /// All rules whose `when` condition mentions any of the given keys.
    pub fn when_rules_referencing<'a>(
        &self,
        keys: impl IntoIterator<Item = &'a str>,
    ) -> HashSet<String> {
        let mut rules = HashSet::new();
        for key in keys {
            if let Some(referencing) = self.when_key_rules.get(key) {
                rules.extend(referencing.iter().cloned());
            }
        }
        rules
    }

    /// Returns `true` if no rule references any config key.
    pub fn is_empty(&self) -> bool {
        self.interp_key_rules.is_empty() && self.when_key_rules.is_empty()
    }
}

/// Collect the rule strings whose `{config.<key>}` placeholders are expanded
/// at execution time (via the `wildcard_values` map in the CLI / executor).
fn braced_texts(rule: &Rule) -> Vec<String> {
    let mut texts: Vec<String> = Vec::new();
    if let Some(ref shell) = rule.shell {
        texts.push(shell.clone());
    }
    if let Some(ref script) = rule.script {
        texts.push(script.clone());
    }
    texts.extend(rule.input.to_vec());
    texts.extend(rule.output.to_vec());
    // Dir patterns: the glob itself may reference config values too.
    for patterns in [&rule.input, &rule.output] {
        if let FilePatterns::Dir {
            path,
            pattern: Some(pattern),
        } = patterns
        {
            texts.push(path.clone());
            texts.push(pattern.clone());
        }
    }
    for value in rule.envvars.values() {
        texts.push(value.clone());
    }
    // #533: `output_pattern` is config-expanded at discovery time
    // (expand_config_in_path in discover_output_pattern_files) — a changed
    // key silently re-scanned a different directory tree and consumers
    // lost their domain. The `expand_inputs` glob patterns expand the same
    // way.
    if let Some(ref output_pattern) = rule.output_pattern {
        texts.push(output_pattern.clone());
    }
    for expanded in &rule.expand_inputs {
        texts.push(expanded.pattern.clone());
    }
    // Params values expand transitively: `{params.<key>}` is replaced first,
    // then the wildcard loop expands any `{config.<key>}` inside the value.
    for value in rule.params.values() {
        texts.push(config_value_string(value));
    }
    // Issue #1718: environment specs carry `{config.<key>}` placeholders
    // (inline here, `[env_groups]` / `[defaults]` once folded by
    // `apply_defaults`); a changed key bakes into the env and must mark the
    // rule as interpolating it.
    for (_, text) in rule.environment.config_ref_fields() {
        texts.push(text.to_string());
    }
    texts
}

/// Canonical form of a `FilePatterns` value: list order is semantic, map keys
/// are sorted (HashMap order is not deterministic).
fn canonical_file_patterns(patterns: &FilePatterns) -> String {
    match patterns {
        FilePatterns::List(values) => values.join("\u{1}"),
        FilePatterns::Map(map) => {
            let sorted: BTreeMap<_, _> = map.iter().collect();
            sorted
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("\u{1}")
        }
        FilePatterns::Dir { path, pattern } => {
            format!("{path}|{}", pattern.as_deref().unwrap_or(""))
        }
    }
}

/// Canonical form of a `HashMap<String, String>` with sorted keys.
fn canonical_string_map(map: &HashMap<String, String>) -> String {
    let sorted: BTreeMap<_, _> = map.iter().collect();
    sorted
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\u{1}")
}

/// Canonical form of a `HashMap<String, toml::Value>` with sorted keys.
fn canonical_toml_map(map: &HashMap<String, toml::Value>) -> String {
    let sorted: BTreeMap<_, _> = map.iter().collect();
    sorted
        .iter()
        .map(|(k, v)| format!("{k}={}", config_value_string(v)))
        .collect::<Vec<_>>()
        .join("\u{1}")
}

/// SHA-256 fingerprint of the fields that determine a rule's output content.
///
/// Deliberately EXCLUDES threads/memory/resources: they are performance
/// knobs, and changing `-j` or resource hints must not invalidate results.
/// Includes `pre_exec`/`on_success`/`on_failure` (they are part of the rule
/// definition and can write outputs or alter state) and the resolved
/// interpreter for script rules.
pub fn rule_fingerprint(
    rule: &Rule,
    interpreter_map: &HashMap<String, String>,
    shell_prelude: Option<&str>,
) -> String {
    let mut cache = FingerprintTagCache::new();
    rule_fingerprint_impl(
        rule,
        interpreter_map,
        shell_prelude,
        None,
        None,
        None,
        &mut cache,
        true,
        false,
    )
}

/// Same fingerprint as [`rule_fingerprint`] with the `input` field EXCLUDED
/// (issue #142 M1): for an expand_inputs-over-injected-key rule the baked
/// input list IS the `--samples` selection, so the full fingerprint differs
/// on every subset run while this one stays identical. A match proves the
/// rule definition — shell, outputs, env, conditions, everything else — is
/// unchanged. The detection loop takes this view from
/// [`rule_fingerprint_bundle_with_cache`]'s single pass (issue #1872); this
/// standalone form serves the unit pins. `content_aware_env` follows
/// `base_dir.is_some()`, matching the detection loop's bundle.
#[cfg(test)]
fn rule_fingerprint_no_input(
    rule: &Rule,
    interpreter_map: &HashMap<String, String>,
    shell_prelude: Option<&str>,
    base_dir: Option<&Path>,
    config_vars: Option<&HashMap<String, String>>,
    script_base: Option<&Path>,
) -> String {
    let mut cache = FingerprintTagCache::new();
    rule_fingerprint_impl(
        rule,
        interpreter_map,
        shell_prelude,
        base_dir,
        config_vars,
        script_base,
        &mut cache,
        false,
        base_dir.is_some(),
    )
}

/// Per-field SHA-256 digests of the rule-fingerprint inputs (issue #1719),
/// compacted (issue #1872). Test-only helper over the detection pass's
/// [`rule_fingerprint_bundle_with_cache`], returning the same sparse map the
/// checkpoint persists: `label -> 128-bit hex digest` for every label whose
/// content is non-empty, never `name` (the map key is the rule name).
#[cfg(test)]
fn rule_fingerprint_fields(
    rule: &Rule,
    interpreter_map: &HashMap<String, String>,
    shell_prelude: Option<&str>,
    base_dir: Option<&Path>,
    config_vars: Option<&HashMap<String, String>>,
    script_base: Option<&Path>,
) -> BTreeMap<String, String> {
    let mut cache = FingerprintTagCache::new();
    rule_fingerprint_bundle_with_cache(
        rule,
        interpreter_map,
        shell_prelude,
        base_dir,
        config_vars,
        script_base,
        &mut cache,
    )
    .fields
}

/// Hex characters kept in a stored per-field digest (128 bits, issue #1872).
/// A stored label is compared by this prefix; the whole-rule fingerprint
/// stays a full `sha256:<64 hex>`.
const STORED_FIELD_DIGEST_HEX_LEN: usize = 32;

/// Compact per-field digest: the first [`STORED_FIELD_DIGEST_HEX_LEN`] hex
/// characters of SHA-256 over the `label\0content\0` framed field — the
/// exact bytes the whole fingerprint hashes, without the `sha256:` prefix.
fn field_digest(label: &str, content: &str) -> String {
    let mut hasher = Sha256::new();
    write_framed_field(&mut hasher, label, content);
    hex::encode(hasher.finalize())[..STORED_FIELD_DIGEST_HEX_LEN].to_string()
}

/// Comparison form of a stored per-field digest: strips an optional
/// `sha256:` prefix and keeps the first 128 bits, so the compact form
/// (issue #1872) and the full `sha256:<64 hex>` maps written by earlier
/// builds compare equal for equal content.
fn compact_stored_field_digest(digest: &str) -> String {
    let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
    hex.chars().take(STORED_FIELD_DIGEST_HEX_LEN).collect()
}

/// Whether a stored per-field map agrees with the current one on `label`.
///
/// Both maps are sparse (an absent label means empty content); a legacy
/// full map stores the empty-content digest explicitly, which is what an
/// absent label compares equal to.
fn stored_field_matches(
    stored: &BTreeMap<String, String>,
    current: &BTreeMap<String, String>,
    label: &str,
) -> bool {
    match (current.get(label), stored.get(label)) {
        (Some(current), Some(stored)) => *current == compact_stored_field_digest(stored),
        (None, None) => true,
        (Some(current), None) => *current == field_digest(label, ""),
        (None, Some(stored)) => compact_stored_field_digest(stored) == field_digest(label, ""),
    }
}

/// The three fingerprint views of one rule, computed from a SINGLE
/// [`fingerprint_entries`] pass (issue #1872).
struct RuleFingerprintBundle {
    /// Whole-definition fingerprint (`sha256:<64 hex>`), before operator
    /// environment preference folding.
    fingerprint: String,
    /// Fingerprint with the `input` field excluded (issue #142 M1); equal to
    /// [`rule_fingerprint_no_input`] whenever the content-aware environment
    /// identity applies (it needs a `base_dir`, without which both modes
    /// degrade to the path-string-only environment).
    no_input_fingerprint: String,
    /// Sparse compact per-field digests: labels with non-empty content only,
    /// never `name`.
    fields: BTreeMap<String, String>,
}

/// Where a rule's relative script path anchors: the workflow directory, except
/// a `scratch = true` rule, whose relative scripts anchor to the run workdir
/// (issue #1486 review). Shared by config-change detection and the early
/// cutoff's [`current_rule_fingerprint`] so both hash the same script bytes.
fn rule_script_base<'a>(
    rule: &Rule,
    base_dir: Option<&'a Path>,
    workdir: Option<&'a Path>,
) -> Option<&'a Path> {
    if rule.scratch {
        workdir.or(base_dir)
    } else {
        base_dir
    }
}

/// Compute the whole fingerprint, the input-excluded fingerprint, and the
/// sparse per-field digests from one collection pass over the rule, sharing
/// the caller's file-tag cache (issue #1872: the detection loop used to walk
/// the entries three times per rule and persist all 19 labels).
#[allow(clippy::too_many_arguments)] // mirrors the fingerprint inputs
fn rule_fingerprint_bundle_with_cache(
    rule: &Rule,
    interpreter_map: &HashMap<String, String>,
    shell_prelude: Option<&str>,
    base_dir: Option<&Path>,
    config_vars: Option<&HashMap<String, String>>,
    script_base: Option<&Path>,
    env_tag_cache: &mut FingerprintTagCache,
) -> RuleFingerprintBundle {
    let entries = fingerprint_entries(
        rule,
        interpreter_map,
        shell_prelude,
        base_dir,
        config_vars,
        script_base,
        env_tag_cache,
        true,
        true,
    );
    let mut whole = Sha256::new();
    let mut without_input = Sha256::new();
    let mut fields = BTreeMap::new();
    for (label, content) in &entries {
        write_framed_field(&mut whole, label, content);
        if label != "input" {
            write_framed_field(&mut without_input, label, content);
        }
        // Storing an empty-content digest per label would repeat a
        // constant: an absent label means empty content (issue #1872).
        // `name` is redundant too — the map key is the rule name.
        if label != "name" && !content.is_empty() {
            fields.insert(label.clone(), field_digest(label, content));
        }
    }
    RuleFingerprintBundle {
        fingerprint: format!("sha256:{}", hex::encode(whole.finalize())),
        no_input_fingerprint: format!("sha256:{}", hex::encode(without_input.finalize())),
        fields,
    }
}

/// Fold the operator backend preference (issue #1605) into a rule
/// fingerprint: switching `OXO_FLOW_ENV_PREFER` / `[cluster]
/// environment_prefer` changes the selected backend and candidate order for
/// every rule that declares an environment, so completed work is invalidated
/// like any other environment change. A rule without an environment is
/// unaffected.
fn with_operator_env_preference(
    fingerprint: String,
    rule: &Rule,
    operator_prefer: Option<&[String]>,
) -> String {
    let Some(prefer) = operator_prefer.filter(|p| !p.is_empty()) else {
        return fingerprint;
    };
    if rule.environment.is_empty() {
        return fingerprint;
    }
    let selected = rule.environment.selected_backend_offline(Some(prefer));
    // A preference that resolves to the author's own offline pick changes
    // nothing statically — never invalidate on a redundant override. Real
    // host-capability switches are caught by the recorded-selected-backend
    // comparison below.
    if selected == rule.environment.selected_backend_offline(None) {
        return fingerprint;
    }
    let candidates = rule.environment.candidate_backends(Some(prefer));
    let material = format!(
        "{fingerprint}\u{1}selected_backend={selected}\u{1}candidates={}",
        candidates.join(","),
    );
    format!(
        "sha256:{}",
        hex::encode(Sha256::digest(material.as_bytes()))
    )
}
/// File-content tags, memoized across the rules of one analysis pass.
///
/// A cohort's rule instances share a handful of environment specs and script
/// files, so the per-call cache avoids re-reading and re-hashing the same
/// manifest/lock/script hundreds of times at run start. `None` means "not a
/// readable regular file" (missing/unreadable/non-regular), the degradation
/// state shared by environment specs and scripts.
type FingerprintTagCache = HashMap<PathBuf, Option<String>>;

/// Readable file-backed environment specs of `env`, as (hash label, path).
///
/// File identity rides in the label so the digest is bound to which spec
/// file it belongs to. The pixi entry also carries the sibling `pixi.lock`:
/// pixi resolves exact versions from the lockfile, so an in-place lock edit
/// changes the environment just as much as a manifest edit.
pub(crate) fn environment_spec_files(
    env: &crate::rule::EnvironmentSpec,
    base: &Path,
) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    for (kind, spec) in [
        ("conda", env.conda.as_deref()),
        ("mamba", env.mamba.as_deref()),
        ("pixi", env.pixi.as_deref()),
        ("venv", env.venv.as_deref()),
        ("venv_requirements", env.venv_requirements.as_deref()),
    ] {
        let Some(spec) = spec else { continue };
        let path = base.join(spec);
        if kind == "pixi" {
            let lock = path.parent().unwrap_or(base).join("pixi.lock");
            files.push((format!("environment_file:pixi.lock:{spec}"), lock));
        }
        files.push((format!("environment_file:{kind}:{spec}"), path));
    }
    files
}

fn environment_file_tags(
    env: &crate::rule::EnvironmentSpec,
    base_dir: Option<&Path>,
    cache: &mut FingerprintTagCache,
) -> Vec<(String, String)> {
    let Some(base) = base_dir else {
        return Vec::new();
    };
    environment_spec_files(env, base)
        .into_iter()
        .map(|(label, path)| {
            let tag = cache
                .entry(path.clone())
                .or_insert_with(|| {
                    Some(crate::environment::spec_content_tag(
                        &path.to_string_lossy(),
                    ))
                })
                .clone()
                .unwrap_or_default();
            (label, tag)
        })
        .filter(|(_, tag)| !tag.is_empty())
        .collect()
}

/// Content digest of a rule's declared `script` file, for the fingerprint
/// (issue #1486 A1).
///
/// The `script` field carries only the PATH (plus arguments), so an in-place
/// script edit used to leave the fingerprint byte-identical and a completed
/// rule kept serving stale outputs forever. `{config.*}` is expanded first —
/// the same values the executor bakes into the path at run time, so a
/// config-routed script (`{config.scripts_dir}/gen.py`) is content-checked
/// too — and the shared `script_target` resolver picks the file the
/// declaration executes (a bare token, or the script argument after an
/// interpreter). Its full SHA-256 joins the fingerprint next to the path.
/// Degradation matches `environment_file_tags`: a missing, unreadable, or
/// non-regular file contributes nothing, and a shell-expanded token
/// (`$PWD/…`, `~/…`, quotes) or a still-unexpanded wildcard is dynamic, so
/// it is not statically hashable either.
fn script_content_tag(
    rule: &Rule,
    script_base: Option<&Path>,
    config_vars: Option<&HashMap<String, String>>,
    cache: &mut FingerprintTagCache,
) -> Option<String> {
    let base = script_base?;
    let script = rule.script.as_deref()?;
    let expanded = match config_vars {
        Some(vars) => crate::executor::checkpoint::expand_config_in_path(script, vars),
        None => script.to_string(),
    };
    let target = crate::deep_check::script_target(&expanded)?;
    if !target.is_static() {
        return None;
    }
    let path = if Path::new(&target.path).is_absolute() {
        PathBuf::from(&target.path)
    } else {
        base.join(&target.path)
    };
    // `compute_file_checksum` stat-gates regular files before opening
    // (issue #714), so a writer-less FIFO cannot block the run start.
    cache
        .entry(path.clone())
        .or_insert_with(|| crate::executor::checkpoint::compute_file_checksum(&path).ok())
        .clone()
}

/// Prefixes identifying non-local container image references: `docker://`,
/// registry URLs, and singularity's own schemes never name a local file, so
/// they carry no local content identity. The `docker-archive:` /
/// `oci-archive:` URI schemes also name an archive payload, not a local
/// image path to stat, so they stay out of the local identity check too.
const NON_LOCAL_IMAGE_PREFIXES: &[&str] = &[
    "docker://",
    "library://",
    "oras://",
    "https://",
    "http://",
    "shub://",
    "instance://",
    "docker-archive:",
    "oci-archive:",
];

/// Content identity tag for a LOCAL singularity image path (issue #1719).
///
/// A singularity spec may name a local SIF on disk (`images/tools.sif`,
/// absolute or relative to the workflow directory). Its PATH alone cannot
/// detect an in-place image rebuild, so the fingerprint folds in the resolved
/// canonical path, size, and mtime (nanoseconds since the epoch) — a symlink
/// retarget or a rebuilt image changes the tag. Returns `None` for non-local
/// references (scheme prefixes), empty/whitespace-containing values, missing
/// files, directories, and unreadable metadata: those degrade to the
/// path-string-only fingerprint, matching `environment_file_tags` and
/// `spec_content_tag`.
fn local_image_identity(value: &str, base_dir: Option<&Path>) -> Option<String> {
    let base = base_dir?;
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        return None;
    }
    if NON_LOCAL_IMAGE_PREFIXES
        .iter()
        .any(|prefix| value.starts_with(prefix))
    {
        return None;
    }
    let path = base.join(value);
    // `metadata` follows symlinks: a symlink to a regular SIF is a local image.
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let canonical = std::fs::canonicalize(&path).ok()?;
    let modified = meta.modified().ok()?;
    let duration = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!(
        "canonical={};size={};mtime={}.{}",
        canonical.display(),
        meta.len(),
        duration.as_secs(),
        duration.subsec_nanos()
    ))
}

/// Append one `label\0content\0` framed field to a SHA-256 hasher.
fn write_framed_field(hasher: &mut Sha256, label: &str, content: &str) {
    hasher.update(label.as_bytes());
    hasher.update([0u8]);
    hasher.update(content.as_bytes());
    hasher.update([0u8]);
}

/// The ordered `(label, content)` pairs that make up a rule fingerprint.
///
/// The SINGLE collection site: [`rule_fingerprint_impl`] concatenates these
/// pairs into the whole digest and [`rule_fingerprint_fields_with_cache`]
/// digests each pair individually, so the two views can never drift.
/// `content_aware_env` folds the local singularity image identity into the
/// `environment` field (the legacy checkpoint-upgrade path passes `false` to
/// reproduce the pre-#1719 fingerprint byte for byte).
#[allow(clippy::too_many_arguments)] // orthogonal roots, config, caches, and flags
fn fingerprint_entries(
    rule: &Rule,
    interpreter_map: &HashMap<String, String>,
    shell_prelude: Option<&str>,
    base_dir: Option<&Path>,
    config_vars: Option<&HashMap<String, String>>,
    script_base: Option<&Path>,
    env_tag_cache: &mut FingerprintTagCache,
    include_input: bool,
    content_aware_env: bool,
) -> Vec<(String, String)> {
    // Field name + value pairs separated by NUL bytes: unambiguous framing,
    // deterministic ordering (maps sorted by key, lists in semantic order).
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut add = |label: &str, content: &str| {
        entries.push((label.to_string(), content.to_string()));
    };

    add("name", &rule.name);
    // The workflow shell prelude changes every rule's execution semantics
    // (issue #92): enabling or editing it must invalidate completed rules —
    // their outputs were produced under different shell strictness.
    add("shell_prelude", shell_prelude.unwrap_or(""));
    add("shell", rule.shell.as_deref().unwrap_or(""));
    add("script", rule.script.as_deref().unwrap_or(""));
    // Issue #1486 A1: `script` is a PATH, so an in-place body edit left the
    // fingerprint identical and the rule stayed "already completed" forever.
    // Fold the readable script file's content digest in beside the path (the
    // path string above still binds arguments and the declaration itself).
    if let Some(tag) = script_content_tag(rule, script_base, config_vars, env_tag_cache) {
        add("script_content", &tag);
    }
    if include_input {
        add("input", &canonical_file_patterns(&rule.input));
    }
    add("output", &canonical_file_patterns(&rule.output));
    // #533: both fields are config-expanded at runtime — `output_pattern`
    // before discovery, `log` at rule completion. Leaving them out made
    // the fingerprint identical across a changed key, so completed rules
    // were reused against stale inputs.
    add(
        "output_pattern",
        rule.output_pattern.as_deref().unwrap_or(""),
    );
    add("log", rule.log.as_deref().unwrap_or(""));
    add("benchmark", rule.benchmark.as_deref().unwrap_or(""));
    add("envvars", &canonical_string_map(&rule.envvars));
    add("params", &canonical_toml_map(&rule.params));
    add("when", rule.when.as_deref().unwrap_or(""));
    add("pre_exec", rule.pre_exec.as_deref().unwrap_or(""));
    add("on_success", rule.on_success.as_deref().unwrap_or(""));
    add("on_failure", rule.on_failure.as_deref().unwrap_or(""));
    add(
        "input_function",
        rule.input_function.as_deref().unwrap_or(""),
    );
    add("env_group", rule.env_group.as_deref().unwrap_or(""));

    // Resolved interpreter mirrors build_execution_command: the override
    // wins (if valid), otherwise the extension is looked up in the map.
    // The fingerprint stays infallible: a rejected override contributes ""
    // (parse-time validation rejects the workflow before a fingerprint
    // would ever be computed for it).
    let resolved_interpreter = rule
        .script
        .as_ref()
        .and_then(|script_path| {
            let base = script_path.split_whitespace().next().unwrap_or(script_path);
            crate::executor::process::detect_interpreter(
                base,
                rule.interpreter.as_deref(),
                interpreter_map,
            )
            .ok()
            .flatten()
        })
        .unwrap_or_default();
    add("interpreter", &resolved_interpreter);

    // EnvironmentSpec is a fixed-field struct (no maps) — toml serialization
    // is deterministic. Environment changes alter tool versions and results.
    // Issue #1719: a local singularity image is a file on disk; its path in
    // the spec cannot see an in-place rebuild or a symlink retarget. When
    // the workflow directory is known, the `environment` field hashes the
    // spec with the singularity path normalized and the image's canonical
    // path/size/mtime added as `singularity_image`.
    let singularity_identity = if content_aware_env {
        rule.environment
            .singularity
            .as_deref()
            .and_then(|value| local_image_identity(value, base_dir))
    } else {
        None
    };
    let env = match singularity_identity {
        Some(_) => {
            let mut normalized = rule.environment.clone();
            normalized.singularity = Some("<local-image>".to_string());
            toml::to_string(&normalized).unwrap_or_default()
        }
        None => toml::to_string(&rule.environment).unwrap_or_default(),
    };
    add("environment", &env);
    if let Some(tag) = singularity_identity {
        add("singularity_image", &tag);
    }
    // The serialized spec holds only the PATH of a file-backed environment
    // (pixi manifest, conda/mamba YAML, venv requirements). Editing such a
    // file in place — e.g. committing a reproducibility-pinned `pixi.lock` —
    // leaves the spec string untouched, so completed rules silently kept
    // running under the old environment. When the workflow directory is
    // known, fold every readable spec file's content digest (plus the pixi
    // sibling lockfile) into the fingerprint. Unreadable or non-file specs
    // contribute nothing, matching the reference_fingerprint degradation
    // policy (issue #97) and spec_content_tag's named-env policy (#532).
    for (label, tag) in environment_file_tags(&rule.environment, base_dir, env_tag_cache) {
        add(&label, &tag);
    }

    entries
}

#[allow(clippy::too_many_arguments)] // orthogonal roots, config, caches, and flags
fn rule_fingerprint_impl(
    rule: &Rule,
    interpreter_map: &HashMap<String, String>,
    shell_prelude: Option<&str>,
    base_dir: Option<&Path>,
    config_vars: Option<&HashMap<String, String>>,
    script_base: Option<&Path>,
    env_tag_cache: &mut FingerprintTagCache,
    include_input: bool,
    content_aware_env: bool,
) -> String {
    let entries = fingerprint_entries(
        rule,
        interpreter_map,
        shell_prelude,
        base_dir,
        config_vars,
        script_base,
        env_tag_cache,
        include_input,
        content_aware_env,
    );
    let mut hasher = Sha256::new();
    for (label, content) in &entries {
        write_framed_field(&mut hasher, label, content);
    }
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// The fingerprint config-change detection would store for `rule` right now:
/// same inputs, same script anchoring, same operator preference as
/// [`detect_config_changes_with_replay_and_prefer`]. The early cutoff compares
/// it with the recorded one at dispatch time.
pub fn current_rule_fingerprint(
    rule: &Rule,
    interpreter_map: &HashMap<String, String>,
    shell_prelude: Option<&str>,
    base_dir: &Path,
    workdir: &Path,
    current: &HashMap<String, toml::Value>,
    operator_prefer: Option<&[String]>,
) -> String {
    let script_base = rule_script_base(rule, Some(base_dir), Some(workdir));
    let fingerprint = rule_fingerprint_impl(
        rule,
        interpreter_map,
        shell_prelude,
        Some(base_dir),
        Some(&config_placeholder_map(current)),
        script_base,
        &mut FingerprintTagCache::new(),
        true,
        true,
    );
    with_operator_env_preference(fingerprint, rule, operator_prefer)
}

/// SHA-256 fingerprint of a reference definition plus the config values its
/// build command references.
///
/// A mismatch (build/source/output edited, or a referenced config key
/// changed) means the artifact must be rebuilt.
///
/// `resolved_source` is the source path with `{config.*}` already expanded
/// (the caller resolves it against the workdir). When it names a readable
/// local file, the file's size, mtime, and — below
/// [`crate::executor::checkpoint::MANIFEST_HASH_MAX_BYTES`] — content hash
/// join the fingerprint (issue #97): the source PATH string alone cannot
/// detect a same-path replacement, which left artifacts silently stale
/// (live: a regenerated genome.fa never rebuilt its STAR index). A missing
/// or unreadable source degrades to the path-string-only fingerprint — the
/// same policy as the freshness checks, so a first build in a pre-fetch
/// state never errors out. Note the asymmetry: when the checkpoint already
/// stores a content-bearing fingerprint, a later missing source mismatches
/// and the rebuild fails loudly — the safe direction, never silently
/// serving an artifact whose source state cannot be verified.
pub fn reference_fingerprint(
    def: &ReferenceDef,
    config: &HashMap<String, toml::Value>,
    resolved_source: Option<&Path>,
) -> String {
    let mut hasher = Sha256::new();
    let mut add = |label: &str, content: &str| {
        hasher.update(label.as_bytes());
        hasher.update([0u8]);
        hasher.update(content.as_bytes());
        hasher.update([0u8]);
    };

    add("source", def.source.as_deref().unwrap_or(""));
    add("output", &def.output);
    add("build", &def.build);
    // A rebuild under a different environment is a different artifact.
    add("environment", &format!("{:?}", def.environment));

    // Config values referenced anywhere in source/output/build, sorted by key
    // so HashMap iteration order never leaks into the fingerprint.
    let braced = &*CONFIG_BRACED_RE;
    let mut referenced: BTreeMap<String, String> = BTreeMap::new();
    for text in [def.source.as_deref().unwrap_or(""), &def.output, &def.build] {
        for cap in braced.captures_iter(text) {
            let key = cap[1].to_string();
            if let Some(value) = config.get(&key) {
                referenced.insert(key, config_value_string(value));
            }
        }
    }
    for (key, value) in referenced {
        add(&key, &value);
    }

    // Source content guard (issue #97): size + mtime + content hash, through
    // the SAME helpers as input manifests (issue #72) so the two
    // invalidation layers cannot drift. A directory or unreadable file
    // contributes nothing beyond the path string hashed above.
    if let Some(path) = resolved_source
        && let Ok(md) = std::fs::metadata(path)
        && md.is_file()
    {
        add("source:size", &md.len().to_string());
        add(
            "source:mtime",
            &crate::executor::checkpoint::mtime_nanos(&md).to_string(),
        );
        if let Some(hash) = crate::executor::checkpoint::content_hash_if_small(path, &md) {
            add("source:hash", &hash);
        }
    }

    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// [`reference_fingerprint`] with the backend the resolver selected for the
/// reference's environment on this host (issue #1605): a fallback or operator
/// selection different from the author's offline pick changes the build
/// environment, so the stored fingerprint changes and the artifact rebuilds.
/// When the selection matches the offline author pick the result is
/// byte-identical to [`reference_fingerprint`], so existing checkpoints keep
/// their fingerprints.
pub fn reference_fingerprint_with_selected(
    def: &crate::config::ReferenceDef,
    config: &HashMap<String, toml::Value>,
    resolved_source: Option<&Path>,
    selected_backend: Option<&str>,
) -> String {
    let fingerprint = reference_fingerprint(def, config, resolved_source);
    let Some(environment) = def.environment.as_ref() else {
        return fingerprint;
    };
    let Some(selected) = selected_backend else {
        return fingerprint;
    };
    if environment.selected_backend_offline(None) == selected {
        return fingerprint;
    }
    format!(
        "sha256:{}",
        hex::encode(Sha256::digest(
            format!("{fingerprint}\u{1}selected_backend={selected}").as_bytes()
        ))
    )
}

/// Display text for "no environment spec" in a rule-definition change detail.
/// A rule without an environment stores no summary (issue #1872); when the
/// environment field changes from or to "no environment", the detail line
/// renders this text for that side.
const NO_ENVIRONMENT_SUMMARY: &str = "(none)";

/// Human-readable one-line summary of an environment spec (issue #1719).
///
/// A spec with exactly one scalar backend (the common `singularity =
/// "FOLDER/a.sif"` case) renders as just the value; multi-field specs render
/// `field=value` pairs joined with `", "`; modules/prefer lists render as
/// `modules=[a,b]` / `prefer=[...]`; an empty spec renders `"(none)"`.
///
/// This is the raw rendering: `{config.<key>}` placeholders inside the spec
/// are already expanded, so a `sensitive = true` value may appear verbatim.
/// Change detection masks the result with [`crate::executor::process::mask_sensitive`]
/// before it is persisted or displayed (issue #1719).
pub fn rule_environment_summary(env: &crate::rule::EnvironmentSpec) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut scalar_parts = 0usize;
    for (field, text) in env.config_ref_fields() {
        match field {
            "modules" => {
                if !env.modules.is_empty() && !parts.iter().any(|part| part.starts_with("modules="))
                {
                    parts.push(format!("modules=[{}]", env.modules.join(",")));
                }
            }
            "prefer" => {
                if !env.prefer.is_empty() && !parts.iter().any(|part| part.starts_with("prefer=")) {
                    parts.push(format!("prefer=[{}]", env.prefer.join(",")));
                }
            }
            _ => {
                if text.is_empty() {
                    continue;
                }
                scalar_parts += 1;
                parts.push(format!("{field}={text}"));
            }
        }
    }
    if parts.is_empty() {
        return NO_ENVIRONMENT_SUMMARY.to_string();
    }
    if parts.len() == 1 && scalar_parts == 1 {
        // A lone scalar backend: show just the value (field label is noise).
        return parts[0]
            .split_once('=')
            .map(|(_, value)| value.to_string())
            .unwrap_or_else(|| parts[0].clone());
    }
    parts.join(", ")
}

/// One rule whose structural fingerprint changed (issue #1719): WHERE the
/// definition changed (display field names, fixed order) and — when the
/// environment changed and both summaries are known — the old/new
/// environment summary for the detail line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleFingerprintChange {
    /// Rule name.
    pub rule: String,
    /// Normalized display names of the changed fields (deduped, fixed order).
    /// Empty when the checkpoint predates per-field digests or the change is
    /// not attributable to a single field (e.g. operator preference).
    pub fields: Vec<String>,
    /// `(old, new)` environment summaries when the `environment` field
    /// changed and the checkpoint recorded a different summary. Both sides
    /// are masked: sensitive `[config]` values are replaced with `***`
    /// (issue #1719), including an unmasked summary read from a checkpoint
    /// written before masking existed.
    pub environment: Option<(String, String)>,
}

/// Fixed display order and normalization for per-field fingerprint labels
/// (issue #1719). `script_content` folds into `script`, environment file
/// tags and `singularity_image` fold into `environment`.
const FINGERPRINT_FIELD_DISPLAY: &[(&str, &str)] = &[
    ("shell", "shell"),
    ("script", "script"),
    ("script_content", "script"),
    ("input", "input"),
    ("output", "output"),
    ("output_pattern", "output_pattern"),
    ("log", "log"),
    ("benchmark", "benchmark"),
    ("envvars", "envvars"),
    ("params", "params"),
    ("when", "when"),
    ("pre_exec", "pre_exec"),
    ("on_success", "on_success"),
    ("on_failure", "on_failure"),
    ("input_function", "input_function"),
    ("env_group", "env_group"),
    ("shell_prelude", "shell_prelude"),
    ("interpreter", "interpreter"),
    ("environment", "environment"),
    ("singularity_image", "environment"),
];

/// Normalize a raw fingerprint field label to its display name.
fn fingerprint_field_display(label: &str) -> &str {
    if label.starts_with("environment_file:") {
        return "environment";
    }
    FINGERPRINT_FIELD_DISPLAY
        .iter()
        .find(|(raw, _)| *raw == label)
        .map(|(_, display)| *display)
        .unwrap_or(label)
}

/// Normalize the set of changed raw fingerprint labels into the ordered,
/// deduped display-name list (issue #1719). `"name"` and empty labels are
/// never reported.
pub(crate) fn changed_fingerprint_fields<'a>(
    changed_labels: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let changed: HashSet<&str> = changed_labels.into_iter().collect();
    let mut fields: Vec<String> = Vec::new();
    for (raw, display) in FINGERPRINT_FIELD_DISPLAY {
        if changed.contains(raw) && !fields.iter().any(|existing| existing == display) {
            fields.push((*display).to_string());
        }
    }
    // Unknown labels (not in the order table, e.g. future fields) come
    // last, sorted by label so the detail is deterministic.
    let mut unknown: Vec<&str> = changed
        .iter()
        .copied()
        .filter(|raw| *raw != "name" && !raw.is_empty())
        .filter(|raw| {
            !FINGERPRINT_FIELD_DISPLAY
                .iter()
                .any(|(known, _)| known == raw)
        })
        .collect();
    unknown.sort_unstable();
    for raw in unknown {
        let display = fingerprint_field_display(raw);
        if !fields.iter().any(|existing| existing == display) {
            fields.push(display.to_string());
        }
    }
    fields
}

/// Render a [`RuleFingerprintChange`] as the parenthesized detail text of a
/// `rule definition changed: <rule> (<detail>)` line (issue #1719), shared by
/// the run summary and the dry-run plan. Returns `None` when there is no
/// detail to show (legacy checkpoints and unattributable changes).
pub fn rule_change_detail(change: &RuleFingerprintChange) -> Option<String> {
    let parts: Vec<String> = change
        .fields
        .iter()
        .map(|field| match (&change.environment, field.as_str()) {
            (Some((old, new)), "environment") => format!("environment: {old} → {new}"),
            _ => field.clone(),
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

/// Outcome of comparing the checkpoint against the current workflow + config.
#[derive(Debug, Clone, Default)]
pub struct ConfigChangeReport {
    /// The checkpoint predates config tracking: nothing was invalidated and
    /// a snapshot/fingerprints were recorded going forward (one-time window,
    /// documented behavior).
    pub is_legacy: bool,
    /// [`Self::is_legacy`] was observed on a checkpoint that already recorded
    /// execution work — a genuinely pre-tracking checkpoint. `false` on a
    /// first run, which takes the same bootstrap path but has nothing to
    /// announce.
    pub had_prior_state: bool,
    /// Keys present in both snapshot and current config with different values.
    pub changed_keys: Vec<String>,
    /// Keys present only in the current config (previously expanded to the
    /// literal placeholder — outputs differ, so referencing rules re-run).
    pub added_keys: Vec<String>,
    /// Keys present only in the snapshot (expansion now produces the literal
    /// placeholder — outputs differ, so referencing rules re-run).
    pub removed_keys: Vec<String>,
    /// Rules whose stored structural fingerprint differs from the current one.
    pub fingerprint_mismatches: Vec<String>,
    /// Per-rule detail for [`Self::fingerprint_mismatches`] (issue #1719):
    /// which fields changed and, for an environment change, the old/new
    /// environment summary. Sorted by rule name; an entry for every mismatch
    /// (its `fields` is empty when the checkpoint predates per-field digests
    /// or the change cannot be attributed to a single field).
    pub fingerprint_change_details: Vec<RuleFingerprintChange>,
    /// Rules whose recorded selected environment backend differs from the
    /// backend the resolver selects on this host under the current operator
    /// preference (issue #1605): host-capability fallback or an operator
    /// override changed the executing backend, so the rule must re-run.
    pub environment_backend_changes: Vec<String>,
    /// Completed rules whose fingerprint differed ONLY in the sample-derived
    /// input list (`expand_inputs` over an engine-injected key, issue #142
    /// M1): NOT invalidated — toggling `--samples` must not re-run gather
    /// rules. The input-manifest check still re-verifies set + content, so a
    /// genuine input edit invalidates there.
    pub sample_selection_exempt: Vec<String>,
    /// Rules directly affected (reference a changed key or mismatch).
    pub directly_affected: Vec<String>,
    /// Completed rules whose `when` gate references changed keys but whose
    /// verdict is unchanged under the new config — NOT invalidated; their
    /// checkpoint entry is reused (issue #198). Safe because interpolation
    /// channels invalidate separately and the input-manifest check still
    /// verifies file sets independently.
    pub when_gate_exempt: Vec<String>,
    /// Rules invalidated because their `when` gate's truth value flipped
    /// between the recorded run and the current config, in either direction
    /// (issue #198): a flipped producer changes what its consumers see.
    pub when_flip_invalidated: Vec<String>,
    /// Full invalidation set: directly affected rules plus their transitive
    /// DAG dependents. These were removed from `completed_rules`.
    pub invalidated: Vec<String>,
}

/// Apply the per-rule environment-summary updates from one detection pass:
/// insert the masked summary where the rule has an environment, drop any
/// stale entry where it no longer does (issue #1872).
fn apply_env_summaries(
    stored: &mut BTreeMap<String, String>,
    updates: BTreeMap<String, Option<String>>,
) {
    for (rule, summary) in updates {
        match summary {
            Some(summary) => {
                stored.insert(rule, summary);
            }
            None => {
                stored.remove(&rule);
            }
        }
    }
}

/// Compare the checkpoint against the current workflow and config, mutate the
/// checkpoint accordingly, and report what changed.
///
/// Side effects on `checkpoint`:
/// - rules in the invalidation set are removed from `completed_rules`;
/// - `config_snapshot` is rewritten from `current` (engine-injected keys
///   excluded, sensitive keys hashed);
/// - `rule_fingerprints` is updated for every rule in `rules` (bootstrap for
///   legacy checkpoints and rules entering a run for the first time);
/// - `rule_environment_summary` is rewritten from each rule's materialized
///   environment with sensitive `[config]` values masked to `***`
///   (issue #1719).
#[allow(clippy::too_many_arguments)]
pub fn detect_config_changes(
    checkpoint: &mut CheckpointState,
    rules: &[Rule],
    dag: &WorkflowDag,
    current: &HashMap<String, toml::Value>,
    sensitive_keys: &HashSet<String>,
    interpreter_map: &HashMap<String, String>,
    shell_prelude: Option<&str>,
    base_dir: Option<&Path>,
) -> ConfigChangeReport {
    detect_config_changes_with_replay(
        checkpoint,
        rules,
        dag,
        current,
        sensitive_keys,
        interpreter_map,
        shell_prelude,
        base_dir,
        None,
        None,
    )
}

/// [`detect_config_changes`] with runtime-gate replay (issue #282).
///
/// `workdir` is the run's working directory: runtime file functions in
/// `when` strings (`reads_count` / `wc_lines` / `file_size` /
/// `regex_extract`, `json_value`) resolve their relative paths against it, so a
/// *threshold* change (e.g.
/// `config.min_reads`) re-evaluates each instance's gate on the files the
/// previous run produced and flips/keeps the verdict like any other gate —
/// instead of being vacuously true and needing `--force`. `config` supplies
/// the per-instance wildcard bindings (`[[values]]` / `[[pairs]]`) that the
/// executor will merge into the gate's wildcard context, so replay sees
/// exactly the paths the executor will see. `None` workdir / no config
/// keeps the plan-time semantics (missing file → deferred-true).
#[allow(clippy::too_many_arguments)] // replay needs plan+run context; all optional except checkpoint/rules
pub fn detect_config_changes_with_replay(
    checkpoint: &mut CheckpointState,
    rules: &[Rule],
    dag: &WorkflowDag,
    current: &HashMap<String, toml::Value>,
    sensitive_keys: &HashSet<String>,
    interpreter_map: &HashMap<String, String>,
    shell_prelude: Option<&str>,
    base_dir: Option<&Path>,
    workdir: Option<&Path>,
    config: Option<&crate::config::WorkflowConfig>,
) -> ConfigChangeReport {
    detect_config_changes_with_replay_and_prefer(
        checkpoint,
        rules,
        dag,
        current,
        sensitive_keys,
        interpreter_map,
        shell_prelude,
        base_dir,
        workdir,
        config,
        None,
    )
}

/// [`detect_config_changes_with_replay`] with an explicit operator backend
/// preference list (`OXO_FLOW_ENV_PREFER` / `[cluster] environment_prefer`,
/// issue #1605): a change to the preference re-fingerprints every rule that
/// declares an environment, invalidating completed work exactly like any
/// other environment change.
#[allow(clippy::too_many_arguments)]
pub fn detect_config_changes_with_replay_and_prefer(
    checkpoint: &mut CheckpointState,
    rules: &[Rule],
    dag: &WorkflowDag,
    current: &HashMap<String, toml::Value>,
    sensitive_keys: &HashSet<String>,
    interpreter_map: &HashMap<String, String>,
    shell_prelude: Option<&str>,
    base_dir: Option<&Path>,
    workdir: Option<&Path>,
    config: Option<&crate::config::WorkflowConfig>,
    operator_prefer: Option<&[String]>,
) -> ConfigChangeReport {
    // A checkpoint with neither snapshot nor fingerprints predates config
    // tracking: bootstrap only (no invalidation) — documented one-time window.
    let is_legacy =
        checkpoint.config_snapshot.is_empty() && checkpoint.rule_fingerprints.is_empty();
    // Distinguish a genuinely pre-tracking checkpoint (it already recorded
    // work) from a FIRST run (empty state, same bootstrap path). Only the
    // former deserves the "checkpoint predates config tracking" note; on a
    // fresh run the snapshot is simply being created (audit C10). Run-shaping
    // fields (`workdir`, `workflow_path`) are already set before this call,
    // so only execution bookkeeping counts as prior state.
    let had_prior_state = !checkpoint.completed_rules.is_empty()
        || !checkpoint.failed_rules.is_empty()
        || !checkpoint.running.is_empty()
        || !checkpoint.interrupted_rules.is_empty()
        || !checkpoint.rerun_required.is_empty()
        || !checkpoint.benchmarks.is_empty()
        || !checkpoint.input_manifests.is_empty()
        || !checkpoint.rule_runs.is_empty()
        || !checkpoint.tombstones.is_empty()
        || !checkpoint.reentries.is_empty();

    // ── 1. Config key diff (engine-injected keys excluded) ───────────────
    let effective_sensitive = effective_sensitive_keys(sensitive_keys, config);
    let mut changed_keys: Vec<String> = Vec::new();
    let mut added_keys: Vec<String> = Vec::new();
    let mut removed_keys: Vec<String> = Vec::new();
    let mut all_diff_keys: Vec<String> = Vec::new();
    for (key, current_value) in current {
        if is_engine_injected_key_in(key, config) {
            continue;
        }
        let current_str = snapshot_value(current_value, effective_sensitive.contains(key));
        match checkpoint.config_snapshot.get(key) {
            None => {
                added_keys.push(key.clone());
                all_diff_keys.push(key.clone());
            }
            Some(old) if *old != current_str => {
                changed_keys.push(key.clone());
                all_diff_keys.push(key.clone());
            }
            _ => {}
        }
    }
    for key in checkpoint.config_snapshot.keys() {
        if !is_engine_injected_key_in(key, config) && !current.contains_key(key) {
            removed_keys.push(key.clone());
            all_diff_keys.push(key.clone());
        }
    }
    for list in [&mut changed_keys, &mut added_keys, &mut removed_keys] {
        list.sort();
    }
    all_diff_keys.sort();
    all_diff_keys.dedup();

    // ── 2. Rule fingerprints (all rules in this run) ─────────────────────
    let graph = ConfigReferenceGraph::from_rules(rules);
    let mut current_fingerprints: HashMap<String, String> = HashMap::new();
    let mut current_no_input_fingerprints: HashMap<String, String> = HashMap::new();
    let mut current_fields: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    // `Some(summary)` records the rule's masked environment summary; `None`
    // drops a stale stored entry for a rule that now has no environment
    // (issue #1872: absent means "no environment").
    let mut current_env_summaries: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut fingerprint_mismatches: Vec<String> = Vec::new();
    let mut fingerprint_change_details: Vec<RuleFingerprintChange> = Vec::new();
    let mut sample_selection_exempt: Vec<String> = Vec::new();
    // Env-file digests are shared across instances of the same template;
    // read and hash each distinct file once for the whole pass.
    let mut env_tag_cache = FingerprintTagCache::new();
    // `{config.*}` expansion for script-path content probes: the same values
    // the executor bakes into a config-routed script path at run time.
    let config_vars = config_placeholder_map(current);
    // Issue #1719: `rule.environment` is the materialized spec — `{config.*}`
    // placeholders (issue #1718) may have baked a `sensitive = true` value
    // into it. Mask those values out of every summary this pass persists or
    // reports.
    let sensitive_values = sensitive_config_values(current, sensitive_keys, config);
    for rule in rules {
        // Script paths follow the executor: the workflow directory, except a
        // `scratch = true` rule, whose relative scripts anchor to the run
        // workdir (issue #1486 review). `workdir` is the replay/run workdir.
        let script_base = rule_script_base(rule, base_dir, workdir);
        let bundle = rule_fingerprint_bundle_with_cache(
            rule,
            interpreter_map,
            shell_prelude,
            base_dir,
            Some(&config_vars),
            script_base,
            &mut env_tag_cache,
        );
        let fingerprint = with_operator_env_preference(bundle.fingerprint, rule, operator_prefer);
        let no_input_fingerprint =
            with_operator_env_preference(bundle.no_input_fingerprint, rule, operator_prefer);
        let fields = bundle.fields;
        // A spec with no environment summary stores no entry: absent means
        // "no environment" (issue #1872). Keyed on the rendered summary, not
        // on `is_empty()` — a prefix-only spec (e.g. `conda_prefix` alone)
        // is non-empty but has no rendered field.
        let env_summary = {
            let summary = rule_environment_summary(&rule.environment);
            if summary == NO_ENVIRONMENT_SUMMARY {
                None
            } else {
                Some(crate::executor::process::mask_sensitive(
                    &summary,
                    &sensitive_values,
                ))
            }
        };
        if let Some(stored) = checkpoint.rule_fingerprints.get(&rule.name)
            && *stored != fingerprint
            && checkpoint.is_completed(&rule.name)
        {
            // Issue #1719: a checkpoint that predates per-field digests (and
            // the content-aware local-image environment identity) stores the
            // legacy fingerprint. Recompute it and treat an equal value as a
            // silent upgrade — no spurious "rule definition changed" line.
            let stored_fields = checkpoint.rule_fingerprint_fields.get(&rule.name);
            let is_legacy_upgrade = stored_fields.is_none() && {
                let legacy = with_operator_env_preference(
                    rule_fingerprint_impl(
                        rule,
                        interpreter_map,
                        shell_prelude,
                        base_dir,
                        Some(&config_vars),
                        script_base,
                        &mut env_tag_cache,
                        true,
                        false,
                    ),
                    rule,
                    operator_prefer,
                );
                legacy == *stored
            };
            // Issue #142 M1: an expand_inputs-over-injected-key rule bakes
            // the --samples selection into its input list, so the full
            // fingerprint differs on every subset run. When the
            // input-excluded fingerprint still matches, the ONLY change is
            // the selection — not an invalidation (the input-manifest check
            // re-verifies set + content later, so a genuine input edit still
            // invalidates there). Checkpoints from older binaries carry no
            // input-excluded fingerprints — those keep invalidating.
            let selection_only = !is_legacy_upgrade
                && expand_inputs_refs_engine_injected(rule, config)
                && checkpoint.rule_fingerprints_no_input.get(&rule.name)
                    == Some(&no_input_fingerprint);
            if selection_only {
                sample_selection_exempt.push(rule.name.clone());
            } else if !is_legacy_upgrade {
                fingerprint_mismatches.push(rule.name.clone());
                let changed_fields = match stored_fields {
                    Some(stored_fields) => {
                        let mut changed: Vec<&str> = stored_fields
                            .keys()
                            .chain(fields.keys())
                            // The current map never stores `name` (the key is
                            // the rule name); a legacy full map does. Skip it
                            // before comparing so it is not reported changed.
                            .filter(|label| label.as_str() != "name")
                            .filter(|label| !stored_field_matches(stored_fields, &fields, label))
                            .map(String::as_str)
                            .collect();
                        changed.sort_unstable();
                        changed.dedup();
                        changed_fingerprint_fields(changed)
                    }
                    // Legacy checkpoint: mismatch is genuine but unattributable.
                    None => Vec::new(),
                };
                let environment = if changed_fields.iter().any(|field| field == "environment") {
                    // Mask the stored old summary too: a checkpoint written
                    // before masking existed may carry the secret verbatim,
                    // and it must not be echoed back (issue #1719). Compare
                    // masked old against masked new so a secret-only change
                    // (both sides `***`) reports no no-op `old → old` line.
                    // With per-field data recorded, an absent stored summary
                    // (or the `(none)` an earlier build stored explicitly)
                    // means the rule had no environment spec (issue #1872).
                    let new_summary = env_summary
                        .clone()
                        .unwrap_or_else(|| NO_ENVIRONMENT_SUMMARY.to_string());
                    checkpoint
                        .rule_environment_summary
                        .get(&rule.name)
                        .map(|old| crate::executor::process::mask_sensitive(old, &sensitive_values))
                        .or_else(|| Some(NO_ENVIRONMENT_SUMMARY.to_string()))
                        .filter(|old| old != &new_summary)
                        .map(|old| (old, new_summary))
                } else {
                    None
                };
                fingerprint_change_details.push(RuleFingerprintChange {
                    rule: rule.name.clone(),
                    fields: changed_fields,
                    environment,
                });
            }
        }
        current_fingerprints.insert(rule.name.clone(), fingerprint);
        current_no_input_fingerprints.insert(rule.name.clone(), no_input_fingerprint);
        current_fields.insert(rule.name.clone(), fields);
        current_env_summaries.insert(rule.name.clone(), env_summary);
    }
    fingerprint_mismatches.sort();
    fingerprint_change_details.sort_by(|a, b| a.rule.cmp(&b.rule));
    sample_selection_exempt.sort();

    // ── 3. When-gate verdicts under the CURRENT config (issue #198) ──────
    // The same evaluator the executor uses at execution time, with an empty
    // wildcard context: expansion bakes kept instances' bindings into their
    // `when` as literals, which this evaluator resolves identically.
    //
    // Runtime file functions (issue #282): with a run workdir, per-instance
    // bindings are merged into the wildcard context (exactly what
    // `execute_rule_with_bindings` hands the executor) so path arguments
    // like `'{sample}/trimmed/{sample}.fq.gz'` expand, and the evaluator
    // runs with the workdir — a produced file yields its real verdict, so a
    // threshold change flips the gate and invalidates just the boundary
    // samples. Rules with no stored runtime verdict (never run / older
    // checkpoint) defer at plan time (missing file → true) and stay in the
    // conservative one-time adoption window below.
    let current_verdicts: HashMap<String, bool> = rules
        .iter()
        .filter_map(|rule| {
            rule.when.as_ref().map(|condition| {
                let wildcard_values: HashMap<String, String> = config
                    .map(|cfg| cfg.instance_bindings(&rule.name))
                    .unwrap_or_default();
                (
                    rule.name.clone(),
                    evaluate_condition_with_workdir_and_base_dir(
                        condition,
                        current,
                        &wildcard_values,
                        workdir,
                        base_dir,
                    ),
                )
            })
        })
        .collect();

    // ── 4. Bootstrap path: record provenance, keep everything completed ──
    if is_legacy {
        checkpoint.config_snapshot = build_config_snapshot(current, sensitive_keys, config);
        checkpoint.rule_fingerprints.extend(current_fingerprints);
        checkpoint
            .rule_fingerprints_no_input
            .extend(current_no_input_fingerprints);
        checkpoint.rule_fingerprint_fields.extend(current_fields);
        apply_env_summaries(
            &mut checkpoint.rule_environment_summary,
            current_env_summaries,
        );
        checkpoint.when_verdicts.extend(current_verdicts);
        return ConfigChangeReport {
            is_legacy: true,
            had_prior_state,
            ..Default::default()
        };
    }

    // ── 4b. Environment backend selection drift (issue #1605) ─────────────
    // A recorded per-rule selected backend that differs from the backend the
    // resolver selects on THIS host under the current operator preference
    // (host-capability fallback, e.g. pixi -> system when pixi is missing, or
    // an operator override) is an environment change: re-run the rule and its
    // downstream closure. Only rules with a recorded backend are checked, so
    // legacy checkpoints and fresh runs do no probing here.
    let mut environment_backend_changes: Vec<String> = Vec::new();
    let has_recorded_backends = rules.iter().any(|rule| {
        !rule.environment.is_empty()
            && checkpoint
                .rule_runs
                .get(&rule.name)
                .and_then(|r| r.selected_backend.as_deref())
                .is_some()
    });
    if has_recorded_backends {
        let resolver = crate::environment::EnvironmentResolver::new()
            .with_operator_prefer(operator_prefer.map(<[String]>::to_vec));
        for rule in rules {
            if rule.environment.is_empty() {
                continue;
            }
            let Some(recorded) = checkpoint
                .rule_runs
                .get(&rule.name)
                .and_then(|r| r.selected_backend.as_deref())
            else {
                continue;
            };
            let current =
                resolver.selected_backend_or_offline_with_env(&rule.environment, &rule.envvars);
            if recorded != current {
                environment_backend_changes.push(rule.name.clone());
            }
        }
        environment_backend_changes.sort();
    }

    // ── 5. Affected rules + DAG downstream closure ───────────────────────
    // Interpolation is the conservative channel: a changed value baked into
    // shell/IO/params changes what runs.
    let mut directly_affected: HashSet<String> =
        graph.interpolating_rules_referencing(all_diff_keys.iter().map(String::as_str));
    directly_affected.extend(fingerprint_mismatches.iter().cloned());
    directly_affected.extend(environment_backend_changes.iter().cloned());

    // A rule gated off in BOTH the stored and the current verdict is
    // skipped this run no matter what changed — listing it as
    // invalidated/directly-affected only put gate-off names in the banner's
    // lists and counts (issue #739). Verdicts stay recorded below, so a
    // gate that later flips true still invalidates through the when-channel
    // (a true→false flip keeps its seed here: its cached output must stop
    // being served). Closure through a dropped seed is correct: a skipped
    // producer leaves its output files untouched, so its consumers' inputs
    // did not change either.
    directly_affected.retain(|name| {
        !matches!(
            (
                checkpoint.when_verdicts.get(name),
                current_verdicts.get(name)
            ),
            (Some(false), Some(false)) | (None, Some(false))
        )
    });

    // `when`-gated references (issue #198): a gate that keeps its truth
    // value between runs leaves completed outputs valid — skip them instead
    // of invalidating whole chains whenever a flag toggles. A flipped gate
    // invalidates in BOTH directions: false→false stays skipped-free reuse,
    // but true→false means the completed output must stop being served and
    // false→true means the producer starts contributing fresh output to its
    // consumers.
    let mut when_flip_invalidated: Vec<String> = Vec::new();
    let mut when_gate_exempt: Vec<String> = Vec::new();
    for rule_name in graph.when_rules_referencing(all_diff_keys.iter().map(String::as_str)) {
        if directly_affected.contains(&rule_name) {
            continue; // interpolation or fingerprint mismatch already handles it
        }
        let Some(current_verdict) = current_verdicts.get(&rule_name) else {
            continue;
        };
        match checkpoint.when_verdicts.get(&rule_name) {
            Some(stored) if stored == current_verdict => {
                // Gate unchanged: a completed entry stays valid (nothing in
                // this channel baked the changed value into its execution);
                // a non-completed rule simply isn't cached — leave it be.
                if checkpoint.is_completed(&rule_name) {
                    when_gate_exempt.push(rule_name);
                }
            }
            Some(_) => {
                when_flip_invalidated.push(rule_name.clone());
                directly_affected.insert(rule_name);
            }
            None => {
                // No recorded verdict (checkpoint predates issue #198 or the
                // rule entered a run for the first time): adopt the same
                // one-time conservative window as fingerprints — invalidate,
                // record, and never again churn on unchanged gates. A rule
                // gated off NOW is not adopted as invalidated: it will be
                // skipped anyway, and its verdict is recorded silently so
                // the next config change sees `Some(false)` here (#739).
                if current_verdicts.get(&rule_name) == Some(&true) {
                    when_flip_invalidated.push(rule_name.clone());
                    directly_affected.insert(rule_name);
                }
            }
        }
    }

    let mut invalidated: HashSet<String> = directly_affected.clone();
    let mut frontier: Vec<String> = directly_affected.iter().cloned().collect();
    while let Some(rule_name) = frontier.pop() {
        // Tolerate rules that are not DAG nodes (orphans): dependents() may
        // error; there is simply no downstream edge to follow.
        if let Ok(dependents) = dag.dependents(&rule_name) {
            for dependent in dependents {
                if invalidated.insert(dependent.clone()) {
                    frontier.push(dependent);
                }
            }
        }
    }

    // ── 6. Mutate checkpoint ─────────────────────────────────────────────
    for rule_name in &invalidated {
        checkpoint.completed_rules.remove(rule_name);
    }
    checkpoint.config_snapshot = build_config_snapshot(current, sensitive_keys, config);
    checkpoint.rule_fingerprints.extend(current_fingerprints);
    checkpoint
        .rule_fingerprints_no_input
        .extend(current_no_input_fingerprints);
    checkpoint.rule_fingerprint_fields.extend(current_fields);
    apply_env_summaries(
        &mut checkpoint.rule_environment_summary,
        current_env_summaries,
    );
    checkpoint.when_verdicts.extend(current_verdicts);

    let mut directly_affected: Vec<String> = directly_affected.into_iter().collect();
    directly_affected.sort();
    when_flip_invalidated.sort();
    when_gate_exempt.sort();
    let mut invalidated: Vec<String> = invalidated.into_iter().collect();
    invalidated.sort();

    ConfigChangeReport {
        is_legacy: false,
        had_prior_state: false,
        changed_keys,
        added_keys,
        removed_keys,
        fingerprint_mismatches,
        fingerprint_change_details,
        environment_backend_changes,
        sample_selection_exempt,
        directly_affected,
        when_gate_exempt,
        when_flip_invalidated,
        invalidated,
    }
}

/// Whether any `expand_inputs` pattern of the rule resolves against an
/// engine-injected config key (`samples_list` / `samples_<group>` /
/// `pairs_list`). Only such rules can have a fingerprint mismatch that is
/// purely the `--samples` selection (issue #142 M1).
fn expand_inputs_refs_engine_injected(
    rule: &Rule,
    config: Option<&crate::config::WorkflowConfig>,
) -> bool {
    rule.expand_inputs.iter().any(|exp| {
        exp.variables.values().any(|var_ref| {
            let key = var_ref.strip_prefix("config.").unwrap_or(var_ref);
            is_engine_injected_key_in(key, config)
        })
    })
}

/// Build the snapshot map: engine-injected keys excluded, sensitive values
/// stored as SHA-256 digests. Sensitive key names come from both the
/// caller-supplied set and the workflow's own `sensitive = true`
/// declarations ([`effective_sensitive_keys`]).
fn build_config_snapshot(
    current: &HashMap<String, toml::Value>,
    sensitive_keys: &HashSet<String>,
    config: Option<&crate::config::WorkflowConfig>,
) -> BTreeMap<String, String> {
    let sensitive = effective_sensitive_keys(sensitive_keys, config);
    current
        .iter()
        .filter(|(key, _)| !is_engine_injected_key_in(key, config))
        .map(|(key, value)| (key.clone(), snapshot_value(value, sensitive.contains(key))))
        .collect()
}

/// The canonical config snapshot for a resolved workflow (issue #1399),
/// built by the SAME function `detect_config_changes_with_replay` persists:
/// engine-injected keys excluded, sensitive values stored as SHA-256
/// digests, `BTreeMap`-ordered. The workflow lock and the run-time lock
/// verification both derive their config identity here, so lock generation
/// and checkpoint recording can never drift apart.
///
/// Call it on the final config state (post-defaults, post-override,
/// post-profile, post-wildcard-expansion) — the state a run records.
#[must_use]
pub fn canonical_config_snapshot(
    config: &crate::config::WorkflowConfig,
) -> BTreeMap<String, String> {
    build_config_snapshot(
        &config.config,
        &config.sensitive_config_keys(),
        Some(config),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_rule(name: &str, inputs: &[&str], outputs: &[&str]) -> Rule {
        Rule {
            name: name.to_string(),
            input: FilePatterns::List(inputs.iter().map(|s| s.to_string()).collect()),
            output: FilePatterns::List(outputs.iter().map(|s| s.to_string()).collect()),
            shell: Some(format!("echo {name}")),
            ..Default::default()
        }
    }

    fn diamond_rules() -> Vec<Rule> {
        vec![
            make_rule("a", &[], &["a.out"]),
            make_rule("b", &["a.out"], &["b.out"]),
            make_rule("c", &["a.out"], &["c.out"]),
            make_rule("d", &["b.out", "c.out"], &["d.out"]),
        ]
    }

    fn diamond_dag() -> WorkflowDag {
        WorkflowDag::from_rules(&diamond_rules()).unwrap()
    }

    // ── Issue #1718: environment specs reference config keys ────────────
    #[test]
    fn graph_extracts_config_references_from_environment_specs() {
        let env = crate::rule::EnvironmentSpec {
            singularity: Some("{config.img}".to_string()),
            modules: vec!["{config.module_name}".to_string()],
            ..Default::default()
        };
        let rules = vec![Rule {
            name: "r".to_string(),
            shell: Some("echo hi".to_string()),
            environment: env,
            ..Default::default()
        }];
        let graph = ConfigReferenceGraph::from_rules(&rules);
        assert!(
            graph.interpolating_rules_referencing(["img"]).contains("r"),
            "env singularity {{config.img}} must be an interpolation reference"
        );
        assert!(
            graph
                .interpolating_rules_referencing(["module_name"])
                .contains("r"),
            "env modules item reference must be an interpolation reference"
        );
    }

    #[test]
    fn env_config_placeholder_change_invalidates_fingerprint_after_apply_defaults() {
        let toml = r#"
            [workflow]
            name = "env-config-fp"

            [config]
            img = "/opt/a.sif"

            [env_groups.tools]
            singularity = "{config.img}"

            [[rules]]
            name = "one"
            env_group = "tools"
            shell = "echo one"
        "#;
        let mut config = crate::config::WorkflowConfig::parse(toml).unwrap();
        config.apply_defaults();
        let rule = config.get_rule("one").unwrap().clone();
        let fp_a = rule_fingerprint(&rule, &HashMap::new(), None);

        config.config.insert(
            "img".to_string(),
            toml::Value::String("/opt/b.sif".to_string()),
        );
        config.apply_defaults();
        let rule = config.get_rule("one").unwrap().clone();
        let fp_b = rule_fingerprint(&rule, &HashMap::new(), None);
        assert_ne!(
            fp_a, fp_b,
            "changing a config key that feeds an env_group must change the rule fingerprint"
        );
    }

    #[test]
    fn env_group_config_key_change_invalidates_rule_via_reference_graph() {
        let toml = r#"
            [workflow]
            name = "env-config-detect"

            [config]
            img = "/opt/a.sif"

            [env_groups.tools]
            singularity = "{config.img}"

            [[rules]]
            name = "one"
            env_group = "tools"
            output = ["one.out"]
            shell = "echo one > one.out"
        "#;
        let mut config = crate::config::WorkflowConfig::parse(toml).unwrap();
        config.apply_defaults();
        let rules = config.rules.clone();
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mut checkpoint = completed_checkpoint(&["one"]);
        let current_a: HashMap<String, toml::Value> = config.config.clone();
        let _ = detect_config_changes_with_replay_and_prefer(
            &mut checkpoint,
            &rules,
            &dag,
            &current_a,
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
            None,
            Some(&config),
            None,
        );

        // Mutate the config key and re-default so rule.environment carries the
        // new expanded value this run would execute with.
        config.config.insert(
            "img".to_string(),
            toml::Value::String("/opt/b.sif".to_string()),
        );
        config.apply_defaults();
        let rules_b = config.rules.clone();
        let current_b: HashMap<String, toml::Value> = config.config.clone();
        let report = detect_config_changes_with_replay_and_prefer(
            &mut checkpoint,
            &rules_b,
            &dag,
            &current_b,
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
            None,
            Some(&config),
            None,
        );
        assert!(
            report.directly_affected.contains(&"one".to_string()),
            "changed key feeding env_group must directly affect the rule: {:?}",
            report.directly_affected
        );
        assert!(report.invalidated.contains(&"one".to_string()));
        assert!(!checkpoint.is_completed("one"));
    }

    // ── Reference graph extraction ──────────────────────────────────────

    #[test]
    fn graph_extracts_braced_references_from_shell() {
        let rules = vec![Rule {
            name: "fastp_trim".to_string(),
            shell: Some("fastp -q {config.min_quality} -t {threads}".to_string()),
            ..Default::default()
        }];
        let graph = ConfigReferenceGraph::from_rules(&rules);
        assert_eq!(
            graph.interpolating_rules_referencing(["min_quality"]),
            HashSet::from(["fastp_trim".to_string()])
        );
        // Non-config placeholders ({threads} without the config. prefix)
        // must not be captured.
        assert!(
            graph
                .interpolating_rules_referencing(["threads"])
                .is_empty()
        );
        // `{config.threads}` IS a config reference (key "threads").
        let rules = vec![Rule {
            name: "r".to_string(),
            shell: Some("echo {config.threads}".to_string()),
            ..Default::default()
        }];
        let graph = ConfigReferenceGraph::from_rules(&rules);
        assert!(
            graph
                .interpolating_rules_referencing(["threads"])
                .contains("r")
        );
    }

    #[test]
    fn graph_extracts_references_from_script_and_io_and_envvars_and_params() {
        let mut params = HashMap::new();
        params.insert("mode".to_string(), toml::Value::String("fast".to_string()));
        params.insert(
            "filter".to_string(),
            toml::Value::String("{config.adapter}".to_string()),
        );
        let mut envvars = HashMap::new();
        envvars.insert("REF".to_string(), "{config.ref_dir}/genome.fa".to_string());

        let rules = vec![Rule {
            name: "align".to_string(),
            script: Some("scripts/run_{config.mode}.sh".to_string()),
            input: FilePatterns::List(vec!["{config.data_dir}/reads.fq".to_string()]),
            output: FilePatterns::List(vec!["{config.out_dir}/aln.bam".to_string()]),
            params,
            envvars,
            ..Default::default()
        }];
        let graph = ConfigReferenceGraph::from_rules(&rules);
        for key in ["mode", "adapter", "ref_dir", "data_dir", "out_dir"] {
            assert!(
                graph
                    .interpolating_rules_referencing([key])
                    .contains("align"),
                "expected key {key} to reference align"
            );
        }
    }

    #[test]
    fn graph_extracts_when_references_without_braces() {
        let rules = vec![Rule {
            name: "qc".to_string(),
            when: Some("config.min_qual >= 20 && config.enable_qc".to_string()),
            ..Default::default()
        }];
        let graph = ConfigReferenceGraph::from_rules(&rules);
        assert!(graph.when_rules_referencing(["min_qual"]).contains("qc"));
        assert!(graph.when_rules_referencing(["enable_qc"]).contains("qc"));
    }

    #[test]
    fn graph_tolerates_file_exists_false_positive_as_safe_over_invalidation() {
        // `file_exists("config.yaml")` matches the bare `config.<key>` regex
        // with key "yaml": an adoption-only false positive of the when
        // channel — over-invalidation at worst, never stale reuse.
        let rules = vec![Rule {
            name: "r".to_string(),
            when: Some(r#"file_exists("config.yaml")"#.to_string()),
            ..Default::default()
        }];
        let graph = ConfigReferenceGraph::from_rules(&rules);
        assert!(graph.when_rules_referencing(["yaml"]).contains("r"));
    }

    #[test]
    fn graph_handles_keys_containing_dots() {
        let rules = vec![Rule {
            name: "r".to_string(),
            shell: Some("echo {config.min.qual}".to_string()),
            ..Default::default()
        }];
        let graph = ConfigReferenceGraph::from_rules(&rules);
        assert!(
            graph
                .interpolating_rules_referencing(["min.qual"])
                .contains("r")
        );
    }

    #[test]
    fn graph_empty_when_no_references() {
        let graph = ConfigReferenceGraph::from_rules(&diamond_rules());
        assert!(graph.is_empty());
    }

    #[test]
    fn graph_dedups_repeated_references() {
        let rules = vec![Rule {
            name: "r".to_string(),
            shell: Some("{config.min_quality} {config.min_quality} {config.other}".to_string()),
            ..Default::default()
        }];
        let graph = ConfigReferenceGraph::from_rules(&rules);
        assert_eq!(
            graph.interpolating_rules_referencing(["min_quality"]),
            HashSet::from(["r".to_string()])
        );
    }

    // ── Value canonicalization ──────────────────────────────────────────

    #[test]
    fn config_value_string_matches_expansion_semantics() {
        assert_eq!(
            config_value_string(&toml::Value::String("20".to_string())),
            "20"
        );
        assert_eq!(config_value_string(&toml::Value::Integer(30)), "30");
        assert_eq!(config_value_string(&toml::Value::Float(1.5)), "1.5");
        assert_eq!(config_value_string(&toml::Value::Boolean(true)), "true");
        let arr = toml::Value::Array(vec![
            toml::Value::String("a".to_string()),
            toml::Value::String("b".to_string()),
        ]);
        assert_eq!(config_value_string(&arr), r#"["a", "b"]"#);
    }

    #[test]
    fn snapshot_value_hashes_sensitive_values() {
        let plain = toml::Value::String("s3cret-token".to_string());
        let stored = snapshot_value(&plain, true);
        assert!(!stored.contains("s3cret-token"));
        assert!(stored.starts_with("sha256:"));
        // Same value → same digest (stable comparison).
        assert_eq!(stored, snapshot_value(&plain, true));
        // Insensitive values stay readable.
        assert_eq!(snapshot_value(&plain, false), "s3cret-token");
    }

    // ── Rule fingerprints ───────────────────────────────────────────────

    #[test]
    fn fingerprint_deterministic_regardless_of_hashmap_order() {
        let mut a = make_rule("r", &[], &["o"]);
        let mut b = make_rule("r", &[], &["o"]);
        for i in 0..8 {
            a.params
                .insert(format!("k{i}"), toml::Value::String(format!("v{i}")));
        }
        for i in (0..8).rev() {
            b.params
                .insert(format!("k{i}"), toml::Value::String(format!("v{i}")));
        }
        let map = HashMap::new();
        assert_eq!(
            rule_fingerprint(&a, &map, None),
            rule_fingerprint(&b, &map, None)
        );
    }

    #[test]
    fn fingerprint_changes_when_shell_changes() {
        let mut a = make_rule("r", &[], &["o"]);
        a.shell = Some("fastp -q 20".to_string());
        let mut b = a.clone();
        b.shell = Some("fastp -q 30".to_string());
        let map = HashMap::new();
        assert_ne!(
            rule_fingerprint(&a, &map, None),
            rule_fingerprint(&b, &map, None)
        );
    }

    #[test]
    #[allow(deprecated)] // shorthand threads/memory fields are the point of this test
    fn fingerprint_ignores_threads_and_memory() {
        let mut a = make_rule("r", &[], &["o"]);
        a.threads = Some(2);
        a.memory = Some("4G".to_string());
        let mut b = a.clone();
        b.threads = Some(16);
        b.memory = Some("64G".to_string());
        let map = HashMap::new();
        assert_eq!(
            rule_fingerprint(&a, &map, None),
            rule_fingerprint(&b, &map, None)
        );
    }

    #[test]
    fn fingerprint_catches_combine_input_list_shrink() {
        // transform split.n 4→3 changes the combine rule's baked input list;
        // the fingerprint must catch it (expansion-time channel backstop).
        let a = make_rule(
            "combine",
            &[
                ".oxo-flow/chunks/0",
                ".oxo-flow/chunks/1",
                ".oxo-flow/chunks/2",
                ".oxo-flow/chunks/3",
            ],
            &["out"],
        );
        let mut b = a.clone();
        b.input = FilePatterns::List(vec![
            ".oxo-flow/chunks/0".to_string(),
            ".oxo-flow/chunks/1".to_string(),
            ".oxo-flow/chunks/2".to_string(),
        ]);
        let map = HashMap::new();
        assert_ne!(
            rule_fingerprint(&a, &map, None),
            rule_fingerprint(&b, &map, None)
        );
    }

    #[test]
    fn fingerprint_includes_hooks_and_interpreter() {
        let mut a = make_rule("r", &[], &["o"]);
        a.pre_exec = Some("mkdir -p tmp".to_string());
        let mut b = a.clone();
        b.on_success = Some("echo done".to_string());
        let mut c = make_rule("r", &[], &["o"]);
        c.script = Some("run.py".to_string());
        c.interpreter = Some("/usr/bin/python3".to_string());
        let mut d = c.clone();
        d.interpreter = Some("/opt/python3.12/bin/python".to_string());

        let map = HashMap::new();
        assert_ne!(
            rule_fingerprint(&a, &map, None),
            rule_fingerprint(&b, &map, None)
        );
        assert_ne!(
            rule_fingerprint(&c, &map, None),
            rule_fingerprint(&d, &map, None)
        );
    }

    // ── Reference fingerprints ───────────────────────────────────────────

    #[test]
    fn reference_fingerprint_changes_on_build_edit_or_config_change() {
        let def = ReferenceDef {
            name: "ref".to_string(),
            source: Some("genome.fa".to_string()),
            output: "genome.idx".to_string(),
            build: "bwa index -p {config.ref_dir}/idx {input}".to_string(),
            threads: None,
            memory: None,
            environment: None,
            description: None,
        };
        let mut config = HashMap::new();
        config.insert(
            "ref_dir".to_string(),
            toml::Value::String("refs/v1".to_string()),
        );
        let f1 = reference_fingerprint(&def, &config, None);

        config.insert(
            "ref_dir".to_string(),
            toml::Value::String("refs/v2".to_string()),
        );
        assert_ne!(f1, reference_fingerprint(&def, &config, None));

        let mut edited = def.clone();
        edited.build = "bwa index -p {config.ref_dir}/idx2 {input}".to_string();
        config.insert(
            "ref_dir".to_string(),
            toml::Value::String("refs/v2".to_string()),
        );
        assert_ne!(
            reference_fingerprint(&def, &config, None),
            reference_fingerprint(&edited, &config, None)
        );
    }

    #[test]
    fn reference_fingerprint_detects_same_path_source_content_replacement() {
        // issue #97: replacing the source file at the SAME path must change
        // the fingerprint — the path string alone cannot see it (live: STAR
        // index silently stale after genome.fa regeneration, twice).
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("genome.fa");
        let def = ReferenceDef {
            name: "ref".to_string(),
            source: Some("genome.fa".to_string()),
            output: "genome.idx".to_string(),
            build: "bwa index {input}".to_string(),
            threads: None,
            memory: None,
            environment: None,
            description: None,
        };
        let config = HashMap::new();

        // Same-size content rewrite changes the fingerprint.
        std::fs::write(&source, b">chr1\nAAAA").unwrap();
        let before = reference_fingerprint(&def, &config, Some(&source));
        std::fs::write(&source, b">chr1\nBBBB").unwrap();
        let after = reference_fingerprint(&def, &config, Some(&source));
        assert_ne!(
            before, after,
            "same-path content rewrite must change the fingerprint"
        );
    }

    #[test]
    fn reference_fingerprint_hashes_content_when_size_and_mtime_are_equal() {
        // The content-hash branch is what catches a same-size rewrite that
        // preserves mtime (cp -p, rsync -t, git checkouts) — pin it by
        // forcing identical size AND mtime across a content change.
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("genome.fa");
        let def = ReferenceDef {
            name: "ref".to_string(),
            source: Some("genome.fa".to_string()),
            output: "genome.idx".to_string(),
            build: "bwa index {input}".to_string(),
            threads: None,
            memory: None,
            environment: None,
            description: None,
        };
        let config = HashMap::new();
        let fixed = filetime::FileTime::from_unix_time(1_700_000_000, 0);

        std::fs::write(&source, b">chr1\nAAAA").unwrap();
        filetime::set_file_mtime(&source, fixed).unwrap();
        let before = reference_fingerprint(&def, &config, Some(&source));

        std::fs::write(&source, b">chr1\nBBBB").unwrap();
        filetime::set_file_mtime(&source, fixed).unwrap();
        let after = reference_fingerprint(&def, &config, Some(&source));

        assert_ne!(
            before, after,
            "same size + same mtime + different content must differ (content hash)"
        );
    }

    #[test]
    fn reference_fingerprint_tracks_source_mtime() {
        // Identical content at a different mtime must still change the
        // fingerprint — the size+mtime policy for large files relies on it.
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("genome.fa");
        let def = ReferenceDef {
            name: "ref".to_string(),
            source: Some("genome.fa".to_string()),
            output: "genome.idx".to_string(),
            build: "bwa index {input}".to_string(),
            threads: None,
            memory: None,
            environment: None,
            description: None,
        };
        let config = HashMap::new();

        std::fs::write(&source, b">chr1\nAAAA").unwrap();
        let before = reference_fingerprint(&def, &config, Some(&source));
        let current =
            filetime::FileTime::from_last_modification_time(&std::fs::metadata(&source).unwrap());
        filetime::set_file_mtime(
            &source,
            filetime::FileTime::from_unix_time(current.unix_seconds() + 60, 0),
        )
        .unwrap();
        let after = reference_fingerprint(&def, &config, Some(&source));

        assert_ne!(
            before, after,
            "a source mtime change must change the fingerprint"
        );
    }

    #[test]
    fn reference_fingerprint_skips_content_hash_above_manifest_threshold() {
        // Files above MANIFEST_HASH_MAX_BYTES contribute size+mtime only —
        // fingerprinting stays metadata-cheap for genome-scale sources.
        // Sparse file: set_len is metadata-only, the test stays instant.
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.fa");
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(crate::executor::checkpoint::MANIFEST_HASH_MAX_BYTES + 1)
            .unwrap();
        drop(file);

        let def = ReferenceDef {
            name: "ref".to_string(),
            source: Some("big.fa".to_string()),
            output: "big.idx".to_string(),
            build: "index {input}".to_string(),
            threads: None,
            memory: None,
            environment: None,
            description: None,
        };
        let config = HashMap::new();
        let fp1 = reference_fingerprint(&def, &config, Some(&big));
        let fp2 = reference_fingerprint(&def, &config, Some(&big));
        assert_eq!(fp1, fp2, "unchanged large source must be deterministic");

        let current =
            filetime::FileTime::from_last_modification_time(&std::fs::metadata(&big).unwrap());
        filetime::set_file_mtime(
            &big,
            filetime::FileTime::from_unix_time(current.unix_seconds() + 60, 0),
        )
        .unwrap();
        let fp3 = reference_fingerprint(&def, &config, Some(&big));
        assert_ne!(
            fp1, fp3,
            "large sources still detect mtime changes (size+mtime policy)"
        );
    }

    #[test]
    fn reference_fingerprint_degrades_to_path_only_when_source_unreadable() {
        // A missing (pre-fetch, dry-run) or unreadable source must degrade
        // to the historical path-string-only fingerprint — no error, same
        // shape as `file_is_newer`'s degrade policy.
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("not-there.fa");
        let def = ReferenceDef {
            name: "ref".to_string(),
            source: Some("not-there.fa".to_string()),
            output: "not-there.idx".to_string(),
            build: "index {input}".to_string(),
            threads: None,
            memory: None,
            environment: None,
            description: None,
        };
        let config = HashMap::new();
        assert_eq!(
            reference_fingerprint(&def, &config, Some(&missing)),
            reference_fingerprint(&def, &config, None)
        );
    }

    // ── detect_config_changes ────────────────────────────────────────────

    fn cfg(pairs: &[(&str, &str)]) -> HashMap<String, toml::Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), toml::Value::String(v.to_string())))
            .collect()
    }

    #[test]
    fn changed_key_invalidates_referencing_rule_and_downstream() {
        let mut rules = diamond_rules();
        rules[1].shell = Some("fastp -q {config.min_quality}".to_string()); // b references key

        let mut checkpoint = CheckpointState::new();
        for name in ["a", "b", "c", "d"] {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        // Prime with a snapshot matching the OLD config.
        let mut cp = checkpoint.clone();
        let _report0 = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &cfg(&[("min_quality", "20")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("min_quality", "30")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );

        assert_eq!(report.changed_keys, vec!["min_quality"]);
        assert!(report.directly_affected.contains(&"b".to_string()));
        // b + downstream d invalidated; upstream a and sibling c untouched.
        let invalidated: HashSet<&String> = report.invalidated.iter().collect();
        assert!(invalidated.contains(&"b".to_string()));
        assert!(invalidated.contains(&"d".to_string()));
        assert!(!invalidated.contains(&"a".to_string()));
        assert!(!invalidated.contains(&"c".to_string()));
        // Checkpoint mutation: b and d no longer completed.
        assert!(!checkpoint.is_completed("b"));
        assert!(!checkpoint.is_completed("d"));
        assert!(checkpoint.is_completed("a"));
        assert!(checkpoint.is_completed("c"));
    }

    #[test]
    fn added_and_removed_keys_invalidate() {
        let mut rules = diamond_rules();
        rules[0].shell = Some("echo {config.new_key} {config.gone_key}".to_string());
        let mut checkpoint = CheckpointState::new();
        for name in ["a", "b", "c", "d"] {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        // Prime with a snapshot.
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &cfg(&[("gone_key", "x")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("new_key", "y")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert_eq!(report.added_keys, vec!["new_key"]);
        assert_eq!(report.removed_keys, vec!["gone_key"]);
        assert!(!checkpoint.is_completed("a"));
        assert!(!checkpoint.is_completed("d")); // downstream of a
    }

    #[test]
    fn unchanged_config_invalidates_nothing() {
        let mut rules = diamond_rules();
        rules[1].shell = Some("echo {config.min_quality}".to_string());
        let mut checkpoint = CheckpointState::new();
        for name in ["a", "b", "c", "d"] {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &cfg(&[("min_quality", "20")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("min_quality", "20")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert!(report.invalidated.is_empty());
        assert!(report.changed_keys.is_empty());
        assert_eq!(checkpoint.completed_rules.len(), 4);
    }

    #[test]
    fn engine_injected_keys_do_not_trigger_invalidation() {
        let rules = diamond_rules();
        let mut checkpoint = CheckpointState::new();
        for name in ["a", "b", "c", "d"] {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &cfg(&[("samples_list", "S1,S2")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("samples_list", "S3,S4")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert!(report.changed_keys.is_empty());
        assert!(report.invalidated.is_empty());

        // config.pairs_list is engine-injected the same way (rewritten by
        // pair consolidation / --samples filtering): it must not trigger
        // invalidation either.
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &cfg(&[("pairs_list", "P1,P2")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;
        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("pairs_list", "P2,P3")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert!(report.changed_keys.is_empty());
        assert!(report.invalidated.is_empty());
    }

    #[test]
    fn sensitive_keys_stored_hashed_and_changes_detected() {
        let rules = diamond_rules();
        let mut checkpoint = CheckpointState::new();
        let mut sensitive = HashSet::new();
        sensitive.insert("api_token".to_string());
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &cfg(&[("api_token", "hunter2")]),
            &sensitive,
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;
        let stored = checkpoint.config_snapshot.get("api_token").unwrap();
        assert!(!stored.contains("hunter2"));
        assert!(stored.starts_with("sha256:"));

        // A changed sensitive value is still detected.
        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("api_token", "hunter3")]),
            &sensitive,
            &HashMap::new(),
            None,
            None,
        );
        assert_eq!(report.changed_keys, vec!["api_token"]);
    }

    #[test]
    fn fingerprint_mismatch_invalidates_rule_and_downstream() {
        let rules = diamond_rules();
        let mut checkpoint = CheckpointState::new();
        for name in ["a", "b", "c", "d"] {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        // Prime fingerprints for the OLD rule set (diamond without edits).
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &HashMap::new(),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        // Edit c's shell.
        let mut edited = rules.clone();
        edited[2].shell = Some("echo changed".to_string());

        let report = detect_config_changes(
            &mut checkpoint,
            &edited,
            &diamond_dag(),
            &HashMap::new(),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert!(report.fingerprint_mismatches.contains(&"c".to_string()));
        assert!(!checkpoint.is_completed("c"));
        assert!(!checkpoint.is_completed("d"));
        assert!(checkpoint.is_completed("a"));
        assert!(checkpoint.is_completed("b"));
    }

    #[test]
    fn legacy_checkpoint_bootstraps_without_invalidation() {
        let rules = diamond_rules();
        let mut checkpoint = CheckpointState::new();
        for name in ["a", "b", "c", "d"] {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        // Fresh state → no snapshot, no fingerprints (legacy).
        assert!(checkpoint.config_snapshot.is_empty());
        assert!(checkpoint.rule_fingerprints.is_empty());

        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("min_quality", "30")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert!(report.is_legacy);
        assert!(
            report.had_prior_state,
            "a pre-tracking checkpoint with completions must be announced"
        );
        assert!(report.invalidated.is_empty());
        assert_eq!(checkpoint.completed_rules.len(), 4);
        // Snapshot + fingerprints bootstrapped for all rules.
        assert!(checkpoint.config_snapshot.contains_key("min_quality"));
        assert_eq!(checkpoint.rule_fingerprints.len(), 4);
    }

    #[test]
    fn change_detected_after_legacy_bootstrap() {
        let mut rules = diamond_rules();
        rules[1].shell = Some("echo {config.min_quality}".to_string());
        let mut checkpoint = CheckpointState::new();
        for name in ["a", "b", "c", "d"] {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        let _ = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("min_quality", "20")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("min_quality", "30")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert!(!report.is_legacy);
        assert!(!checkpoint.is_completed("b"));
        assert!(!checkpoint.is_completed("d"));
    }

    #[test]
    fn completed_rule_without_fingerprint_is_adopted_not_invalidated() {
        // A rule completed before config tracking, entering a run for the
        // first time: adopt its current fingerprint (documented one-time
        // window), do not invalidate.
        let rules = diamond_rules();
        let mut checkpoint = CheckpointState::new();
        for name in ["a", "b", "c", "d"] {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        // Non-legacy checkpoint: snapshot exists, but fingerprints only for a.
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &HashMap::new(),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;
        checkpoint.rule_fingerprints.remove("b");

        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &HashMap::new(),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert!(report.fingerprint_mismatches.is_empty());
        assert!(report.invalidated.is_empty());
        assert_eq!(checkpoint.completed_rules.len(), 4);
        assert!(checkpoint.rule_fingerprints.contains_key("b"));
    }

    #[test]
    fn affected_rule_not_in_dag_does_not_panic() {
        // Orphan rule (no DAG edges) referencing a changed key: itself is
        // invalidated; dependents lookup must be tolerated.
        let mut orphan = make_rule("orphan", &[], &["orphan.out"]);
        orphan.shell = Some("echo {config.k}".to_string());
        let rules = vec![orphan];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut checkpoint = CheckpointState::new();
        checkpoint.mark_completed(
            "orphan",
            super::super::executor::checkpoint::BenchmarkRecord {
                rule: "orphan".to_string(),
                wall_time_secs: 1.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &dag,
            &cfg(&[("k", "1")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &dag,
            &cfg(&[("k", "2")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert_eq!(report.invalidated, vec!["orphan".to_string()]);
        assert!(!checkpoint.is_completed("orphan"));
    }

    // ── When-gate verdicts (issue #198) ──────────────────────────────────

    fn completed_checkpoint(names: &[&str]) -> CheckpointState {
        let mut checkpoint = CheckpointState::new();
        for name in names {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        checkpoint
    }

    fn typed_cfg(pairs: &[(&str, toml::Value)]) -> HashMap<String, toml::Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn when_only_gate_unchanged_keeps_completed_rule() {
        // The #198 core case: a rule whose `when` REFERENCES toggled keys but
        // whose gate stays true keeps its checkpoint entry — the toggle
        // neither baked into its command nor changed its inputs.
        let mut rules = diamond_rules();
        rules[1].when = Some("(config.enabled_a || config.enabled_b)".to_string()); // b

        let mut checkpoint = completed_checkpoint(&["a", "b", "c", "d"]);
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &cfg(&[("enabled_a", "true"), ("enabled_b", "false")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        // Toggle: a → false, b → true. The DISJUNCTION stays true.
        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("enabled_a", "false"), ("enabled_b", "true")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );

        assert!(report.invalidated.is_empty(), "{:?}", report.invalidated);
        assert_eq!(report.when_gate_exempt, vec!["b".to_string()]);
        assert!(report.when_flip_invalidated.is_empty());
        assert_eq!(checkpoint.completed_rules.len(), 4);
        // Verdicts re-recorded under the new config for the next diff.
        assert_eq!(checkpoint.when_verdicts.get("b"), Some(&true));
    }

    #[test]
    fn when_flip_true_to_false_invalidates_with_downstream() {
        let mut rules = diamond_rules();
        rules[1].when = Some("config.enabled_a".to_string()); // b

        // Run 1: gate true, chain completes.
        let mut checkpoint = completed_checkpoint(&["a", "b", "c", "d"]);
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &cfg(&[("enabled_a", "true")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        // Run 2: gate flips true→false. The completed output must stop being
        // served — the executor pre-marks completed rules as Success without
        // ever re-evaluating `when` (issue #198) — and downstream d follows.
        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("enabled_a", "false")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert_eq!(
            report.when_flip_invalidated,
            vec!["b".to_string()],
            "true→false flip must invalidate"
        );
        let invalidated: HashSet<&String> = report.invalidated.iter().collect();
        assert!(invalidated.contains(&"b".to_string()));
        assert!(invalidated.contains(&"d".to_string()));
        assert!(!checkpoint.is_completed("b"));
        assert!(!checkpoint.is_completed("d"));
    }

    #[test]
    fn when_flip_false_to_true_invalidates_too() {
        let mut rules = diamond_rules();
        rules[1].when = Some("config.enabled_a".to_string()); // b

        // Run 1: gate false, chain completes anyway (authored workflows may
        // complete consumers against pre-existing files).
        let mut checkpoint = completed_checkpoint(&["a", "b", "c", "d"]);
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &cfg(&[("enabled_a", "false")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        // Run 2: gate flips false→true — b starts producing for consumers;
        // completed dependents cannot be silently reused across that change.
        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("enabled_a", "true")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert_eq!(
            report.when_flip_invalidated,
            vec!["b".to_string()],
            "false→true flip must invalidate"
        );
        assert!(!checkpoint.is_completed("d"));
    }

    #[test]
    fn flipped_false_to_true_producer_cascades_to_completed_consumer() {
        // A producer SKIPPED under the old gate now runs; its fresh output
        // lands mid-run, so its completed consumer cannot be reused.
        let producer = Rule {
            name: "extra_prod".to_string(),
            input: FilePatterns::List(vec![]),
            output: FilePatterns::List(vec!["extra.out".to_string()]),
            shell: Some("echo x > extra.out".to_string()),
            when: Some("config.make_extra".to_string()),
            ..Default::default()
        };
        let consumer = make_rule("consume", &["extra.out"], &["final.out"]);
        let rules = vec![producer, consumer];
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        // Run 1: gate false (producer skipped, never completed).
        let mut checkpoint = completed_checkpoint(&["consume"]);
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &dag,
            &cfg(&[("make_extra", "false")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        // Run 2: gate flips on. Even though the producer has no completed
        // entry, its flip cascades to the completed consumer.
        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &dag,
            &cfg(&[("make_extra", "true")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert!(
            report
                .when_flip_invalidated
                .contains(&"extra_prod".to_string())
        );
        assert!(
            !checkpoint.is_completed("consume"),
            "consumer of a newly-activated producer must re-run"
        );
    }

    #[test]
    fn interpolation_channel_still_invalidates_even_when_gate_unchanged() {
        // Conservative channel: `{config.k}` in the shell means the changed
        // value alters what runs, regardless of any unchanged when-verdict.
        let mut rules = diamond_rules();
        rules[1].shell = Some("fastp -q {config.k}".to_string());
        rules[1].when = Some("config.gate".to_string());

        let mut checkpoint = completed_checkpoint(&["a", "b", "c", "d"]);
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &cfg(&[("k", "20"), ("gate", "true")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("k", "30"), ("gate", "true")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        let invalidated: HashSet<&String> = report.invalidated.iter().collect();
        assert!(invalidated.contains(&"b".to_string()));
        assert!(invalidated.contains(&"d".to_string()));
        assert!(report.when_gate_exempt.is_empty());
        assert!(!checkpoint.is_completed("b"));
    }

    #[test]
    fn missing_stored_verdict_invalidates_once_then_stabilizes() {
        // Checkpoints written by pre-#198 binaries carry no verdicts — same
        // adoption story as issue #142 M1's input-excluded fingerprints: one
        // conservative invalidation, then stable gate-aware reuse forever.
        let mut rules = diamond_rules();
        rules[1].when = Some("(config.feature || config.alt_path)".to_string()); // b

        // Old-binary checkpoint: snapshot exists, verdicts map empty, and its
        // recorded feature value differs from the incoming run's.
        let mut checkpoint = completed_checkpoint(&["a", "b", "c", "d"]);
        checkpoint
            .config_snapshot
            .insert("feature".to_string(), "false".to_string());

        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("feature", "true"), ("alt_path", "false")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert_eq!(
            report.when_flip_invalidated,
            vec!["b".to_string()],
            "no stored verdict → conservative once-only invalidation"
        );
        assert!(!checkpoint.is_completed("b"));
        assert_eq!(checkpoint.when_verdicts.get("b"), Some(&true));

        // Adoption done. A later toggle of the sibling key leaves the gate
        // (still a disjunction containing a true term) unchanged: reuse.
        checkpoint.mark_completed(
            "b",
            super::super::executor::checkpoint::BenchmarkRecord {
                rule: "b".to_string(),
                wall_time_secs: 1.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &cfg(&[("feature", "true"), ("alt_path", "true")]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert_eq!(report.when_gate_exempt, vec!["b".to_string()]);
        assert!(report.invalidated.is_empty());
        assert!(checkpoint.is_completed("b"));
    }

    #[test]
    fn runtime_file_gate_replay_flips_at_threshold_boundary() {
        // Issue #282: a runtime `when` gate (`reads_count(...) >
        // config.min_reads`) gets REAL verdicts during config-change replay —
        // per-instance bindings expand `{sample}` in the path, the file is
        // read from the run workdir, and a threshold change flips only the
        // samples whose verdict actually changed. Completed samples whose
        // verdict is unchanged stay exempt; downstream invalidation follows
        // the flip.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("trimmed")).unwrap();
        // S1 = 2 records (below old threshold, above new one); S2 = 10
        // records (above both) — only S1's gate flips. Both fixtures are
        // real gzip streams: the counter sniffs the .gz extension and a
        // plain-text body would fail to decode (fail-closed → false).
        let mut gz1 = flate2::write::GzEncoder::new(
            std::fs::File::create(dir.path().join("trimmed/S1.fq.gz")).unwrap(),
            flate2::Compression::default(),
        );
        std::io::Write::write_all(&mut gz1, b"@r1\nACGT\n+\nIIII\n@r2\nTGCA\n+\nIIII\n").unwrap();
        gz1.finish().unwrap();
        let mut gz = flate2::write::GzEncoder::new(
            std::fs::File::create(dir.path().join("trimmed/S2.fq.gz")).unwrap(),
            flate2::Compression::default(),
        );
        for rec in ["@r", "ACGT\n", "+\n", "IIII\n"] {
            for i in 0..10 {
                std::io::Write::write_all(&mut gz, format!("{rec}{i}\n").as_bytes()).unwrap();
            }
        }
        gz.finish().unwrap();

        let workflow_path = dir.path().join("wf.oxoflow");
        std::fs::write(
            &workflow_path,
            r#"
            [workflow]
            name = "gate"

            [config]
            min_reads = 5

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2"]

            [[rules]]
            name = "filter"
            input = []
            output = ["trimmed/{sample}.fq.gz"]
            when = "reads_count('trimmed/{sample}.fq.gz') > config.min_reads"
            shell = "touch {output[0]}"
            "#,
        )
        .unwrap();
        let mut config = crate::config::WorkflowConfig::from_file(&workflow_path).unwrap();
        config.expand_wildcards().unwrap();

        let rules = config.rules.clone();

        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let workdir = dir.path();

        // Run 1 (bootstrap): empty checkpoint records verdicts — S1 false
        // (2 <= 5), S2 true (10 > 5) — without invalidating anything.
        let mut checkpoint = CheckpointState::new();
        let report = detect_config_changes_with_replay(
            &mut checkpoint,
            &rules,
            &dag,
            &typed_cfg(&[("min_reads", toml::Value::Integer(5))]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
            Some(workdir),
            Some(&config),
        );
        assert!(report.is_legacy, "first run must bootstrap");
        assert!(
            !report.had_prior_state,
            "a first run has no pre-tracking checkpoint to announce (audit C10)"
        );
        assert_eq!(
            checkpoint.when_verdicts.get("filter_cohort_S1"),
            Some(&false)
        );
        assert_eq!(
            checkpoint.when_verdicts.get("filter_cohort_S2"),
            Some(&true)
        );

        for name in ["filter_cohort_S1", "filter_cohort_S2"] {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }

        // Run 2: threshold drops 5 → 1. S1 flips false→true (its output was
        // wrongly withheld) — flip-invalidate; S2's verdict is unchanged
        // (true) — exempt from re-run.
        let report = detect_config_changes_with_replay(
            &mut checkpoint,
            &rules,
            &dag,
            &typed_cfg(&[("min_reads", toml::Value::Integer(1))]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
            Some(workdir),
            Some(&config),
        );
        assert_eq!(
            report.when_flip_invalidated,
            vec!["filter_cohort_S1".to_string()]
        );
        assert_eq!(
            report.when_gate_exempt,
            vec!["filter_cohort_S2".to_string()]
        );
        assert!(!checkpoint.is_completed("filter_cohort_S1"));
        assert!(checkpoint.is_completed("filter_cohort_S2"));
        // The updated verdicts are persisted for the next diff.
        assert_eq!(
            checkpoint.when_verdicts.get("filter_cohort_S1"),
            Some(&true)
        );
    }

    #[test]
    fn runtime_file_gate_replay_fails_closed_when_output_missing() {
        // No trimmed/ outputs on disk: replay must not defer (that is plan-
        // time behavior) — it fails closed, so both instances record false
        // during bootstrap. A later threshold change replays to false again;
        // since the verdict is unchanged the completions stay exempt from
        // this channel (a missing-output producer's consumers are still
        // invalidated through the ordinary output-fingerprint path).
        let dir = tempfile::tempdir().unwrap();
        let workflow_path = dir.path().join("wf.oxoflow");
        std::fs::write(
            &workflow_path,
            r#"
            [workflow]
            name = "gate"

            [config]
            min_reads = 5

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2"]

            [[rules]]
            name = "filter"
            input = []
            output = ["trimmed/{sample}.fq.gz"]
            when = "reads_count('trimmed/{sample}.fq.gz') > config.min_reads"
            shell = "touch {output[0]}"
            "#,
        )
        .unwrap();
        let mut config = crate::config::WorkflowConfig::from_file(&workflow_path).unwrap();
        config.expand_wildcards().unwrap();

        let rules = config.rules.clone();
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mut checkpoint = CheckpointState::new();
        let report = detect_config_changes_with_replay(
            &mut checkpoint,
            &rules,
            &dag,
            &typed_cfg(&[("min_reads", toml::Value::Integer(5))]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
            Some(dir.path()),
            Some(&config),
        );
        assert!(report.is_legacy);
        assert_eq!(
            checkpoint.when_verdicts.get("filter_cohort_S1"),
            Some(&false)
        );
        assert_eq!(
            checkpoint.when_verdicts.get("filter_cohort_S2"),
            Some(&false)
        );

        for name in ["filter_cohort_S1", "filter_cohort_S2"] {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }

        // Threshold change with files still missing: both instances replay
        // to false again — verdict unchanged → exempt (no invalidation from
        // the flip channel).
        let report = detect_config_changes_with_replay(
            &mut checkpoint,
            &rules,
            &dag,
            &typed_cfg(&[("min_reads", toml::Value::Integer(1))]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
            Some(dir.path()),
            Some(&config),
        );
        assert!(
            report.when_flip_invalidated.is_empty(),
            "{:?}",
            report.when_flip_invalidated
        );
        assert_eq!(report.when_gate_exempt.len(), 2);
    }

    #[test]
    fn numeric_when_comparison_flips_use_typed_current_config() {
        // Typed config values reach the evaluator unharmed: an integer
        // threshold comparison flips exactly at the boundary.
        let mut rules = diamond_rules();
        rules[1].when = Some("config.min_qual >= 20".to_string()); // b

        let mut checkpoint = completed_checkpoint(&["a", "b", "c", "d"]);
        let mut cp = checkpoint.clone();
        let _ = detect_config_changes(
            &mut cp,
            &rules,
            &diamond_dag(),
            &typed_cfg(&[("min_qual", toml::Value::Integer(25))]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        checkpoint = cp;

        let report = detect_config_changes(
            &mut checkpoint,
            &rules,
            &diamond_dag(),
            &typed_cfg(&[("min_qual", toml::Value::Integer(10))]),
            &HashSet::new(),
            &HashMap::new(),
            None,
            None,
        );
        assert_eq!(report.when_flip_invalidated, vec!["b".to_string()]);
        assert!(!checkpoint.is_completed("d"));
    }
}

#[cfg(test)]
mod issue533_tests {
    use super::*;

    #[test]
    fn braced_texts_cover_output_pattern_and_expand_inputs() {
        let rule = crate::rule::Rule {
            name: "calls".into(),
            output_pattern: Some("calls/{config.genome_build}/{sample}/*.vcf".into()),
            expand_inputs: vec![crate::rule::ExpandConfig {
                pattern: "raw/{config.flowcell}/*.fastq".into(),
                variables: HashMap::new(),
            }],
            ..Default::default()
        };
        let texts = braced_texts(&rule);
        let joined = texts.join("\n");
        assert!(
            joined.contains("genome_build"),
            "output_pattern must be scanned: {joined}"
        );
        assert!(
            joined.contains("flowcell"),
            "expand_inputs pattern must be scanned: {joined}"
        );
    }

    #[test]
    fn fingerprint_changes_with_output_pattern() {
        let mk = |pattern: &str| crate::rule::Rule {
            name: "calls".into(),
            output_pattern: Some(pattern.into()),
            ..Default::default()
        };
        let mk_fp = |pattern: &str| {
            let mut cache = FingerprintTagCache::new();
            rule_fingerprint_impl(
                &mk(pattern),
                &HashMap::new(),
                None,
                None,
                None,
                None,
                &mut cache,
                true,
                true,
            )
        };
        let a = mk_fp("calls/37/{sample}/*.vcf");
        let b = mk_fp("calls/38/{sample}/*.vcf");
        assert_ne!(
            a, b,
            "a changed output_pattern key must change the fingerprint"
        );
    }

    #[test]
    fn user_samples_prefix_keys_stay_diff_visible() {
        // #533: the old `samples_` prefix match excluded user-declared keys
        // like samples_dir from the diff entirely.
        assert!(!is_engine_injected_key("samples_dir"));
        assert!(!is_engine_injected_key("samples_root"));
        // The engine-injected forms stay excluded.
        assert!(is_engine_injected_key("samples_list"));
        assert!(is_engine_injected_key("pairs_list"));
        // Per-group list keys are injected only for DECLARED groups.
        assert!(is_engine_injected_key_with("samples_cohort", &["cohort"]));
        assert!(!is_engine_injected_key_with("samples_dir", &["cohort"]));
    }
}

// ── Environment file content in the rule fingerprint ────────────────────

#[cfg(test)]
mod env_content_tests {
    use super::*;

    fn pixi_rule() -> Rule {
        Rule {
            name: "align".to_string(),
            input: FilePatterns::List(vec!["r.fastq".to_string()]),
            output: FilePatterns::List(vec!["r.bam".to_string()]),
            shell: Some("bwa mem".to_string()),
            environment: crate::rule::EnvironmentSpec {
                pixi: Some("envs/pixi.toml".to_string()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn fingerprint_with(rule: &Rule, base_dir: Option<&Path>) -> String {
        let mut cache = FingerprintTagCache::new();
        rule_fingerprint_impl(
            rule,
            &HashMap::new(),
            None,
            base_dir,
            None,
            base_dir,
            &mut cache,
            true,
            true,
        )
    }

    fn fingerprint_without_input_with(rule: &Rule, base_dir: Option<&Path>) -> String {
        rule_fingerprint_no_input(rule, &HashMap::new(), None, base_dir, None, base_dir)
    }

    fn write_pixi_env(base: &Path, manifest: &str, lock: Option<&str>) {
        std::fs::create_dir_all(base.join("envs")).unwrap();
        std::fs::write(base.join("envs/pixi.toml"), manifest).unwrap();
        if let Some(lock) = lock {
            std::fs::write(base.join("envs/pixi.lock"), lock).unwrap();
        }
    }

    #[test]
    fn pixi_lock_edit_changes_fingerprint_with_base_dir() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = pixi_rule();
        write_pixi_env(
            base,
            "[dependencies]\nbwa = \"0.7.17\"\n",
            Some("version 1\n"),
        );
        let before = fingerprint_with(&rule, Some(base));

        // In-place lock edit — the manifest path string is untouched; only
        // the lockfile content changed.
        std::fs::write(base.join("envs/pixi.lock"), "version 2\n").unwrap();
        let after = fingerprint_with(&rule, Some(base));
        assert_ne!(
            before, after,
            "an in-place pixi.lock edit must invalidate the fingerprint"
        );
    }

    #[test]
    fn pixi_manifest_edit_changes_fingerprint_with_base_dir() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = pixi_rule();
        write_pixi_env(base, "[dependencies]\nbwa = \"0.7.17\"\n", Some("v1\n"));
        let before = fingerprint_with(&rule, Some(base));

        std::fs::write(
            base.join("envs/pixi.toml"),
            "[dependencies]\nbwa = \"0.7.18\"\n",
        )
        .unwrap();
        let after = fingerprint_with(&rule, Some(base));
        assert_ne!(
            before, after,
            "an in-place manifest edit must invalidate the fingerprint"
        );
    }

    #[test]
    fn without_base_dir_fingerprint_stays_spec_string_only() {
        // Callers without a workflow directory (the 3-arg wrappers) keep the
        // exact prior semantics: env file CONTENT is invisible, only the
        // serialized spec differs when the spec string itself changes.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = pixi_rule();
        write_pixi_env(base, "[dependencies]\nbwa = \"0.7.17\"\n", Some("v1\n"));
        let before = fingerprint_with(&rule, None);
        std::fs::write(base.join("envs/pixi.lock"), "v2\n").unwrap();
        assert_eq!(
            before,
            fingerprint_with(&rule, None),
            "without a base dir the fingerprint must not depend on file contents"
        );

        let edited = Rule {
            environment: crate::rule::EnvironmentSpec {
                pixi: Some("envs/other.toml".to_string()),
                ..Default::default()
            },
            ..pixi_rule()
        };
        assert_ne!(
            fingerprint_with(&rule, None),
            fingerprint_with(&edited, None),
            "the spec string itself must still count"
        );
    }

    #[test]
    fn missing_lock_matches_lockless_baseline() {
        // Absence of the sibling lockfile degrades silently: fingerprinting
        // a manifest-only environment equals fingerprinting the same
        // environment whose lock went missing — a first run in a pre-lock
        // state must not error out.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = pixi_rule();
        write_pixi_env(base, "[dependencies]\nbwa = \"0.7.17\"\n", None);
        let lockless = fingerprint_with(&rule, Some(base));
        std::fs::write(base.join("envs/pixi.lock"), "late lock\n").unwrap();
        let with_late_lock = fingerprint_with(&rule, Some(base));
        assert_ne!(
            lockless, with_late_lock,
            "a lockfile that appears IS an environment change"
        );
    }

    #[test]
    fn named_conda_env_contributes_no_file_digest() {
        // A bare conda NAME (not a file) has no path to hash — the
        // fingerprint with a base dir must equal the fingerprint without
        // one: identity rides in the serialized spec (issue #532 policy).
        let rule = Rule {
            name: "qc".to_string(),
            shell: Some("multiqc .".to_string()),
            environment: crate::rule::EnvironmentSpec {
                conda: Some("rnaseq".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            fingerprint_with(&rule, Some(dir.path())),
            fingerprint_with(&rule, None),
        );
    }

    #[test]
    fn without_input_fingerprint_is_env_content_sensitive() {
        // Issue #142 M1 selection exemption compares the input-EXCLUDED
        // fingerprint — it must still see env-file edits, or a pixi.lock
        // change would be waved through as "just a sample selection".
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = pixi_rule();
        write_pixi_env(base, "[dependencies]\nbwa = \"0.7.17\"\n", Some("v1\n"));
        let before = fingerprint_without_input_with(&rule, Some(base));
        std::fs::write(base.join("envs/pixi.lock"), "v2\n").unwrap();
        assert_ne!(
            before,
            fingerprint_without_input_with(&rule, Some(base)),
            "the selection-only exemption must not mask an env-file edit"
        );
    }

    #[test]
    fn env_tag_cache_memoizes_across_rules() {
        // Two rules sharing one spec file hash the file once: after the
        // first rule populates the cache, the second gets the same tag
        // without a second read (observable via equal tags in the cache).
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        write_pixi_env(base, "[dependencies]\nbwa = \"0.7.17\"\n", Some("v1\n"));
        let rule = pixi_rule();
        let other = Rule {
            name: "trim".to_string(),
            ..pixi_rule()
        };
        let mut cache = FingerprintTagCache::new();
        rule_fingerprint_impl(
            &rule,
            &HashMap::new(),
            None,
            Some(base),
            None,
            None,
            &mut cache,
            true,
            true,
        );
        let size_after_first = cache.len();
        rule_fingerprint_impl(
            &other,
            &HashMap::new(),
            None,
            Some(base),
            None,
            None,
            &mut cache,
            true,
            true,
        );
        assert_eq!(
            size_after_first,
            cache.len(),
            "the shared spec files must not be re-hashed for the second rule"
        );
    }
}

// ── Script content in the rule fingerprint (issue #1486 A1) ─────────────

#[cfg(test)]
mod script_content_tests {
    use super::*;

    fn script_rule(script: &str) -> Rule {
        Rule {
            name: "gen".to_string(),
            output: FilePatterns::List(vec!["out.txt".to_string()]),
            script: Some(script.to_string()),
            ..Default::default()
        }
    }

    fn fingerprint_with(rule: &Rule, base_dir: Option<&Path>) -> String {
        let mut cache = FingerprintTagCache::new();
        rule_fingerprint_impl(
            rule,
            &HashMap::new(),
            None,
            base_dir,
            None,
            base_dir,
            &mut cache,
            true,
            true,
        )
    }

    fn write_script(base: &Path, body: &str) {
        std::fs::create_dir_all(base.join("scripts")).unwrap();
        std::fs::write(base.join("scripts/gen.py"), body).unwrap();
    }

    #[test]
    fn script_body_edit_changes_fingerprint() {
        // A1: the `script` field holds only the path, so an in-place body
        // edit left the fingerprint byte-identical and the rule "already
        // completed" forever.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = script_rule("scripts/gen.py --out out.txt");
        write_script(base, "print('V1')\n");
        let before = fingerprint_with(&rule, Some(base));

        std::fs::write(base.join("scripts/gen.py"), "print('V2')\n").unwrap();
        let after = fingerprint_with(&rule, Some(base));
        assert_ne!(
            before, after,
            "an in-place script body edit must invalidate the fingerprint"
        );
    }

    #[test]
    fn unchanged_script_keeps_fingerprint() {
        // The complement: a completed rule whose script did not move must
        // keep hitting the checkpoint.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = script_rule("scripts/gen.py");
        write_script(base, "print('V1')\n");
        assert_eq!(
            fingerprint_with(&rule, Some(base)),
            fingerprint_with(&rule, Some(base)),
            "an unchanged script must produce a stable fingerprint"
        );
    }

    #[test]
    fn missing_script_contributes_nothing() {
        // Degradation policy, shared with environment_file_tags: a missing
        // or non-regular script file contributes no digest, so the
        // fingerprint equals the path-only (no base dir) form. The missing
        // file itself is a plan-time error (E025), not a fingerprint input.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = script_rule("scripts/gen.py");
        let path_only = fingerprint_with(&rule, None);
        assert_eq!(
            fingerprint_with(&rule, Some(base)),
            path_only,
            "a missing script must degrade to the path-only fingerprint"
        );

        std::fs::create_dir_all(base.join("scripts/gen.py")).unwrap();
        assert_eq!(
            fingerprint_with(&rule, Some(base)),
            path_only,
            "a non-regular script path must degrade to the path-only fingerprint"
        );
    }

    #[test]
    fn placeholder_script_path_contributes_nothing() {
        // A per-instance script (`scripts/{sample}.py`) is resolved only at
        // run time; before expansion there is no file to hash.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = script_rule("scripts/{sample}.py");
        write_script(base, "print('V1')\n");
        assert_eq!(
            fingerprint_with(&rule, Some(base)),
            fingerprint_with(&rule, None),
            "a placeholder script path must not be statically hashed"
        );
    }

    #[test]
    fn script_path_string_still_binds_the_declaration() {
        // The content digest joins the fingerprint NEXT TO the path: two
        // declarations naming the same readable file differ only when their
        // paths differ.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        write_script(base, "print('V1')\n");
        std::fs::rename(base.join("scripts/gen.py"), base.join("scripts/other.py")).unwrap();
        assert_ne!(
            fingerprint_with(&script_rule("scripts/gen.py"), Some(base)),
            fingerprint_with(&script_rule("scripts/other.py"), Some(base)),
        );
    }

    #[test]
    fn config_routed_script_path_is_content_sensitive() {
        // `{config.scripts_dir}` expands before the content probe, so the
        // documented config-routed style is covered too — the executor bakes
        // the same value into the path at run time.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = script_rule("{config.scripts_dir}/gen.py");
        write_script(base, "print('V1')\n");
        let vars = HashMap::from([("config.scripts_dir".to_string(), "scripts".to_string())]);
        let fingerprint = |cache: &mut FingerprintTagCache| {
            rule_fingerprint_impl(
                &rule,
                &HashMap::new(),
                None,
                Some(base),
                Some(&vars),
                Some(base),
                cache,
                true,
                true,
            )
        };
        let before = fingerprint(&mut FingerprintTagCache::new());
        std::fs::write(base.join("scripts/gen.py"), "print('V2')\n").unwrap();
        let after = fingerprint(&mut FingerprintTagCache::new());
        assert_ne!(
            before, after,
            "a config-routed script body edit must invalidate the fingerprint"
        );
    }

    #[test]
    fn interpreter_prefixed_script_body_edit_changes_fingerprint() {
        // Review finding: `script = "python scripts/gen.py"` executes the
        // argument, so the content probe must hash that file — not the
        // interpreter token.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::create_dir_all(base.join("scripts")).unwrap();
        std::fs::write(base.join("scripts/gen.py"), "print('V1')\n").unwrap();
        std::fs::write(base.join("scripts/gen.sh"), "echo V1\n").unwrap();
        for declared in [
            "python scripts/gen.py",
            "bash scripts/gen.sh",
            "/usr/bin/env python scripts/gen.py",
        ] {
            let rule = script_rule(declared);
            let before = fingerprint_with(&rule, Some(base));
            std::fs::write(base.join("scripts/gen.py"), "print('V2')\n").unwrap();
            std::fs::write(base.join("scripts/gen.sh"), "echo V2\n").unwrap();
            let after = fingerprint_with(&rule, Some(base));
            assert_ne!(
                before, after,
                "{declared}: editing the resolved script must invalidate"
            );
            std::fs::write(base.join("scripts/gen.py"), "print('V1')\n").unwrap();
            std::fs::write(base.join("scripts/gen.sh"), "echo V1\n").unwrap();
        }
    }

    #[test]
    fn quoted_script_path_body_edit_changes_fingerprint() {
        // Secondary review #1623: quoted literal paths now resolve statically,
        // so their body edits invalidate the rule like any other script path.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::create_dir_all(base.join("scripts")).unwrap();
        std::fs::write(base.join("scripts/my gen.py"), "print('V1')\n").unwrap();
        let rule = script_rule("\"scripts/my gen.py\" --out out.txt");
        let before = fingerprint_with(&rule, Some(base));
        std::fs::write(base.join("scripts/my gen.py"), "print('V2')\n").unwrap();
        let after = fingerprint_with(&rule, Some(base));
        assert_ne!(
            before, after,
            "a quoted script body edit must invalidate the fingerprint"
        );
    }

    #[test]
    fn dynamic_script_path_contributes_nothing() {
        // Review finding: `$PWD`/`~` tokens execute through the shell but
        // must never be resolved literally (no content tag, no hard error).
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        write_script(base, "print('V1')\n");
        for declared in [
            "$PWD/scripts/gen.py",
            "~/scripts/gen.py",
            "python $PWD/scripts/gen.py",
        ] {
            let rule = script_rule(declared);
            assert_eq!(
                fingerprint_with(&rule, Some(base)),
                fingerprint_with(&rule, None),
                "{declared} must contribute no content tag"
            );
        }
    }

    #[test]
    fn unsupported_script_form_contributes_nothing() {
        // `python -m module` has no script file; the fingerprint keeps the
        // declaration string but adds no content tag.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        assert_eq!(
            fingerprint_with(&script_rule("python -m missing_module"), Some(base)),
            fingerprint_with(&script_rule("python -m missing_module"), None),
        );
    }

    #[test]
    fn without_input_fingerprint_is_script_content_sensitive() {
        // The sample-selection exemption compares the input-EXCLUDED
        // fingerprint; it must still see a script edit, or the edit would be
        // waved through as "just a --samples selection".
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let rule = script_rule("scripts/gen.py");
        write_script(base, "print('V1')\n");
        let before =
            rule_fingerprint_no_input(&rule, &HashMap::new(), None, Some(base), None, Some(base));
        std::fs::write(base.join("scripts/gen.py"), "print('V2')\n").unwrap();
        let after =
            rule_fingerprint_no_input(&rule, &HashMap::new(), None, Some(base), None, Some(base));
        assert_ne!(
            before, after,
            "the selection-only exemption must not mask a script edit"
        );
    }

    #[test]
    fn reference_fingerprint_reflects_resolver_selected_backend() {
        let def = ReferenceDef {
            name: "ref".to_string(),
            source: Some("genome.fa".to_string()),
            output: "genome.idx".to_string(),
            build: "bwa index {input}".to_string(),
            threads: None,
            memory: None,
            environment: Some(crate::rule::EnvironmentSpec {
                conda: Some("envs/ref.yaml".to_string()),
                prefer: vec!["conda".to_string()],
                ..Default::default()
            }),
            description: None,
        };
        let config = HashMap::new();
        let base = reference_fingerprint(&def, &config, None);
        // Selection matching the author's offline pick keeps the legacy
        // fingerprint byte-identical (no mass rebuild on upgrade).
        assert_eq!(
            base,
            reference_fingerprint_with_selected(&def, &config, None, Some("conda"))
        );
        // A host/operator fallback to another backend changes the build
        // environment and must rebuild the reference.
        let system = reference_fingerprint_with_selected(&def, &config, None, Some("system"));
        assert_ne!(base, system);
        assert_eq!(
            system,
            reference_fingerprint_with_selected(&def, &config, None, Some("system"))
        );
    }
}

// ── Rule-change detail + local singularity image identity (issue #1719) ──

#[cfg(test)]
mod rule_change_detail_tests {
    use super::*;

    fn singularity_rule(name: &str, image: &str) -> Rule {
        Rule {
            name: name.to_string(),
            output: FilePatterns::List(vec![format!("{name}.out")]),
            shell: Some(format!("echo {name}")),
            environment: crate::rule::EnvironmentSpec {
                singularity: Some(image.to_string()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn completed(names: &[&str]) -> CheckpointState {
        let mut checkpoint = CheckpointState::new();
        for name in names {
            checkpoint.mark_completed(
                name,
                super::super::executor::checkpoint::BenchmarkRecord {
                    rule: name.to_string(),
                    wall_time_secs: 1.0,
                    max_memory_mb: None,
                    memory_limit_mb: None,
                    cpu_seconds: None,
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        checkpoint
    }

    fn detect(
        checkpoint: &mut CheckpointState,
        rules: &[Rule],
        dag: &WorkflowDag,
        base_dir: Option<&Path>,
    ) -> ConfigChangeReport {
        detect_config_changes(
            checkpoint,
            rules,
            dag,
            &HashMap::new(),
            &HashSet::new(),
            &HashMap::new(),
            None,
            base_dir,
        )
    }

    #[test]
    fn local_singularity_image_identity_tracks_symlink_target_size_and_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::write(base.join("img.sif"), b"IMAGE-ONE").unwrap();
        std::fs::write(base.join("other.sif"), b"IMAGE-TWO-DIFFERENT").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("img.sif", base.join("a.sif")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("img.sif", base.join("b.sif")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("other.sif", base.join("c.sif")).unwrap();

        let fp = |image: &str| {
            rule_fingerprint_fields(
                &singularity_rule("call", image),
                &HashMap::new(),
                None,
                Some(base),
                None,
                Some(base),
            )
        };

        #[cfg(unix)]
        {
            // Two symlinks to the same image are the same environment.
            assert_eq!(fp("a.sif"), fp("b.sif"));
            // A symlink to a different image is a different environment.
            assert_ne!(fp("a.sif"), fp("c.sif"));
        }

        // A same-path rebuild (size change) must move the fingerprint.
        let before = fp("img.sif");
        std::fs::write(base.join("img.sif"), b"IMAGE-ONE-REBUILT-LONGER").unwrap();
        let after_size = fp("img.sif");
        assert_ne!(
            before, after_size,
            "an in-place image rebuild (size) must change the fingerprint"
        );
        assert!(
            after_size.contains_key("singularity_image"),
            "a local image contributes the singularity_image digest"
        );
        // And a mtime-only touch (same size) must move it too.
        let current = filetime::FileTime::from_last_modification_time(
            &std::fs::metadata(base.join("img.sif")).unwrap(),
        );
        filetime::set_file_mtime(
            base.join("img.sif"),
            filetime::FileTime::from_unix_time(current.unix_seconds() + 60, 0),
        )
        .unwrap();
        assert_ne!(
            after_size,
            fp("img.sif"),
            "an image mtime change must change the fingerprint"
        );
    }

    #[test]
    fn legacy_fingerprint_mode_ignores_local_image_content() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::write(base.join("img.sif"), b"IMAGE-ONE").unwrap();
        let rule = singularity_rule("call", "img.sif");
        let legacy = |rule: &Rule| {
            let mut cache = FingerprintTagCache::new();
            rule_fingerprint_impl(
                rule,
                &HashMap::new(),
                None,
                Some(base),
                None,
                Some(base),
                &mut cache,
                true,
                false,
            )
        };
        let before = legacy(&rule);
        // Legacy mode is the pre-#1719 path-only fingerprint: identical to
        // the no-base-dir fingerprint, so old checkpoints keep matching.
        let mut cache = FingerprintTagCache::new();
        let no_base = rule_fingerprint_impl(
            &rule,
            &HashMap::new(),
            None,
            None,
            None,
            None,
            &mut cache,
            true,
            false,
        );
        assert_eq!(before, no_base);
        std::fs::write(base.join("img.sif"), b"IMAGE-ONE-REBUILT-LONGER").unwrap();
        assert_eq!(
            before,
            legacy(&rule),
            "legacy mode must not observe the image file"
        );
    }

    #[test]
    fn content_aware_fingerprint_ignores_non_local_schemes() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let fp = |image: &str| {
            let mut cache = FingerprintTagCache::new();
            rule_fingerprint_impl(
                &singularity_rule("call", image),
                &HashMap::new(),
                None,
                Some(base),
                None,
                Some(base),
                &mut cache,
                true,
                true,
            )
        };
        let local_fields = rule_fingerprint_fields(
            &singularity_rule("call", "docker://example/img:1"),
            &HashMap::new(),
            None,
            Some(base),
            None,
            Some(base),
        );
        assert!(!local_fields.contains_key("singularity_image"));
        assert_ne!(fp("docker://example/img:1"), fp("docker://example/img:2"));
    }

    #[test]
    fn archive_uri_schemes_carry_no_local_image_identity() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::write(base.join("x.tar"), b"ARCHIVE").unwrap();
        assert!(local_image_identity("x.tar", Some(base)).is_some());
        assert!(local_image_identity("docker-archive:/tmp/x.tar", Some(base)).is_none());
        assert!(local_image_identity("oci-archive:/tmp/x.tar", Some(base)).is_none());
        // Discriminating pin: a file literally named like the scheme prefix
        // must not be stat'd as a local image either.
        std::fs::write(base.join("docker-archive:x.tar"), b"ARCHIVE").unwrap();
        std::fs::write(base.join("oci-archive:x.tar"), b"ARCHIVE").unwrap();
        assert!(local_image_identity("docker-archive:x.tar", Some(base)).is_none());
        assert!(local_image_identity("oci-archive:x.tar", Some(base)).is_none());
    }

    #[test]
    fn legacy_checkpoint_fingerprint_upgrades_without_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::write(base.join("img.sif"), b"IMAGE-ONE").unwrap();
        let rules = vec![singularity_rule("call", "img.sif")];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut checkpoint = completed(&["call"]);
        // Pre-#1719 checkpoint: legacy path-only fingerprint, no field map.
        let legacy_fingerprint = {
            let mut cache = FingerprintTagCache::new();
            with_operator_env_preference(
                rule_fingerprint_impl(
                    &rules[0],
                    &HashMap::new(),
                    None,
                    Some(base),
                    None,
                    Some(base),
                    &mut cache,
                    true,
                    false,
                ),
                &rules[0],
                None,
            )
        };
        checkpoint
            .rule_fingerprints
            .insert("call".to_string(), legacy_fingerprint);
        checkpoint
            .config_snapshot
            .insert("k".to_string(), "v".to_string());
        // The current config is empty → the snapshot key is "removed", which
        // must not be mistaken for a rule-definition change.
        let report = detect(&mut checkpoint, &rules, &dag, Some(base));
        assert!(
            report.fingerprint_mismatches.is_empty(),
            "a legacy fingerprint equal to the legacy recomputation must upgrade silently: {:?}",
            report.fingerprint_mismatches
        );
        assert!(checkpoint.is_completed("call"));
        assert!(
            checkpoint.rule_fingerprint_fields.contains_key("call"),
            "the upgrade must record per-field digests going forward"
        );
        assert_eq!(
            checkpoint
                .rule_environment_summary
                .get("call")
                .map(String::as_str),
            Some("img.sif")
        );
    }

    #[test]
    fn stored_fields_are_sparse_and_compact() {
        // Issue #1872: the persisted per-field map stores ONLY the labels
        // whose content is non-empty (in the 19-label chain probe: input,
        // output, shell) in a compact digest form. Storing every empty-label
        // digest at ~1.6 KB/rule inflated a 1000-rule checkpoint to 2.57 MB
        // and broke bench-execution opt03-quiet-checkpoint-bytes.
        let mk = |name: &str, shell: &str| Rule {
            name: name.to_string(),
            input: FilePatterns::List(vec![format!("{name}.in")]),
            output: FilePatterns::List(vec![format!("{name}.out")]),
            shell: Some(shell.to_string()),
            ..Default::default()
        };
        let rules = vec![mk("a", "echo a"), mk("b", "echo b")];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut checkpoint = completed(&["a", "b"]);
        let _ = detect(&mut checkpoint, &rules, &dag, None);

        let a = checkpoint.rule_fingerprint_fields.get("a").unwrap();
        let mut labels: Vec<&str> = a.keys().map(String::as_str).collect();
        labels.sort_unstable();
        assert_eq!(
            labels,
            vec!["input", "output", "shell"],
            "only non-empty labels are stored (never the rule's own name or \
             empty content digests): {a:?}"
        );
        for digest in a.values() {
            assert!(
                digest.len() <= 32 && digest.chars().all(|c| c.is_ascii_hexdigit()),
                "digests stay compact (128-bit hex, no prefix): {digest}"
            );
        }
        let none_rule = Rule {
            name: "plain".to_string(),
            output: FilePatterns::List(vec!["plain.out".to_string()]),
            shell: Some("echo plain".to_string()),
            ..Default::default()
        };
        let mut plain = completed(&["plain"]);
        let plain_dag = WorkflowDag::from_rules(std::slice::from_ref(&none_rule)).unwrap();
        let _ = detect(&mut plain, &[none_rule], &plain_dag, None);
        let stored = plain.rule_fingerprint_fields.get("plain").unwrap();
        assert!(
            stored.len() <= 2,
            "an input-less, environment-less rule stores only output and \
             shell: {stored:?}"
        );
    }

    #[test]
    fn legacy_full_digest_field_map_still_reports_only_the_changed_field() {
        // Issue #1872 compatibility: checkpoints written by main since #1795
        // carry the full map (every label, `sha256:` prefix + 64 hex). Such a
        // map must diff against the sparse current map with the SAME result
        // as the current compact shape: only the real changed field, and a
        // rule whose map is stored in a different encoding is not invalidated.
        let rules = vec![Rule {
            name: "b".to_string(),
            output: FilePatterns::List(vec!["b.out".to_string()]),
            shell: Some("echo two".to_string()),
            ..Default::default()
        }];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut checkpoint = completed(&["b"]);
        let _ = detect(&mut checkpoint, &rules, &dag, None);
        // Restore the pre-fix representation: every label, full
        // `sha256:<64 hex>` digests, empty-content digests included (the
        // exact shape the detection pass persisted before issue #1872).
        let mut cache = FingerprintTagCache::new();
        let full: BTreeMap<String, String> = fingerprint_entries(
            &rules[0],
            &HashMap::new(),
            None,
            None,
            None,
            None,
            &mut cache,
            true,
            true,
        )
        .into_iter()
        .map(|(label, content)| {
            let mut hasher = Sha256::new();
            write_framed_field(&mut hasher, &label, &content);
            (label, format!("sha256:{}", hex::encode(hasher.finalize())))
        })
        .collect();
        assert!(
            full.len() > checkpoint.rule_fingerprint_fields["b"].len(),
            "the legacy map carries every label"
        );
        checkpoint
            .rule_fingerprint_fields
            .insert("b".to_string(), full.clone());
        // Same definition: no mismatch, no invalidation.
        let report = detect(&mut checkpoint, &rules, &dag, None);
        assert!(
            report.fingerprint_mismatches.is_empty(),
            "a full digest map for the same definition must not invalidate: {:?}",
            report.fingerprint_mismatches
        );
        // Now change shell: the detail names only `shell`, and the stored
        // map is rewritten compactly.
        let mut changed = rules.clone();
        changed[0].shell = Some("echo changed".to_string());
        let report = detect(&mut checkpoint, &changed, &dag, None);
        assert_eq!(report.fingerprint_mismatches, vec!["b".to_string()]);
        let change = &report.fingerprint_change_details[0];
        assert_eq!(change.fields, vec!["shell".to_string()]);
        assert_eq!(
            checkpoint.rule_fingerprint_fields["b"]["shell"].len(),
            32,
            "the rewritten map is compact"
        );
    }

    #[test]
    fn environment_summary_is_absent_for_rules_without_environment() {
        // Issue #1872: a rule with no environment spec stores no `(none)`
        // summary — absent means "no environment" on read. A rule with an
        // environment still stores its masked summary.
        let no_env = Rule {
            name: "a".to_string(),
            output: FilePatterns::List(vec!["a.out".to_string()]),
            shell: Some("echo a".to_string()),
            ..Default::default()
        };
        let with_env = Rule {
            name: "b".to_string(),
            output: FilePatterns::List(vec!["b.out".to_string()]),
            shell: Some("echo b".to_string()),
            environment: crate::rule::EnvironmentSpec {
                singularity: Some("images/x.sif".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let rules = vec![no_env, with_env];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut checkpoint = completed(&["a", "b"]);
        let _ = detect(&mut checkpoint, &rules, &dag, None);
        assert!(
            !checkpoint.rule_environment_summary.contains_key("a"),
            "no environment -> no stored summary: {:?}",
            checkpoint.rule_environment_summary
        );
        assert_eq!(
            checkpoint
                .rule_environment_summary
                .get("b")
                .map(String::as_str),
            Some("images/x.sif")
        );
        // Removing a rule's environment reports the old → new detail with
        // `(none)` on the new side and drops the stored summary. (Run from a
        // checkpoint bootstrapped with the environment in place.)
        let mut to_none = completed(&["a", "b"]);
        let _ = detect(&mut to_none, &rules, &dag, None);
        assert!(to_none.rule_environment_summary.contains_key("b"));
        let none_rules = vec![
            rules[0].clone(),
            Rule {
                environment: crate::rule::EnvironmentSpec::default(),
                ..rules[1].clone()
            },
        ];
        let report = detect(&mut to_none, &none_rules, &dag, None);
        assert_eq!(report.fingerprint_mismatches, vec!["b".to_string()]);
        let change = &report.fingerprint_change_details[0];
        assert_eq!(change.fields, vec!["environment".to_string()]);
        assert_eq!(
            change.environment,
            Some(("images/x.sif".to_string(), "(none)".to_string()))
        );
        assert!(
            !to_none.rule_environment_summary.contains_key("b"),
            "the stale summary is dropped: {:?}",
            to_none.rule_environment_summary
        );
    }

    #[test]
    fn changed_shell_reports_field_detail() {
        let mut rules = vec![
            Rule {
                name: "a".to_string(),
                output: FilePatterns::List(vec!["a.out".to_string()]),
                shell: Some("echo one".to_string()),
                ..Default::default()
            },
            Rule {
                name: "b".to_string(),
                output: FilePatterns::List(vec!["b.out".to_string()]),
                shell: Some("echo two".to_string()),
                ..Default::default()
            },
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut checkpoint = completed(&["a", "b"]);
        let _ = detect(&mut checkpoint, &rules, &dag, None);

        rules[1].shell = Some("echo changed".to_string());
        let report = detect(&mut checkpoint, &rules, &dag, None);
        assert_eq!(report.fingerprint_mismatches, vec!["b".to_string()]);
        assert_eq!(report.fingerprint_change_details.len(), 1);
        let change = &report.fingerprint_change_details[0];
        assert_eq!(change.rule, "b");
        assert_eq!(change.fields, vec!["shell".to_string()]);
        assert_eq!(change.environment, None);
        assert_eq!(rule_change_detail(change).as_deref(), Some("shell"));
    }

    #[test]
    fn changed_singularity_image_reports_environment_detail() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::write(base.join("a.sif"), b"IMAGE-A").unwrap();
        std::fs::write(base.join("b.sif"), b"IMAGE-B-DIFFERENT").unwrap();
        let mut rules = vec![singularity_rule("call", "a.sif")];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut checkpoint = completed(&["call"]);
        let _ = detect(&mut checkpoint, &rules, &dag, Some(base));

        rules[0].environment.singularity = Some("b.sif".to_string());
        let report = detect(&mut checkpoint, &rules, &dag, Some(base));
        assert_eq!(report.fingerprint_mismatches, vec!["call".to_string()]);
        let change = &report.fingerprint_change_details[0];
        assert_eq!(change.rule, "call");
        assert_eq!(change.fields, vec!["environment".to_string()]);
        assert_eq!(
            change.environment,
            Some(("a.sif".to_string(), "b.sif".to_string()))
        );
        assert_eq!(
            rule_change_detail(change).as_deref(),
            Some("environment: a.sif → b.sif")
        );
    }

    #[test]
    fn genuine_legacy_mismatch_reports_no_detail() {
        let rules = vec![Rule {
            name: "a".to_string(),
            output: FilePatterns::List(vec!["a.out".to_string()]),
            shell: Some("echo one".to_string()),
            ..Default::default()
        }];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut checkpoint = completed(&["a"]);
        checkpoint
            .rule_fingerprints
            .insert("a".to_string(), "sha256:prehistorical".to_string());
        checkpoint
            .config_snapshot
            .insert("k".to_string(), "v".to_string());

        let report = detect(&mut checkpoint, &rules, &dag, None);
        assert_eq!(report.fingerprint_mismatches, vec!["a".to_string()]);
        assert_eq!(report.fingerprint_change_details.len(), 1);
        let change = &report.fingerprint_change_details[0];
        assert!(change.fields.is_empty());
        assert_eq!(change.environment, None);
        assert_eq!(rule_change_detail(change), None);
    }

    #[test]
    fn environment_summary_renders_single_multi_and_empty_specs() {
        use crate::rule::EnvironmentSpec;
        assert_eq!(
            rule_environment_summary(&EnvironmentSpec::default()),
            "(none)"
        );
        assert_eq!(
            rule_environment_summary(&EnvironmentSpec {
                singularity: Some("FOLDER/a.sif".to_string()),
                ..Default::default()
            }),
            "FOLDER/a.sif"
        );
        assert_eq!(
            rule_environment_summary(&EnvironmentSpec {
                docker: Some("img:1".to_string()),
                singularity: Some("a.sif".to_string()),
                prefer: vec!["singularity".to_string(), "docker".to_string()],
                ..Default::default()
            }),
            "docker=img:1, singularity=a.sif, prefer=[singularity,docker]"
        );
        assert_eq!(
            rule_environment_summary(&EnvironmentSpec {
                modules: vec!["gcc/11".to_string(), "cuda/12".to_string()],
                ..Default::default()
            }),
            "modules=[gcc/11,cuda/12]"
        );
    }

    #[test]
    fn change_detail_renders_multiple_fields_in_fixed_order() {
        let change = RuleFingerprintChange {
            rule: "r".to_string(),
            fields: changed_fingerprint_fields([
                "singularity_image",
                "shell",
                "params",
                "script_content",
                "environment",
            ]),
            environment: Some(("old".to_string(), "new".to_string())),
        };
        assert_eq!(
            change.fields,
            vec!["shell", "script", "params", "environment"]
        );
        assert_eq!(
            rule_change_detail(&change).as_deref(),
            Some("shell, script, params, environment: old → new")
        );
    }

    // ── Sensitive config values never reach persisted summaries (#1719) ──

    const SENSITIVE_ENV_TOML: &str = r#"
        [workflow]
        name = "sensitive-env"

        [config]
        img = "img-a"
        token = { default = "tok-aaaaaaaaaaaa", sensitive = true }

        [defaults.environment]
        singularity = "docker://{config.img}:{config.token}.sif"

        [[rules]]
        name = "one"
        output = ["one.out"]
        shell = "echo one > one.out"
    "#;

    /// A fresh parse of [`SENSITIVE_ENV_TOML`] with the given config values —
    /// what each CLI invocation loads before `apply_defaults` folds
    /// `[defaults.environment]` onto the rules (the fold is one-shot).
    fn sensitive_env_config(img: &str, token: &str) -> crate::config::WorkflowConfig {
        let toml = SENSITIVE_ENV_TOML
            .replace("img-a", img)
            .replace("tok-aaaaaaaaaaaa", token);
        let mut config = crate::config::WorkflowConfig::parse(&toml).unwrap();
        config.apply_defaults();
        config
    }

    fn detect_sensitive(
        checkpoint: &mut CheckpointState,
        config: &crate::config::WorkflowConfig,
        sensitive_keys: &HashSet<String>,
    ) -> ConfigChangeReport {
        let rules = config.rules.clone();
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        detect_config_changes_with_replay_and_prefer(
            checkpoint,
            &rules,
            &dag,
            &config.config,
            sensitive_keys,
            &HashMap::new(),
            None,
            None,
            None,
            Some(config),
            None,
        )
    }

    #[test]
    fn sensitive_env_value_is_masked_in_summary_persisted_checkpoint_and_detail() {
        let config = sensitive_env_config("img-a", "tok-aaaaaaaaaaaa");
        let sensitive_keys = config.sensitive_config_keys();
        assert!(sensitive_keys.contains("token"));
        // The materialized rule environment carries the expanded secret
        // (issue #1718 + #1719) — this is the text that used to leak.
        assert_eq!(
            config.rules[0].environment.singularity.as_deref(),
            Some("docker://img-a:tok-aaaaaaaaaaaa.sif")
        );

        let mut checkpoint = completed(&["one"]);
        let first = detect_sensitive(&mut checkpoint, &config, &sensitive_keys);
        assert!(
            first.fingerprint_mismatches.is_empty(),
            "a fresh checkpoint bootstraps without mismatch: {:?}",
            first.fingerprint_mismatches
        );
        assert_eq!(
            checkpoint
                .rule_environment_summary
                .get("one")
                .map(String::as_str),
            Some("docker://img-a:***.sif"),
            "the persisted summary must mask the sensitive value"
        );
        let persisted = serde_json::to_string(&checkpoint).unwrap();
        assert!(
            !persisted.contains("tok-aaaaaaaaaaaa"),
            "checkpoint JSON must not carry the sensitive value: {persisted}"
        );

        // Change the non-sensitive `img` so the masked summaries differ and
        // the old/new detail line is produced.
        let config = sensitive_env_config("img-b", "tok-aaaaaaaaaaaa");
        let report = detect_sensitive(&mut checkpoint, &config, &sensitive_keys);
        assert_eq!(report.fingerprint_mismatches, vec!["one".to_string()]);
        let change = &report.fingerprint_change_details[0];
        assert_eq!(change.fields, vec!["environment".to_string()]);
        assert_eq!(
            change.environment,
            Some((
                "docker://img-a:***.sif".to_string(),
                "docker://img-b:***.sif".to_string()
            ))
        );
        let detail = rule_change_detail(change).unwrap();
        assert_eq!(
            detail,
            "environment: docker://img-a:***.sif → docker://img-b:***.sif"
        );
        assert!(detail.contains("***"));
        assert!(!detail.contains("tok-aaaaaaaaaaaa"));
        let report_json = format!("{:?}", report.fingerprint_change_details);
        assert!(!report_json.contains("tok-aaaaaaaaaaaa"));
        assert_eq!(
            checkpoint
                .rule_environment_summary
                .get("one")
                .map(String::as_str),
            Some("docker://img-b:***.sif")
        );
        let persisted = serde_json::to_string(&checkpoint).unwrap();
        assert!(!persisted.contains("tok-aaaaaaaaaaaa"));
    }

    #[test]
    fn sensitive_only_env_change_reports_no_noop_environment_detail() {
        let config = sensitive_env_config("img-a", "tok-aaaaaaaaaaaa");
        let sensitive_keys = config.sensitive_config_keys();
        let mut checkpoint = completed(&["one"]);
        let _ = detect_sensitive(&mut checkpoint, &config, &sensitive_keys);

        // Rotate ONLY the secret: the environment fingerprint changes, but
        // the masked summaries are identical, so no `old → old` line and no
        // secret text may appear anywhere.
        let config = sensitive_env_config("img-a", "tok-bbbbbbbbbbbb");
        let report = detect_sensitive(&mut checkpoint, &config, &sensitive_keys);
        assert_eq!(report.fingerprint_mismatches, vec!["one".to_string()]);
        let change = &report.fingerprint_change_details[0];
        assert_eq!(change.fields, vec!["environment".to_string()]);
        assert_eq!(change.environment, None);
        assert_eq!(rule_change_detail(change).as_deref(), Some("environment"));
        let report_json = format!("{:?}", report.fingerprint_change_details);
        assert!(!report_json.contains("tok-aaaaaaaaaaaa"));
        assert!(!report_json.contains("tok-bbbbbbbbbbbb"));
        let persisted = serde_json::to_string(&checkpoint).unwrap();
        assert!(!persisted.contains("tok-aaaaaaaaaaaa"));
        assert!(!persisted.contains("tok-bbbbbbbbbbbb"));
        assert_eq!(
            checkpoint
                .rule_environment_summary
                .get("one")
                .map(String::as_str),
            Some("docker://img-a:***.sif")
        );
    }

    #[test]
    fn unmasked_legacy_environment_summary_is_masked_before_display() {
        let config = sensitive_env_config("img-a", "tok-aaaaaaaaaaaa");
        let sensitive_keys = config.sensitive_config_keys();
        let mut checkpoint = completed(&["one"]);
        let _ = detect_sensitive(&mut checkpoint, &config, &sensitive_keys);
        // Simulate a checkpoint written before masking existed: the stored
        // summary carries the expanded secret verbatim.
        checkpoint.rule_environment_summary.insert(
            "one".to_string(),
            "docker://img-a:tok-aaaaaaaaaaaa.sif".to_string(),
        );

        let config = sensitive_env_config("img-b", "tok-aaaaaaaaaaaa");
        let report = detect_sensitive(&mut checkpoint, &config, &sensitive_keys);
        let change = &report.fingerprint_change_details[0];
        assert_eq!(
            change.environment,
            Some((
                "docker://img-a:***.sif".to_string(),
                "docker://img-b:***.sif".to_string()
            )),
            "the stored old summary must be masked before display"
        );
        let detail = rule_change_detail(change).unwrap();
        assert!(!detail.contains("tok-aaaaaaaaaaaa"), "{detail}");
        let report_json = format!("{:?}", report.fingerprint_change_details);
        assert!(!report_json.contains("tok-aaaaaaaaaaaa"));
        // The rewritten checkpoint summary is masked too.
        assert_eq!(
            checkpoint
                .rule_environment_summary
                .get("one")
                .map(String::as_str),
            Some("docker://img-b:***.sif")
        );
        let persisted = serde_json::to_string(&checkpoint).unwrap();
        assert!(!persisted.contains("tok-aaaaaaaaaaaa"));
    }

    #[test]
    fn sensitive_values_come_from_workflow_declarations_even_when_caller_passes_none() {
        let config = sensitive_env_config("img-a", "tok-aaaaaaaaaaaa");
        // Empty caller set: the workflow's own `sensitive = true` declaration
        // must still drive both snapshot hashing and summary masking.
        let empty = HashSet::new();
        let mut checkpoint = completed(&["one"]);
        let _ = detect_sensitive(&mut checkpoint, &config, &empty);
        assert_eq!(
            checkpoint
                .rule_environment_summary
                .get("one")
                .map(String::as_str),
            Some("docker://img-a:***.sif")
        );
        let stored = checkpoint.config_snapshot.get("token").unwrap();
        assert!(stored.starts_with("sha256:"), "{stored}");
        assert!(!stored.contains("tok-aaaaaaaaaaaa"));
        let persisted = serde_json::to_string(&checkpoint).unwrap();
        assert!(!persisted.contains("tok-aaaaaaaaaaaa"));
    }

    #[test]
    fn sensitive_env_value_is_masked_for_env_group_rules() {
        let toml = r#"
            [workflow]
            name = "sensitive-env-group"

            [config]
            img = "img-a"
            token = { default = "tok-cccccccccccc", sensitive = true }

            [env_groups.tools]
            singularity = "docker://{config.img}:{config.token}.sif"

            [[rules]]
            name = "one"
            env_group = "tools"
            output = ["one.out"]
            shell = "echo one > one.out"
        "#;
        let mut config = crate::config::WorkflowConfig::parse(toml).unwrap();
        config.apply_defaults();
        let sensitive_keys = config.sensitive_config_keys();
        let mut checkpoint = completed(&["one"]);
        let _ = detect_sensitive(&mut checkpoint, &config, &sensitive_keys);
        assert_eq!(
            checkpoint
                .rule_environment_summary
                .get("one")
                .map(String::as_str),
            Some("docker://img-a:***.sif")
        );
        let persisted = serde_json::to_string(&checkpoint).unwrap();
        assert!(!persisted.contains("tok-cccccccccccc"));
    }
}

#[cfg(test)]
mod current_rule_fingerprint_tests {
    use super::*;

    /// The early cutoff (`current_rule_fingerprint`) must compute exactly the
    /// fingerprint config-change detection stores for each rule — same
    /// script anchoring (`scratch` → workdir), same config expansion, same
    /// operator preference. This pins the two call chains together.
    #[test]
    fn current_rule_fingerprint_matches_the_stored_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let workflow_dir = dir.path().join("wf");
        let workdir = dir.path().join("run");
        std::fs::create_dir_all(workflow_dir.join("scripts")).unwrap();
        std::fs::create_dir_all(workdir.join("scripts")).unwrap();
        std::fs::write(workflow_dir.join("scripts/gen.py"), "print('wf')\n").unwrap();
        std::fs::write(workdir.join("scripts/gen.py"), "print('run')\n").unwrap();
        let workflow_path = workflow_dir.join("w.oxoflow");
        std::fs::write(
            &workflow_path,
            r#"
[workflow]
name = "fingerprint-parity"

[config]
tool = "wf/scripts/gen.py"
image = "docker://img-a:1"

[[rules]]
name = "plain"
input = ["raw.txt"]
output = ["a.txt"]
shell = "echo {config.tool} > a.txt"

[[rules]]
name = "routed"
output = ["b.txt"]
script = "{config.tool} --out b.txt"

[[rules]]
name = "scratchy"
output = ["c.txt"]
scratch = true
script = "scripts/gen.py"

[[rules]]
name = "envd"
output = ["d.txt"]
shell = "echo d > d.txt"
environment = { singularity = "docker://img-a:1" }

[[rules]]
name = "pref"
output = ["e.txt"]
shell = "echo e > e.txt"
environment = { conda = "envs/one.yml", docker = "img:1", prefer = ["conda", "docker"] }
"#,
        )
        .unwrap();
        // The preference file must exist for the env fingerprint to hash it.
        std::fs::create_dir_all(workflow_dir.join("envs")).unwrap();
        std::fs::write(workflow_dir.join("envs/one.yml"), "name: one\n").unwrap();

        let mut config = crate::config::WorkflowConfig::from_file(&workflow_path).unwrap();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let mut checkpoint = CheckpointState::new();
        // The operator preference resolves this rule to docker instead of
        // its authored conda-first pick.
        let prefer = vec!["docker".to_string()];
        detect_config_changes_with_replay_and_prefer(
            &mut checkpoint,
            &config.rules,
            &dag,
            &config.config,
            &HashSet::new(),
            &config.workflow.interpreter_map,
            config.defaults.shell_prelude.as_deref(),
            Some(&workflow_dir),
            Some(&workdir),
            Some(&config),
            Some(&prefer),
        );
        for rule in &config.rules {
            let stored = checkpoint
                .rule_fingerprints
                .get(&rule.name)
                .unwrap_or_else(|| panic!("no stored fingerprint for {}", rule.name));
            let current = current_rule_fingerprint(
                rule,
                &config.workflow.interpreter_map,
                config.defaults.shell_prelude.as_deref(),
                &workflow_dir,
                &workdir,
                &config.config,
                Some(&prefer),
            );
            assert_eq!(&current, stored, "rule {}", rule.name);
        }
        // Without an operator preference the two sides must still agree, and
        // the preference must actually move the environment rule.
        let mut no_prefer = CheckpointState::new();
        detect_config_changes_with_replay_and_prefer(
            &mut no_prefer,
            &config.rules,
            &dag,
            &config.config,
            &HashSet::new(),
            &config.workflow.interpreter_map,
            config.defaults.shell_prelude.as_deref(),
            Some(&workflow_dir),
            Some(&workdir),
            Some(&config),
            None,
        );
        for rule in &config.rules {
            let current = current_rule_fingerprint(
                rule,
                &config.workflow.interpreter_map,
                config.defaults.shell_prelude.as_deref(),
                &workflow_dir,
                &workdir,
                &config.config,
                None,
            );
            assert_eq!(
                Some(&current),
                no_prefer.rule_fingerprints.get(&rule.name),
                "rule {}",
                rule.name
            );
        }
        assert_ne!(
            checkpoint.rule_fingerprints.get("pref"),
            no_prefer.rule_fingerprints.get("pref"),
            "the operator preference must change the multi-backend rule's fingerprint"
        );
        // scratch scripts anchor to the run workdir, not the workflow dir.
        std::fs::write(workflow_dir.join("scripts/gen.py"), "print('wf2')\n").unwrap();
        let scratchy = config.get_rule("scratchy").unwrap();
        let after = current_rule_fingerprint(
            scratchy,
            &config.workflow.interpreter_map,
            config.defaults.shell_prelude.as_deref(),
            &workflow_dir,
            &workdir,
            &config.config,
            None,
        );
        assert_eq!(
            checkpoint.rule_fingerprints.get("scratchy"),
            Some(&after),
            "a scratch script anchors to the run workdir, not the workflow dir"
        );
    }
}
