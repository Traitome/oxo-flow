//! TOML parsing, includes, profiles. (issue #206 extraction).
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
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// `[config]` key holding the sorted, comma-joined pair ids whose `control`
/// is non-empty (issue #881). Computed from `[[pairs]]`; a user declaration
/// is rejected at load (issue #1838).
pub const PAIRED_PAIRS_LIST_KEY: &str = "paired_pairs_list";

/// `[config]` key holding the integer count of paired pairs (issue #881),
/// always present (`0` for a tumor-only cohort). Computed from `[[pairs]]`;
/// a user declaration is rejected at load (issue #1838).
pub const PAIRED_PAIRS_COUNT_KEY: &str = "paired_pairs_count";

/// The engine-computed paired-pair config keys with their human-readable
/// definitions, shared by the load-time rejection diagnostic (issue #1838)
/// and the web resolved-workflow snapshot filter (which omits them so the
/// pure string reload re-derives them via
/// [`WorkflowConfig::sync_paired_pairs_config`]).
pub const ENGINE_PAIRED_CONFIG_KEYS: [(&str, &str); 2] = [
    (
        PAIRED_PAIRS_LIST_KEY,
        "the pair ids whose control is non-empty, comma-joined",
    ),
    (
        PAIRED_PAIRS_COUNT_KEY,
        "the number of pairs with a non-empty control",
    ),
];

/// Options for [`WorkflowConfig::from_file_with_options`].
#[derive(Debug, Clone, Copy)]
pub struct FileLoadOptions<'a> {
    /// Fallback root for relative `sample_pattern` / `pairs_pattern`
    /// discovery (issue #751).
    pub discovery_fallback: Option<&'a Path>,
    /// Effective run workdir for relative runtime-reader `when` paths in
    /// the duplicate-owner collision analysis (issue #1678); `None` falls
    /// back to the workflow file's directory.
    pub when_workdir: Option<&'a Path>,
    /// Emit the cross-owner output-collision warning for this load
    /// (default `true`). Secondary re-parses inside a command that already
    /// warned pass `false` so each command warns once (issue #1678).
    pub emit_duplicate_owner_warning: bool,
}

impl Default for FileLoadOptions<'_> {
    fn default() -> Self {
        Self {
            discovery_fallback: None,
            when_workdir: None,
            emit_duplicate_owner_warning: true,
        }
    }
}

impl WorkflowConfig {
    /// Parse a workflow configuration from a TOML string.
    ///
    /// The raw table is checked against the known-key whitelist first (E017):
    /// serde would silently drop a misspelled key, so the typo has to be
    /// caught before the settings are read out of the struct.
    #[must_use = "parsing a config returns a Result that must be used"]
    pub fn parse(content: &str) -> Result<Self> {
        let raw: toml::Table = toml::from_str(content)?;
        known_keys::check(&raw)?;
        let mut config = Self::deserialize(toml::Value::Table(raw))?;
        config.extract_declarative_config()?;
        config.reject_user_declared_paired_keys()?;
        config.capture_authored_snapshot();
        // Inline `[metadata]` rows only on the string path (no file load):
        // build the effective table + canonical digest from them, so the
        // validator and provenance see the same contract `from_file` sees.
        config.refresh_metadata_contract();
        // User-declared groups must not collide with the engine's
        // auto-discovery group (issue #895). This string path runs no
        // discovery, so any hit here is a user declaration. from_file is
        // covered by the dedup pass, which runs before its discovery push.
        Self::reject_reserved_sample_group_names(&config.sample_groups)?;
        config = config.with_reference_builder_templates()?;
        resolve_rule_templates(&mut config.rules)?;
        config.validate()?;
        // Index built LAST, after `resolve_rule_templates` may have renamed
        // rules in place — the map must reflect the final names (OPT-09).
        config.rebuild_rule_index();
        Ok(config)
    }

    /// Extract declarative `ConfigDef` entries from inline-table `[config]` values.
    fn extract_declarative_config(&mut self) -> Result<()> {
        let mut updates = Vec::new();
        for (key, val) in self.config.iter() {
            let toml::Value::Table(t) = val else {
                continue;
            };
            if t.contains_key("default")
                || t.contains_key("required")
                || t.contains_key("help")
                || t.contains_key("sensitive")
            {
                // A failed conversion used to be swallowed by `if let Ok(..)`:
                // the raw inline table stayed in `self.config`, so
                // `{config.key}` rendered TOML text into commands and
                // `when = "config.key"` gates evaluated truthy. Declarative
                // entries must be valid or the workflow must not load.
                let def: ConfigDef =
                    toml::Value::Table(t.clone())
                        .try_into()
                        .map_err(|e| OxoFlowError::Config {
                            message: format!("invalid declarative [config] entry '{key}': {e}"),
                        })?;
                let runtime_val = def.default.clone().unwrap_or_default();
                updates.push((key.clone(), def, runtime_val));
            }
        }
        for (key, def, runtime_val) in updates {
            self.config_meta.insert(key.clone(), def);
            self.config.insert(key, toml::Value::String(runtime_val));
        }
        Ok(())
    }

    /// Snapshot the authored `[config]` keys and inline `[metadata]` rows
    /// before any engine derivation (declarative extraction, include merge,
    /// `metadata_file` rows, sample/pair list injection, reference-derived
    /// keys). `format_workflow` emits this snapshot so formatting
    /// round-trips user-authored input instead of baking derived state into
    /// the file (issues #1832, #1833).
    fn capture_authored_snapshot(&mut self) {
        if self.authored_config.is_none() {
            self.authored_config = Some(
                self.config
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
            );
        }
        if self.authored_metadata.is_none() {
            self.authored_metadata = Some(
                self.metadata
                    .iter()
                    .map(|(id, columns)| {
                        (
                            id.clone(),
                            columns
                                .iter()
                                .map(|(column, value)| (column.clone(), value.clone()))
                                .collect(),
                        )
                    })
                    .collect(),
            );
        }
    }

    /// Reject user-declared `paired_pairs_list` / `paired_pairs_count`
    /// (issue #1838): both are computed from `[[pairs]]` on every parse
    /// (the subset of pairs whose control is non-empty), so a declaration
    /// would be silently overwritten / union-merged and then excluded from
    /// the config snapshot as an engine-injected key. Fail closed instead.
    fn reject_user_declared_paired_keys(&self) -> Result<()> {
        for (key, detail) in ENGINE_PAIRED_CONFIG_KEYS {
            if self.config.contains_key(key) {
                return Err(OxoFlowError::Config {
                    message: format!(
                        "[config] key '{key}' is computed by the engine from [[pairs]] ({detail}); remove the declaration"
                    ),
                });
            }
        }
        Ok(())
    }

    /// Recompute the engine-derived `config.paired_pairs_list` and
    /// `config.paired_pairs_count` (issue #881) from `self.pairs`,
    /// overwriting whatever those keys hold.
    ///
    /// "Paired" means a pair whose `control` is a non-empty string (TSV/CSV
    /// rows keep blank control cells as `Some("")`). The ids are sorted,
    /// deduplicated and comma-joined; the count is an integer. Both keys are
    /// ALWAYS written — empty list / `0` for a tumor-only cohort — so
    /// `when = "config.paired_pairs_count != 0"` never sees an unresolved
    /// variable.
    ///
    /// Called after `[[pairs]]` loading and injection (`from_file`), after
    /// `--samples` filtering (`filter_samples`, `override_sample_groups`),
    /// and by the web resolved-snapshot reload: `parse` deliberately never
    /// derives the keys (the string path has no pair discovery), and the
    /// snapshot omits them because a user declaration is rejected (issue
    /// #1838).
    pub fn sync_paired_pairs_config(&mut self) {
        let mut paired_ids: Vec<String> = self
            .pairs
            .iter()
            .filter(|p| p.control.as_deref().is_some_and(|c| !c.is_empty()))
            .map(|p| p.pair_id.clone())
            .collect();
        paired_ids.sort();
        paired_ids.dedup();
        self.config.insert(
            PAIRED_PAIRS_LIST_KEY.to_string(),
            toml::Value::String(paired_ids.join(",")),
        );
        self.config.insert(
            PAIRED_PAIRS_COUNT_KEY.to_string(),
            toml::Value::Integer(paired_ids.len() as i64),
        );
    }

    /// Parse a workflow configuration from a `.oxoflow` file.
    #[must_use = "parsing a config file returns a Result that must be used"]
    pub fn from_file(path: &Path) -> Result<Self> {
        Self::from_file_with_options(path, FileLoadOptions::default())
    }

    /// [`Self::from_file`] with a fallback root for filesystem discovery
    /// (issue #751).
    ///
    /// Bundle runs extract the workflow into a per-process temp dir, so the
    /// relative `sample_pattern` / `pairs_pattern` scans anchor inside the
    /// extraction and never see data the user keeps under the run workdir.
    /// When a scan against the workflow's own directory comes up empty, it
    /// is retried against `discovery_fallback` (the effective `--workdir`)
    /// before the miss is reported.
    pub fn from_file_with_discovery_fallback(
        path: &Path,
        discovery_fallback: Option<&Path>,
    ) -> Result<Self> {
        Self::from_file_with_options(
            path,
            FileLoadOptions {
                discovery_fallback,
                ..Default::default()
            },
        )
    }

    /// [`Self::from_file`] with both the discovery fallback (issue #751)
    /// and the effective run workdir used to evaluate runtime-reader `when`
    /// paths in the duplicate-owner collision warning (issue #1678).
    pub fn from_file_with_discovery_fallback_and_workdir(
        path: &Path,
        discovery_fallback: Option<&Path>,
        when_workdir: Option<&Path>,
    ) -> Result<Self> {
        Self::from_file_with_options(
            path,
            FileLoadOptions {
                discovery_fallback,
                when_workdir,
                ..Default::default()
            },
        )
    }

    /// [`Self::from_file`] with the duplicate-owner collision warning
    /// suppressed — for secondary re-parses inside a command that already
    /// emitted it (issue #1678: warn once per command).
    pub fn from_file_without_duplicate_owner_warning(path: &Path) -> Result<Self> {
        Self::from_file_with_options(
            path,
            FileLoadOptions {
                emit_duplicate_owner_warning: false,
                ..Default::default()
            },
        )
    }

    /// [`Self::from_file`] with explicit load options.
    pub fn from_file_with_options(path: &Path, options: FileLoadOptions<'_>) -> Result<Self> {
        let discovery_fallback = options.discovery_fallback;
        let when_workdir = options.when_workdir;
        // Stat-first regular-file gate (issue #714, pattern from #695/#706):
        // read_to_string on a writer-less FIFO blocks the caller forever.
        if let Ok(meta) = std::fs::metadata(path)
            && !meta.is_file()
        {
            return Err(OxoFlowError::Parse {
                path: path.to_path_buf(),
                message: "not a regular file".to_string(),
            });
        }
        let content = std::fs::read_to_string(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                OxoFlowError::WorkflowNotFound(path.to_path_buf())
            } else {
                OxoFlowError::Parse {
                    path: path.to_path_buf(),
                    message: e.to_string(),
                }
            }
        })?;
        // Same order as `parse`: syntax, then the known-key whitelist, then
        // the struct — a typo is reported as E017, never as a dropped key.
        let parse_error = |message: String| OxoFlowError::Parse {
            path: path.to_path_buf(),
            message,
        };
        let raw: toml::Table = toml::from_str(&content).map_err(|e| parse_error(e.to_string()))?;
        known_keys::check(&raw).map_err(|e| parse_error(e.to_string()))?;
        let mut config: WorkflowConfig =
            Self::deserialize(toml::Value::Table(raw)).map_err(|e| parse_error(e.to_string()))?;

        // Same order as `parse`: declarative config entries become
        // config_meta + runtime values BEFORE any downstream consumer reads
        // `config.config` — without this, { default = …, type = … } entries
        // stay nested tables, `--key` validation and sensitive masking
        // silently no-op.
        config.extract_declarative_config()?;
        config.reject_user_declared_paired_keys()?;

        // Snapshot the authored `[config]` / `[metadata]` input AFTER
        // declarative extraction (so the snapshot holds runtime string
        // values, not raw declaration tables) and BEFORE any engine step
        // rewrites it (include merge, metadata_file rows, sample/pair list
        // injection, reference-derived keys) — `format_workflow` emits this
        // snapshot so formatting round-trips user-authored input
        // (issues #1832, #1833).
        config.capture_authored_snapshot();

        // input_groups patterns resolve against the workflow root — the
        // workflow file's parent, the same root sample_pattern scans.
        config.base_dir = Some(crate::parent_dir(path).to_path_buf());
        // Issue #1678: callers that know the effective run workdir pass it
        // here so the duplicate-owner collision analysis (and the later
        // expansion passes) evaluate runtime-reader `when` paths against
        // the run directory rather than the workflow directory.
        config.when_workdir = when_workdir.map(Path::to_path_buf);

        // Format Versioning check (S5)
        const SUPPORTED_FORMAT_VERSION: &str = "1.0";
        if let Some(ref version) = config.workflow.format_version
            && version != SUPPORTED_FORMAT_VERSION
        {
            tracing::warn!(
                "Workflow format version mismatch in {}: expected {}, found {}. Some features may not work as expected.",
                path.display(),
                SUPPORTED_FORMAT_VERSION,
                version
            );
        }

        // Resolve modular includes
        let parent = crate::parent_dir(path);
        config.resolve_includes(parent)?;

        // Load pairs from external file if specified
        if let Some(ref pairs_file) = config.workflow.pairs_file {
            let pairs_path = parent.join(pairs_file);
            let file_pairs = ExperimentControlPair::load_from_file(&pairs_path)?;
            let count = file_pairs.len();
            // Merge with inline pairs
            config.pairs.extend(file_pairs);
            tracing::info!("Loaded {} pairs from {}", count, pairs_file);
        }

        // Discover pairs from pattern if specified
        if let Some(ref pairs_pattern) = config.workflow.pairs_pattern {
            let mut discovered_pairs =
                ExperimentControlPair::discover_from_pattern(pairs_pattern, parent)?;
            if discovered_pairs.is_empty()
                && let Some(fallback) = discovery_fallback
            {
                discovered_pairs =
                    ExperimentControlPair::discover_from_pattern(pairs_pattern, fallback)?;
                if !discovered_pairs.is_empty() {
                    tracing::info!(
                        "pairs_pattern '{}' matched no files under {} — discovered {} under the \
                         run workdir {} instead (issue #751)",
                        pairs_pattern,
                        parent.display(),
                        discovered_pairs.len(),
                        fallback.display()
                    );
                }
            }
            let count = discovered_pairs.len();
            // Merge with inline/file pairs
            config.pairs.extend(discovered_pairs);
            tracing::info!(
                "Discovered {} pairs from pattern '{}'",
                count,
                pairs_pattern
            );
        }

        // Load sample_groups from external file if specified
        if let Some(ref groups_file) = config.workflow.sample_groups_file {
            let groups_path = parent.join(groups_file);
            let file_groups = SampleGroup::load_from_file(&groups_path)?;
            let count = file_groups.len();
            // Merge with inline groups
            config.sample_groups.extend(file_groups);
            tracing::info!("Loaded {} sample groups from {}", count, groups_file);
        }

        // ── Duplicate fan-out identifiers across sources (issue #823) ─────
        // Inline `[[pairs]]` + `pairs_file` (+ `pairs_pattern`) merge above
        // without checking the ids, so a pair declared in both sources fans
        // out twice as `{rule}_{pair_id}`: identical entries crash expansion
        // with an opaque `duplicate rule name` error pointing at the rule,
        // and entries sharing an id but differing in samples silently
        // collide on the same instance/output paths. Mirror for groups.
        Self::dedup_or_error_duplicate_pairs(&mut config.pairs)?;
        Self::dedup_or_error_duplicate_sample_groups(&mut config.sample_groups)?;

        // Load the per-sample metadata table from external file if
        // specified (issue #227 item 2): the `{meta.<column>}` lookup
        // vocabulary, keyed by sample id. The id column comes from the
        // optional [workflow.metadata_schema] (issue #1368), defaulting to
        // the historical `sample` id; inline `[metadata]` rows keep their
        // values unless the file defines the same id (the file wins).
        let inline_metadata = config.metadata.clone();
        if let Some(ref metadata_file) = config.workflow.metadata_file {
            let meta_path = parent.join(metadata_file);
            let schema_declared = config.workflow.metadata_schema.is_some();
            let id_column = config
                .workflow
                .metadata_schema
                .as_ref()
                .map(|schema| schema.id_column.clone())
                .unwrap_or_else(|| crate::config::DEFAULT_ID_COLUMN.to_string());
            // A declared schema makes the id column STRICT: an explicit
            // `id_column = "sample"` must not silently fall back to the
            // first column (issue #1368 review m1). Schema-less tables keep
            // the historical first-column compatibility path.
            let mut table = if schema_declared {
                SampleMetadata::load_table_from_file_strict(&meta_path, &id_column)?
            } else {
                SampleMetadata::load_table_from_file(&meta_path, &id_column)?
            };
            let count = table.rows.len();
            for row in &table.rows {
                config.metadata.insert(
                    row.id.clone(),
                    row.values
                        .iter()
                        .map(|(column, value)| (column.clone(), value.clone()))
                        .collect(),
                );
            }
            table.extend_with_inline(&inline_metadata);
            tracing::info!("Loaded {} metadata rows from {}", count, metadata_file);
            config.metadata_table = Some(table);
        } else if config.workflow.metadata_schema.is_some() {
            // A declared contract is meaningful even with no rows (META-001
            // for its required columns); an inline-only table still needs a
            // row-number-free representation.
            let id_column = config
                .workflow
                .metadata_schema
                .as_ref()
                .map(|schema| schema.id_column.clone())
                .unwrap_or_else(|| crate::config::DEFAULT_ID_COLUMN.to_string());
            config.metadata_table = Some(MetadataTable::from_inline(&id_column, &inline_metadata));
        }
        // Canonical digest of the contract + effective rows (issue #1368).
        config.refresh_metadata_contract();

        // Auto-discover samples from filesystem pattern
        if let Some(ref sample_pattern) = config.workflow.sample_pattern {
            // Expand config variables in the pattern (e.g. {config.data_dir}/.../{sample}_R1.fq.gz)
            // Declared config defaults (from `key = { default = … }` entries) are
            // included alongside plain values so the pattern always resolves.
            let mut expand_config = config.config.clone();
            for (key, def) in &config.config_meta {
                if !expand_config.contains_key(key)
                    && let Some(ref default) = def.default
                {
                    expand_config.insert(key.clone(), toml::Value::String(default.clone()));
                }
            }
            let expanded_pattern = expand_config_vars_in_path(sample_pattern, &expand_config);

            // Validate pattern contains {sample} wildcard
            if !expanded_pattern.contains("{sample}") {
                return Err(OxoFlowError::Config {
                    message: format!(
                        "sample_pattern must contain {{sample}} wildcard after expansion: '{}'",
                        expanded_pattern
                    ),
                });
            }

            // `{sample}` is the only wildcard discovery understands: anything
            // else (`{read}`, `{replicate}`) becomes part of the sample value,
            // so `{sample}_R{read}.fastq.gz` discovers `S1` twice and then
            // fails with an opaque "duplicate rule name" (audit finding).
            // Refuse it up front and name the supported paired-end route.
            let extra_wildcards: Vec<&str> = expanded_pattern
                .match_indices('{')
                .filter_map(|(start, _)| {
                    expanded_pattern[start + 1..]
                        .split('}')
                        .next()
                        .map(str::trim)
                        .filter(|name| !name.is_empty() && *name != "sample")
                })
                .collect();
            if !extra_wildcards.is_empty() {
                return Err(OxoFlowError::Config {
                    message: format!(
                        "sample_pattern '{}' uses unsupported wildcard(s) {{{}}} — only {{sample}} is \
                         supported; use [[pairs]] for paired-end/replicate discovery",
                        expanded_pattern,
                        extra_wildcards.join("}, {")
                    ),
                });
            }

            // Resolve the base directory and filename pattern.
            let sp = std::path::Path::new(&expanded_pattern);
            let (search_dir, file_pattern) = if sp.is_absolute() {
                if let Some(file_name) = sp.file_name() {
                    let dir = sp.parent().unwrap_or(std::path::Path::new("/"));
                    (dir.to_path_buf(), file_name.to_string_lossy().to_string())
                } else {
                    (parent.to_path_buf(), expanded_pattern.clone())
                }
            } else if let Some(file_name) = sp.file_name() {
                let dir = sp.parent().unwrap_or(std::path::Path::new(""));
                (parent.join(dir), file_name.to_string_lossy().to_string())
            } else {
                (parent.to_path_buf(), expanded_pattern.clone())
            };

            let discovered =
                crate::wildcard::discover_wildcards_from_pattern(&search_dir, &file_pattern)?;
            // Issue #751: bundle runs anchor the scan inside the temp
            // extraction, which does not hold the user's data. Retry against
            // the run workdir before reporting the miss.
            let (discovered, search_dir) = if discovered.is_empty()
                && let Some(fallback) = discovery_fallback
            {
                let fb = std::path::Path::new(&expanded_pattern);
                // Absolute patterns were not anchored to `parent` in the
                // first scan, so the fallback has nothing to add.
                let fallback_dir = if fb.is_absolute() {
                    search_dir.clone()
                } else {
                    let dir = fb
                        .parent()
                        .unwrap_or(std::path::Path::new(""))
                        .to_string_lossy();
                    fallback.join(dir.as_ref())
                };
                let fallback_discovered =
                    crate::wildcard::discover_wildcards_from_pattern(&fallback_dir, &file_pattern)?;
                if !fallback_discovered.is_empty() {
                    tracing::info!(
                        "sample_pattern '{}' matched no files under {} — discovered {} \
                         under the run workdir {} instead (issue #751)",
                        sample_pattern,
                        search_dir.display(),
                        crate::plural(fallback_discovered.len(), "file", "files"),
                        fallback_dir.display()
                    );
                    (fallback_discovered, fallback_dir)
                } else {
                    (discovered, search_dir)
                }
            } else {
                (discovered, search_dir)
            };
            if discovered.is_empty() {
                // Bundle runs extract the workflow into a per-process temp
                // dir, which is where this scan anchors — data living next to
                // the bundle file (or under --workdir) is invisible to it, and
                // the failure only surfaces later as unbound wildcards.
                // Tell the user where the scan actually looked and how to
                // fix the layout (issue #751 on bundle data paths).
                let bundle_hint = if discovery_fallback.is_none()
                    && search_dir.starts_with(std::env::temp_dir())
                {
                    "\n  note: the workflow is running from a bundle's temp extraction; \
                     data files must sit inside the bundle, or pass --workdir so discovery \
                     can also consult the run workdir"
                } else {
                    ""
                };
                tracing::warn!(
                    "sample_pattern '{}' matched no files in {}{}",
                    sample_pattern,
                    search_dir.display(),
                    bundle_hint
                );
            } else {
                // Extract sample values from discovered combinations
                let auto_samples: Vec<String> = discovered
                    .iter()
                    .filter_map(|combo| combo.get("sample").cloned())
                    .collect();

                if !auto_samples.is_empty() {
                    let auto_group = SampleGroup {
                        name: crate::config::AUTO_DISCOVERED_GROUP_NAME.to_string(),
                        samples: auto_samples.clone(),
                        metadata: HashMap::new(),
                    };
                    config.sample_groups.push(auto_group);
                    tracing::info!(
                        "Auto-discovered {} samples from pattern '{}'",
                        auto_samples.len(),
                        sample_pattern
                    );
                } else {
                    tracing::warn!(
                        "sample_pattern '{}' matched files but no {{sample}} values were extracted",
                        sample_pattern
                    );
                }
            }
        }

        // ── Cross-owner duplicate sample ids (sample-group/pair merge) ────
        // The same id in two groups (or in a group and a pair) fans out two
        // instances that may write the same output path: the second is
        // skipped as "outputs up-to-date" while the checkpoint records both
        // as completed, so one sample's data can silently be consumed as the
        // other's. Collision-aware (issue #871): the warning fires only when
        // two differently-owned instances of the duplicated id expand some
        // rule to the SAME concrete path; standard cohort shapes where every
        // rule path distinguishes the instances (e.g. a {group} or full
        // {sample} name component) stay silent. Emitted at load time for
        // primary parses and suppressed on secondary re-parses so each
        // command warns once (issue #1678), naming the rule and exact
        // colliding path per line.
        if options.emit_duplicate_owner_warning
            && let Some(warning) = config.duplicate_owner_warning()
        {
            tracing::warn!("{warning}");
        }

        // ── Consolidate all sample sources into samples_list ──────────────
        // Merges auto-discovered samples (from sample_pattern), file-loaded
        // samples (from sample_groups_file), and inline [[sample_groups]].
        let mut all_samples: Vec<String> = Vec::new();
        for group in &config.sample_groups {
            for s in &group.samples {
                if !all_samples.contains(s) {
                    all_samples.push(s.clone());
                }
            }
        }
        // [[pairs]] members are samples too: experiment/control names are
        // what {sample}-wildcarded rules fan out over in pair workflows, so
        // the merged config.samples_list must include them (live: a
        // pairs-only workflow rendered {config.samples_list} as a literal
        // because nothing fed the merged list).
        for pair in &config.pairs {
            for s in std::iter::once(&pair.experiment).chain(pair.control.iter()) {
                if !all_samples.contains(s) {
                    all_samples.push(s.clone());
                }
            }
        }
        if !all_samples.is_empty() {
            let existing = config
                .config
                .get("samples_list")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let merged = merge_comma_list(existing, &all_samples);
            config.config.insert(
                "samples_list".to_string(),
                toml::Value::String(merged.join(",")),
            );
        }
        // Also inject each sample group's name as a config variable
        for group in &config.sample_groups {
            config
                .config
                .entry(format!("samples_{}", group.name))
                .or_insert_with(|| toml::Value::String(group.samples.join(",")));
        }

        // ── Inject config.pairs_list (symmetric with samples_list) ────────
        // [[pairs]], pairs_file, and pairs_pattern entries are consolidated
        // above; their pair_ids are injected as a sorted, comma-joined list
        // so rules can reference `{config.pairs_list}` instead of keeping a
        // hand-written `[config] pair_ids = [...]` in sync with [[pairs]].
        if !config.pairs.is_empty() {
            let existing = config
                .config
                .get("pairs_list")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let pair_ids: Vec<String> = config.pairs.iter().map(|p| p.pair_id.clone()).collect();
            let merged = merge_comma_list(existing, &pair_ids);
            config.config.insert(
                "pairs_list".to_string(),
                toml::Value::String(merged.join(",")),
            );
        }

        // ── Inject config.paired_pairs_list / paired_pairs_count (#881) ───
        // The subset of pairs whose control is non-empty. Cohort aggregation
        // rules fan out over pairs_list, which drags in tumor-only pairs
        // whose paired-only producers were when-skipped; `paired_pairs_list`
        // scopes the fan-out to genuinely paired ids, and `paired_pairs_count`
        // (an integer, 0 when absent) lets `when = "config.paired_pairs_count
        // != 0"` gate a paired-only cohort rule without a manual mode flag.
        // The rhs must stay UNQUOTED: the comparison evaluator parses an
        // integer rhs with i64::parse and does not strip quotes, so the
        // quoted form `!= '0'` silently never fires.
        // TSV/CSV rows keep blank control cells as Some(""), so "paired"
        // means Some(non-empty), not merely Some. Both keys are ALWAYS
        // present (empty list / 0 for a tumor-only cohort) so the when-gate
        // never sees an unresolved variable — matching the filter_samples /
        // override_sample_groups re-sync paths, which also write the empty
        // case. `sync_paired_pairs_config` overwrites rather than unions: a
        // `[config]` declaration is rejected above (#1838), and an include
        // `params` / profile entry must not poison the computed value.
        config.sync_paired_pairs_config();

        // Derive standard reference paths from reference_dir (e.g., reference_fasta = reference_dir + "/genome.fa")
        config = config.with_derived_references();

        // Expand [[references]] builder templates (build = "bwa_index" → canonical command)
        // and inject keyed config values (config.<name> = output) for each reference.
        config = config.with_reference_builder_templates()?;

        resolve_rule_templates(&mut config.rules)?;
        config.validate()?;
        Ok(config)
    }

    /// Resolve include directives by loading and merging rules from included files.
    /// Rules from included files are optionally prefixed with the namespace.
    #[must_use = "resolving includes returns a Result that must be checked"]
    pub fn resolve_includes(&mut self, base_dir: &Path) -> Result<()> {
        // `root_dir` is the workflow root (the top-level include base); it is
        // threaded unchanged through the recursion so a nested include's
        // local `path` is containment-checked against the workflow root, not
        // the including module's own directory (issue #1285 review P2-a).
        self.resolve_includes_with_depth(base_dir, base_dir, 0, None)
    }

    fn resolve_includes_with_depth(
        &mut self,
        base_dir: &Path,
        root_dir: &Path,
        depth: usize,
        module_origin: Option<&str>,
    ) -> Result<()> {
        if depth >= MAX_INCLUDE_DEPTH {
            return Err(OxoFlowError::Config {
                message: format!(
                    "include depth exceeds maximum of {} — possible circular includes",
                    MAX_INCLUDE_DEPTH
                ),
            });
        }
        let includes = std::mem::take(&mut self.includes);
        for inc in &includes {
            let (content, inc_base_dir, next_root, next_origin) = if let Some(repo) = &inc.repo {
                // Pinned git include (issue #112): clone into the module
                // cache (keyed repo@ref), then resolve `path` inside the
                // checkout. ensure_pinned clones on a cache miss (healing
                // partial dirs), re-fetches branch/tag refs on every
                // activation, and pins full commit SHAs by fetch (issue
                // #136).
                let git_ref = inc.git_ref.as_deref().ok_or_else(|| OxoFlowError::Config {
                    message: format!(
                        "include '{}' declares `repo` without `ref` — pin the module version",
                        inc.path
                    ),
                })?;
                let cache_dir =
                    crate::git::module_cache_root().join(crate::git::cache_dir_name(repo, git_ref));
                std::fs::create_dir_all(cache_dir.parent().unwrap_or(&cache_dir)).map_err(|e| {
                    OxoFlowError::Config {
                        message: format!("cannot create module cache: {e}"),
                    }
                })?;
                crate::git::ensure_pinned(repo, git_ref, &cache_dir).map_err(|e| {
                    OxoFlowError::Config {
                        message: format!(
                            "failed to clone or refresh include repo '{repo}' at '{git_ref}': {e}"
                        ),
                    }
                })?;
                let inc_path = cache_dir.join(&inc.path);
                // Path-alias containment (issue #1285 review P2-b): the same
                // escape fixed for local paths (below) also applies to a
                // repo include. `path` is repository-relative, so a `..` (or
                // absolute) alias must never let a module read a file outside
                // the module cache — canonicalize both sides and require the
                // joined path to stay under the canonicalized cache root.
                // Un-canonicalizable paths fall through to the regular-file
                // and read gates below.
                if let (Ok(canon_inc), Ok(canon_cache)) = (
                    std::fs::canonicalize(&inc_path),
                    std::fs::canonicalize(&cache_dir),
                ) && !canon_inc.starts_with(&canon_cache)
                {
                    return Err(OxoFlowError::Parse {
                        path: inc_path.clone(),
                        message: format!(
                            "include '{}' from repo '{repo}' escapes the module cache — a \
                             repository-relative `path` must stay inside the checkout",
                            inc.path
                        ),
                    });
                }
                // Stat-first regular-file gate (issue #714, pattern from
                // #695/#706): open on a writer-less FIFO blocks the thread.
                if let Ok(meta) = std::fs::metadata(&inc_path)
                    && !meta.is_file()
                {
                    return Err(OxoFlowError::Parse {
                        path: inc_path.clone(),
                        message: format!(
                            "include '{}' from repo '{repo}' is not a regular file",
                            inc.path
                        ),
                    });
                }
                let text = std::fs::read_to_string(&inc_path).map_err(|e| OxoFlowError::Parse {
                    path: inc_path.clone(),
                    message: format!(
                        "failed to read include '{}' from repo '{repo}': {e}",
                        inc.path
                    ),
                })?;
                // Include provenance (issue #899): the resolved commit SHA
                // is read right after ensure_pinned pins the checkout, so
                // run/resume provenance can prove the module content.
                // Best-effort — an unreadable HEAD records `None` and never
                // fails the run (same policy as workflow_git_sha).
                let pinned_sha = crate::git::pinned_head(&cache_dir);
                if let Some(sha) = &pinned_sha {
                    self.include_provenance.push(IncludeProvenance {
                        repo: repo.clone(),
                        git_ref: git_ref.to_string(),
                        path: inc.path.clone(),
                        resolved_sha: sha.clone(),
                    });
                } else {
                    tracing::warn!(
                        "include '{}' from repo '{repo}': could not read checkout HEAD — \
                         skipping include provenance recording",
                        inc.path
                    );
                }
                // Include-graph record for the workflow lock (issue #1399):
                // the repository-relative path plus the pinned HEAD SHA and
                // the module file's content digest. The graph is only as
                // strong as its weakest record, so a failed digest is
                // recorded as the explicit unresolved sentinel — never
                // silently dropped.
                self.include_sources.push(ResolvedIncludeSource {
                    path: inc.path.clone(),
                    repo: Some(repo.clone()),
                    git_ref: Some(git_ref.to_string()),
                    resolved_sha: pinned_sha,
                    origin: None,
                    content_sha256: include_content_digest(&inc_path),
                });
                let next_base = inc_path.parent().unwrap_or(&cache_dir).to_path_buf();
                // Containment root for this module's OWN nested local
                // includes is the pinned checkout (`cache_dir`), not the host
                // workflow root: the module file lives under the module cache,
                // so containment-checks against the host root would falsely
                // refuse a legitimate sibling `path` inside the checkout
                // (issue #1285 review P2).
                //
                // `repo@ref` is the module's lock origin (issue #1399): its
                // nested local includes are recorded relative to this
                // checkout and prefixed with it, so two modules' identically
                // named internal files stay distinguishable.
                let origin = format!("{repo}@{git_ref}");
                (text, next_base, cache_dir.clone(), Some(origin))
            } else if inc.path.starts_with("http://") || inc.path.starts_with("https://") {
                return Err(OxoFlowError::Parse {
                    path: PathBuf::from(&inc.path),
                    message: "remote URL includes are not supported — use `repo` with a pinned \
                              `ref` and a repository-relative `path`"
                        .to_string(),
                });
            } else {
                let inc_path = base_dir.join(&inc.path);
                // Path-alias containment (issue #1285, RB-04): a local
                // include must stay inside the WORKFLOW ROOT. `..`, absolute
                // aliases, and symlinks must never let an include silently
                // read a file outside the workflow tree. The check is against
                // `root_dir` (the workflow root), not `base_dir` (the
                // including module's own directory) so a legitimate in-tree
                // nested `../` include is still accepted (review P2-a) — only
                // an alias escaping the whole workflow root is refused. The
                // joined path is canonicalized and required to remain under
                // the canonicalized root; a path that cannot be canonicalized
                // (missing file / dangling symlink) falls through to the
                // regular-file and read gates below.
                if let (Ok(canon_inc), Ok(canon_root)) = (
                    std::fs::canonicalize(&inc_path),
                    std::fs::canonicalize(root_dir),
                ) && !canon_inc.starts_with(&canon_root)
                {
                    return Err(OxoFlowError::Parse {
                        path: inc_path.clone(),
                        message: format!(
                            "include '{}' escapes the workflow directory — local includes must \
                             stay inside the directory containing the workflow",
                            inc.path
                        ),
                    });
                }
                // Stat-first regular-file gate (issue #714, pattern from
                // #695/#706): open on a writer-less FIFO blocks the thread.
                if let Ok(meta) = std::fs::metadata(&inc_path)
                    && !meta.is_file()
                {
                    return Err(OxoFlowError::Parse {
                        path: inc_path.clone(),
                        message: format!("include '{}' is not a regular file", inc.path),
                    });
                }
                let text = std::fs::read_to_string(&inc_path).map_err(|e| OxoFlowError::Parse {
                    path: inc_path.clone(),
                    message: format!("failed to read include '{}': {}", inc.path, e),
                })?;
                // Include-graph record for the workflow lock (issue #1399):
                // the workflow-root-relative path plus the file's content
                // digest. A module-nested local include keeps its owning
                // `repo@ref` origin and its path relative to that checkout.
                self.include_sources.push(ResolvedIncludeSource {
                    path: include_lock_path(&inc_path, root_dir),
                    repo: None,
                    git_ref: None,
                    resolved_sha: None,
                    origin: module_origin.map(str::to_string),
                    content_sha256: include_content_digest(&inc_path),
                });
                let next_base = inc_path.parent().unwrap_or(base_dir).to_path_buf();
                (
                    text,
                    next_base,
                    root_dir.to_path_buf(),
                    module_origin.map(str::to_string),
                )
            };

            let inc_error = |message: String| OxoFlowError::Parse {
                path: PathBuf::from(&inc.path),
                message,
            };
            let raw: toml::Table =
                toml::from_str(&content).map_err(|e| inc_error(e.to_string()))?;
            // Included fragments get the same known-key check as the host
            // file — a typo'd module key would otherwise slip past the host's
            // own E017 pass.
            known_keys::check(&raw).map_err(|e| inc_error(e.to_string()))?;
            let mut inc_config: WorkflowConfig =
                Self::deserialize(toml::Value::Table(raw)).map_err(|e| inc_error(e.to_string()))?;

            // Declarative `[config]` entries (`key = { default, ... }`)
            // are extracted exactly as they would be standalone, so their
            // defaults merge below as plain values (issue #142 M3).
            inc_config.extract_declarative_config()?;
            inc_config.reject_user_declared_paired_keys()?;

            // Recursively resolve nested includes. `base_dir` is rebased to
            // the including module's directory for path joining, while
            // `next_root` is the per-branch containment root: the host
            // workflow root for a local include, the pinned checkout for a
            // repo include (issue #1285 review P2-a/P2).
            inc_config.resolve_includes_with_depth(
                &inc_base_dir,
                &next_root,
                depth + 1,
                next_origin.as_deref(),
            )?;
            // Nested contracts merge first (their provenance indices shift
            // by the host's current contract count).
            let offset = self.include_contracts.len();
            self.include_contracts
                .extend(std::mem::take(&mut inc_config.include_contracts));
            // Nested repo-includes recorded their own provenance inside
            // inc_config (issue #899); merge it or it is silently dropped
            // with the consumed inc_config.
            self.include_provenance
                .extend(std::mem::take(&mut inc_config.include_provenance));
            // Nested include-graph records (issue #1399) merge the same way —
            // a dropped nested source would let the lock miss a module.
            self.include_sources
                .extend(std::mem::take(&mut inc_config.include_sources));
            for (rule, idx) in std::mem::take(&mut inc_config.module_of) {
                self.module_of.insert(rule, idx + offset);
            }
            // Record THIS include's contract (issue #112) and its rules'
            // provenance.
            let contract_idx = if !inc.inputs.is_empty() || !inc.outputs.is_empty() {
                self.include_contracts.push(ResolvedIncludeContract {
                    inputs: inc.inputs.clone(),
                    outputs: inc.outputs.clone(),
                });
                Some(self.include_contracts.len() - 1)
            } else {
                None
            };
            // Collect original rule names from included file for dependency resolution
            // Module identity: explicit `name` field, else the file stem.
            let module_name = inc.name.clone().unwrap_or_else(|| {
                Path::new(&inc.path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| inc.path.clone())
            });
            let original_rule_names: std::collections::HashSet<String> =
                inc_config.rules.iter().map(|r| r.name.clone()).collect();
            let mut module_members: Vec<String> = Vec::new();
            for mut rule in inc_config.rules {
                if let Some(ref ns) = inc.namespace {
                    // Prefix rule name with namespace
                    rule.name = format!("{}::{}", ns, rule.name);
                    // Prefix depends_on references that point to rules in the same included file
                    for dep in &mut rule.depends_on {
                        if original_rule_names.contains(dep) {
                            *dep = format!("{}::{}", ns, dep);
                        }
                    }
                    // Rule inheritance (#1152 WF-01): `extends` is a rule-name
                    // reference like `depends_on`, so an intra-module base must
                    // be rewritten with the module too. Left unrewritten, the
                    // post-merge `resolve_rule_templates` cannot find `base`
                    // because it is now `ns::base` — the load fails with
                    // "extends 'base' which does not exist" even though the
                    // include declares both rules.
                    if let Some(base) = rule.extends.as_mut()
                        && original_rule_names.contains(base)
                    {
                        *base = format!("{}::{}", ns, base);
                    }
                }
                if !self.rules.iter().any(|r| r.name == rule.name) {
                    if let Some(idx) = contract_idx {
                        self.module_of.insert(rule.name.clone(), idx);
                    }
                    module_members.push(rule.name.clone());
                    self.rules.push(rule);
                } else {
                    // A name clash used to be a silent drop — the user only
                    // found out when a consumer reported a missing producer.
                    // Say what was skipped and why.
                    tracing::warn!(
                        "include rule '{}' skipped: the host workflow already defines a rule with this name",
                        rule.name
                    );
                }
            }
            self.module_rules
                .entry(module_name.clone())
                .or_default()
                .extend(module_members);
            // Contract params fill config keys in profile-style — host
            // values win (or_insert). The module's own `[config]`
            // defaults are merged after, so they fill only the gaps
            // params left open (issue #142 M3): a module declaring
            // `[config] trim_quality = "20"` keeps that default when
            // included without host params, while any host value — its
            // own `[config]` table or `[[include]] params` — wins.
            for (key, value) in &inc.params {
                self.config
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
            for (key, value) in &inc_config.config {
                self.config
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
            for (key, def) in &inc_config.config_meta {
                self.config_meta
                    .entry(key.clone())
                    .or_insert_with(|| def.clone());
            }
            // Sample-domain merge: a module may declare its own sample
            // groups / pairs so its wildcarded rules ({sample}, {pair_id}, …)
            // bind at fan-out time (previously these were silently dropped —
            // the rule stayed one task with a literal `{sample}` and
            // validate flagged "no sample groups/pairs/sample_pattern
            // declared"). Identifiers are workflow-global, NOT namespaced:
            // the downstream dedup after this loop (issue #823 semantics)
            // collapses identical cross-module duplicates with a warning
            // and errors on conflicting content.
            self.sample_groups
                .extend(std::mem::take(&mut inc_config.sample_groups));
            self.pairs.extend(std::mem::take(&mut inc_config.pairs));
            // A module's `sample_pattern` is host-wins-ignored: the pattern
            // is a filesystem scan relative to the workflow root, which is
            // meaningless from a module file (and flatly wrong for
            // repo-cached includes). Warn so the silent drop is visible.
            if let Some(ref pattern) = inc_config.workflow.sample_pattern {
                tracing::warn!(
                    "module '{}' declares sample_pattern = \"{}\" — ignored; \
                     sample_pattern is a filesystem scan owned by the host workflow \
                     (declare it in the host [workflow] section)",
                    module_name,
                    pattern
                );
            }
        }
        // Consolidate cross-source sample-domain duplicates (issue #823):
        // module-declared groups/pairs merged above can collide with each
        // other or with host declarations. Identical copies dedup with a
        // warning; a shared identifier with different content is a config
        // error naming both declarations. Re-running here is idempotent —
        // from_file's own pass after this covers file/pattern sources.
        Self::dedup_or_error_duplicate_pairs(&mut self.pairs)?;
        Self::dedup_or_error_duplicate_sample_groups(&mut self.sample_groups)?;
        self.includes = includes;
        Ok(())
    }

    /// The rule-name closure of a module for partial runs (issue #112
    /// elasticity): the module's own rules plus every HOST rule producing
    /// one of its declared concrete inputs. Upstream DAG dependents are
    /// added by the caller through the regular target machinery.
    ///
    /// When-aware (issue #915): two rules sharing one output path behind
    /// complementary `when` gates resolve to the satisfiable one. A rule
    /// whose template `when` evaluates false under the effective config is
    /// skipped when building the producer map, and closure members whose
    /// template no longer survives expansion (its wildcard-gated instances
    /// were all pruned) are dropped — otherwise the caller enumerates a
    /// target that cannot resolve in the instantiated DAG.
    pub fn module_closure(&self, module: &str) -> Option<Vec<String>> {
        let members = self.module_rules.get(module)?.clone();
        let wildcard_values = self.config_placeholder_values();
        // Producer map keys and contract inputs are `{config.*}`-expanded
        // so a concrete contract input wires its producer even when that
        // producer declares the same path through a config-routed output
        // template (issue #468 — raw matching silently dropped the
        // producer from the `--module` closure). When-false rules are
        // excluded: their outputs will never exist in this configuration,
        // so a satisfiable complementary-gate sibling must be the wired
        // producer (issue #915).
        let expand = |p: &str| crate::config::expand_config_vars_in_path(p, &self.config);
        let mut producers: HashMap<String, String> = HashMap::new();
        for rule in &self.rules {
            if self.when_condition_false(rule, &wildcard_values) {
                continue;
            }
            for out in rule.output.to_vec() {
                producers
                    .entry(expand(&out))
                    .or_insert_with(|| rule.name.clone());
            }
        }
        let mut closure: Vec<String> = members.clone();
        // Declared concrete inputs the module needs wired in.
        for (idx, contract) in self.include_contracts.iter().enumerate() {
            let module_uses_this_contract = members
                .iter()
                .any(|r| self.module_of.get(r).is_some_and(|p| *p == idx));
            if !module_uses_this_contract {
                continue;
            }
            for input in &contract.inputs {
                let expanded = expand(input);
                if expanded.contains('{') {
                    continue;
                }
                if let Some(producer) = producers.get(&expanded)
                    && !members.contains(producer)
                    && !closure.contains(producer)
                {
                    closure.push(producer.clone());
                }
            }
        }
        // Wildcard-gated templates fan out into instances: a member whose
        // template produced no surviving instance was gated off for this
        // cohort (issue #915) and must not stay in the closure — the
        // instantiated DAG has no node with that name, and target
        // resolution would abort with `rule not found`.
        closure.retain(|member| {
            self.get_rule(member).is_some()
                || self.expansion_templates.values().any(|t| t == member)
        });
        Some(closure)
    }

    /// Check the resolved include contracts (issue #112 module slice).
    ///
    /// Returns `(errors, warnings)`. Errors cover the fail-fast contract:
    /// a declared concrete input nobody produces, and a declared output no
    /// module rule produces (or produced outside the module). Warnings
    /// cover encapsulation: a host rule reading a module-internal file the
    /// contract does not declare. Wildcarded patterns are checked
    /// structurally — an engine-wildcarded input (`{sample}`, `{config.x}`)
    /// forms no DAG edge (placeholder values only exist at run time), so a
    /// wildcarded host input that could address a module-internal output
    /// pattern (identical literal prefix and suffix) warns when the
    /// contract declares no overlapping pattern; patterns that resolve to
    /// different literals are not statically checkable.
    pub fn check_include_contracts(&self) -> (Vec<String>, Vec<String>) {
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        if self.include_contracts.is_empty() {
            return (errors, warnings);
        }
        // Producer map: output path → producing rule name (owned — rule
        // outputs are borrowed across iterations). Both sides are
        // `{config.*}`-expanded (issue #468): a contract spelled concretely
        // while the producing rule declares the config-routed template is
        // the same wiring, not a validation error.
        let expand = |p: &str| crate::config::expand_config_vars_in_path(p, &self.config);
        let mut producers: HashMap<String, String> = HashMap::new();
        for rule in &self.rules {
            for out in rule.output.to_vec() {
                producers
                    .entry(expand(&out))
                    .or_insert_with(|| rule.name.clone());
            }
        }
        for (idx, contract) in self.include_contracts.iter().enumerate() {
            for input in &contract.inputs {
                let expanded = expand(input);
                if expanded.contains('{') {
                    continue; // wildcard wiring: DAG-time, documented
                }
                if !producers.contains_key(&expanded) {
                    errors.push(format!(
                        "include contract: declared input '{input}' is not produced by any rule — wire it to a host rule output"
                    ));
                }
            }
            for output in &contract.outputs {
                let expanded = expand(output);
                if expanded.contains('{') {
                    continue;
                }
                match producers.get(&expanded) {
                    Some(producer)
                        if self
                            .module_of
                            .get(producer)
                            .is_some_and(|p| *p == idx) => {}
                    Some(producer) => errors.push(format!(
                        "include contract: declared output '{output}' is produced by '{producer}', which is outside the module — module outputs must come from module rules"
                    )),
                    None => errors.push(format!(
                        "include contract: declared output '{output}' is not produced by any module rule"
                    )),
                }
            }
            // Encapsulation: host rules reading undeclared module-internal
            // files.
            let declared: std::collections::HashSet<String> =
                contract.outputs.iter().map(|o| expand(o)).collect();
            for rule in &self.rules {
                if self.module_of.get(&rule.name).is_some_and(|p| *p == idx) {
                    continue;
                }
                for inp in rule.input.to_vec() {
                    if inp.contains('{') {
                        // Wildcarded inputs cannot be resolved through the
                        // exact-string producer map, and they form no DAG
                        // edge (placeholder values only exist at run time),
                        // so fall back to a structural pattern match: warn
                        // when the pattern could address a module-internal
                        // output and the contract declares no overlapping
                        // pattern.
                        let internal = self.rules.iter().any(|r| {
                            self.module_of.get(&r.name).is_some_and(|p| *p == idx)
                                && r.output
                                    .iter()
                                    .any(|o| Self::wildcarded_patterns_overlap(&inp, o))
                        });
                        let declared_overlap = declared
                            .iter()
                            .any(|d| Self::wildcarded_patterns_overlap(&inp, d));
                        if internal && !declared_overlap {
                            warnings.push(format!(
                                "rule '{}' reads module-internal file pattern '{inp}' which the include contract does not declare — add it to `outputs` to keep the coupling explicit",
                                rule.name
                            ));
                        }
                        continue;
                    }
                    let internal = producers
                        .get(&expand(&inp))
                        .is_some_and(|p| self.module_of.get(p).is_some_and(|mp| *mp == idx));
                    if internal && !declared.contains(&expand(&inp)) {
                        warnings.push(format!(
                            "rule '{}' reads module-internal file '{inp}' which the include contract does not declare — add it to `outputs` to keep the coupling explicit",
                            rule.name
                        ));
                    }
                }
            }
        }
        (errors, warnings)
    }

    /// Split a wildcarded path into its literal prefix (up to the first
    /// `{`) and literal suffix (after the last `}`). A path without
    /// wildcards yields `(path, "")`.
    fn wildcard_literals(pattern: &str) -> (&str, &str) {
        match (pattern.find('{'), pattern.rfind('}')) {
            (Some(open), Some(close)) if close > open => (&pattern[..open], &pattern[close + 1..]),
            _ => (pattern, ""),
        }
    }

    /// Structural overlap of a wildcarded `pattern` with another path.
    ///
    /// The other side may itself be wildcarded (then both literal prefixes
    /// and both literal suffixes must match) or concrete (then the pattern
    /// must bound it on both sides). `qc/{sample}.html` overlaps
    /// `qc/{sample}.html` but not `qc/{sample}.bcf`; `qc/{sample}.html`
    /// overlaps the concrete `qc/sample1.html`. Deliberately conservative:
    /// patterns whose wildcard sits in different places never overlap.
    fn wildcarded_patterns_overlap(pattern: &str, other: &str) -> bool {
        debug_assert!(pattern.contains('{'));
        let (pre, suf) = Self::wildcard_literals(pattern);
        if other.contains('{') {
            let (o_pre, o_suf) = Self::wildcard_literals(other);
            pre == o_pre && suf == o_suf
        } else {
            other.starts_with(pre) && other.ends_with(suf) && other.len() >= pre.len() + suf.len()
        }
    }

    /// Apply global defaults to rules that don't have explicit overrides, and
    /// materialize each rule's effective environment (the documented
    /// `env_group` → inline → `[defaults]` precedence, issue #1210).
    pub fn apply_defaults(&mut self) {
        for rule in &mut self.rules {
            // Apply default threads if rule doesn't specify one (either field).
            // resources.threads defaults to 1 via serde, and 1 means "unset"
            // in the engine's own convention (skip_serializing_if), so values
            // > 1 are treated as explicit rule-level declarations.
            if rule.threads.is_none() && rule.resources.threads <= 1 {
                rule.threads = self.defaults.threads;
            }
            // Apply default memory if rule doesn't specify one (either field)
            if rule.memory.is_none()
                && rule.resources.memory.is_none()
                && let Some(ref mem) = self.defaults.memory
            {
                rule.memory = Some(mem.clone());
            }
            // Fold the EFFECTIVE environment onto the rule — the documented
            // precedence `env_group` → the rule's inline spec → `[defaults]
            // environment` (workflow-format reference, "Named Environment
            // Groups"). The executor, dry-run preview, cluster planner, and
            // the web DAG status all read `rule.environment` after this
            // call, so the precedence has to be materialized here. Before
            // issue #1210 only `[defaults]` was folded and `env_group` was
            // ignored on this path, so `env list` (which resolves the full
            // precedence) reported the group's backend while run/dry-run
            // executed the conflicting inline one. The helper is the same
            // one `resolve_environment` delegates to — never retyped.
            if let Some(env) = effective_rule_environment(
                &self.env_groups,
                self.defaults.environment.as_ref(),
                rule,
                &self.config,
            ) && rule.environment != env
            {
                rule.environment = env;
            }
            // Apply default wall-time limit when the rule's resources don't
            // declare one (catalog sweep 2026-08-29: eager/auto-sra declared
            // defaults.time_limit historically; the key now actually works).
            if rule.resources.time_limit.is_none()
                && let Some(ref tl) = self.defaults.time_limit
            {
                rule.resources.time_limit = Some(tl.clone());
            }
            // Apply default staging mode if rule doesn't specify one
            if rule.staging_mode.is_none() {
                rule.staging_mode = self
                    .defaults
                    .staging_mode
                    .or_else(|| self.engine.as_ref().and_then(|e| e.staging_mode));
            }
        }
    }

    /// Merge a `profiles/<NAME>.toml` document into this workflow — the
    /// semantics `run --profile` / `dry-run --profile` apply.
    ///
    /// Merges the profile's `[config]` (every key becomes a `{config.key}`
    /// variable) and `[defaults]` (feeds `rules.resources` defaults via
    /// [`WorkflowConfig::apply_defaults`]) sections. The mode comes from
    /// `[workflow] profile_mode`:
    ///
    /// - `"fill"` (default): profile values only FILL IN keys the workflow
    ///   does not set — existing workflow values always win.
    /// - `"override"`: profile values REPLACE workflow values. Nested
    ///   tables deep-merge recursively (keys from both sides survive);
    ///   scalars and arrays replace the workflow value wholesale.
    ///
    /// Callers must pass a profile document parsed with `toml::from_str`
    /// (a document), not `toml::Value::from_str` — in toml 1.x the latter
    /// parses a SINGLE inline value and would reject `[config]` tables.
    pub fn merge_profile(&mut self, profile_toml: &toml::Value) -> Result<()> {
        fn coerce_profile_defaults(table: toml::Table) -> toml::Table {
            // Profiles historically tolerated quoted numerics in [defaults]
            // (e.g. `threads = "16"`). Keep that tolerance: coerce string
            // values for integer fields, let genuinely wrong types fail the
            // typed conversion below with the same clear error.
            let mut table = table;
            if let Some(toml::Value::String(s)) = table.get("threads")
                && let Ok(n) = s.trim().parse::<u32>()
            {
                table.insert("threads".into(), toml::Value::Integer(i64::from(n)));
            }
            table
        }

        let mode = self.workflow.profile_mode.unwrap_or_default();
        if let Some(config_table) = profile_toml.get("config").and_then(toml::Value::as_table) {
            for (key, value) in config_table {
                match mode {
                    ProfileMode::Fill => {
                        self.config
                            .entry(key.clone())
                            .or_insert_with(|| value.clone());
                    }
                    ProfileMode::Override => match self.config.get_mut(key) {
                        Some(existing) => deep_merge_value(existing, value.clone()),
                        None => {
                            self.config.insert(key.clone(), value.clone());
                        }
                    },
                }
            }
        }
        if let Some(defaults_table) = profile_toml.get("defaults").and_then(toml::Value::as_table) {
            let profile_defaults: Defaults =
                toml::Value::Table(coerce_profile_defaults(defaults_table.clone()))
                    .try_into()
                    .map_err(|e| OxoFlowError::Config {
                        message: format!("invalid [defaults] section in profile: {e}"),
                    })?;
            match mode {
                ProfileMode::Fill => {
                    if self.defaults.threads.is_none() {
                        self.defaults.threads = profile_defaults.threads;
                    }
                    if self.defaults.memory.is_none() {
                        self.defaults.memory = profile_defaults.memory;
                    }
                    if self.defaults.environment.is_none() {
                        self.defaults.environment = profile_defaults.environment;
                    }
                    if self.defaults.shell_prelude.is_none() {
                        self.defaults.shell_prelude = profile_defaults.shell_prelude;
                    }
                    if self.defaults.time_limit.is_none() {
                        self.defaults.time_limit = profile_defaults.time_limit;
                    }
                }
                ProfileMode::Override => {
                    if profile_defaults.threads.is_some() {
                        self.defaults.threads = profile_defaults.threads;
                    }
                    if profile_defaults.memory.is_some() {
                        self.defaults.memory = profile_defaults.memory;
                    }
                    if profile_defaults.environment.is_some() {
                        self.defaults.environment = profile_defaults.environment;
                    }
                    if profile_defaults.shell_prelude.is_some() {
                        self.defaults.shell_prelude = profile_defaults.shell_prelude;
                    }
                    if profile_defaults.time_limit.is_some() {
                        self.defaults.time_limit = profile_defaults.time_limit;
                    }
                }
            }
        }
        // `[cluster]` — the block whose presence routes `run --profile` to a
        // scheduler (issue #74). Same fill/override semantics as the rest of
        // the merge, so site config lives in one shared profile file.
        if let Some(cluster_table) = profile_toml.get("cluster") {
            let profile_cluster: ClusterProfile =
                cluster_table
                    .clone()
                    .try_into()
                    .map_err(|e| OxoFlowError::Config {
                        message: format!("invalid [cluster] section in profile: {e}"),
                    })?;
            self.cluster
                .get_or_insert_with(ClusterProfile::default)
                .merge_from(&profile_cluster, mode == ProfileMode::Override);
        }
        // Issue #1794: the merged `[cluster]` (workflow + profile values) is
        // validated here too — `merge_profile` is called after
        // `WorkflowConfig::validate` ran on the workflow file, so profile-
        // supplied `partition`/`account`/`extra_args` would otherwise reach
        // the renderers unchecked. The renderers validate again at the
        // choke point; this gives the earlier, plan-time error.
        if let Some(cluster) = &self.cluster {
            crate::cluster::validate_cluster_directives(
                cluster.partition.as_deref(),
                cluster.account.as_deref(),
                &cluster.extra_args,
            )
            .map_err(|message| OxoFlowError::Config { message })?;
        }
        Ok(())
    }
}
pub fn resolve_rule_templates(rules: &mut [crate::rule::Rule]) -> crate::Result<()> {
    // Build a name→index map. A duplicate name would make inheritance
    // depend on HashMap insertion order, so reject it before resolution.
    let name_to_idx: std::collections::HashMap<String, usize> = rules
        .iter()
        .enumerate()
        .map(|(i, r)| (r.name.clone(), i))
        .try_fold(
            std::collections::HashMap::with_capacity(rules.len()),
            |mut map, (name, idx)| {
                if map.insert(name.clone(), idx).is_some() {
                    return Err(crate::OxoFlowError::Config {
                        message: format!("duplicate rule name '{name}' cannot be resolved"),
                    });
                }
                Ok(map)
            },
        )?;

    fn resolve_one(
        idx: usize,
        rules: &[crate::rule::Rule],
        name_to_idx: &std::collections::HashMap<String, usize>,
        states: &mut [u8],
        resolved: &mut [Option<crate::rule::Rule>],
    ) -> crate::Result<crate::rule::Rule> {
        match states[idx] {
            2 => {
                return resolved[idx]
                    .clone()
                    .ok_or_else(|| crate::OxoFlowError::Config {
                        message: format!(
                            "rule '{}' was not retained after resolution",
                            rules[idx].name
                        ),
                    });
            }
            1 => {
                return Err(crate::OxoFlowError::Config {
                    message: format!(
                        "circular extends chain detected at rule '{}'",
                        rules[idx].name
                    ),
                });
            }
            _ => {}
        }

        states[idx] = 1;
        let mut rule = rules[idx].clone();

        if let Some(base_name) = rule.extends.clone() {
            let base_idx =
                *name_to_idx
                    .get(&base_name)
                    .ok_or_else(|| crate::OxoFlowError::Config {
                        message: format!(
                            "rule '{}' extends '{}' which does not exist",
                            rule.name, base_name
                        ),
                    })?;
            let base = resolve_one(base_idx, rules, name_to_idx, states, resolved)?;

            // Inherit only fields the child leaves at their default values.
            // The base is already fully resolved, so multi-level chains use
            // the grandparent values rather than the original unresolved
            // snapshot.
            if rule.threads.is_none() {
                rule.threads = base.threads;
            }
            if rule.memory.is_none() {
                rule.memory = base.memory.clone();
            }
            if rule.resources == crate::rule::Resources::default() {
                rule.resources = base.resources.clone();
            }
            if rule.environment.is_empty() {
                rule.environment = base.environment.clone();
            }
            if rule.tags.is_empty() {
                rule.tags = base.tags.clone();
            }
            if rule.retries == 0 {
                rule.retries = base.retries;
            }
            if rule.retry_delay.is_none() {
                rule.retry_delay = base.retry_delay.clone();
            }
            if rule.group.is_none() {
                rule.group = base.group.clone();
            }
            if rule.log.is_none() {
                rule.log = base.log.clone();
            }
            for (key, value) in &base.params {
                rule.params
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
        }

        states[idx] = 2;
        resolved[idx] = Some(rule.clone());
        Ok(rule)
    }

    let mut states = vec![0_u8; rules.len()];
    let mut resolved: Vec<Option<crate::rule::Rule>> = vec![None; rules.len()];
    for idx in 0..rules.len() {
        resolve_one(idx, rules, &name_to_idx, &mut states, &mut resolved)?;
    }
    for (rule, resolved_rule) in rules.iter_mut().zip(resolved) {
        *rule = resolved_rule.expect("every rule is resolved before assignment");
    }
    Ok(())
}

/// Merge a comma-joined config value with newly consolidated entries.
///
/// Existing entries keep their order and never duplicate; the combined
/// list is then sorted and deduplicated. Shared by the engine-injected
/// `config.samples_list` and `config.pairs_list` consolidation.
fn merge_comma_list(existing: &str, new: &[String]) -> Vec<String> {
    let existing_set: std::collections::HashSet<&str> =
        existing.split(',').filter(|s| !s.is_empty()).collect();
    let mut merged: Vec<String> = existing
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    for s in new {
        if !existing_set.contains(s.as_str()) {
            merged.push(s.clone());
        }
    }
    merged.sort();
    merged.dedup();
    merged
}

/// Deep-merge `src` into `dst` in place (profile override semantics):
/// nested tables recurse — keys from both sides survive, `src` wins on
/// conflict — while scalars and arrays replace `dst` wholesale.
fn deep_merge_value(dst: &mut toml::Value, src: toml::Value) {
    match (dst, src) {
        (toml::Value::Table(dst_table), toml::Value::Table(src_table)) => {
            for (key, src_value) in src_table {
                match dst_table.get_mut(&key) {
                    Some(dst_value) => deep_merge_value(dst_value, src_value),
                    None => {
                        dst_table.insert(key, src_value);
                    }
                }
            }
        }
        (dst_value, src_value) => *dst_value = src_value,
    }
}

/// Consolidate `entries` after all sources merged (issue #823).
///
/// A repeated identifier (`pair_id` / group `name`) is only safe when every
/// copy is fully identical — that is the migration typo of leaving the old
/// declaration behind after copying it into a file, and it is deduplicated
/// (first occurrence kept) with a warning. Copies that share the identifier
/// but differ anywhere else would fan out two instances under the same
/// `{rule}_{id}` name: identical names crash expansion with an opaque
/// `duplicate rule name` error, differing samples collide on the same
/// output paths. That is a hard config error naming both declarations.
fn dedup_or_error_duplicate<T, K, F>(
    entries: &mut Vec<T>,
    kind: &str,
    section: &str,
    key_of: F,
    describe: impl Fn(&T) -> String,
) -> Result<()>
where
    T: PartialEq,
    K: std::fmt::Display + PartialEq,
    F: Fn(&T) -> K,
{
    let mut first_by_key: Vec<(K, usize)> = Vec::new();
    let mut kept: Vec<T> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for entry in entries.drain(..) {
        let key = key_of(&entry);
        match first_by_key.iter().find(|(k, _)| *k == key) {
            Some((_, first_idx)) => {
                let first = &kept[*first_idx];
                if *first == entry {
                    tracing::warn!(
                        "duplicate {kind} '{key}' declared twice with identical content — \
                         keeping the first declaration; keep exactly one source for it \
                         (drop the duplicate [{section}] block or file entry)"
                    );
                } else {
                    errors.push(format!(
                        "duplicate {kind} '{key}' declared twice with different content:\n  \
                         1st: {}\n  2nd: {}",
                        describe(first),
                        describe(&entry),
                    ));
                }
            }
            None => {
                first_by_key.push((key, kept.len()));
                kept.push(entry);
            }
        }
    }
    *entries = kept;
    if errors.is_empty() {
        Ok(())
    } else {
        Err(OxoFlowError::Config {
            message: format!(
                "conflicting duplicate {kind} declarations across sources — keep exactly one \
                 source per {kind} (drop the duplicate [{section}] block, the file entry, or \
                 the pattern discovery):\n{}",
                errors.join("\n")
            ),
        })
    }
}

impl WorkflowConfig {
    /// Pairs consolidated after inline + `pairs_file` + `pairs_pattern`
    /// merge (issue #823): identical duplicates collapse to the first with
    /// a warning; a shared `pair_id` with different content is a config
    /// error, because the copies fan out under the same instance name.
    fn dedup_or_error_duplicate_pairs(pairs: &mut Vec<ExperimentControlPair>) -> Result<()> {
        dedup_or_error_duplicate(
            pairs,
            "pair",
            "[[pairs]]",
            |p| p.pair_id.clone(),
            |p| {
                format!(
                    "experiment = '{}', control = '{}', experiment_type = '{}'",
                    p.experiment,
                    p.control.as_deref().unwrap_or(""),
                    p.experiment_type.as_deref().unwrap_or("")
                )
            },
        )
    }

    /// Sample groups consolidated after inline + `sample_groups_file` merge
    /// (issue #823), mirroring [`Self::dedup_or_error_duplicate_pairs`].
    ///
    /// Also rejects user-declared groups named `auto-discovered` (issue
    /// #895): this runs before the sample_pattern discovery push, so a hit
    /// here is always a genuine user declaration, never the engine's own
    /// group. `WorkflowConfig::parse` (the string path behind the web API)
    /// reuses this check because it runs no discovery and no dedup pass.
    fn dedup_or_error_duplicate_sample_groups(groups: &mut Vec<SampleGroup>) -> Result<()> {
        Self::reject_reserved_sample_group_names(groups)?;
        dedup_or_error_duplicate(
            groups,
            "sample group",
            "[[sample_groups]]",
            |g| g.name.clone(),
            |g| format!("samples = [{}]", g.samples.join(", ")),
        )
    }
}

/// Workflow-root-relative, `/`-separated form of a resolved include path
/// (issue #1399). Both sides are canonicalized when possible so
/// `./rules/x.oxoflow` and `rules/../rules/x.oxoflow` name the same include
/// regardless of the invocation cwd; the lock then stays identical across
/// hosts and working directories. A path that cannot be canonicalized keeps
/// its authored spelling.
fn include_lock_path(path: &Path, root_dir: &Path) -> String {
    let canon_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let canon_root = std::fs::canonicalize(root_dir).unwrap_or_else(|_| root_dir.to_path_buf());
    let relative = canon_path
        .strip_prefix(&canon_root)
        .map(Path::to_path_buf)
        .unwrap_or(canon_path);
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Content digest of an included file, or the explicit `unresolved`
/// sentinel (issue #1399). The file was just read successfully, so a digest
/// failure is a race or an I/O error; recording the sentinel keeps the
/// include present in the lock graph (never silently dropped) while making
/// verification treat it as unknown rather than as a match.
fn include_content_digest(path: &Path) -> String {
    crate::executor::checkpoint::compute_file_checksum(path)
        .unwrap_or_else(|_| crate::env_lock::ENV_LOCK_UNRESOLVED.to_string())
}
