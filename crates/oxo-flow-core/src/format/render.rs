use crate::config::{ConfigDef, WorkflowConfig};
use crate::config_impact::is_engine_injected_key_with;

/// Format a workflow configuration into canonical .oxoflow TOML string.
///
/// Produces a consistently formatted output suitable for version control.
pub fn format_workflow(config: &WorkflowConfig) -> String {
    // Use serde serialization for complete roundtrip fidelity.
    // This preserves ALL sections (pairs, sample_groups, includes, env_groups,
    // resource_budget, plugins, citation, etc.) and correctly escapes
    // strings containing special characters (quotes, newlines).
    //
    // Determinism: `WorkflowConfig` contains HashMap fields (config,
    // metadata, interpreter_map, …) whose iteration order is process-random,
    // so serializing the struct directly yields a different key order on
    // every run. Roundtripping through `toml::Value` first sorts every map
    // (toml's Map is BTreeMap-backed), making the output — and the `format
    // --check` gate built on it — stable across processes. This mirrors
    // `canonical_toml_map` in config_impact.rs, which sorts maps for the
    // same reason when hashing fingerprints.
    //
    // Authored-input roundtrip (issues #1832, #1833): the parsed `config`
    // struct holds engine-derived state that the user never wrote —
    // declarative `[config]` entries flattened to runtime strings
    // (`config_meta`), include-merged values, `metadata_file` rows,
    // sample/pair list injection (`samples_list`, `pairs_list`,
    // `samples_<group>`, `paired_pairs_list`, `paired_pairs_count`), and
    // reference-derived `config.<name>` keys. Serializing that state bakes
    // derived values into the source: declarations are lost (#1832) and
    // later edits to `[[sample_groups]]` / `[[pairs]]` / `metadata_file`
    // union-merge with stale materialized values (#1833). Instead, replace
    // `value["config"]` / `value["metadata"]` with the parser's authored
    // snapshot (`authored_config` / `authored_metadata`) and re-emit
    // declarative entries as declarations built from `ConfigDef`. When no
    // snapshot exists (config built in memory or deserialized), fall back to
    // the serialized config minus engine-injected keys.
    match toml::Value::try_from(config) {
        Ok(mut value) => {
            rewrite_authored_tables(config, &mut value);
            toml::to_string_pretty(&value).unwrap_or_else(|e| {
                format!(
                    "# Serialization error: {}\n# Falling back to inline format\n{}",
                    e,
                    toml::to_string(&value).unwrap_or_default()
                )
            })
        }
        // Value conversion only fails if the struct itself is not
        // serializable (should not happen); fall back to direct serialization.
        Err(_) => toml::to_string_pretty(config).unwrap_or_else(|e| {
            format!(
                "# Serialization error: {}\n# Falling back to inline format\n{}",
                e,
                toml::to_string(config).unwrap_or_default()
            )
        }),
    }
}

/// Replace the engine-derived `config` and `metadata` tables of the
/// serialized workflow with the authored snapshots (issues #1832, #1833).
fn rewrite_authored_tables(config: &WorkflowConfig, value: &mut toml::Value) {
    let Some(root) = value.as_table_mut() else {
        return;
    };

    let group_names: Vec<&str> = config
        .sample_groups
        .iter()
        .map(|group| group.name.as_str())
        .collect();
    let mut config_table = match &config.authored_config {
        Some(authored) => authored
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<toml::Table>(),
        None => root
            .get("config")
            .and_then(toml::Value::as_table)
            .map(|table| {
                table
                    .iter()
                    .filter(|(key, _)| {
                        !is_engine_injected_key_with(key, &group_names)
                            && !config.is_injected_config_key(key)
                    })
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect::<toml::Table>()
            })
            .unwrap_or_default(),
    };

    // Overlay every declarative entry as a declaration carrying all its
    // fields. With an authored snapshot only keys the user actually wrote
    // are overlaid — include-merged declarations stay in their module.
    for (key, def) in &config.config_meta {
        if config
            .authored_config
            .as_ref()
            .is_some_and(|authored| !authored.contains_key(key))
        {
            continue;
        }
        config_table.insert(key.clone(), declarative_value(def));
    }

    if config_table.is_empty() {
        root.remove("config");
    } else {
        root.insert("config".to_string(), toml::Value::Table(config_table));
    }

    if let Some(authored) = &config.authored_metadata {
        if authored.is_empty() {
            root.remove("metadata");
        } else {
            let table: toml::Table = authored
                .iter()
                .map(|(id, columns)| {
                    let columns: toml::Table = columns
                        .iter()
                        .map(|(column, value)| (column.clone(), toml::Value::String(value.clone())))
                        .collect();
                    (id.clone(), toml::Value::Table(columns))
                })
                .collect();
            root.insert("metadata".to_string(), toml::Value::Table(table));
        }
    }
}

/// Render a [`ConfigDef`] as the declarative inline-table value the parser
/// reads back (`key = { default = …, required = true, … }`).
///
/// Built by hand rather than via `toml::to_string(&ConfigDef)` so unset
/// flags never emit `required = false` / `sensitive = false` /
/// `must_exist = false` noise. `default` is emitted as a string because
/// runtime values are strings and scalar defaults are stringified at parse
/// time (convergent on reparse).
fn declarative_value(def: &ConfigDef) -> toml::Value {
    let mut table = toml::Table::new();
    let mut has_marker = false;
    if let Some(default) = &def.default {
        table.insert("default".to_string(), toml::Value::String(default.clone()));
        has_marker = true;
    }
    if def.required {
        table.insert("required".to_string(), toml::Value::Boolean(true));
        has_marker = true;
    }
    if let Some(help) = &def.help {
        table.insert("help".to_string(), toml::Value::String(help.clone()));
        has_marker = true;
    }
    if def.sensitive {
        table.insert("sensitive".to_string(), toml::Value::Boolean(true));
        has_marker = true;
    }
    if let Some(type_) = &def.type_ {
        table.insert("type".to_string(), toml::Value::String(type_.clone()));
    }
    if let Some(choices) = &def.choices {
        table.insert(
            "choices".to_string(),
            toml::Value::Array(
                choices
                    .iter()
                    .map(|choice| toml::Value::String(choice.clone()))
                    .collect(),
            ),
        );
    }
    if let Some(range) = &def.range {
        table.insert("range".to_string(), toml::Value::String(range.clone()));
    }
    if def.must_exist {
        table.insert("must_exist".to_string(), toml::Value::Boolean(true));
    }
    // The parser recognizes a declarative entry only when its table carries
    // one of `default` / `required` / `help` / `sensitive`. An authored
    // `key = { required = false }` (or only type/choices/range/must_exist
    // fields alongside one of them) must stay recognizable on reparse.
    if !has_marker {
        table.insert("required".to_string(), toml::Value::Boolean(def.required));
    }
    toml::Value::Table(table)
}
