use crate::config::WorkflowConfig;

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
    // Round-trip convergence: the parser ALWAYS injects
    // `config.paired_pairs_list` / `config.paired_pairs_count` at parse time
    // (config/parse.rs, issue #881) so `when = "config.paired_pairs_count > 0"`
    // conditions work. They are fully re-derivable from `[[pairs]]`, so
    // serializing them emits keys the user never wrote — `format` would then
    // never converge with `format --check` (format → --check still exits 1).
    // Strip exactly these two keys before serialization. Deliberately NOT
    // reusing the wider `is_engine_injected_key_with` list (config_impact.rs):
    // `samples_list` / `pairs_list` are only injected when the corresponding
    // section is non-empty, but a user may also declare them directly with
    // entries that exist nowhere else — stripping those would lose data on
    // round-trip.
    match toml::Value::try_from(config) {
        Ok(mut value) => {
            if let Some(cfg) = value.get_mut("config").and_then(|v| v.as_table_mut()) {
                cfg.remove("paired_pairs_list");
                cfg.remove("paired_pairs_count");
            }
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
