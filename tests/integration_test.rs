//! Integration tests for oxo-flow core workflow parsing, DAG construction,
//! and validation across the complete lifecycle.

use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;

/// Test full workflow parse → DAG → validate → execution_order cycle.
#[test]
fn full_lifecycle_simple_workflow() {
    let toml = r#"
        [workflow]
        name = "integration-test"
        version = "1.0.0"

        [[rules]]
        name = "step_a"
        input = ["raw/input.txt"]
        output = ["mid/processed.txt"]
        shell = "process {input[0]} > {output[0]}"
        threads = 2

        [[rules]]
        name = "step_b"
        input = ["mid/processed.txt"]
        output = ["out/final.txt"]
        shell = "finalize {input[0]} > {output[0]}"
        threads = 4
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    assert_eq!(config.workflow.name, "integration-test");
    assert_eq!(config.rules.len(), 2);

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order, vec!["step_a", "step_b"]);

    assert_eq!(dag.node_count(), 2);
    assert_eq!(dag.edge_count(), 1);
    assert_eq!(dag.root_rules(), vec!["step_a"]);
    assert_eq!(dag.leaf_rules(), vec!["step_b"]);
}

/// Test full lifecycle with the paired tumor-normal example.
#[test]
fn full_lifecycle_paired_experiment_control() {
    let toml =
        std::fs::read_to_string("examples/gallery/14_paired_experiment_control.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();

    assert_eq!(config.workflow.name, "paired-experiment-control");
    assert!(!config.rules.is_empty());

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert!(!order.is_empty());

    // Verify clinical_report is the last step
    assert_eq!(order.last().unwrap(), "clinical_report");

    // Verify DAG has correct structure
    let groups = dag.parallel_groups().unwrap();
    assert!(groups.len() >= 3); // At least 3 levels of parallelism
}

/// Test full lifecycle with the simple variant calling example.
#[test]
fn full_lifecycle_simple_variant_calling() {
    let toml =
        std::fs::read_to_string("examples/gallery/13_simple_variant_calling.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();

    assert!(!config.rules.is_empty());

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert!(!order.is_empty());
}

/// Test apply_defaults propagation through the workflow lifecycle.
#[test]
fn apply_defaults_in_lifecycle() {
    let toml = r#"
        [workflow]
        name = "defaults-test"

        [defaults]
        threads = 16
        memory = "32G"

        [[rules]]
        name = "step_a"
        output = ["out.txt"]
        shell = "echo hello > {output[0]}"

        [[rules]]
        name = "step_b"
        input = ["out.txt"]
        output = ["final.txt"]
        shell = "cat {input[0]} > {output[0]}"
        threads = 4
    "#;

    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();

    // step_a should get defaults
    assert_eq!(config.rules[0].effective_threads(), 16);
    assert_eq!(config.rules[0].effective_memory(), Some("32G"));

    // step_b specified its own threads, should keep them
    assert_eq!(config.rules[1].effective_threads(), 4);
    // but step_b didn't specify memory, should get default
    assert_eq!(config.rules[1].effective_memory(), Some("32G"));
}

/// Test parallel groups structure for a complex pipeline.
#[test]
fn parallel_groups_complex() {
    let toml = r#"
        [workflow]
        name = "parallel-test"

        [[rules]]
        name = "source_a"
        output = ["a.txt"]
        shell = "echo a"

        [[rules]]
        name = "source_b"
        output = ["b.txt"]
        shell = "echo b"

        [[rules]]
        name = "source_c"
        output = ["c.txt"]
        shell = "echo c"

        [[rules]]
        name = "merge_ab"
        input = ["a.txt", "b.txt"]
        output = ["ab.txt"]
        shell = "cat a.txt b.txt > ab.txt"

        [[rules]]
        name = "final"
        input = ["ab.txt", "c.txt"]
        output = ["final.txt"]
        shell = "cat ab.txt c.txt > final.txt"
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();

    let groups = dag.parallel_groups().unwrap();
    // Level 0: source_a, source_b, source_c (all independent)
    // Level 1: merge_ab (depends on source_a, source_b)
    // Level 2: final (depends on merge_ab, source_c)
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].len(), 3); // 3 source rules in parallel
    assert_eq!(groups[1].len(), 1); // merge_ab
    assert_eq!(groups[2].len(), 1); // final
}

/// Test report generation lifecycle.
#[test]
fn report_generation_lifecycle() {
    use oxo_flow_core::report::*;

    let mut report = Report::new("Integration Report", "test-pipeline", "1.0.0");

    // Add disclaimer
    report.add_section(clinical_disclaimer_section());

    // Generate HTML
    let html = report.to_html();
    assert!(html.contains("Clinical Disclaimer"));

    // Generate JSON
    let json = report.to_json().unwrap();
    assert!(json.contains("Clinical Disclaimer"));

    // Use template engine
    let engine = TemplateEngine::new().unwrap();
    let templated_html = engine.render_report(&report).unwrap();
    assert!(templated_html.contains("Integration Report"));
}

// === Gallery Workflow Validation Tests ===
// Every gallery workflow must parse, build a valid DAG, and produce a non-empty execution order.

#[test]
fn gallery_01_hello_world() {
    let toml = std::fs::read_to_string("examples/gallery/01_hello_world.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();
    assert_eq!(config.workflow.name, "hello-world");
    assert_eq!(config.rules.len(), 1);

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order, vec!["greet"]);
}

#[test]
fn gallery_02_file_pipeline() {
    let toml = std::fs::read_to_string("examples/gallery/02_file_pipeline.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();
    assert_eq!(config.workflow.name, "file-pipeline");
    assert_eq!(config.rules.len(), 3);

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 3);
    assert_eq!(order[0], "generate_data");
    assert_eq!(order[2], "summarize");
}

#[test]
fn gallery_03_parallel_samples() {
    let toml = std::fs::read_to_string("examples/gallery/03_parallel_samples.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();
    assert_eq!(config.workflow.name, "parallel-samples");
    assert_eq!(config.rules.len(), 3);

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 3);
}

#[test]
fn gallery_04_scatter_gather() {
    let toml = std::fs::read_to_string("examples/gallery/04_scatter_gather.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();
    assert_eq!(config.workflow.name, "scatter-gather-chromosomes");
    assert_eq!(config.rules.len(), 2);

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 2);
    // Both rules at Level 0 with no file dependencies, sorted alphabetically
    assert_eq!(order[0], "gather_gvcf");
    assert_eq!(order[1], "haplotype_caller");
}

#[test]
fn gallery_05_conda_environments() {
    let toml = std::fs::read_to_string("examples/gallery/05_conda_environments.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();
    assert_eq!(config.workflow.name, "environment-showcase");
    assert_eq!(config.rules.len(), 5);

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 5);
    // venv_sanity consumes analyze_results' output, so it is the terminal
    // rule (issue #315 F3: the venv backend the header promised is real now).
    assert_eq!(order.last().unwrap(), "venv_sanity");
}

#[test]
fn gallery_06_rnaseq_quantification() {
    let toml =
        std::fs::read_to_string("examples/gallery/06_rnaseq_quantification.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();
    assert_eq!(config.workflow.name, "rnaseq-quantification");
    assert_eq!(config.rules.len(), 5);

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 5);
    assert_eq!(order[0], "fastp_trim");
    // Both index_bam and multiqc are terminal nodes with no downstream dependents.
    // Their relative order does not affect correctness — the DAG guarantees all
    // upstream dependencies complete before either runs.
}

#[test]
fn gallery_07_wgs_germline() {
    let toml = std::fs::read_to_string("examples/gallery/07_wgs_germline.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();
    assert_eq!(config.workflow.name, "wgs-germline-calling");
    assert_eq!(config.rules.len(), 12);

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 12);
    assert!(order.contains(&"fastp_qc".to_string()));
    // Semantic property, not petgraph's insertion-order tie-break: every
    // dependency must appear before its dependent (the expanded-path edge
    // inference added directory edges, which legitimately re-orders the
    // topo ties).
    let pos = |name: &str| order.iter().position(|n| n == name).unwrap();
    for rule in &config.rules {
        for dep in dag.dependencies(&rule.name).unwrap() {
            assert!(
                pos(&dep) < pos(&rule.name),
                "{dep} must precede {} in the execution order",
                rule.name
            );
        }
    }
}

#[test]
fn gallery_08_multiomics_integration() {
    let toml =
        std::fs::read_to_string("examples/gallery/08_multiomics_integration.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();
    assert_eq!(config.workflow.name, "multiomics-integration");
    assert_eq!(config.rules.len(), 8);

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 8);
    assert_eq!(order.last().unwrap(), "generate_report");

    // Verify the branching DAG structure has parallel groups
    let groups = dag.parallel_groups().unwrap();
    assert!(groups.len() >= 3); // At least 3 levels of depth
    assert!(groups[0].len() >= 3); // 3 independent alignment steps at the root
}

// ============================================================================
// WC-01: Experiment-Control Pairing Tests
// ============================================================================

/// Test that [[pairs]] are parsed correctly and expand_wildcards produces
/// concrete rule instances.
#[test]
fn wc01_pairs_expand_to_concrete_rules() {
    let toml = r#"
        [workflow]
        name = "wc01-test"

        [[pairs]]
        pair_id = "CASE_001"
        experiment = "EXP_01"
        control    = "CTRL_01"

        [[pairs]]
        pair_id = "CASE_002"
        experiment = "EXP_02"
        control    = "CTRL_02"

        [[rules]]
        name   = "align_experiment"
        input  = ["raw/{experiment}_R1.fq.gz"]
        output = ["aligned/{experiment}.bam"]
        shell  = "bwa mem ref.fa {input[0]} > {output[0]}"

        [[rules]]
        name   = "align_control"
        input  = ["raw/{control}_R1.fq.gz"]
        output = ["aligned/{control}.bam"]
        shell  = "bwa mem ref.fa {input[0]} > {output[0]}"

        [[rules]]
        name   = "mutect2"
        input  = ["aligned/{experiment}.bam", "aligned/{control}.bam"]
        output = ["variants/{pair_id}.vcf.gz"]
        shell  = "gatk Mutect2 -I {input[0]} -I {input[1]} -normal {control} -O {output[0]}"
    "#;

    let mut config = WorkflowConfig::parse(toml).unwrap();
    assert_eq!(config.pairs.len(), 2);
    assert_eq!(config.rules.len(), 3);

    // Before expansion, rule names are template names
    assert!(config.rules.iter().any(|r| r.name == "align_experiment"));
    assert!(config.rules.iter().any(|r| r.name == "mutect2"));

    config.expand_wildcards().unwrap();

    // After expansion: 3 rules × 2 pairs = 6 rules
    assert_eq!(config.rules.len(), 6);

    // Check expanded names
    assert!(
        config
            .rules
            .iter()
            .any(|r| r.name == "align_experiment_CASE_001")
    );
    assert!(
        config
            .rules
            .iter()
            .any(|r| r.name == "align_experiment_CASE_002")
    );
    assert!(
        config
            .rules
            .iter()
            .any(|r| r.name == "align_control_CASE_001")
    );
    assert!(
        config
            .rules
            .iter()
            .any(|r| r.name == "align_control_CASE_002")
    );
    assert!(config.rules.iter().any(|r| r.name == "mutect2_CASE_001"));
    assert!(config.rules.iter().any(|r| r.name == "mutect2_CASE_002"));

    // Check wildcard substitution in file paths
    let align_t1 = config
        .rules
        .iter()
        .find(|r| r.name == "align_experiment_CASE_001")
        .unwrap();
    assert_eq!(align_t1.input.get_index(0).unwrap(), "raw/EXP_01_R1.fq.gz");
    assert_eq!(align_t1.output.get_index(0).unwrap(), "aligned/EXP_01.bam");

    let mutect2_c2 = config
        .rules
        .iter()
        .find(|r| r.name == "mutect2_CASE_002")
        .unwrap();
    assert_eq!(
        mutect2_c2.output.get_index(0).unwrap(),
        "variants/CASE_002.vcf.gz"
    );

    // DAG should be buildable and valid
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 6);
}

/// Test that the multi-case experiment-control example file parses and expands correctly.
#[test]
fn wc01_example_paired_experiment_control_pairs() {
    let toml =
        std::fs::read_to_string("examples/gallery/15_paired_experiment_control_pairs.oxoflow")
            .unwrap();
    let mut config = WorkflowConfig::parse(&toml).unwrap();

    assert_eq!(config.workflow.name, "multi-case-experiment-control");
    assert_eq!(config.pairs.len(), 2);

    // Before expansion the template rules use {experiment}/{control} placeholders
    let template_rule_count = config.rules.len();
    assert!(template_rule_count > 0);

    config.expand_wildcards().unwrap();

    // Every template rule should expand into 2 instances (one per pair)
    assert_eq!(config.rules.len(), template_rule_count * 2);

    // DAG construction must succeed
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert!(!order.is_empty());

    // Both pairs should have a clinical_report step
    assert!(order.iter().any(|n| n == "clinical_report_CASE_001"));
    assert!(order.iter().any(|n| n == "clinical_report_CASE_002"));
}

/// Test that rules without {experiment}/{control} wildcards are unaffected by expansion.
#[test]
fn wc01_non_wildcard_rules_unchanged() {
    let toml = r#"
        [workflow]
        name = "wc01-no-wildcard"

        [[pairs]]
        pair_id = "P1"
        experiment = "E1"
        control    = "C1"

        [[rules]]
        name   = "setup"
        output = ["setup.done"]
        shell  = "mkdir -p results && touch setup.done"

        [[rules]]
        name   = "align_experiment"
        input  = ["raw/{experiment}.fq"]
        output = ["aligned/{experiment}.bam"]
        shell  = "bwa mem ref.fa {input[0]} > {output[0]}"
    "#;

    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();

    // setup rule should remain as-is
    assert_eq!(config.rules.iter().filter(|r| r.name == "setup").count(), 1);
    // align_experiment should be expanded
    assert!(config.rules.iter().any(|r| r.name == "align_experiment_P1"));
}

// ============================================================================
// WC-02: Multi-Sample Group Tests
// ============================================================================

/// Test that [[sample_groups]] parse correctly and expand_wildcards produces
/// one rule instance per (group, sample) combination.
#[test]
fn wc02_sample_groups_expand_correctly() {
    let toml = r#"
        [workflow]
        name = "wc02-test"

        [[sample_groups]]
        name    = "control"
        samples = ["CTRL_001", "CTRL_002"]

        [[sample_groups]]
        name    = "case"
        samples = ["CASE_001"]

        [[rules]]
        name   = "qc"
        input  = ["raw/{sample}_R1.fq.gz"]
        output = ["qc/{sample}_fastqc.html"]
        shell  = "fastqc {input[0]} -o qc/"

        [[rules]]
        name   = "align"
        input  = ["raw/{sample}_R1.fq.gz"]
        output = ["aligned/{sample}.bam"]
        shell  = "bwa mem ref.fa {input[0]} > {output[0]}"
    "#;

    let mut config = WorkflowConfig::parse(toml).unwrap();
    assert_eq!(config.sample_groups.len(), 2);
    assert_eq!(config.rules.len(), 2);

    config.expand_wildcards().unwrap();

    // 2 rules × 3 total samples (2 control + 1 case) = 6 rules
    assert_eq!(config.rules.len(), 6);

    assert!(config.rules.iter().any(|r| r.name == "qc_control_CTRL_001"));
    assert!(config.rules.iter().any(|r| r.name == "qc_control_CTRL_002"));
    assert!(config.rules.iter().any(|r| r.name == "qc_case_CASE_001"));
    assert!(
        config
            .rules
            .iter()
            .any(|r| r.name == "align_control_CTRL_001")
    );
    assert!(config.rules.iter().any(|r| r.name == "align_case_CASE_001"));

    // File patterns should be resolved
    let qc_c001 = config
        .rules
        .iter()
        .find(|r| r.name == "qc_control_CTRL_001")
        .unwrap();
    assert_eq!(qc_c001.input.get_index(0).unwrap(), "raw/CTRL_001_R1.fq.gz");
    assert_eq!(
        qc_c001.output.get_index(0).unwrap(),
        "qc/CTRL_001_fastqc.html"
    );

    // DAG must be valid
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();
}

/// Test the cohort analysis example file.
#[test]
fn wc02_example_cohort_analysis() {
    let toml = std::fs::read_to_string("examples/gallery/12_cohort_analysis.oxoflow").unwrap();
    let mut config = WorkflowConfig::parse(&toml).unwrap();

    assert_eq!(config.workflow.name, "cohort-analysis");
    assert_eq!(config.sample_groups.len(), 2);

    // Count rules before expansion (4 wildcard + 1 non-wildcard)
    let wildcard_rule_count: usize = config
        .rules
        .iter()
        .filter(|r| {
            r.input.iter().any(|p| p.contains("{sample}"))
                || r.output.iter().any(|p| p.contains("{sample}"))
        })
        .count();
    let non_wildcard_rule_count = config.rules.len() - wildcard_rule_count;

    config.expand_wildcards().unwrap();

    // Total samples: 3 control + 2 case = 5
    let total_samples = 5_usize;

    // After expansion:
    //   wildcard rules expanded per sample + non-wildcard rules run once
    let expected = wildcard_rule_count * total_samples + non_wildcard_rule_count;
    assert_eq!(config.rules.len(), expected);

    // DAG should be valid
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();
}

// ============================================================================
// WF-01: `when` Conditional Execution Tests
// ============================================================================

/// Test that the conditional workflow example parses correctly.
#[test]
fn wf01_example_conditional_workflow() {
    let toml = std::fs::read_to_string("examples/gallery/11_conditional_workflow.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();

    assert_eq!(config.workflow.name, "conditional-workflow");
    assert!(!config.rules.is_empty());

    // Rules with `when` fields should be present
    let conditional_rules: Vec<_> = config.rules.iter().filter(|r| r.when.is_some()).collect();
    assert!(
        !conditional_rules.is_empty(),
        "expected some conditional rules"
    );

    // DAG builds fine even with conditional rules
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();
}

/// Test evaluate_condition with various expressions through the executor.
#[test]
fn wf01_evaluate_condition_integration() {
    use oxo_flow_core::executor::process::evaluate_condition;

    let mut config = std::collections::HashMap::new();
    config.insert("run_qc".to_string(), toml::Value::Boolean(true));
    config.insert("skip_annotation".to_string(), toml::Value::Boolean(false));
    config.insert("min_coverage".to_string(), toml::Value::Integer(30));
    config.insert("mode".to_string(), toml::Value::String("WGS".to_string()));

    // Simple truthy checks
    assert!(evaluate_condition("config.run_qc", &config));
    assert!(!evaluate_condition("config.skip_annotation", &config));

    // Comparisons
    assert!(evaluate_condition("config.min_coverage >= 30", &config));
    assert!(!evaluate_condition("config.min_coverage > 30", &config));
    assert!(evaluate_condition(r#"config.mode == "WGS""#, &config));
    assert!(!evaluate_condition(r#"config.mode == "WES""#, &config));

    // Logical operators
    assert!(evaluate_condition(
        "config.run_qc && config.min_coverage >= 20",
        &config
    ));
    assert!(evaluate_condition(
        "config.skip_annotation || config.run_qc",
        &config
    ));
    assert!(!evaluate_condition(
        "config.skip_annotation && config.run_qc",
        &config
    ));

    // Negation
    assert!(!evaluate_condition("!config.run_qc", &config));
    assert!(evaluate_condition("!config.skip_annotation", &config));

    // Complex
    assert!(evaluate_condition(
        r#"config.run_qc && config.mode == "WGS" && config.min_coverage >= 20"#,
        &config
    ));
}

// ============================================================================
// Gallery 09: Single-Cell RNA-seq
// ============================================================================

#[test]
fn gallery_09_single_cell_rnaseq() {
    let toml = std::fs::read_to_string("examples/gallery/09_single_cell_rnaseq.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();
    assert_eq!(config.workflow.name, "sc-rnaseq-pipeline");
    assert!(!config.rules.is_empty());

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert!(!order.is_empty());
}

// ============================================================================
// DAG structural tests
// ============================================================================

/// Test that a cycle in the dependency graph is detected.
#[test]
fn dag_cycle_detection() {
    let toml = r#"
        [workflow]
        name = "cycle-test"

        [[rules]]
        name = "rule_a"
        input = ["b.txt"]
        output = ["a.txt"]
        shell = "echo a"

        [[rules]]
        name = "rule_b"
        input = ["a.txt"]
        output = ["b.txt"]
        shell = "echo b"
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    let result = WorkflowDag::from_rules(&config.rules);
    // Should fail to build because of a cycle
    assert!(result.is_err(), "cycle should be detected as an error");
}

/// Test diamond dependency pattern: A→B, A→C, B+C→D.
#[test]
fn dag_diamond_dependency_pattern() {
    let toml = r#"
        [workflow]
        name = "diamond"

        [[rules]]
        name = "source"
        output = ["raw.txt"]
        shell = "echo raw"

        [[rules]]
        name = "branch_left"
        input = ["raw.txt"]
        output = ["left.txt"]
        shell = "cat raw.txt > left.txt"

        [[rules]]
        name = "branch_right"
        input = ["raw.txt"]
        output = ["right.txt"]
        shell = "cat raw.txt > right.txt"

        [[rules]]
        name = "merge"
        input = ["left.txt", "right.txt"]
        output = ["merged.txt"]
        shell = "cat left.txt right.txt > merged.txt"
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 4);
    // source must be first, merge must be last
    assert_eq!(order[0], "source");
    assert_eq!(order[3], "merge");

    // Both branches must appear before merge
    let left_pos = order.iter().position(|r| r == "branch_left").unwrap();
    let right_pos = order.iter().position(|r| r == "branch_right").unwrap();
    let merge_pos = order.iter().position(|r| r == "merge").unwrap();
    assert!(left_pos < merge_pos);
    assert!(right_pos < merge_pos);
}

/// Test a wide fan-out then fan-in (scatter/gather) pattern.
#[test]
fn dag_scatter_gather_pattern() {
    let toml = r#"
        [workflow]
        name = "scatter-gather"

        [[rules]]
        name = "scatter"
        output = ["shard1.txt", "shard2.txt", "shard3.txt"]
        shell = "echo shard1 > shard1.txt && echo shard2 > shard2.txt && echo shard3 > shard3.txt"

        [[rules]]
        name = "process_shard1"
        input = ["shard1.txt"]
        output = ["proc1.txt"]
        shell = "cat shard1.txt > proc1.txt"

        [[rules]]
        name = "process_shard2"
        input = ["shard2.txt"]
        output = ["proc2.txt"]
        shell = "cat shard2.txt > proc2.txt"

        [[rules]]
        name = "process_shard3"
        input = ["shard3.txt"]
        output = ["proc3.txt"]
        shell = "cat shard3.txt > proc3.txt"

        [[rules]]
        name = "gather"
        input = ["proc1.txt", "proc2.txt", "proc3.txt"]
        output = ["final.txt"]
        shell = "cat proc1.txt proc2.txt proc3.txt > final.txt"
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 5);

    // Verify parallel groups: scatter → 3 processors → gather
    let groups = dag.parallel_groups().unwrap();
    assert!(groups.len() >= 3);
    // scatter is alone in the first group
    assert_eq!(groups[0], vec!["scatter".to_string()]);
    // gather is alone in the last group
    assert_eq!(groups[groups.len() - 1], vec!["gather".to_string()]);
}

/// Test a complex multi-level bioinformatics-like pipeline.
#[test]
fn dag_complex_bioinformatics_pipeline() {
    let toml = r#"
        [workflow]
        name = "complex-bio-pipeline"
        description = "Multi-omics-like pipeline DAG"

        [[rules]]
        name = "qc_sample_a"
        output = ["qc/a.txt"]
        shell = "echo qc_a > qc/a.txt"
        threads = 4

        [[rules]]
        name = "qc_sample_b"
        output = ["qc/b.txt"]
        shell = "echo qc_b > qc/b.txt"
        threads = 4

        [[rules]]
        name = "align_sample_a"
        input = ["qc/a.txt"]
        output = ["aligned/a.bam"]
        shell = "cat qc/a.txt > aligned/a.bam"
        threads = 8

        [[rules]]
        name = "align_sample_b"
        input = ["qc/b.txt"]
        output = ["aligned/b.bam"]
        shell = "cat qc/b.txt > aligned/b.bam"
        threads = 8

        [[rules]]
        name = "call_variants_a"
        input = ["aligned/a.bam"]
        output = ["variants/a.vcf"]
        shell = "cat aligned/a.bam > variants/a.vcf"
        threads = 2

        [[rules]]
        name = "call_variants_b"
        input = ["aligned/b.bam"]
        output = ["variants/b.vcf"]
        shell = "cat aligned/b.bam > variants/b.vcf"
        threads = 2

        [[rules]]
        name = "merge_variants"
        input = ["variants/a.vcf", "variants/b.vcf"]
        output = ["merged.vcf"]
        shell = "cat variants/a.vcf variants/b.vcf > merged.vcf"

        [[rules]]
        name = "annotate"
        input = ["merged.vcf"]
        output = ["annotated.vcf"]
        shell = "cat merged.vcf > annotated.vcf"

        [[rules]]
        name = "report"
        input = ["annotated.vcf"]
        output = ["report.html"]
        shell = "echo '<html>' > report.html && cat annotated.vcf >> report.html"
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    assert_eq!(config.rules.len(), 9);

    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    dag.validate().unwrap();

    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 9);
    assert_eq!(order.last().unwrap(), "report");

    let groups = dag.parallel_groups().unwrap();
    // Level 0: qc_sample_a, qc_sample_b
    // Level 1: align_sample_a, align_sample_b
    // Level 2: call_variants_a, call_variants_b
    // Level 3: merge_variants
    // Level 4: annotate
    // Level 5: report
    assert!(groups.len() >= 5);
    assert_eq!(groups[0].len(), 2); // two QC rules in parallel
}

/// Test execution order for specific targets.
#[test]
fn dag_execution_order_for_targets() {
    let toml = r#"
        [workflow]
        name = "target-test"

        [[rules]]
        name = "step_a"
        output = ["a.txt"]
        shell = "echo a"

        [[rules]]
        name = "step_b"
        input = ["a.txt"]
        output = ["b.txt"]
        shell = "echo b"

        [[rules]]
        name = "step_c"
        input = ["b.txt"]
        output = ["c.txt"]
        shell = "echo c"

        [[rules]]
        name = "step_d"
        input = ["a.txt"]
        output = ["d.txt"]
        shell = "echo d"
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();

    // Target step_b: should only need step_a and step_b
    let targets = vec!["step_b"];
    let order = dag.execution_order_for_targets(&targets).unwrap();
    assert_eq!(order.len(), 2);
    assert!(order.contains(&"step_a".to_string()));
    assert!(order.contains(&"step_b".to_string()));
    assert!(!order.contains(&"step_c".to_string()));
    assert!(!order.contains(&"step_d".to_string()));
}

// ============================================================================
// Format, lint, and validate diagnostic tests
// ============================================================================

/// Test that format_workflow produces canonical TOML that can be re-parsed.
#[test]
fn format_workflow_roundtrip() {
    use oxo_flow_core::format::format_workflow;

    let toml =
        std::fs::read_to_string("examples/gallery/06_rnaseq_quantification.oxoflow").unwrap();
    let config = WorkflowConfig::parse(&toml).unwrap();

    // Format the workflow
    let formatted = format_workflow(&config);

    // Re-parse the formatted output
    let config2 = WorkflowConfig::parse(&formatted).unwrap();
    assert_eq!(config.workflow.name, config2.workflow.name);
    assert_eq!(config.rules.len(), config2.rules.len());
}

/// Test that validate_format catches a rule that references an undefined config variable.
#[test]
fn validate_format_detects_missing_output() {
    use oxo_flow_core::format::validate_format;

    // E005: Shell command references an undefined config variable
    let toml = r#"
        [workflow]
        name = "undefined-config-var-test"

        [config]
        defined_var = "hello"

        [[rules]]
        name = "bad_rule"
        output = ["output.txt"]
        shell = "echo {config.defined_var} {config.undefined_var} > output.txt"
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);

    // Should report an error about undefined config variable
    assert!(
        result.has_errors(),
        "expected at least one error diagnostic for undefined config variable reference"
    );
    assert!(
        result.diagnostics.iter().any(|d| d.code == "E005"),
        "expected E005 for undefined config variable, got: {:?}",
        result
            .diagnostics
            .iter()
            .map(|d| &d.code)
            .collect::<Vec<_>>()
    );
}

/// Test that lint detects a missing description on a shell rule.
#[test]
fn lint_detects_missing_description_warning() {
    use oxo_flow_core::format::lint_format;

    let toml = r#"
        [workflow]
        name = "lint-test"

        [[rules]]
        name = "no_description_rule"
        output = ["out.txt"]
        shell = "echo hello > out.txt"
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);

    // Lint should find at least one warning (no description)
    assert!(
        !diagnostics.is_empty(),
        "expected lint warnings for undescribed rule"
    );
}

/// Test that diff_workflows identifies added/removed rules correctly.
#[test]
fn diff_workflows_identifies_changes() {
    use oxo_flow_core::format::diff_workflows;

    let toml_a = r#"
        [workflow]
        name = "pipeline-v1"
        version = "1.0.0"

        [[rules]]
        name = "step_a"
        output = ["a.txt"]
        shell = "echo a"
    "#;

    let toml_b = r#"
        [workflow]
        name = "pipeline-v2"
        version = "2.0.0"

        [[rules]]
        name = "step_a"
        output = ["a.txt"]
        shell = "echo a"

        [[rules]]
        name = "step_b"
        input = ["a.txt"]
        output = ["b.txt"]
        shell = "echo b"
    "#;

    let config_a = WorkflowConfig::parse(toml_a).unwrap();
    let config_b = WorkflowConfig::parse(toml_b).unwrap();

    let diffs = diff_workflows(&config_a, &config_b);
    assert!(
        !diffs.is_empty(),
        "workflows with different rules should have diffs"
    );

    // Should detect version and rule count differences
    let categories: Vec<&str> = diffs.iter().map(|d| d.category.as_str()).collect();
    assert!(
        categories.iter().any(|c| {
            *c == "version"
                || *c == "rule_added"
                || *c == "name"
                || *c == "rules"
                || *c == "metadata"
        }),
        "expected to detect metadata or rule differences, got: {:?}",
        categories
    );
}

// ============================================================================
// Checkpoint state tests
// ============================================================================

/// Test CheckpointState serialization/deserialization roundtrip.
#[test]
fn checkpoint_state_json_roundtrip() {
    use oxo_flow_core::executor::{BenchmarkRecord, CheckpointState};

    let mut state = CheckpointState::new();
    state.mark_completed(
        "align_sample",
        BenchmarkRecord {
            rule: "align_sample".to_string(),
            wall_time_secs: 42.5,
            max_memory_mb: Some(1024),
            memory_limit_mb: None,
            retries: 0,
            cpu_seconds: Some(38.0),
            recorded_as: None,
        },
    );
    state.mark_failed("call_variants");

    let json = state.to_json().unwrap();
    let restored = CheckpointState::from_json(&json).unwrap();

    assert!(restored.is_completed("align_sample"));
    assert!(!restored.is_completed("call_variants"));
    assert!(restored.failed_rules.contains("call_variants"));
    assert!(
        restored.benchmarks.contains_key("align_sample"),
        "benchmark should be preserved"
    );
    assert!(
        (restored.benchmarks["align_sample"].wall_time_secs - 42.5).abs() < f64::EPSILON * 1000.0
    );
}

/// Test CheckpointState file save and load.
#[test]
fn checkpoint_state_file_persistence() {
    use oxo_flow_core::executor::{BenchmarkRecord, CheckpointState};

    let dir = tempfile::tempdir().unwrap();
    let checkpoint_path = CheckpointState::default_path(dir.path());

    let mut state = CheckpointState::new();
    state.mark_completed(
        "qc_step",
        BenchmarkRecord {
            rule: "qc_step".to_string(),
            wall_time_secs: 5.0,
            max_memory_mb: Some(512),
            memory_limit_mb: None,
            retries: 0,
            cpu_seconds: Some(4.2),
            recorded_as: None,
        },
    );
    state.mark_completed(
        "align_step",
        BenchmarkRecord {
            rule: "align_step".to_string(),
            wall_time_secs: 120.3,
            max_memory_mb: Some(4096),
            memory_limit_mb: None,
            retries: 0,
            cpu_seconds: Some(115.0),
            recorded_as: None,
        },
    );

    // Save to file
    std::fs::create_dir_all(checkpoint_path.parent().unwrap()).unwrap();
    state.save_to_file(&checkpoint_path).unwrap();
    assert!(checkpoint_path.exists());

    // Load from file
    let loaded = CheckpointState::load_from_file(&checkpoint_path).unwrap();
    assert!(loaded.is_completed("qc_step"));
    assert!(loaded.is_completed("align_step"));
    assert!(!loaded.should_skip("nonexistent_step"));
    assert_eq!(loaded.completed_rules.len(), 2);
}

/// Test that should_skip returns correct values.
#[test]
fn checkpoint_should_skip_logic() {
    use oxo_flow_core::executor::{BenchmarkRecord, CheckpointState};

    let mut state = CheckpointState::new();
    state.mark_completed(
        "done_rule",
        BenchmarkRecord {
            rule: "done_rule".to_string(),
            wall_time_secs: 1.0,
            max_memory_mb: None,
            memory_limit_mb: None,
            retries: 0,
            cpu_seconds: Some(0.9),
            recorded_as: None,
        },
    );
    state.mark_failed("failed_rule");

    assert!(state.should_skip("done_rule"));
    assert!(!state.should_skip("failed_rule"));
    assert!(!state.should_skip("pending_rule"));
}

/// Test Prometheus metrics generation from checkpoint state.
#[test]
fn checkpoint_prometheus_metrics() {
    use oxo_flow_core::executor::{BenchmarkRecord, CheckpointState};

    let mut state = CheckpointState::new();
    state.mark_completed(
        "step1",
        BenchmarkRecord {
            rule: "step1".to_string(),
            wall_time_secs: 10.0,
            max_memory_mb: None,
            memory_limit_mb: None,
            retries: 0,
            cpu_seconds: None,
            recorded_as: None,
        },
    );
    state.mark_failed("step2");

    let metrics = state.to_prometheus_metrics();
    assert!(metrics.contains("oxo_flow_rules_completed_total 1"));
    assert!(metrics.contains("oxo_flow_rules_failed_total 1"));
    assert!(metrics.contains("oxo_flow_rule_duration_seconds{rule=\"step1\"}"));
}

// ============================================================================
// Execution support utilities
// ============================================================================

/// Test render_shell_command substitutes rule inputs/outputs and wildcards.
#[test]
fn render_shell_command_substitution() {
    use oxo_flow_core::executor::process::render_shell_command;
    use oxo_flow_core::rule::Rule;
    use std::collections::HashMap;

    let rule = Rule {
        name: "align".to_string(),
        input: vec!["raw/sample_R1.fastq.gz".to_string()].into(),
        output: vec!["aligned/sample.bam".to_string()].into(),
        shell: Some("bwa mem {config.reference} {input[0]} > {output[0]}".to_string()),
        ..Default::default()
    };

    let mut wildcards = HashMap::new();
    wildcards.insert("config.reference".to_string(), "/ref/hg38.fa".to_string());

    let rendered = render_shell_command(
        rule.shell.as_ref().unwrap(),
        &rule,
        &wildcards,
        oxo_flow_core::scheduler::ResourceLimits {
            threads: 4,
            memory_mb: 8192,
        },
    );
    assert!(rendered.contains("raw/sample_R1.fastq.gz"));
    assert!(rendered.contains("aligned/sample.bam"));
    assert!(rendered.contains("/ref/hg38.fa"));
}

/// `{effective_threads}` / `{effective_memory_mb}` clamp the declared
/// request to the machine so tools can size their own flags (the hardcoded
/// `-Xmx29491M`-class OOMs on small boxes).
#[test]
fn render_shell_command_effective_resource_placeholders() {
    use oxo_flow_core::executor::process::render_shell_command;
    use oxo_flow_core::rule::Rule;
    use std::collections::HashMap;

    let rule = Rule {
        name: "markdup".to_string(),
        input: vec![].into(),
        output: vec!["a.bam".to_string()].into(),
        shell: Some(
            "picard -Xmx{effective_memory_mb}m -XX:ActiveProcessorCount={effective_threads} MarkDuplicates"
                .to_string(),
        ),
        ..Default::default()
    };
    let wildcards = HashMap::new();
    let limits = oxo_flow_core::scheduler::ResourceLimits {
        threads: 4,
        memory_mb: 3723,
    };

    let rendered = render_shell_command(rule.shell.as_ref().unwrap(), &rule, &wildcards, limits);
    // No declared resources: memory falls back to the whole machine,
    // threads to the 1-unset sentinel.
    assert!(rendered.contains("-Xmx3723m"));
    assert!(rendered.contains("ActiveProcessorCount=1"));
    // An over-declared rule clamps to the machine:
    let over = Rule {
        name: "star".to_string(),
        resources: oxo_flow_core::rule::Resources {
            threads: 12,
            memory: Some("72G".to_string()),
            ..Default::default()
        },
        shell: Some(
            "STAR --runThreadN {effective_threads} --limitBAMsortRAM {effective_memory_mb}"
                .to_string(),
        ),
        ..Default::default()
    };
    let rendered_over =
        render_shell_command(over.shell.as_ref().unwrap(), &over, &wildcards, limits);
    assert!(rendered_over.contains("--runThreadN 4"));
    assert!(rendered_over.contains("--limitBAMsortRAM 3723"));

    // Unset resources still produce usable numbers.
    let unset = Rule {
        name: "tool".to_string(),
        shell: Some("run --threads {effective_threads}".to_string()),
        ..Default::default()
    };
    let rendered_unset =
        render_shell_command(unset.shell.as_ref().unwrap(), &unset, &wildcards, limits);
    assert!(rendered_unset.contains("--threads 1"));
}

/// Test sanitize_shell_command detects dangerous patterns.
#[test]
fn sanitize_shell_command_detects_dangerous_patterns() {
    use oxo_flow_core::executor::sanitize_shell_command;

    // Normal bioinformatics command should be clean
    let safe_cmd = "bwa mem ref.fa R1.fastq.gz | samtools sort -o output.bam";
    let warnings = sanitize_shell_command(safe_cmd);
    assert!(
        warnings.is_empty(),
        "normal bioinformatics command should have no warnings"
    );

    // Command substitution should trigger a warning
    let dangerous_cmd = "echo $(cat /etc/passwd)";
    let warnings = sanitize_shell_command(dangerous_cmd);
    assert!(
        !warnings.is_empty(),
        "command substitution should be flagged"
    );
}

// ============================================================================
// Execution events
// ============================================================================

/// Test that ExecutionEvent serializes to valid JSON log format.
#[test]
fn execution_event_json_log_format() {
    use oxo_flow_core::executor::{ExecutionEvent, JobStatus};

    let event = ExecutionEvent::WorkflowStarted {
        workflow_name: "test-pipeline".to_string(),
        total_rules: 5,
    };
    let log = event.to_json_log();
    assert!(log.contains("\"event\":\"workflow_started\""));
    assert!(log.contains("\"workflow\":\"test-pipeline\""));
    assert!(log.contains("\"total_rules\":5"));
    assert!(log.contains("\"timestamp\":"));
    // Should be parseable JSON
    let parsed: serde_json::Value = serde_json::from_str(&log).unwrap();
    assert_eq!(parsed["event"], "workflow_started");

    let rule_event = ExecutionEvent::RuleCompleted {
        rule: "align_reads".to_string(),
        status: JobStatus::Success,
        duration_ms: 12500,
    };
    let log2 = rule_event.to_json_log();
    assert!(log2.contains("\"event\":\"rule_completed\""));
    assert!(log2.contains("align_reads"));
    assert!(log2.contains("success"));
}

/// Issue #1463 F5: the disk-pressure hold is a structured event so a JSON
/// monitor can see a stalled run. The shape carries the measured free space,
/// the configured floor, and the in-flight count.
#[test]
fn dispatch_held_event_json_log_format() {
    use oxo_flow_core::executor::ExecutionEvent;

    let event = ExecutionEvent::DispatchHeld {
        reason: "disk_pressure".to_string(),
        free_mb: 230_353,
        threshold_mb: 512_000,
        in_flight: 0,
    };
    assert_eq!(event.event_type(), "dispatch_held");
    let log = event.to_json_log();
    let parsed: serde_json::Value = serde_json::from_str(&log).unwrap();
    assert_eq!(parsed["event"], "dispatch_held");
    assert_eq!(parsed["reason"], "disk_pressure");
    assert_eq!(parsed["free_mb"], 230_353);
    assert_eq!(parsed["threshold_mb"], 512_000);
    assert_eq!(parsed["in_flight"], 0);
    assert!(parsed["timestamp"].as_str().is_some());
}

/// Test that event_type returns the correct name.
#[test]
fn execution_event_type_names() {
    use oxo_flow_core::executor::{ExecutionEvent, JobStatus};

    assert_eq!(
        ExecutionEvent::WorkflowStarted {
            workflow_name: "x".to_string(),
            total_rules: 1
        }
        .event_type(),
        "workflow_started"
    );
    assert_eq!(
        ExecutionEvent::RuleStarted {
            rule: "r".to_string(),
            command: None
        }
        .event_type(),
        "rule_started"
    );
    assert_eq!(
        ExecutionEvent::RuleSkipped {
            rule: "r".to_string(),
            reason: "already up-to-date".to_string()
        }
        .event_type(),
        "rule_skipped"
    );
    assert_eq!(
        ExecutionEvent::RuleCompleted {
            rule: "r".to_string(),
            status: JobStatus::Success,
            duration_ms: 0
        }
        .event_type(),
        "rule_completed"
    );
}

// ============================================================================
// Rule / config API tests
// ============================================================================

/// Test that Rule::effective_threads returns its own threads when set.
#[test]
fn rule_effective_threads_uses_rule_value() {
    use oxo_flow_core::rule::Rule;

    let rule = Rule {
        name: "test".to_string(),
        ..Default::default()
    };
    // Default rule has no threads set — effective_threads should return 1
    assert_eq!(rule.effective_threads(), 1);
}

/// Test that apply_defaults propagates default memory to rules without memory.
#[test]
fn apply_defaults_memory_propagation() {
    let toml = r#"
        [workflow]
        name = "defaults-memory"

        [defaults]
        threads = 8
        memory = "16G"

        [[rules]]
        name = "rule_no_memory"
        output = ["out1.txt"]
        shell = "echo out1"

        [[rules]]
        name = "rule_with_memory"
        output = ["out2.txt"]
        shell = "echo out2"
        memory = "4G"
    "#;

    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.apply_defaults();

    let r1 = config
        .rules
        .iter()
        .find(|r| r.name == "rule_no_memory")
        .unwrap();
    let r2 = config
        .rules
        .iter()
        .find(|r| r.name == "rule_with_memory")
        .unwrap();

    // rule_no_memory should get default memory
    assert_eq!(r1.effective_memory(), Some("16G"));
    // rule_with_memory should keep its own memory
    assert_eq!(r2.effective_memory(), Some("4G"));
    // both should get default threads
    assert_eq!(r1.effective_threads(), 8);
}

/// Test WorkflowConfig::from_file correctly parses a file on disk.
#[test]
fn workflow_config_from_file() {
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.oxoflow");
    let mut f = std::fs::File::create(&path).unwrap();
    writeln!(
        f,
        r#"
[workflow]
name = "file-parse-test"
version = "0.2.0"

[[rules]]
name = "hello"
output = ["hello.txt"]
shell = "echo hello"
"#
    )
    .unwrap();

    let config = WorkflowConfig::from_file(&path).unwrap();
    assert_eq!(config.workflow.name, "file-parse-test");
    assert_eq!(config.workflow.version, "0.2.0");
    assert_eq!(config.rules.len(), 1);
    assert_eq!(config.rules[0].name, "hello");
}

/// Test that WorkflowConfig::from_file fails on a non-existent path.
#[test]
fn workflow_config_from_nonexistent_file() {
    let result = WorkflowConfig::from_file(std::path::Path::new("/nonexistent/path.oxoflow"));
    assert!(result.is_err());
}

// ============================================================================
// Wildcard utility tests
// ============================================================================

/// Test extract_wildcards identifies all wildcard names in a pattern.
#[test]
fn wildcard_extract_names_from_pattern() {
    use oxo_flow_core::wildcard::extract_wildcards;

    let pattern = "results/{sample}/{chrom}/{sample}_{chrom}.vcf";
    let wildcards = extract_wildcards(pattern);
    // Should extract unique wildcard names
    assert!(wildcards.contains(&"sample".to_string()));
    assert!(wildcards.contains(&"chrom".to_string()));
}

/// Test expand_pattern with concrete wildcard values.
#[test]
fn wildcard_expand_pattern_with_values() {
    use oxo_flow_core::wildcard::expand_pattern;
    use std::collections::HashMap;

    let pattern = "results/{sample}/aligned/{sample}.bam";
    let mut values = HashMap::new();
    values.insert("sample".to_string(), "SAMPLE_01".to_string());

    let expanded = expand_pattern(pattern, &values).unwrap();
    assert_eq!(expanded, "results/SAMPLE_01/aligned/SAMPLE_01.bam");
}

/// Test has_wildcards correctly identifies patterns with and without wildcards.
#[test]
fn wildcard_has_wildcards_detection() {
    use oxo_flow_core::wildcard::has_wildcards;

    assert!(has_wildcards("{sample}_R1.fastq.gz"));
    assert!(has_wildcards("results/{sample}/{chrom}.vcf"));
    assert!(!has_wildcards("results/final.vcf"));
    assert!(!has_wildcards("raw/input.fastq.gz"));
}

/// Test cartesian_product over multiple wildcard dimensions.
#[test]
fn wildcard_cartesian_product() {
    use oxo_flow_core::wildcard::cartesian_product;
    use std::collections::HashMap;

    let mut dims = HashMap::new();
    dims.insert(
        "sample".to_string(),
        vec!["S1".to_string(), "S2".to_string()],
    );
    dims.insert(
        "chrom".to_string(),
        vec!["chr1".to_string(), "chr2".to_string(), "chr3".to_string()],
    );

    let combos = cartesian_product(&dims);
    // 2 samples × 3 chromosomes = 6 combinations
    assert_eq!(combos.len(), 6);
}

// ============================================================================
// Report generation tests
// ============================================================================

/// Test that the report engine handles empty sections gracefully.
#[test]
fn report_empty_workflow_report() {
    use oxo_flow_core::report::Report;

    let report = Report::new("Empty Pipeline Report", "empty-pipeline", "0.1.0");
    // Don't add any sections

    let html = report.to_html();
    assert!(
        html.contains("Empty Pipeline Report")
            || html.contains("empty-pipeline")
            || html.contains("html")
    );

    let json = report.to_json().unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    // JSON should be valid
    assert!(parsed.is_object() || parsed.is_array());
}

// ============================================================================
// Bioinformatics scenario: execute real shell-based workflows
// ============================================================================

/// Test executing a scatter-gather variant calling pipeline using Unix tools.
#[cfg(unix)]
#[tokio::test]
async fn execute_scatter_gather_unix_pipeline() {
    use oxo_flow_core::executor::{ExecutorConfig, LocalExecutor};
    use std::collections::HashMap;

    let dir = tempfile::tempdir().unwrap();
    let workdir = dir.path().to_path_buf();

    // Create simulated chromosome-level "variant files"
    std::fs::write(
        workdir.join("chr1.txt"),
        "variant_chr1_001\nvariant_chr1_002\n",
    )
    .unwrap();
    std::fs::write(workdir.join("chr2.txt"), "variant_chr2_001\n").unwrap();
    std::fs::write(
        workdir.join("chr3.txt"),
        "variant_chr3_001\nvariant_chr3_002\nvariant_chr3_003\n",
    )
    .unwrap();

    let toml = format!(
        r#"
        [workflow]
        name = "scatter-gather-unix"

        [[rules]]
        name = "count_chr1"
        input = ["{d}/chr1.txt"]
        output = ["{d}/count1.txt"]
        shell = "wc -l {d}/chr1.txt > {d}/count1.txt"

        [[rules]]
        name = "count_chr2"
        input = ["{d}/chr2.txt"]
        output = ["{d}/count2.txt"]
        shell = "wc -l {d}/chr2.txt > {d}/count2.txt"

        [[rules]]
        name = "count_chr3"
        input = ["{d}/chr3.txt"]
        output = ["{d}/count3.txt"]
        shell = "wc -l {d}/chr3.txt > {d}/count3.txt"

        [[rules]]
        name = "gather_counts"
        input = ["{d}/count1.txt", "{d}/count2.txt", "{d}/count3.txt"]
        output = ["{d}/total_counts.txt"]
        shell = "cat {d}/count1.txt {d}/count2.txt {d}/count3.txt > {d}/total_counts.txt"
    "#,
        d = workdir.display()
    );

    let config = WorkflowConfig::parse(&toml).unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    let order = dag.execution_order().unwrap();

    let exec_config = ExecutorConfig {
        max_jobs: 3,
        workdir: workdir.clone(),
        skip_env_setup: true,
        ..Default::default()
    };
    let executor = LocalExecutor::new(exec_config);

    let wildcards: HashMap<String, String> = HashMap::new();
    for rule_name in &order {
        let rule = config.get_rule(rule_name).unwrap();
        let record = executor.execute_rule(rule, &wildcards).await.unwrap();
        assert_eq!(
            record.status,
            oxo_flow_core::executor::JobStatus::Success,
            "rule {} should succeed",
            rule_name
        );
    }

    assert!(workdir.join("total_counts.txt").exists());
    let content = std::fs::read_to_string(workdir.join("total_counts.txt")).unwrap();
    assert!(!content.is_empty());
}

/// Test executing a QC → trim → align simulation pipeline.
#[cfg(unix)]
#[tokio::test]
async fn execute_qc_trim_align_simulation() {
    use oxo_flow_core::executor::{ExecutorConfig, LocalExecutor};
    use std::collections::HashMap;

    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();

    // Simulate paired-end FASTQ files
    std::fs::write(
        d.join("sample_R1.fq"),
        "@READ1\nACGTACGT\n+\nIIIIIIII\n@READ2\nTTTTAAAA\n+\nIIIIIIII\n",
    )
    .unwrap();
    std::fs::write(
        d.join("sample_R2.fq"),
        "@READ1\nTGCATGCA\n+\nIIIIIIII\n@READ2\nAAAATTTT\n+\nIIIIIIII\n",
    )
    .unwrap();

    let toml = format!(
        r#"
        [workflow]
        name = "qc-trim-align-sim"
        description = "Simulated QC → trim → align pipeline using Unix tools"

        [[rules]]
        name = "fastqc_r1"
        input = ["{d}/sample_R1.fq"]
        output = ["{d}/qc_r1.txt"]
        shell = "wc -l {d}/sample_R1.fq > {d}/qc_r1.txt && echo 'QC_PASS' >> {d}/qc_r1.txt"
        threads = 2
        description = "Quality check for R1 reads"

        [[rules]]
        name = "fastqc_r2"
        input = ["{d}/sample_R2.fq"]
        output = ["{d}/qc_r2.txt"]
        shell = "wc -l {d}/sample_R2.fq > {d}/qc_r2.txt && echo 'QC_PASS' >> {d}/qc_r2.txt"
        threads = 2
        description = "Quality check for R2 reads"

        [[rules]]
        name = "trim_reads"
        input = ["{d}/sample_R1.fq", "{d}/sample_R2.fq"]
        output = ["{d}/trimmed_R1.fq", "{d}/trimmed_R2.fq"]
        shell = "grep -A1 '^@' {d}/sample_R1.fq | grep -v '^--' > {d}/trimmed_R1.fq && grep -A1 '^@' {d}/sample_R2.fq | grep -v '^--' > {d}/trimmed_R2.fq"
        threads = 4
        description = "Adapter trimming simulation"

        [[rules]]
        name = "multiqc_summary"
        input = ["{d}/qc_r1.txt", "{d}/qc_r2.txt"]
        output = ["{d}/multiqc_report.txt"]
        shell = "cat {d}/qc_r1.txt {d}/qc_r2.txt > {d}/multiqc_report.txt && echo 'MultiQC Summary Complete' >> {d}/multiqc_report.txt"
        description = "Aggregate QC report"
    "#,
        d = d.display()
    );

    let config = WorkflowConfig::parse(&toml).unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    let order = dag.execution_order().unwrap();
    assert_eq!(order.len(), 4);

    let exec_config = ExecutorConfig {
        max_jobs: 2,
        workdir: d.to_path_buf(),
        skip_env_setup: true,
        ..Default::default()
    };
    let executor = LocalExecutor::new(exec_config);
    let wildcards: HashMap<String, String> = HashMap::new();

    for rule_name in &order {
        let rule = config.get_rule(rule_name).unwrap();
        let record = executor.execute_rule(rule, &wildcards).await.unwrap();
        assert_eq!(
            record.status,
            oxo_flow_core::executor::JobStatus::Success,
            "rule {} should succeed",
            rule_name
        );
    }

    let report = std::fs::read_to_string(d.join("multiqc_report.txt")).unwrap();
    assert!(report.contains("QC_PASS"));
    assert!(report.contains("MultiQC Summary Complete"));
}

// ---------------------------------------------------------------------------
// [[include]] end-to-end tests
// ---------------------------------------------------------------------------

#[test]
fn include_resolves_sub_workflow_rules() {
    let d = tempfile::tempdir().unwrap();

    std::fs::write(
        d.path().join("qc_rules.oxoflow"),
        r#"
[workflow]
name = "qc-sub"
version = "1.0"

[[rules]]
name = "fastqc"
output = ["qc_output.html"]
shell = "echo 'QC done' > {output[0]}"

[[rules]]
name = "multiqc"
input = ["qc_output.html"]
output = ["multiqc_report.html"]
shell = "cat {input[0]} > {output[0]}"
"#,
    )
    .unwrap();

    std::fs::write(
        d.path().join("main.oxoflow"),
        r#"
[workflow]
name = "main-pipeline"
version = "1.0"

[[include]]
path = "qc_rules.oxoflow"
namespace = "qc"

[[include]]
path = "qc_rules.oxoflow"
namespace = "post"

[[rules]]
name = "final_report"
input = ["qc_multiqc_report.html", "post_multiqc_report.html"]
output = ["final.html"]
shell = "cat {input} > {output[0]}"
"#,
    )
    .unwrap();

    let config =
        oxo_flow_core::config::WorkflowConfig::from_file(&d.path().join("main.oxoflow")).unwrap();
    assert_eq!(
        config.rules.len(),
        5,
        "2 includes x 2 rules + 1 main rule = 5"
    );
    assert!(config.rules.iter().any(|r| r.name == "qc::fastqc"));
    assert!(config.rules.iter().any(|r| r.name == "post::fastqc"));
    assert!(config.rules.iter().any(|r| r.name == "final_report"));
}

#[test]
fn include_supports_nesting() {
    let d = tempfile::tempdir().unwrap();

    std::fs::write(
        d.path().join("deep.oxoflow"),
        r#"
[workflow]
name = "deep"
version = "1.0"
[[rules]]
name = "deep_task"
output = ["deep_out.txt"]
shell = "echo deep > {output[0]}"
"#,
    )
    .unwrap();

    std::fs::write(
        d.path().join("mid.oxoflow"),
        r#"
[workflow]
name = "mid"
version = "1.0"
[[include]]
path = "deep.oxoflow"
[[rules]]
name = "mid_task"
output = ["mid_out.txt"]
shell = "echo mid > {output[0]}"
"#,
    )
    .unwrap();

    std::fs::write(
        d.path().join("top.oxoflow"),
        r#"
[workflow]
name = "top"
version = "1.0"
[[include]]
path = "mid.oxoflow"
[[rules]]
name = "top_task"
output = ["top_out.txt"]
shell = "echo top > {output[0]}"
"#,
    )
    .unwrap();

    let config =
        oxo_flow_core::config::WorkflowConfig::from_file(&d.path().join("top.oxoflow")).unwrap();
    assert_eq!(config.rules.len(), 3, "top + mid + deep = 3 rules");
    assert!(config.rules.iter().any(|r| r.name == "deep_task"));
    assert!(config.rules.iter().any(|r| r.name == "mid_task"));
    assert!(config.rules.iter().any(|r| r.name == "top_task"));
}

#[test]
fn include_namespace_depends_on() {
    let d = tempfile::tempdir().unwrap();

    std::fs::write(
        d.path().join("base.oxoflow"),
        r#"
[workflow]
name = "base"
version = "1.0"
[[rules]]
name = "setup"
output = ["setup.txt"]
shell = "echo setup > {output[0]}"
"#,
    )
    .unwrap();

    std::fs::write(
        d.path().join("consumer.oxoflow"),
        r#"
[workflow]
name = "consumer"
version = "1.0"
[[include]]
path = "base.oxoflow"
namespace = "pre"
[[rules]]
name = "process"
input = ["pre_setup.txt"]
output = ["process.txt"]
shell = "cat {input[0]} > {output[0]}"
depends_on = ["pre::setup"]
"#,
    )
    .unwrap();

    let config =
        oxo_flow_core::config::WorkflowConfig::from_file(&d.path().join("consumer.oxoflow"))
            .unwrap();
    assert!(config.rules.iter().any(|r| r.name == "pre::setup"));
    let process = config.rules.iter().find(|r| r.name == "process").unwrap();
    assert_eq!(process.depends_on, vec!["pre::setup"]);
}
// ---------------------------------------------------------------------------
// Transform operator tests
// ---------------------------------------------------------------------------

#[test]
fn transform_split_is_parsed() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("tf.oxoflow"),
        "[workflow]\nname = \"tf\"\nversion = \"1.0\"\n\n[[rules]]\nname = \"chunked\"\noutput = [\"parts/chunk.txt\"]\nshell = \"echo chunk > {output[0]}\"\n\n[rules.transform.split]\nby = \"chunk\"\nn = \"3\"\n\n[rules.transform]\nmap = \"echo chunk_{_index} > {output[0]}\"\n",
    )
    .unwrap();

    let config =
        oxo_flow_core::config::WorkflowConfig::from_file(&d.path().join("tf.oxoflow")).unwrap();
    let rule = &config.rules[0];
    // Transform is parsed during from_file and consumed by expand_wildcards;
    // before expansion the rule must parse with its name intact.
    assert_eq!(rule.name, "chunked");
}

#[test]
fn transform_combine_is_parsed() {
    // Verify transform operator example parses correctly
    let config = oxo_flow_core::config::WorkflowConfig::from_file(&std::path::PathBuf::from(
        "examples/gallery/10_transform_operator.oxoflow",
    ))
    .unwrap();
    assert!(!config.rules.is_empty());
    // The gallery example has transform rules
    assert!(
        config
            .rules
            .iter()
            .any(|r| r.name == "variant_calling" || r.name == "parallel_qc")
    );
}

// ---------------------------------------------------------------------------
// input_function tests
// ---------------------------------------------------------------------------

#[test]
fn input_function_is_parsed() {
    let toml = r#"
[workflow]
name = "input-func-test"
version = "1.0"

[[rules]]
name = "dynamic_input"
input_function = "get_sample_files"
output = ["results/out.txt"]
shell = "process {input[0]} > {output[0]}"
"#;
    let config = oxo_flow_core::config::WorkflowConfig::parse(toml).unwrap();
    let rule = &config.rules[0];
    assert_eq!(rule.input_function.as_deref(), Some("get_sample_files"));
    assert!(
        rule.input.is_empty(),
        "input_function replaces static input"
    );
}

#[test]
fn input_function_with_static_input() {
    let toml = r#"
[workflow]
name = "mixed-input-test"
version = "1.0"

[[rules]]
name = "mixed"
input_function = "discover_reads"
input = ["static_file.txt"]
output = ["out.txt"]
shell = "process {input} > {output[0]}"
"#;
    let config = oxo_flow_core::config::WorkflowConfig::parse(toml).unwrap();
    let rule = &config.rules[0];
    assert_eq!(rule.input_function.as_deref(), Some("discover_reads"));
    assert!(
        !rule.input.is_empty(),
        "static input coexists with input_function"
    );
}

#[test]
fn input_function_via_rule_builder() {
    use oxo_flow_core::rule::RuleBuilder;
    let mut rule = RuleBuilder::new("dynamic")
        .input_function("find_fastq_pairs")
        .build();
    rule.output = vec!["result.txt".to_string()].into();
    assert_eq!(rule.input_function.as_deref(), Some("find_fastq_pairs"));
}

// ── Issue #1017: --from-rule downstream-closure semantics ────────────────

/// 4-node chain A → B → C → D: `--from-rule B` must identify C and D as the
/// transitive-dependent closure, and `invalidate_closure` must clear their
/// checkpoint records so they re-execute even when their outputs exist.
#[test]
fn from_rule_closure_invalidates_downstream_checkpoints() {
    use oxo_flow_core::executor::checkpoint::{BenchmarkRecord, CheckpointState};

    let toml = r#"
        [workflow]
        name = "from-rule-test"

        [[rules]]
        name = "a"
        output = ["a.txt"]
        shell = "echo a > a.txt"

        [[rules]]
        name = "b"
        input = ["a.txt"]
        output = ["b.txt"]
        shell = "echo b > b.txt"

        [[rules]]
        name = "c"
        input = ["b.txt"]
        output = ["c.txt"]
        shell = "echo c > c.txt"

        [[rules]]
        name = "d"
        input = ["c.txt"]
        output = ["d.txt"]
        shell = "echo d > d.txt"
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();

    // transitive_dependents("b") = ["c", "d"] in topological order.
    let closure = dag.transitive_dependents("b").unwrap();
    assert_eq!(closure, vec!["c".to_string(), "d".to_string()]);

    // Simulate a completed checkpoint: all four rules ran.
    let mut ck = CheckpointState::new();
    for rule in &["a", "b", "c", "d"] {
        ck.mark_completed(
            rule,
            BenchmarkRecord {
                rule: rule.to_string(),
                wall_time_secs: 0.1,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
    }

    // The freshness gate would skip all four rules at this point.
    assert!(ck.should_skip("a"));
    assert!(ck.should_skip("b"));
    assert!(ck.should_skip("c"));
    assert!(ck.should_skip("d"));

    // --from-rule b: invalidate the downstream closure.
    ck.invalidate_closure(&closure);

    // a stays completed; b is re-executed because the CLI closure passed to
    // invalidate_closure INCLUDES the from-rule itself (see
    // from_rule_cli_wiring_reexecutes_downstream_closure), which also keeps
    // the scheduler's completed-rule pre-skip from marking b done.
    assert!(ck.should_skip("a"));
    // c and d are invalidated: the freshness gate must re-execute them.
    assert!(!ck.should_skip("c"));
    assert!(!ck.should_skip("d"));
}

/// No-change steady state: when `--from-rule` names a leaf, the closure is
/// empty and the checkpoint is untouched.
#[test]
fn from_rule_leaf_node_no_invalidation() {
    use oxo_flow_core::executor::checkpoint::{BenchmarkRecord, CheckpointState};

    let toml = r#"
        [workflow]
        name = "from-rule-leaf"

        [[rules]]
        name = "x"
        output = ["x.txt"]
        shell = "echo x > x.txt"

        [[rules]]
        name = "y"
        input = ["x.txt"]
        output = ["y.txt"]
        shell = "echo y > y.txt"
    "#;

    let config = WorkflowConfig::parse(toml).unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();

    let closure = dag.transitive_dependents("y").unwrap();
    assert!(
        closure.is_empty(),
        "leaf node has no downstream: {closure:?}"
    );

    let mut ck = CheckpointState::new();
    ck.mark_completed(
        "x",
        BenchmarkRecord {
            rule: "x".to_string(),
            wall_time_secs: 0.1,
            max_memory_mb: None,
            memory_limit_mb: None,
            cpu_seconds: None,
            retries: 0,
            recorded_as: None,
        },
    );
    ck.invalidate_closure(&closure);
    assert!(ck.should_skip("x"));
}

/// End-to-end wiring test (mirrors the tx-ubuntu repro that caught the
/// first #1017 cut): a full CLI run completes all four rules, then
/// `run --from-rule b` must (a) print the downstream invalidation note,
/// (b) place b/c/d in the execution order — not just b's upstream, (c)
/// actually re-execute all three, and (d) leave `a` skipped. The first
/// cut extended only b's UPSTREAM closure through the target slot, so
/// the run printed "invalidated … will re-execute" while skipping c and
/// d entirely.
///
/// Re-execution is proven by a side-effect log (`exec.log`, one appended
/// line per rule execution) rather than `checkpoint.rule_runs`: that
/// ledger holds exactly one record per rule and `invalidate_closure`
/// deletes the closure's entries outright, so it cannot count history.
#[test]
fn from_rule_cli_wiring_reexecutes_downstream_closure() {
    #[path = "common/mod.rs"]
    mod common;
    use common::workspace_bin;

    let dir = tempfile::tempdir().unwrap();
    let toml = r#"
        [workflow]
        name = "from-rule-wiring"

        [[rules]]
        name = "a"
        output = ["a.txt"]
        shell = "echo a >> exec.log; echo a > {output[0]}"

        [[rules]]
        name = "b"
        input = ["a.txt"]
        output = ["b.txt"]
        shell = "echo b >> exec.log; echo b > {output[0]}"

        [[rules]]
        name = "c"
        input = ["b.txt"]
        output = ["c.txt"]
        shell = "echo c >> exec.log; echo c > {output[0]}"

        [[rules]]
        name = "d"
        input = ["c.txt"]
        output = ["d.txt"]
        shell = "echo d >> exec.log; echo d > {output[0]}"
    "#;
    std::fs::write(dir.path().join("wf.oxoflow"), toml).unwrap();

    let run = |args: &[&str]| {
        std::process::Command::new(workspace_bin("oxo-flow"))
            .args(args)
            .current_dir(dir.path())
            .output()
            .expect("spawn oxo-flow")
    };
    let exec_log = |dir: &std::path::Path| -> Vec<String> {
        std::fs::read_to_string(dir.join("exec.log"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    };

    // First run: everything executes and completes.
    let out1 = run(&["run", "wf.oxoflow"]);
    assert!(
        out1.status.success(),
        "first run failed: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert_eq!(
        exec_log(dir.path()),
        vec!["a", "b", "c", "d"],
        "run 1 must execute the whole chain"
    );

    // --from-rule b: b/c/d re-execute, a stays done.
    let out2 = run(&["run", "wf.oxoflow", "--from-rule", "b"]);
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(
        out2.status.success(),
        "--from-rule run failed: {stderr2}{stdout2}"
    );
    let combined = format!("{stderr2}{stdout2}");
    assert!(
        combined.contains("invalidated checkpoint for 3 rule(s)"),
        "--from-rule must narrate the 3-rule closure (b, c, d), got: {combined}"
    );
    assert!(
        combined.contains("b") && combined.contains("re-execut"),
        "run must report the from-rule re-execution, got: {combined}"
    );

    assert_eq!(
        exec_log(dir.path()),
        vec!["a", "b", "c", "d", "b", "c", "d"],
        "--from-rule b must re-execute exactly b, c, d (a untouched)"
    );

    // Checkpoint bookkeeping: the closure's entries were deleted by
    // invalidate_closure and re-recorded by the fresh executions; a's
    // original record stands untouched.
    let ck: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    for rule in &["a", "b", "c", "d"] {
        assert_eq!(
            ck["rule_runs"][rule]["status"], "success",
            "{rule} must end the run completed with a live rule_runs record"
        );
    }
}
