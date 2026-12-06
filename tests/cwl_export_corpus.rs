//! CWL export fixture corpus (issue #1526): every construct the exportable
//! subset cannot carry — the CWL-relevant slice of `import.md`'s unmappable
//! lists plus every unhandled rule/workflow field — has a fixture under
//! `tests/fixtures/export-cwl/` and a NEGATIVE TEST proving the exporter
//! refuses and names it. This is the corpus the acceptance criteria call
//! for: the exporter's refusals are pinned against real fixture files, not
//! inline strings, and the corpus cannot silently shrink (the mapping table
//! and the directory must agree in both directions).
//!
//! Truth table:
//! - `*.ok.oxoflow` fixtures EXPORT (byte-identically across two runs);
//! - every other fixture is REFUSED with a message naming the construct
//!   named here — never silent loss;
//! - fixtures whose refusal is anchored to a rule-level field must also
//!   carry the construct's source line (the importer's parse-error
//!   convention).

use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::transpile::export_cwl;

/// Fixture stem → (the fragment the refusal must name, whether the refusal
/// must carry a `line N:` source anchor). Rule-level and wiring refusals
/// are line-anchored; cross-rule analyses (producer ambiguity) name the
/// construct without a single line.
const MAPPING: &[(&str, &str, bool)] = &[
    // Environment backends: only docker maps (DockerRequirement).
    ("conda_env", "'conda'", true),
    ("singularity_env", "'singularity'", true),
    ("venv_env", "'venv'", true),
    ("modules_env", "'modules'", true),
    ("mamba_env", "'mamba'", true),
    ("pixi_env", "'pixi'", true),
    ("env_gpus", "'gpus'", true),
    // Directives with no CWL counterpart.
    ("log_directive", "'log'", true),
    ("benchmark_directive", "'benchmark'", true),
    // Shell constructs: one single-invocation command only.
    ("pipe_shell", "multi-command shell (`|`)", true),
    ("and_shell", "multi-command shell (`&&`)", true),
    ("or_shell", "multi-command shell (`||`)", true),
    ("seq_shell", "multi-command shell (`;`)", true),
    ("substitution_shell", "command substitution", true),
    ("brace_param_shell", "parameter expansion `${…}`", true),
    (
        "backtick_shell",
        "command substitution with backticks",
        true,
    ),
    ("input_redirect", "input redirect / heredoc", true),
    ("unknown_placeholder_shell", "{sample}", true),
    ("empty_shell", "no shell body", true),
    // Rule fields with no CWL counterpart.
    ("when_gate", "'when'", true),
    ("params_field", "'params'", true),
    ("retries_field", "'retries'", true),
    ("retry_delay_field", "'retry_delay'", true),
    ("pre_exec_hook", "'pre_exec'", true),
    ("on_success_hook", "'on_success'", true),
    ("on_failure_hook", "'on_failure'", true),
    ("group_field", "'group'", true),
    ("priority_field", "'priority'", true),
    ("target_field", "'target'", true),
    ("localrule_field", "'localrule'", true),
    ("optional_field", "'optional'", true),
    ("required_false_field", "'required'", true),
    ("temporary_field", "'temporary'", true),
    ("temp_output_field", "'temp_output'", true),
    ("protected_output_field", "'protected_output'", true),
    ("scratch_field", "'scratch'", true),
    ("ancient_field", "'ancient'", true),
    ("tags_field", "'tags'", true),
    ("report_field", "'report'", true),
    ("script_field", "'script'", true),
    ("output_pattern_field", "'output_pattern'", true),
    ("scatter_field", "'scatter'", true),
    ("transform_field", "'transform'", true),
    ("input_groups_field", "'input_groups'", true),
    ("expand_inputs_field", "'expand_inputs'", true),
    ("checkpoint_field", "'checkpoint'", true),
    ("extends_field", "'extends'", true),
    // Input/output shapes.
    ("nonlist_input", "non-list input form", true),
    ("glob_input", "is a glob", true),
    ("fanout_input", "carries an engine wildcard", true),
    ("fanout_output", "carries an engine wildcard", true),
    // Resources: cores/ram only.
    ("resource_gpu", "'gpu'", true),
    ("resource_gpu_spec", "'gpu_spec'", true),
    ("resource_disk", "'disk'", true),
    ("resource_time_limit", "'time_limit'", true),
    ("resource_partition", "'partition'", true),
    ("resource_groups_use", "'groups'", true),
    // Workflow-level sections.
    ("engine_section", "[engine]", true),
    ("values_table", "[values]", true),
    ("pairs_table", "[pairs]", true),
    ("sample_groups_table", "[sample_groups]", true),
    ("include_directive", "[include]", true),
    ("metadata_table", "[metadata]", true),
    ("wildcard_constraints_table", "wildcard_constraints", true),
    ("references_table", "[references]", true),
    ("reference_dir_key", "reference_dir", true),
    ("resource_groups_table", "[resource_groups]", true),
    ("citation_table", "[citation]", true),
    ("webhook_table", "[webhook]", true),
    ("cluster_table", "[cluster]", true),
    ("resource_budget_table", "[resource_budget]", true),
    ("report_config_table", "[report]", true),
    ("plugins_table", "[plugins]", true),
    ("reference_db_table", "[reference_db]", true),
    ("defaults_shell_prelude", "shell_prelude", true),
    ("defaults_time_limit", "'time_limit'", true),
    ("workflow_sample_pattern", "sample_pattern", true),
    ("workflow_metadata_schema", "metadata_schema", true),
    ("workflow_author_key", "'author'", true),
    ("workflow_genome_build_key", "'genome_build'", true),
    ("workflow_on_complete_hook", "'on_complete'", true),
    // Wiring and naming.
    ("ordering_depends_on", "ordering-only depends_on", true),
    ("duplicate_producers", "produced by 2 rules", false),
    ("bad_identifier", "is not a CWL identifier", true),
    (
        "reserved_id",
        "collides with the exported Workflow skeleton",
        true,
    ),
    // [config] discipline.
    ("unconsumed_config_key", "[config] key 'spare'", true),
    (
        "config_in_pattern_missing_value",
        "declares no value for 'ref'",
        true,
    ),
    (
        "unrenderable_config_value",
        "shell references {config.motif} but [config] declares no value for 'motif'",
        true,
    ),
    // Fields that refuse by construction (pin the truth table).
    // NOTE: `expand_inputs_baked` IS an authored TOML key (it parses, no
    // skip_deserializing) and DOES reach the refusal naming the field — it
    // just has no fixture here yet; the refusal holds by construction
    // (fail-closed), and a follow-up pin should be added.
    ("singleton_field", "'singleton'", true),
    ("input_function_field", "'input_function'", true),
    ("checkpoint_manifest_field", "'checkpoint_manifest'", true),
    ("format_hint_field", "'format_hint'", true),
    ("pipe_field", "'pipe'", true),
    ("checksum_field", "'checksum'", true),
    ("resource_hint_field", "'resource_hint'", true),
    // Review repros.
    ("sensitive_config_value", "`sensitive = true`", true),
    (
        "duplicate_output_ids",
        "sanitizes to the parameter id",
        false,
    ),
    ("self_consuming_rule", "the rule itself produces", true),
    // One rule declaring one output twice is ONE producer (the refusal
    // must not read "produced by 2 rules (a, a)"); the fixture EXPORTS.
];

fn fixture_dir() -> std::path::PathBuf {
    let mut root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    root.push("tests");
    root.push("fixtures");
    root.push("export-cwl");
    root
}

#[test]
fn the_corpus_matches_the_mapping_table_in_both_directions() {
    let dir = fixture_dir();
    let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
        .expect("fixture directory")
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            name.strip_suffix(".oxoflow").map(str::to_string)
        })
        .collect();
    on_disk.sort();

    let mut mapped: Vec<&str> = MAPPING.iter().map(|(name, _, _)| *name).collect();
    mapped.push("concrete.ok");
    mapped.push("duplicate_output_declaration");
    mapped.sort();

    assert_eq!(
        on_disk, mapped,
        "the fixture directory and the mapping table must agree — a construct \
         without a fixture is an unpinned refusal, a fixture without a mapping \
         entry is an unpinned export"
    );
}

#[test]
fn positive_fixtures_export_deterministically() {
    for name in ["concrete.ok", "duplicate_output_declaration"] {
        let path = fixture_dir().join(format!("{name}.oxoflow"));
        let source = std::fs::read_to_string(&path).expect("fixture reads");
        let config = WorkflowConfig::parse(&source).expect("the positive fixture parses");
        let dag = WorkflowDag::from_rules(&config.rules).expect("dag builds");
        let first = export_cwl(&config, &dag, &source).expect("exports");
        let second = export_cwl(&config, &dag, &source).expect("exports");
        assert_eq!(first.0, second.0, "double export must be byte-identical");
        assert!(
            first.0.contains("cwlVersion: v1.2") && first.0.contains("$graph:"),
            "{}",
            first.0
        );
    }
}

#[test]
fn every_negative_fixture_is_refused_naming_its_construct() {
    let dir = fixture_dir();
    let mut failures = Vec::new();
    for (name, fragment, expects_line) in MAPPING {
        let path = dir.join(format!("{name}.oxoflow"));
        let source =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("fixture {name} reads: {e}"));
        let config = WorkflowConfig::parse(&source)
            .unwrap_or_else(|e| panic!("fixture {name} must PARSE before export refuses: {e}"));
        let dag = WorkflowDag::from_rules(&config.rules)
            .unwrap_or_else(|e| panic!("fixture {name} must build its DAG: {e}"));
        let message = match export_cwl(&config, &dag, &source) {
            Err(error) => error.to_string(),
            Ok(_) => {
                failures.push(format!(
                    "{name}: exported but must refuse naming {fragment}"
                ));
                continue;
            }
        };
        if !message.contains(fragment) {
            failures.push(format!(
                "{name}: refusal does not name {fragment}: {message}"
            ));
        }
        if *expects_line && !message.contains("line ") {
            failures.push(format!(
                "{name}: refusal is not source-line anchored: {message}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "the corpus truth table failed:\n  - {}",
        failures.join("\n  - ")
    );
}
