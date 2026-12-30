use crate::config::WorkflowConfig;
use crate::dag::WorkflowDag;

#[test]
fn shell_blocking_pattern_detects_e011_only() {
    assert!(shell_blocking_pattern("rm -rf /").is_some());
    assert!(shell_blocking_pattern("rm -rf ~").is_some());
    assert!(shell_blocking_pattern("rm -rf safe_dir").is_none());
    assert!(shell_blocking_pattern("echo hello").is_none());
}

use super::*;

fn sample_workflow() -> &'static str {
    r#"
        [workflow]
        name = "test-pipeline"
        version = "1.0.0"
        description = "A test pipeline"
        author = "Test Author"

        [config]
        reference = "/path/to/ref.fa"

        [defaults]
        threads = 4
        memory = "8G"

        [[rules]]
        name = "step1"
        description = "First step"
        input = ["raw/{sample}.fastq.gz"]
        output = ["trimmed/{sample}.fastq.gz"]
        threads = 8
        memory = "16G"
        shell = "fastp -i {input} -o {output}"

        [rules.environment]
        conda = "envs/fastp.yaml"

        [[rules]]
        name = "step2"
        description = "Second step"
        input = ["trimmed/{sample}.fastq.gz"]
        output = ["aligned/{sample}.bam"]
        threads = 16
        memory = "32G"
        shell = "bwa mem -t {threads} {config.reference} {input} | samtools sort -o {output}"

        [rules.environment]
        docker = "biocontainers/bwa:0.7.17"
    "#
}

#[test]
fn validate_valid_workflow() {
    let config = WorkflowConfig::parse(sample_workflow()).unwrap();
    let result = validate_format(&config);
    assert!(result.valid);
    assert!(!result.has_errors());
}

#[test]
fn validate_empty_workflow_name() {
    let toml = r#"
        [workflow]
        name = ""
        version = "1.0.0"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.valid);
    assert!(result.errors().iter().any(|d| d.code == "E001"));
}

#[test]
fn validate_invalid_memory() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        memory = "invalid"
        shell = "echo hello"
    "#;
    // #523: field formats are validated hard on the run path — parse
    // rejects the value before the diagnostic layer ever sees it. The
    // E004 check remains as defense-in-depth for programmatically
    // constructed configs.
    let err = WorkflowConfig::parse(toml).unwrap_err();
    assert!(
        err.to_string().contains("invalid memory format"),
        "invalid memory must be rejected: {err}"
    );
}

#[test]
fn validate_undefined_config_ref() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo {config.nonexistent}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.valid);
    assert!(result.errors().iter().any(|d| d.code == "E005"));
}

#[test]
fn e005_skips_config_text_inside_regex_extract_pattern() {
    // Issue #312: `config.<key>` text inside a quoted regex pattern is
    // a string literal (matching a settings dump), not a reference.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        when = "regex_extract('settings.log', 'config.min_reads = (\\d+)', 1) > 0"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.errors().iter().all(|d| d.code != "E005"),
        "quoted pattern text must not trigger E005: {:?}",
        result.errors()
    );
}

#[test]
fn w030_flags_malformed_regex_extract_calls() {
    // Issue #312: silent always-false gates must be loud authoring
    // errors — wrong arity, non-numeric group, uncompilable pattern.
    let base = r#"
        [workflow]
        name = "test"

        [config]
        min_reads = 5

        [[rules]]
        name = "{name}"
        output = ["out.txt"]
        when = "{when}"
        shell = "echo hi"
    "#;
    for (name, when, expect_w030) in [
        (
            "ok",
            r#"regex_extract('f.txt', '(\\d+) \\+ \\d+ mapped', 1) > config.min_reads"#,
            false,
        ),
        ("arity", r#"regex_extract('f.txt', 'p', 1, 'x') > 0"#, true),
        (
            "bad_group",
            r#"regex_extract('f.txt', '(\\d+)', 'x') > 0"#,
            true,
        ),
        (
            "bad_pattern",
            r#"regex_extract('f.txt', '(\\d+', 1) > 0"#,
            true,
        ),
    ] {
        let toml = base.replace("{name}", name).replace("{when}", when);
        let config = WorkflowConfig::parse(&toml).unwrap();
        let result = validate_format(&config);
        let has_w030 = result.warnings().iter().any(|d| d.code == "W030");
        assert_eq!(has_w030, expect_w030, "{name}: {when}");
    }
}

#[test]
fn w048_flags_malformed_json_value_calls() {
    // Issue #1882: a malformed call is a silent always-false gate.
    let base = r#"
        [workflow]
        name = "test"

        [config]
        min_reads = 5

        [[rules]]
        name = "r"
        output = ["out.txt"]
        when = "{when}"
        shell = "echo hi"
    "#;
    for (when, reason) in [
        ("json_value('f.json', 'auc') > config.min_reads", None),
        ("json_value('f.json', 'a~1b/0/m~0n') > 0", None),
        ("json_value('f.json') > 0", Some("1 arguments (expected 2)")),
        (
            "json_value('f.json', 'a', 1) > 0",
            Some("3 arguments (expected 2)"),
        ),
        ("json_value('f.json', '') > 0", Some("the field is empty")),
        (
            "json_value('f.json', '/auc') > 0",
            Some("the field starts with '/'"),
        ),
        (
            "json_value('f.json', 'a~b') > 0",
            Some("not followed by 0 or 1"),
        ),
        (
            "json_value('f.json', 'auc') > 0 && json_value('f.json', 'n~') > 0",
            Some("not followed by 0 or 1"),
        ),
        // A call inside a quoted argument is data.
        (
            "regex_extract('f.txt', 'json_value\\\\(x\\\\) (\\\\d+)', 1) > 0",
            None,
        ),
    ] {
        let config = WorkflowConfig::parse(&base.replace("{when}", when)).unwrap();
        let result = validate_format(&config);
        let found: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|d| d.code.starts_with('W') && d.message.contains("malformed"))
            .collect();
        match reason {
            None => assert!(found.is_empty(), "{when}: {found:?}"),
            Some(reason) => {
                assert_eq!(found.len(), 1, "{when}: {found:?}");
                assert_eq!(found[0].code, "W048", "{when}");
                assert!(found[0].message.contains(reason), "{when}: {found:?}");
            }
        }
        assert!(result.errors().is_empty(), "{when}: {:?}", result.errors());
    }
}

#[test]
fn validate_rejects_injection_in_docker_spec() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "r1"
        output = ["o.txt"]
        shell = "echo hi > {output[0]}"

        [rules.environment]
        docker = "alpine ; touch HOSTPWN ; echo x"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        !result.valid,
        "E016 must reject shell metacharacters in environment.docker"
    );
    assert!(result.errors().iter().any(|d| d.code == "E016"));
}

#[test]
fn validate_rejects_uncompilable_wildcard_constraint() {
    // E020: an invalid regex in [wildcard_constraints] must fail
    // validate. Parse ALREADY rejects such entries for TOML-loaded
    // configs (`WorkflowConfig::validate`, the same gate since the
    // constraint loop was introduced), so this test constructs the
    // config programmatically — the path E020 exists for, mirroring
    // the E004 defense-in-depth rationale for configs built by code
    // rather than parsed from disk. `[z-a]+` is the canonical
    // impossible range — the regex crate rejects it.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "r1"
        input = ["data/{sample}.txt"]
        output = ["out/{sample}.txt"]
        shell = "cp {input} {output}"
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config
        .wildcard_constraints
        .insert("sample".to_string(), "[z-a]+".to_string());
    let result = validate_format(&config);
    assert!(!result.valid, "E020 must fail validation");
    let errs = result.errors();
    let err = errs
        .iter()
        .find(|d| d.code == "E020")
        .expect("E020 diagnostic for uncompilable constraint");
    assert!(
        err.message
            .contains("invalid regex constraint '[z-a]+' for wildcard 'sample'"),
        "E020 message must carry the shared run-time error shape, got: {}",
        err.message
    );
    assert!(err.rule.is_none(), "constraint errors are workflow-level");
}

#[test]
fn validate_accepts_valid_wildcard_constraints() {
    let toml = r#"
        [workflow]
        name = "test"

        [wildcard_constraints]
        sample = "[A-Z0-9]+"
        read = "[12]"

        [[rules]]
        name = "r1"
        input = ["data/{sample}.txt"]
        output = ["out/{sample}.txt"]
        shell = "cp {input} {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        !result.errors().iter().any(|d| d.code == "E020"),
        "valid constraints must not trip E020"
    );
}

#[test]
fn validate_rejects_inline_wildcard_constraint_syntax() {
    // E021: a Snakemake-style inline constraint `{sample:[A-Z]+}` in an
    // input/output pattern is never parsed as a wildcard by the engine
    // (grammar is `{name}` only), so it stays literal brace text and the
    // tool fails on a path that looks valid. Validation must catch it up
    // front and point at [wildcard_constraints].
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "r1"
        input = ["data/{sample:[A-Z]+}.txt"]
        output = ["out/{sample:[A-Z]+}.txt"]
        shell = "cp {input} {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.valid, "E021 must fail validation");
    let err = result
        .errors()
        .iter()
        .find(|d| d.code == "E021")
        .cloned()
        .expect("inline wildcard constraint must surface as E021");
    assert!(
        err.message.contains("'sample'"),
        "E021 message must name the offending wildcard, got: {}",
        err.message
    );
    assert_eq!(err.rule.as_deref(), Some("r1"), "E021 is rule-level");
}

#[test]
fn validate_accepts_plain_wildcards_without_inline_constraints() {
    let toml = r#"
        [workflow]
        name = "test"

        [wildcard_constraints]
        sample = "[A-Z0-9]+"

        [[rules]]
        name = "r1"
        input = ["data/{sample}.txt"]
        output = ["out/{sample}.txt"]
        shell = "cp {input} {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        !result.errors().iter().any(|d| d.code == "E021"),
        "plain {{name}} wildcards must not trip E021"
    );
}

#[test]
fn validate_checkpoint_without_manifest_is_error() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "discover"
        output = ["d.done"]
        shell = "true"
        checkpoint = true
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    // Warning, not error: pre-v0.12 workflows carry checkpoint=true
    // without a manifest and must keep validating through the upgrade.
    assert!(result.warnings().iter().any(|d| d.code == "E013"));
    assert!(!result.errors().iter().any(|d| d.code == "E013"));
}

#[test]
fn validate_checkpoint_with_sample_wildcard_is_error() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "discover"
        output = ["d.done"]
        shell = "touch d_{sample}.done"
        checkpoint = true
        checkpoint_manifest = "d.toml"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(result.errors().iter().any(|d| d.code == "E014"));
}

#[test]
fn e003_accepts_pair_and_group_metadata_wildcards() {
    // #530: the exemption vocabulary must match expand.rs's binding —
    // a metadata-column wildcard in an output is legal, not an E003
    // error.
    let toml = r#"
        [workflow]
        name = "test"

        [[pairs]]
        pair_id = "pair1"
        control = "C1"
        experiment = "T1"
        metadata = { batch = "b1" }

        [[rules]]
        name = "qc"
        input = ["in.fastq"]
        output = ["qc/{batch}/{pair_id}.html"]
        shell = "echo qc > {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.errors().iter().all(|d| d.code != "E003"),
        "pair metadata wildcard must be exempt: {:?}",
        result
            .errors()
            .iter()
            .map(|d| (&d.code, &d.message))
            .collect::<Vec<_>>()
    );
}

#[test]
fn e005_scans_log_benchmark_output_pattern_and_hooks() {
    // #529: the runtime config-expands log/benchmark/output_pattern and
    // the pre_exec/on_success/on_failure hooks — a typo'd key there
    // used to silently expand to literal placeholder text.
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        known = "x"

        [[rules]]
        name = "gen"
        output = ["out.txt"]
        shell = "echo hi > {output}"
        log = "logs/{config.undefined_log}.log"
        benchmark = "bench/{config.undefined_bench}.json"
        output_pattern = "chunks/{config.undefined_pattern}/*.txt"
        pre_exec = "echo {config.undefined_pre}"
        on_success = "echo {config.undefined_success}"
        on_failure = "echo {config.undefined_failure}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let rule = &config.rules[0];
    let diags = undefined_config_refs(rule, &config);
    let messages: Vec<&str> = diags
        .iter()
        .filter(|d| d.code == "E005")
        .map(|d| d.message.as_str())
        .collect();
    for key in [
        "undefined_log",
        "undefined_bench",
        "undefined_pattern",
        "undefined_pre",
        "undefined_success",
        "undefined_failure",
    ] {
        assert!(
            messages.iter().any(|m| m.contains(key)),
            "E005 must cover '{key}': {messages:?}"
        );
    }
}

#[test]
fn e014_catches_when_only_checkpoint_fanout() {
    // #529: a checkpoint rule whose per-sample fan-out is expressed
    // only in `when` (no {sample} in shell/input/output) used to
    // escape E014 and re-expand unboundedly on resume.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "discover"
        output = ["d.done"]
        shell = "touch d.done"
        when = "{sample} != ''"
        checkpoint = true
        checkpoint_manifest = "d.toml"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.errors().iter().any(|d| d.code == "E014"),
        "when-only fan-out must trigger E014"
    );
}

#[test]
fn w024_warns_on_literal_wildcards_in_log_and_benchmark() {
    // #529: log/benchmark are not fan-out trigger fields — a literal
    // {sample} there renders as a literal path with exit 0. The
    // warning used to fire only mid-run.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "once"
        output = ["report.txt"]
        shell = "echo hi > {output}"
        log = "logs/{sample}.log"
        benchmark = "bench/{sample}.json"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = lint_format(&config, None);
    assert!(
        result
            .iter()
            .any(|d| d.code == "W024" && d.message.contains("{sample}")),
        "W024 must cover the log field: {:?}",
        result.iter().map(|d| &d.code).collect::<Vec<_>>()
    );
}

#[test]
fn validate_checkpoint_with_manifest_passes() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "discover"
        output = ["d.done"]
        shell = "true"
        checkpoint = true
        checkpoint_manifest = "d.toml"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result
            .errors()
            .iter()
            .all(|d| d.code != "E013" && d.code != "E014")
    );
}

#[test]
fn validate_wildcard_consistency() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        input = ["{sample}.fastq"]
        output = ["{sample}_{unknown}.bam"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.valid);
    assert!(result.errors().iter().any(|d| d.code == "E003"));
}

#[test]
fn validate_wildcard_consistency_exempts_values_tables() {
    // The documented [[values]] fan-out pattern: the parameter
    // wildcard appears in outputs and shells WITHOUT an input
    // counterpart — it must not trigger E003.
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[rules]]
        name = "assemble"
        input = ["reads/{sample}.fq"]
        output = ["assemblies/{assembler}/{sample}/contigs.fa"]
        shell = "{assembler} -o {output} {input}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.errors().iter().all(|d| d.code != "E003"),
        "values-declared wildcards must be E003-exempt: {:?}",
        result.errors()
    );
}

#[test]
fn e022_flags_empty_shell_workflow() {
    // Issue #1040: `import` used to emit `shell = ""` when it dropped a
    // Nextflow `script:` block. E002 treats `Some("")` as command-bearing,
    // so validate passed and the tool never ran. E022 must be a hard error.
    let toml = r#"
        [workflow]
        name = "imported"

        [[rules]]
        name = "count"
        input = ["data/{sample}.txt"]
        output = ["data/{sample}.txt.count"]
        shell = ""
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.valid);
    let errors: Vec<&Diagnostic> = result.errors();
    assert!(
        errors.iter().any(|d| d.code == "E022"),
        "empty shell must be E022: {:?}",
        errors.iter().map(|d| &d.code).collect::<Vec<_>>()
    );
}

#[test]
fn e022_flags_missing_shell_without_outputs() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "noop"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(result.errors().iter().any(|d| d.code == "E022"));
}

#[test]
fn e022_does_not_flag_transform_rules() {
    // Transform rules carry their command in transform.map/combine and are
    // legal without a top-level shell (examples/gallery/10_transform_operator).
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        chromosomes = ["chr1"]

        [[rules]]
        name = "call"
        input = ["aligned/sample.bam"]
        output = ["variants/sample.vcf"]

        [rules.transform.split]
        by = "chr"
        values_from = "config.chromosomes"

        [rules.transform]
        map = "caller {input} {chr} {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.errors().iter().all(|d| d.code != "E022"),
        "transform rules must be exempt: {:?}",
        result.errors()
    );
}

#[test]
fn w040_warns_on_empty_shell() {
    let toml = r#"
        [workflow]
        name = "imported"

        [[rules]]
        name = "count"
        input = ["data/{sample}.txt"]
        output = ["data/{sample}.txt.count"]
        shell = ""
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "W040" && d.severity == Severity::Warning),
        "lint must warn W040: {:?}",
        diagnostics.iter().map(|d| &d.code).collect::<Vec<_>>()
    );
}

#[test]
fn validate_wildcard_consistency_exempts_input_groups() {
    // input_groups rules (issue #227 items 3-4): the pattern wildcards
    // and the group key are bound at fan-out, so outputs may reference
    // them without an `input` counterpart — group_by = "meta.antibody"
    // binds the column name like a scatter variable.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "consensus"
        input_groups = [
            { pattern = "peaks/{sample}_peaks.broadPeak", group_by = "meta.antibody" }
        ]
        output = ["consensus/{antibody}/{antibody}.peaks.bed"]
        shell = "echo {input} > {output}"

        [[rules]]
        name = "consensus_pattern_key"
        input_groups = [
            { pattern = "consensus/{antibody}/{antibody}.peaks.bed", group_by = "{antibody}" }
        ]
        output = ["counts/{antibody}.txt"]
        shell = "wc -l {input[0]} > {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.errors().iter().all(|d| d.code != "E003"),
        "input_groups-bound wildcards must be E003-exempt: {:?}",
        result.errors()
    );
}

#[test]
fn lint_missing_descriptions() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(diagnostics.iter().any(|d| d.code == "W001"));
    assert!(diagnostics.iter().any(|d| d.code == "W003"));
}

#[test]
fn lint_high_threads_no_memory() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        threads = 16
        output = ["out.txt"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(diagnostics.iter().any(|d| d.code == "W005"));
}

#[test]
fn lint_undeclared_sample_wildcard_fires_w024() {
    // Issue #142 H3: `{sample}` with no sample_pattern / [[pairs]] /
    // [[sample_groups]] stays literal at run time — the lint must say
    // so instead of passing silently.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "gen"
        input = ["in_{sample}.txt"]
        output = ["out_{sample}.txt"]
        shell = "cp {input[0]} {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w024: Vec<&Diagnostic> = diagnostics.iter().filter(|d| d.code == "W024").collect();
    assert_eq!(
        w024.len(),
        1,
        "one W024 for {{sample}}, got: {diagnostics:?}"
    );
    assert!(w024[0].message.contains("sample"));
    assert_eq!(w024[0].severity, Severity::Warning);
    assert_eq!(w024[0].rule.as_deref(), Some("gen"));
    assert!(w024[0].suggestion.is_some());
}

#[test]
fn w024_output_surface_names_the_hard_failure_and_config_typo_hint() {
    // Issue #1463 F4: `{outdir}` with no declared wildcard source but a
    // [config] key of that name is the classic missing-`config.` typo.
    // The output surface is a pre-spawn hard failure, so the warning
    // must say that — not promise a literal filename with exit 0.
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        outdir = "out"

        [[rules]]
        name = "probe"
        shell = "echo hi > {outdir}/probe.txt"
        output = ["{outdir}/probe.txt"]
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w024: Vec<&Diagnostic> = diagnostics.iter().filter(|d| d.code == "W024").collect();
    assert_eq!(w024.len(), 1, "one W024 for {{outdir}}: {diagnostics:?}");
    assert!(
        w024[0].message.contains("output path")
            && w024[0].message.contains("rejects before spawning"),
        "output-surface wording must name the hard failure: {}",
        w024[0].message
    );
    let suggestion = w024[0].suggestion.as_deref().unwrap_or_default();
    assert!(
        suggestion.contains("did you mean `{config.outdir}`"),
        "a matching [config] key must produce the config-prefix hint: {suggestion}"
    );
}

#[test]
fn w024_shell_surface_keeps_the_literal_execution_wording() {
    // A shell-only token (like `{outdir}` with no engine meaning) really
    // does reach the shell literally — the original warning stays.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "probe"
        shell = "echo {outdir}/probe.txt > probe.txt"
        output = ["probe.txt"]
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let hit = diagnostics
        .iter()
        .find(|d| d.code == "W024" && d.message.contains("outdir"))
        .expect("W024 for {outdir}");
    assert!(
        hit.message.contains("stay literal at run time"),
        "shell-surface wording must stay truthful: {}",
        hit.message
    );
    assert!(
        !hit.suggestion
            .as_deref()
            .unwrap_or_default()
            .contains("did you mean"),
        "no config key exists, so no config hint may fire"
    );
}

#[test]
fn w024_ignores_shell_parameter_expansion_but_keeps_real_shell_wildcards() {
    // Audit F1: the shell surface is parsed by a shell, so `${X}` is
    // parameter expansion — never an engine wildcard. The old raw-regex
    // scan warned "wildcard '{X}' has no declared source" for a perfectly
    // ordinary shell command.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "shell-expansion"
        output = ["out.txt"]
        shell = "X=1; echo ${X} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W024"),
        "shell parameter expansion must not be a wildcard: {diagnostics:?}"
    );

    // A REAL bare token in the same shell still warns, and the path
    // surfaces keep the plain scan (they are not shell text).
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "real-token"
        input = ["in_{sample}.txt"]
        output = ["out_{sample}.txt"]
        shell = "X=1; echo ${X} {sample} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w024: Vec<&Diagnostic> = diagnostics.iter().filter(|d| d.code == "W024").collect();
    assert_eq!(
        w024.len(),
        1,
        "one W024 for the real {{sample}}: {diagnostics:?}"
    );
    assert!(w024[0].message.contains("{sample}"));
}

#[test]
fn w024_treats_the_script_path_as_a_path_surface() {
    // The script value is a PATH rendered by the engine, not shell text:
    // `${X}` there is a literal path component, and the embedded `{X}`
    // keeps the plain wildcard scan (documented in commands/lint.md).
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "script-path"
        script = "scripts/${X}.sh"
        output = ["out.txt"]
        shell = "true"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "W024" && d.message.contains("{X}")),
        "a path surface keeps the plain wildcard scan: {diagnostics:?}"
    );
}

#[test]
fn validate_flags_reserved_placeholders_without_a_declaration() {
    // Issue #1463 F1: `{log}`/`{memory}`/`{chunks}` are engine-reserved
    // and only a rule declaration binds them. The three static gates
    // (validate/lint/dry-run) must catch the authoring error instead of
    // exiting 0 while `run` fails.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "probe"
        shell = "echo hi 2> {log} && echo mem={memory} # {chunks}"
        output = ["probe.txt"]
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let e024: Vec<&Diagnostic> = result
        .diagnostics
        .iter()
        .filter(|d| d.code == "E024")
        .collect();
    let messages = e024
        .iter()
        .map(|d| d.message.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(messages.contains("{log}"), "{messages}");
    assert!(messages.contains("{memory}"), "{messages}");
    assert!(
        !messages.contains("{chunks}"),
        "a shell comment is prose, not executed code: {messages}"
    );
    // The hint names the real declaration, never the fan-out sources.
    assert!(
        e024.iter().any(|d| d
            .suggestion
            .as_deref()
            .is_some_and(|s| s.contains("`log =") && !s.contains("sample_pattern"))),
        "{e024:?}"
    );
}

#[test]
fn declared_reserved_placeholders_do_not_trip_e024() {
    // The declared forms are legitimate: `{log}` with `log =`,
    // `{memory}` with memory, `{chunks}` inside a transform combine
    // stage, and `[defaults] memory` supplying the memory binding.
    let toml = r#"
        [workflow]
        name = "test"

        [defaults]
        memory = "4G"

        [[rules]]
        name = "declared"
        shell = "echo hi 2> {log} && echo mem={memory} > out.txt"
        log = "logs/declared.log"
        output = ["out.txt"]

        [[rules]]
        name = "merge"
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {input} > {output}", combine = { shell = "cat {chunks} > {output}" } }
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().all(|d| d.code != "E024"),
        "{:?}",
        result.diagnostics
    );
}

#[test]
fn reserved_placeholder_findings_name_rule_and_fix() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "probe"
        shell = "echo hi 2> {log}"
        output = ["probe.txt"]
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let findings = reserved_placeholder_findings(&config);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("rule 'probe'"), "{findings:?}");
    assert!(findings[0].contains("`log ="), "{findings:?}");
}

/// Issue #1463 review F1: inputs and `when` conditions are NOT scanned
/// statically — a reserved token there only reaches the execution gate
/// when a command interpolates it, so E024 must not claim a runtime
/// failure that does not happen.
#[test]
fn e024_ignores_reserved_tokens_confined_to_inputs_and_when() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "probe"
        input = ["{log}.txt"]
        output = ["probe.txt"]
        when = "config.mode == 'x'"
        shell = "echo hi > probe.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().all(|d| d.code != "E024"),
        "an input/when-only reserved token is not a runtime failure: {:?}",
        result.diagnostics
    );
}

/// Issue #1463 delta review item 1: once a rendered command interpolates
/// the input, the pattern's reserved token survives into the gated
/// command — the static gates must flag it (validate/lint/dry-run used
/// to stay green while run failed). The index/named forms are matched
/// precisely so an unused input is not falsely flagged.
#[test]
fn e024_flags_reserved_tokens_in_an_interpolated_input() {
    // Bare `{input}` interpolates every pattern.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "probe"
        input = ["{log}.txt"]
        output = ["probe.txt"]
        shell = "cat {input} > probe.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let hit = result
        .diagnostics
        .iter()
        .find(|d| d.code == "E024")
        .expect("an interpolated input must be flagged");
    assert!(hit.message.contains("input path"), "{hit:?}");
    assert!(
        hit.suggestion
            .as_deref()
            .unwrap_or_default()
            .contains("input paths"),
        "{hit:?}"
    );

    // `{input[1]}` interpolates only input #1; input #0 with the token
    // stays unused and must not be flagged.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "probe"
        input = ["{log}.txt", "ok.txt"]
        output = ["probe.txt"]
        shell = "cat {input[1]} > probe.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().all(|d| d.code != "E024"),
        "an un-interpolated input is not a runtime failure: {:?}",
        result.diagnostics
    );

    // A transform rule's generated map rules keep the AUTHORED input
    // (`map_rule.input = map_input` in `config/expand.rs`), so a map
    // shell's `{input}` interpolates it — the static gates must flag
    // exactly what the plan gate flags on the generated map rule
    // (issue #1463 second delta review item 1).
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        input = ["{log}.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a", "b"] }, map = "cat {input} > {output}" }
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let hit = result
        .diagnostics
        .iter()
        .find(|d| d.code == "E024")
        .expect("a transform map shell's {input} interpolates the authored input");
    assert!(hit.message.contains("input path"), "{hit:?}");

    // A map shell that never names `{input}` leaves the authored
    // pattern unused — no finding.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        input = ["{log}.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {part} > {output}" }
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().all(|d| d.code != "E024"),
        "an input no map command interpolates is not a runtime failure: {:?}",
        result.diagnostics
    );

    // The combine shell's `{input}` is the generated chunk-output
    // list, not the authored pattern — a combine-only `{input}` does
    // not reach the authored token.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        input = ["{log}.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {part} > {output}", combine = { shell = "cat {input} > merged.txt" } }
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().all(|d| d.code != "E024"),
        "the combine shell input is the chunk list, not the authored pattern: {:?}",
        result.diagnostics
    );
}

/// Issue #1463 delta review item 2: a fan-out-bound wildcard named like a
/// reserved token is substituted at expansion — validate/lint must not
/// fail E024 while run succeeds. A workflow with NO such source still
/// reports the true unbound `{log}`.
#[test]
fn e024_ignores_fanout_bound_reserved_names_but_flags_a_true_unbound_one() {
    let toml = r#"
        [workflow]
        name = "test"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { log = "sample-log" }

        [[rules]]
        name = "meta_bound"
        output = ["meta_{sample}.txt"]
        shell = "echo {log} > {output}"

        [[rules]]
        name = "scatter_bound"
        output = ["scatter_{log}.txt"]
        shell = "echo {log} > {output}"
        scatter = { variable = "log", values = ["a", "b"] }
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().all(|d| d.code != "E024"),
        "a metadata-column/scatter-bound {{log}} is not an error: {:?}",
        result.diagnostics
    );

    // No fan-out source anywhere: the same token is a true defect.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "plain"
        output = ["plain.txt"]
        shell = "echo {log} > plain.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let e024: Vec<&Diagnostic> = result
        .diagnostics
        .iter()
        .filter(|d| d.code == "E024")
        .collect();
    assert_eq!(e024.len(), 1, "{:?}", result.diagnostics);
    assert_eq!(e024[0].rule.as_deref(), Some("plain"));
}

/// Issue #1463 delta reviews: the plan gate scans the EXPANDED
/// workflow, where `scatter` and the fan-out triggers are cleared and
/// instances are renamed. A bound `{log}` in `envvars`/a referenced
/// parameter is substituted per instance at execution, so the plan
/// gate must not fail after expansion — the recorded per-instance
/// bindings (`instance_bindings`: scatter, `[[values]]`, and the
/// `[[sample_groups]]`/`[[pairs]]` combo including metadata columns)
/// carry the model.
///
/// Each source is pinned in its OWN workflow so a fixture cannot be
/// satisfied through an incidental fan-out over another source (final
/// delta review: the earlier combined fixture's "scatter" rules also
/// fanned out over the pair metadata `log`).
#[test]
fn e024_shadow_model_survives_expansion_for_envvars_and_params() {
    let expanded_findings = |toml: &str| {
        let mut config = WorkflowConfig::parse(toml).unwrap();
        config.expand_wildcards().unwrap();
        reserved_placeholder_findings(&config)
    };

    // 1. Pure scatter, no pairs/groups/values anywhere in the workflow.
    let findings = expanded_findings(
        r#"
        [workflow]
        name = "scatter-only"

        [[rules]]
        name = "env_rule"
        output = ["env_{log}.txt"]
        shell = "echo $EXTRA > env_{log}.txt"
        envvars = { EXTRA = "{log}" }
        scatter = { variable = "log", values = ["a", "b"] }

        [[rules]]
        name = "param_rule"
        output = ["param_{log}.txt"]
        params = { label = "{log}" }
        shell = "echo {params.label} > param_{log}.txt"
        scatter = { variable = "log", values = ["a", "b"] }
    "#,
    );
    assert!(findings.is_empty(), "pure scatter: {findings:?}");

    // 2. Pure [[sample_groups]] metadata, no scatter.
    let findings = expanded_findings(
        r#"
        [workflow]
        name = "group-only"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { log = "sample-log" }

        [[rules]]
        name = "env_rule"
        output = ["group_{sample}.txt"]
        shell = "echo $EXTRA > group_{sample}.txt"
        envvars = { EXTRA = "{log}" }

        [[rules]]
        name = "param_rule"
        output = ["gparam_{sample}.txt"]
        params = { label = "{log}" }
        shell = "echo {params.label} > gparam_{sample}.txt"
    "#,
    );
    assert!(findings.is_empty(), "group metadata: {findings:?}");

    // 3. Pure [[pairs]] metadata, no scatter.
    let findings = expanded_findings(
        r#"
        [workflow]
        name = "pair-only"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        metadata = { log = "pair-log" }

        [[rules]]
        name = "env_rule"
        output = ["pair_{pair_id}.txt"]
        shell = "echo $EXTRA > pair_{pair_id}.txt"
        envvars = { EXTRA = "{log}" }

        [[rules]]
        name = "param_rule"
        output = ["pparam_{pair_id}.txt"]
        params = { label = "{log}" }
        shell = "echo {params.label} > pparam_{pair_id}.txt"
    "#,
    );
    assert!(findings.is_empty(), "pair metadata: {findings:?}");

    // 4. [[sample_groups]] metadata × scatter over a DIFFERENT
    //    variable: the pre-scatter combo must survive the scatter
    //    rename, or both the plan gate and the runtime substitution
    //    lose the metadata value (final delta review).
    let toml = r#"
        [workflow]
        name = "group-scatter"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { log = "sample-log" }

        [[rules]]
        name = "env_rule"
        output = ["scenv_{sample}_{chunk}.txt"]
        shell = "echo $EXTRA > scenv_{sample}_{chunk}.txt"
        envvars = { EXTRA = "{log}" }
        scatter = { variable = "chunk", values = ["a", "b"] }

        [[rules]]
        name = "param_rule"
        output = ["scparam_{sample}_{chunk}.txt"]
        params = { label = "{log}" }
        shell = "echo {params.label} > scparam_{sample}_{chunk}.txt"
        scatter = { variable = "chunk", values = ["a", "b"] }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let findings = reserved_placeholder_findings(&config);
    assert!(
        findings.is_empty(),
        "group metadata + scatter: {findings:?}"
    );
    // The scattered instance really carries BOTH bindings — the model
    // the executor's substitution floor reads.
    let scattered = config
        .rules
        .iter()
        .find(|rule| rule.name.starts_with("env_rule") && rule.name.ends_with("_a"))
        .expect("the env_rule scatter instance exists");
    let bindings = config.instance_bindings(&scattered.name);
    assert_eq!(
        bindings.get("log").map(String::as_str),
        Some("sample-log"),
        "the metadata binding must survive the scatter rename: {bindings:?}"
    );
    assert_eq!(
        bindings.get("chunk").map(String::as_str),
        Some("a"),
        "the scatter variable stays bound: {bindings:?}"
    );

    // 5. Negative (over-approximation): the metadata column exists
    //    workflow-wide, but the rule never fans out (no trigger uses
    //    it) — `{log}` stays a true defect after expansion.
    let findings = expanded_findings(
        r#"
        [workflow]
        name = "metadata-not-a-source"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { log = "sample-log" }

        [[rules]]
        name = "plain"
        output = ["plain.txt"]
        shell = "echo $EXTRA > plain.txt"
        envvars = { EXTRA = "{log}" }
    "#,
    );
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("envvars value"), "{findings:?}");
}

/// Issue #1470: a transform-generated map/combine instance must carry
/// the parent fan-out combo. The fan-out pass bakes the authored
/// rule's own fields but never `transform.map`/`combine.shell`, so a
/// metadata token such as `{log}` stays literal in the generated
/// shell; without the carried binding the static/plan gates believed
/// the token was bound while the executor had no value for it.
#[test]
fn e024_transform_map_combine_carry_fanout_bindings() {
    // [[sample_groups]] metadata `log` × transform.
    let toml = r#"
        [workflow]
        name = "group-transform"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { log = "sample-log" }

        [[rules]]
        name = "merge"
        input = ["raw/{sample}.txt"]
        output = ["merged/{sample}.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}", combine = { shell = "echo {log} > {output}" } }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    // validate/lint surface: the authored rule fans out over the group,
    // and the branch model predicts the metadata binding.
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().all(|d| d.code != "E024"),
        "the authored rule's fan-out binds {{log}}: {:?}",
        result.diagnostics
    );
    config.expand_wildcards().unwrap();
    // Plan-time surface: the generated instances really carry the
    // metadata value — the model the executor's substitution reads.
    let findings = reserved_placeholder_findings(&config);
    assert!(findings.is_empty(), "group metadata: {findings:?}");
    for generated in ["merge_cohort_S1_a", "merge_cohort_S1_combine"] {
        let rule = config
            .get_rule(generated)
            .unwrap_or_else(|| panic!("{generated} was generated"));
        let bindings = config.instance_bindings(&rule.name);
        assert_eq!(
            bindings.get("log").map(String::as_str),
            Some("sample-log"),
            "{generated} must carry the group metadata binding: {bindings:?}"
        );
        assert_eq!(
            bindings.get("sample").map(String::as_str),
            Some("S1"),
            "{generated} keeps the rest of the parent combo: {bindings:?}"
        );
    }

    // [[pairs]] metadata `log` × transform: the same carry through the
    // pair branch.
    let toml = r#"
        [workflow]
        name = "pair-transform"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        metadata = { log = "pair-log" }

        [[rules]]
        name = "merge"
        input = ["raw/{pair_id}.txt"]
        output = ["merged/{pair_id}.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().all(|d| d.code != "E024"),
        "the authored pair rule's fan-out binds {{log}}: {:?}",
        result.diagnostics
    );
    config.expand_wildcards().unwrap();
    let findings = reserved_placeholder_findings(&config);
    assert!(findings.is_empty(), "pair metadata: {findings:?}");
    let map = config.get_rule("merge_P1_a").expect("pair map rule");
    let bindings = config.instance_bindings(&map.name);
    assert_eq!(
        bindings.get("log").map(String::as_str),
        Some("pair-log"),
        "the pair metadata binding must reach the map rule: {bindings:?}"
    );

    // [[values]] combo × transform: the values binding is recorded in
    // `expansion_values`, which must survive the generated rename too.
    let toml = r#"
        [workflow]
        name = "values-transform"

        [[values]]
        name = "lane"
        values = ["L1"]

        [[rules]]
        name = "merge"
        input = ["raw/{lane}.txt"]
        output = ["merged/{lane}.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo {lane} > {output}" }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    config.expand_wildcards().unwrap();
    let map = config.get_rule("merge_lane_L1_a").expect("values map rule");
    let bindings = config.instance_bindings(&map.name);
    assert_eq!(
        bindings.get("lane").map(String::as_str),
        Some("L1"),
        "the [[values]] binding must reach the map rule: {bindings:?}"
    );

    // Negative (over-approximation): the metadata column exists
    // workflow-wide, but the transform rule never fans out (no trigger
    // text names the group vocabulary), so `{log}` stays a true
    // defect — the static gates AND the plan-time model must reject it.
    let toml = r#"
        [workflow]
        name = "metadata-not-a-source"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { log = "sample-log" }

        [[rules]]
        name = "merge"
        input = ["raw/in.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().any(|d| d.code == "E024"),
        "an unbound {{log}} in a transform map shell is static E024: {:?}",
        result.diagnostics
    );
    let mut config = config;
    config.expand_wildcards().unwrap();
    let findings = reserved_placeholder_findings(&config);
    assert_eq!(
        findings.len(),
        1,
        "the expanded plan gate must agree with validate: {findings:?}"
    );
    assert!(findings[0].contains("rule 'merge_a'"), "{findings:?}");
}

/// Issue #1477: `{values.<name>}` is unambiguous engine syntax, so a
/// name no `[[values]]` table declares can never be bound anywhere.
/// validate/lint report E024 and the run/dry-run plan gate rejects the
/// expanded plan (the generated map stage carries the literal token);
/// a DECLARED table — referenced only from the transform stages — is
/// bound by the values fan-out and stays green on every gate.
#[test]
fn e024_undeclared_values_namespace_fails_every_gate() {
    let undeclared = r#"
        [workflow]
        name = "values-typo"

        [[rules]]
        name = "merge"
        input = ["raw/in.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo {values.typo} > {output}" }
    "#;
    let mut config = WorkflowConfig::parse(undeclared).unwrap();
    let diagnostics = validate_format(&config).diagnostics;
    let e024: Vec<_> = diagnostics.iter().filter(|d| d.code == "E024").collect();
    assert_eq!(e024.len(), 1, "{diagnostics:?}");
    assert!(e024[0].message.contains("{values.typo}"), "{:?}", e024[0]);
    assert!(
        e024[0]
            .suggestion
            .as_deref()
            .unwrap_or_default()
            .contains("[[values]]"),
        "the hint must name the missing declaration: {:?}",
        e024[0]
    );
    config.expand_wildcards().unwrap();
    let findings = reserved_placeholder_findings(&config);
    assert_eq!(
        findings.len(),
        1,
        "the expanded plan gate must agree with validate: {findings:?}"
    );
    assert!(
        findings[0].contains("rule 'merge_a'") && findings[0].contains("{values.typo}"),
        "{findings:?}"
    );

    // A reserved engine name can never be a `[[values]]` table name, so
    // the hint must not advise declaring one (review of #1477).
    let reserved = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "values-reserved"

        [[rules]]
        name = "merge"
        input = ["raw/in.txt"]
        output = ["merged.txt"]
        shell = "echo {values.log} > merged.txt"
        "#,
    )
    .unwrap();
    let diagnostics = validate_format(&reserved).diagnostics;
    let e024 = diagnostics
        .iter()
        .find(|d| d.code == "E024")
        .expect("a reserved values-namespace name is E024");
    let hint = e024.suggestion.as_deref().unwrap_or_default();
    assert!(hint.contains("reserved name"), "{hint}");
    assert!(
        !hint.contains("[[values]]` table with"),
        "the hint must not advise a declaration the validator rejects: {hint}"
    );

    // Declared table referenced ONLY from the transform stages: the
    // values fan-out binds both spellings, so neither gate reports it.
    for spelling in ["{lane}", "{values.lane}"] {
        let declared = format!(
            r#"
            [workflow]
            name = "values-declared"

            [[values]]
            name = "lane"
            values = ["L1"]

            [[rules]]
            name = "merge"
            input = ["raw/in.txt"]
            output = ["merged.txt"]
            transform = {{ split = {{ by = "part", values = ["a"] }}, map = "echo {spelling} > {{output}}" }}
            "#
        );
        let mut config = WorkflowConfig::parse(&declared).unwrap();
        let diagnostics = validate_format(&config).diagnostics;
        assert!(
            diagnostics.iter().all(|d| d.code != "E024"),
            "declared values table ({spelling}) must not be E024: {diagnostics:?}"
        );
        config.expand_wildcards().unwrap();
        let findings = reserved_placeholder_findings(&config);
        assert!(
            findings.is_empty(),
            "declared values table ({spelling}) must stay green after expansion: {findings:?}"
        );
    }
}

/// Issue #1477 review: `{values.<name>}` is the namespaced spelling of
/// ANY fan-out binding, not only a `[[values]]` table. Pair/group
/// metadata columns, `sample`/`group`, `input_groups` keys, and
/// producer-discovered wildcards all bind it, so E024 must stay silent;
/// only a name no source supplies is a defect. The baked value is
/// asserted after expansion so the exemption cannot be vacuous.
#[test]
fn e024_values_namespace_accepts_non_table_fanout_bindings() {
    let no_e024 = |config: &WorkflowConfig, label: &str| {
        let diagnostics = validate_format(config).diagnostics;
        assert!(
            diagnostics.iter().all(|d| d.code != "E024"),
            "{label}: validate must accept the bound namespace: {diagnostics:?}"
        );
    };

    // (a) pair metadata column.
    let mut pairs = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "values-pair-metadata"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        metadata = { lane = "L1" }

        [[rules]]
        name = "merge"
        input = ["raw/{pair_id}.txt"]
        output = ["merged/{pair_id}.txt"]
        shell = "echo {values.lane} > {output}"
        "#,
    )
    .unwrap();
    no_e024(&pairs, "pair metadata");
    pairs.expand_wildcards().unwrap();
    assert!(
        reserved_placeholder_findings(&pairs).is_empty(),
        "pair metadata: the expanded plan gate must agree"
    );
    assert!(
        pairs
            .rules
            .iter()
            .any(|rule| rule.shell.as_deref().is_some_and(|s| s.contains("echo L1"))),
        "the pair metadata value must bake into the instance shell: {:?}",
        pairs
            .rules
            .iter()
            .map(|r| r.shell.as_deref())
            .collect::<Vec<_>>()
    );

    // (b) sample-group metadata column + the `sample` binding itself.
    let mut groups = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "values-group-metadata"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { lane = "L1" }

        [[rules]]
        name = "merge"
        input = ["raw/{sample}.txt"]
        output = ["merged/{sample}.txt"]
        shell = "echo {values.lane}-{values.sample} > {output}"
        "#,
    )
    .unwrap();
    no_e024(&groups, "group metadata + sample");
    groups.expand_wildcards().unwrap();
    assert!(reserved_placeholder_findings(&groups).is_empty());
    assert!(groups.rules.iter().any(|rule| {
        rule.shell
            .as_deref()
            .is_some_and(|s| s.contains("echo L1-S1"))
    }));

    // (c) `input_groups` keys: the domain is discovered at plan time,
    // so an UNEXPANDED rule cannot be judged (W041 returns early for
    // the same reason); the plan gate judges the instances.
    let mut input_groups = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "values-input-groups"

        [[rules]]
        name = "produce"
        output = ["raw/S1.txt"]
        shell = "touch raw/S1.txt"

        [[rules]]
        name = "merge"
        input_groups = [{ pattern = "raw/{sample}.txt", group_by = "sample" }]
        output = ["merged/{sample}.txt"]
        shell = "echo {values.sample} > {output}"
        "#,
    )
    .unwrap();
    no_e024(&input_groups, "input_groups key");
    input_groups.expand_wildcards().unwrap();
    assert!(
        reserved_placeholder_findings(&input_groups).is_empty(),
        "input_groups: the expanded plan gate must agree"
    );
    let instance = input_groups
        .rules
        .iter()
        .find(|rule| rule.name.starts_with("merge_"))
        .expect("the input_groups instance materializes from the producer output");
    assert!(
        instance
            .shell
            .as_deref()
            .is_some_and(|shell| shell.contains("echo S1")),
        "the group key must bake into the instance shell: {:?}",
        instance.shell
    );

    // (d) a pair/group metadata column referenced from an authored
    // transform stage: the fan-out pass bakes the stage text with the
    // same combo, and the static gate must not flag it.
    let mut transform_groups = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "values-transform-metadata"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { lane = "L1" }

        [[rules]]
        name = "merge"
        input = ["raw/{sample}.txt"]
        output = ["merged/{sample}.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo {values.lane} > {output}" }
        "#,
    )
    .unwrap();
    no_e024(&transform_groups, "transform stage metadata");
    transform_groups.expand_wildcards().unwrap();
    assert!(reserved_placeholder_findings(&transform_groups).is_empty());
    assert!(
        transform_groups
            .rules
            .iter()
            .any(|rule| rule.shell.as_deref().is_some_and(|s| s.contains("echo L1"))),
        "the fan-out pass must bake the metadata value into the stage text: {:?}",
        transform_groups
            .rules
            .iter()
            .map(|r| r.shell.as_deref())
            .collect::<Vec<_>>()
    );

    // (e) a producer-discovered `output_pattern` wildcard. The consumer
    // is projected with the producer's wildcard in its combo, so
    // `{values.assembler}` resolves at projection time.
    let pattern = WorkflowConfig::parse(
        r#"
        [workflow]
        name = "values-discovered"

        [[rules]]
        name = "discover"
        output_pattern = "assemblies/{assembler}/contigs.fa"
        shell = "echo discovering"

        [[rules]]
        name = "annotate"
        input = ["placeholder.txt"]
        expand_inputs = [{ pattern = "assemblies/{assembler}/contigs.fa" }]
        output = ["assemblies/{assembler}/annotated.fa"]
        shell = "echo {values.assembler} > {output}"
        "#,
    )
    .unwrap();
    no_e024(&pattern, "discovered wildcard");
}

/// Issue #1477 re-review: the scatter pass expands wildcard
/// placeholders only (`expand_pattern`), never
/// `expand_values_namespace`, so a scatter variable binds the bare
/// `{variable}` form but NOT `{values.variable}`. E024 must flag the
/// namespaced spelling at validate AND on the expanded plan (the
/// generated scattered instance clears its `scatter` field, so the
/// variable is recovered from the template chain).
#[test]
fn e024_values_namespace_scatter_variable_is_not_a_binding() {
    let namespaced = r#"
        [workflow]
        name = "scatter-values-namespace"

        [[rules]]
        name = "split"
        output = ["chunks/{chunk}.txt"]
        shell = "echo {values.chunk} > {output}"

        [rules.scatter]
        variable = "chunk"
        values = ["a", "b"]
    "#;
    let mut config = WorkflowConfig::parse(namespaced).unwrap();
    let diagnostics = validate_format(&config).diagnostics;
    let e024: Vec<_> = diagnostics.iter().filter(|d| d.code == "E024").collect();
    assert_eq!(e024.len(), 1, "{diagnostics:?}");
    assert!(e024[0].message.contains("{values.chunk}"), "{:?}", e024[0]);
    config.expand_wildcards().unwrap();
    let findings = reserved_placeholder_findings(&config);
    assert_eq!(
        findings.len(),
        2,
        "one per scattered instance: {findings:?}"
    );
    assert!(
        findings
            .iter()
            .all(|finding| finding.contains("{values.chunk}")),
        "{findings:?}"
    );

    // A pre-scatter fan-out renames the rule before the scatter pass,
    // so the expanded instance's template chain is two hops deep — the
    // scatter variable must still be recovered and subtracted.
    let chained = r#"
        [workflow]
        name = "scatter-chain"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]

        [[rules]]
        name = "split"
        input = ["raw/{sample}.txt"]
        output = ["chunks/{sample}/{chunk}.txt"]
        shell = "echo {values.chunk} > {output}"

        [rules.scatter]
        variable = "chunk"
        values = ["a"]
    "#;
    let mut config = WorkflowConfig::parse(chained).unwrap();
    assert!(
        validate_format(&config)
            .diagnostics
            .iter()
            .any(|d| d.code == "E024")
    );
    config.expand_wildcards().unwrap();
    let findings = reserved_placeholder_findings(&config);
    assert!(
        !findings.is_empty() && findings.iter().all(|f| f.contains("{values.chunk}")),
        "the chained scattered instance must still be flagged: {findings:?}"
    );

    // The pre-scatter probe must NOT manufacture a meta-implied
    // fan-out: the real rule carries `scatter`, which disables the
    // meta-implied group/pair branch (`rule_fanout_branch` requires
    // `scatter.is_none()`), so the scatter-only name is not supplied.
    let meta_implied = r#"
        [workflow]
        name = "scatter-meta-implied"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { lane = "L1" }

        [[rules]]
        name = "split"
        output = ["{meta.lane}.out"]
        shell = "echo {values.lane} > {output}"

        [rules.scatter]
        variable = "lane"
        values = ["a"]
    "#;
    let mut config = WorkflowConfig::parse(meta_implied).unwrap();
    assert!(
        validate_format(&config)
            .diagnostics
            .iter()
            .any(|d| d.code == "E024"),
        "the metadata column is not supplied by the real (scatter) branch"
    );
    config.expand_wildcards().unwrap();
    let findings = reserved_placeholder_findings(&config);
    assert!(
        !findings.is_empty() && findings.iter().all(|f| f.contains("{values.lane}")),
        "the plan gate must agree with validate: {findings:?}"
    );

    // The bare form is the supported spelling and bakes per instance.
    let bare = r#"
        [workflow]
        name = "scatter-bare-variable"

        [[rules]]
        name = "split"
        output = ["chunks/{chunk}.txt"]
        shell = "echo {chunk} > {output}"

        [rules.scatter]
        variable = "chunk"
        values = ["a", "b"]
    "#;
    let mut config = WorkflowConfig::parse(bare).unwrap();
    assert!(
        validate_format(&config)
            .diagnostics
            .iter()
            .all(|d| d.code != "E024")
    );
    config.expand_wildcards().unwrap();
    assert!(reserved_placeholder_findings(&config).is_empty());
    assert_eq!(
        config.get_rule("split_a").unwrap().shell.as_deref(),
        Some("echo a > {output}")
    );
}

/// Issue #1477 final review: `envvars` values, string parameter
/// values, and the `benchmark` path never receive the values-namespace
/// expansion, so `{values.<name>}` there is unbound EVEN when a
/// declared table or a fan-out combo supplies the same name on command
/// surfaces. validate and the expanded plan gate must agree with the
/// execution-time gate (which fails the run).
#[test]
fn e024_values_namespace_never_binds_non_expanded_surfaces() {
    // Validate E024 count + expanded plan-gate finding count.
    let counts = |toml: &str| -> (usize, usize) {
        let mut config = WorkflowConfig::parse(toml).unwrap();
        let validate_count = validate_format(&config)
            .diagnostics
            .iter()
            .filter(|d| d.code == "E024")
            .count();
        config.expand_wildcards().unwrap();
        let plan = reserved_placeholder_findings(&config);
        (validate_count, plan.len())
    };

    // (a) envvars, bound by BOTH a group metadata column and a declared
    // table of the same name: neither can bind the namespaced form on
    // an envvars value.
    let envvars = r#"
        [workflow]
        name = "envvars-surface"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { lane = "L1" }

        [[values]]
        name = "lane"
        values = ["L1"]

        [[rules]]
        name = "merge"
        input = ["raw/{lane}/{sample}.txt"]
        output = ["merged/{lane}/{sample}.txt"]
        envvars = { X = "{values.lane}" }
        shell = "echo $X > {output}"
    "#;
    let (validate, plan) = counts(envvars);
    assert_eq!(validate, 1, "envvars surface must be E024");
    assert_eq!(plan, 1, "the plan gate must agree with validate");
    // The bare spelling on envvars is the executor's supported form.
    let bare = envvars.replace("{values.lane}", "{lane}");
    assert_eq!(counts(&bare), (0, 0), "bare envvars tokens are not E024");

    // (b) string params: interpolated after placeholder resolution.
    let params = r#"
        [workflow]
        name = "params-surface"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        metadata = { lane = "L1" }

        [[rules]]
        name = "merge"
        input = ["raw/{pair_id}.txt"]
        output = ["merged/{pair_id}.txt"]
        params = { p = "{values.lane}" }
        shell = "echo {params.p} > {output}"
    "#;
    let (validate, plan) = counts(params);
    assert_eq!(validate, 1, "parameter surface must be E024");
    assert_eq!(plan, 1, "the plan gate must agree with validate");

    // (c) benchmark path.
    let benchmark = r#"
        [workflow]
        name = "benchmark-surface"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { lane = "L1" }

        [[rules]]
        name = "merge"
        input = ["raw/{sample}.txt"]
        output = ["merged/{sample}.txt"]
        benchmark = "bench/{values.lane}.tsv"
        shell = "echo hi > {output}"
    "#;
    let (validate, plan) = counts(benchmark);
    assert_eq!(validate, 1, "benchmark surface must be E024");
    assert_eq!(plan, 1, "the plan gate must agree with validate");

    // (d) a truly unbound name on those surfaces fails the same way.
    let typo = benchmark.replace("{values.lane}", "{values.typo}");
    let (validate, plan) = counts(&typo);
    assert_eq!(validate, 1);
    assert_eq!(plan, 1);

    // (e) the two values-namespace sub-classes are distinguishable so
    // `validate --as-include` can skip only the parent-dependent one.
    let surface_finding = {
        let config = WorkflowConfig::parse(envvars).unwrap();
        let diagnostics = validate_format(&config).diagnostics;
        diagnostics
            .into_iter()
            .find(|d| d.code == "E024")
            .expect("envvars surface finding")
    };
    assert!(is_values_namespace_surface_diagnostic(&surface_finding));
    assert!(!is_values_namespace_placeholder_diagnostic(
        &surface_finding
    ));
    let binding_finding = {
        let config = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "binding-only"

            [[rules]]
            name = "merge"
            input = ["raw/in.txt"]
            output = ["merged.txt"]
            shell = "echo {values.typo} > merged.txt"
            "#,
        )
        .unwrap();
        let diagnostics = validate_format(&config).diagnostics;
        diagnostics
            .into_iter()
            .find(|d| d.code == "E024")
            .expect("binding-class finding")
    };
    assert!(is_values_namespace_placeholder_diagnostic(&binding_finding));
    assert!(!is_values_namespace_surface_diagnostic(&binding_finding));
}

/// Issue #1477 final review: the scatter-variable subtraction must not
/// fire when a PRE-scatter fan-out supplies the same name — a metadata
/// column named like the scatter variable bakes the namespaced form
/// before the scatter pass, so validate stays green and the value is
/// baked into the scattered instance.
#[test]
fn e024_values_namespace_scatter_variable_keeps_a_pre_scatter_binding() {
    let toml = r#"
        [workflow]
        name = "scatter-metadata-binding"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { chunk = "c1" }

        [[rules]]
        name = "split"
        input = ["raw/{sample}.txt"]
        output = ["merged_{sample}.txt"]
        shell = "echo {values.chunk} > {output}"

        [rules.scatter]
        variable = "chunk"
        values = ["a"]
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = validate_format(&config).diagnostics;
    assert!(
        diagnostics.iter().all(|d| d.code != "E024"),
        "a metadata column named like the scatter variable binds the namespaced form: \
         {diagnostics:?}"
    );
    config.expand_wildcards().unwrap();
    assert_eq!(
        reserved_placeholder_findings(&config),
        Vec::<String>::new(),
        "the plan gate must agree with validate"
    );
    let instance = config
        .get_rule("split_cohort_S1_a")
        .expect("the pre-scatter fan-out and scatter pass both ran");
    assert_eq!(
        instance.shell.as_deref(),
        Some("echo c1 > {output}"),
        "the metadata value must be baked before the scatter pass"
    );
    assert_eq!(instance.output.to_vec(), vec!["merged_S1.txt".to_string()]);
}

/// Issue #1477 re-review: a producer's `output_pattern` wildcard is
/// bound only on that producer's actual consumers (the deferral model
/// keys on a bare `{wildcard}` in the rule's consumer fields). A rule
/// referencing only `{values.<wildcard>}` is never deferred, so the
/// token is unbound and E024 fires; a real consumer stays green.
#[test]
fn e024_values_namespace_requires_a_real_output_pattern_consumer() {
    let non_consumer = r#"
        [workflow]
        name = "not-a-consumer"

        [[rules]]
        name = "discover"
        output_pattern = "asm/{assembler}/contigs.fa"
        shell = "echo discovering"

        [[rules]]
        name = "report"
        output = ["report.txt"]
        shell = "echo {values.assembler} > report.txt"
    "#;
    let config = WorkflowConfig::parse(non_consumer).unwrap();
    let diagnostics = validate_format(&config).diagnostics;
    let e024: Vec<_> = diagnostics.iter().filter(|d| d.code == "E024").collect();
    assert_eq!(e024.len(), 1, "{diagnostics:?}");
    assert_eq!(e024[0].rule.as_deref(), Some("report"));
    assert!(
        e024[0].message.contains("{values.assembler}"),
        "{:?}",
        e024[0]
    );

    let consumer = r#"
        [workflow]
        name = "real-consumer"

        [[rules]]
        name = "discover"
        output_pattern = "asm/{assembler}/contigs.fa"
        shell = "echo discovering"

        [[rules]]
        name = "annotate"
        input = ["asm/{assembler}/contigs.fa"]
        output = ["asm/{assembler}/annotated.fa"]
        shell = "echo {values.assembler} > {output}"
    "#;
    let config = WorkflowConfig::parse(consumer).unwrap();
    let diagnostics = validate_format(&config).diagnostics;
    assert!(
        diagnostics.iter().all(|d| d.code != "E024"),
        "a real consumer binds the producer's wildcard: {diagnostics:?}"
    );
}

/// Issue #1477 review: the combine shell is scanned too, so a typo
/// referenced only there fails validate and the expanded plan gate.
#[test]
fn e024_undeclared_values_in_combine_shell_fails_every_gate() {
    let toml = r#"
        [workflow]
        name = "combine-typo"

        [[rules]]
        name = "merge"
        input = ["raw/in.txt"]
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo hi > {output}", combine = { shell = "echo {values.typo} > {output}" } }
    "#;
    let mut config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = validate_format(&config).diagnostics;
    let e024: Vec<_> = diagnostics.iter().filter(|d| d.code == "E024").collect();
    assert_eq!(e024.len(), 1, "{diagnostics:?}");
    assert!(e024[0].message.contains("{values.typo}"), "{:?}", e024[0]);
    assert!(is_values_namespace_placeholder_diagnostic(e024[0]));
    config.expand_wildcards().unwrap();
    let findings = reserved_placeholder_findings(&config);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(
        findings[0].contains("rule 'merge_combine'") && findings[0].contains("{values.typo}"),
        "{findings:?}"
    );
}

/// Issue #1470 review: the static E024 exemption must not out-approximate
/// the runtime binding on a HETEROGENEOUS fan-out. `[[pairs]]` /
/// `[[sample_groups]]` entries carry their own metadata, so a column
/// declared on only some of them is unbound on the rest — validate/lint
/// used to stay green (the union of every declared key) while dry-run/
/// run rejected the instances that never receive it. A name is exempt
/// only when EVERY combo the rule fans out over binds it.
#[test]
fn e024_heterogeneous_fanout_requires_every_combo_binding() {
    // (validate E024 count, expanded plan-gate finding count).
    let counts = |toml: &str| -> (usize, usize) {
        let mut config = WorkflowConfig::parse(toml).unwrap();
        let validate_count = validate_format(&config)
            .diagnostics
            .iter()
            .filter(|d| d.code == "E024")
            .count();
        config.expand_wildcards().unwrap();
        let plan_count = reserved_placeholder_findings(&config).len();
        (validate_count, plan_count)
    };

    // Heterogeneous [[pairs]]: only P1 declares `log`.
    let hetero_pairs = r#"
        [workflow]
        name = "hetero-pairs"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        metadata = { log = "pair-log-1" }

        [[pairs]]
        pair_id = "P2"
        experiment = "S3"
        control = "S4"

        [[rules]]
        name = "merge"
        input = ["raw/{pair_id}.txt"]
        output = ["merged/{pair_id}.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
    "#;
    assert_eq!(counts(hetero_pairs), (1, 1), "heterogeneous pairs");

    // Heterogeneous [[sample_groups]]: only cohort A declares `log`.
    let hetero_groups = r#"
        [workflow]
        name = "hetero-groups"

        [[sample_groups]]
        name = "cohort_a"
        samples = ["S1"]
        metadata = { log = "sample-log-1" }

        [[sample_groups]]
        name = "cohort_b"
        samples = ["S2"]

        [[rules]]
        name = "merge"
        input = ["raw/{sample}.txt"]
        output = ["merged/{sample}.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
    "#;
    assert_eq!(counts(hetero_groups), (1, 1), "heterogeneous groups");

    // Homogeneous stays exempt: every combo binds `log`.
    let homogeneous = r#"
        [workflow]
        name = "homogeneous"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        metadata = { log = "pair-log-1" }

        [[pairs]]
        pair_id = "P2"
        experiment = "S3"
        control = "S4"
        metadata = { log = "pair-log-2" }

        [[rules]]
        name = "merge"
        input = ["raw/{pair_id}.txt"]
        output = ["merged/{pair_id}.txt"]
        transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
    "#;
    assert_eq!(counts(homogeneous), (0, 0), "homogeneous pairs");

    // The intersection is taken over the combos that actually
    // materialize: a per-rule `when` that keeps only P1 (the pair that
    // binds `log`) must not be reported, and one that keeps only P2
    // (the pair that does not) must be.
    let when_keeps_bound = r#"
        [workflow]
        name = "when-keeps-bound"

        [[pairs]]
        pair_id = "P1"
        experiment = "S1"
        control = "S2"
        metadata = { log = "pair-log-1" }

        [[pairs]]
        pair_id = "P2"
        experiment = "S3"
        control = "S4"

        [[rules]]
        name = "merge"
        input = ["raw/{pair_id}.txt"]
        output = ["merged/{pair_id}.txt"]
        when = "wildcard.pair_id == 'P1'"
        transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}" }
    "#;
    assert_eq!(counts(when_keeps_bound), (0, 0), "when keeps bound pair");
    let when_keeps_unbound = when_keeps_bound.replace("== 'P1'", "== 'P2'");
    assert_eq!(
        counts(&when_keeps_unbound),
        (1, 1),
        "when keeps the unbound pair"
    );
}

/// Issue #1463 review F2: a transform map shell becomes the executing
/// instance shell, so the static gates must scan it (validate used to
/// exit 0 while run/dry-run failed after expansion). `{chunks}` stays
/// valid ONLY in the combine shell.
#[test]
fn e024_scans_transform_map_shell_but_allows_combine_chunks() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {input} 2> {log} > {output}", combine = { shell = "cat {chunks} > {output}" } }
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let e024: Vec<&Diagnostic> = result
        .diagnostics
        .iter()
        .filter(|d| d.code == "E024")
        .collect();
    assert_eq!(e024.len(), 1, "{:?}", result.diagnostics);
    assert!(e024[0].message.contains("transform map shell"), "{e024:?}");
    assert!(e024[0].message.contains("{log}"), "{e024:?}");
    assert!(
        !e024[0].message.contains("chunks"),
        "the combine shell's `{{chunks}}` is legitimate: {e024:?}"
    );

    // `{chunks}` in the MAP shell is never injected.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        output = ["merged.txt"]
        transform = { split = { by = "part", values = ["a", "b"] }, map = "cat {chunks} > {output}" }
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().any(|d| {
            d.code == "E024"
                && d.message.contains("transform map shell")
                && d.message.contains("{chunks}")
        }),
        "{:?}",
        result.diagnostics
    );
}

/// Issue #1463 review F3: `{log[N]}` for N > 0 is never substituted even
/// when `log =` is declared; the hint must not tell the user to declare
/// what already exists.
#[test]
fn e024_flags_log_index_out_of_range_even_when_declared() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "probe"
        log = "logs/probe.log"
        output = ["probe.txt"]
        shell = "echo hi > probe.txt 2> {log[1]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let hit = result
        .diagnostics
        .iter()
        .find(|d| d.code == "E024")
        .expect("out-of-range {log[1]} must be flagged");
    let suggestion = hit.suggestion.as_deref().unwrap_or_default();
    assert!(suggestion.contains("use `{log}`"), "{suggestion}");
    assert!(
        !suggestion.contains("declare `log ="),
        "log is already declared: {suggestion}"
    );
}

/// Issue #1463 review F1: surfaces that are never placeholder-rendered
/// (envvars values, referenced string parameters, output paths) cannot
/// be fixed by declaring `log =`; they are flagged with a surface fix.
#[test]
fn e024_flags_reserved_tokens_on_never_rendered_surfaces() {
    // envvars value, even with log declared.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "probe"
        log = "logs/probe.log"
        envvars = { PATH_EXTRA = "{log}" }
        output = ["probe.txt"]
        shell = "echo hi > probe.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let hit = result
        .diagnostics
        .iter()
        .find(|d| d.code == "E024")
        .expect("an envvars value is never placeholder-rendered");
    assert!(hit.message.contains("envvars value"), "{hit:?}");
    assert!(
        !hit.suggestion
            .as_deref()
            .unwrap_or_default()
            .contains("declare `log ="),
        "declaring log cannot fix an envvars value: {hit:?}"
    );

    // Output path, even with log declared.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "probe"
        log = "logs/probe.log"
        output = ["{log}.txt"]
        shell = "echo hi > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let hit = result
        .diagnostics
        .iter()
        .find(|d| d.code == "E024")
        .expect("output paths never receive placeholder values");
    assert!(hit.message.contains("output path"), "{hit:?}");

    // A string parameter is flagged only when a rendered command
    // interpolates it.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "unreferenced"
        log = "logs/unreferenced.log"
        params = { label = "{log}" }
        output = ["out1.txt"]
        shell = "echo hi > out1.txt"

        [[rules]]
        name = "referenced"
        log = "logs/referenced.log"
        params = { label = "{log}" }
        output = ["out2.txt"]
        shell = "echo {params.label} > out2.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let hits: Vec<&Diagnostic> = result
        .diagnostics
        .iter()
        .filter(|d| d.code == "E024")
        .collect();
    assert_eq!(hits.len(), 1, "{:?}", result.diagnostics);
    assert_eq!(hits[0].rule.as_deref(), Some("referenced"));
    assert!(hits[0].message.contains("parameter value"), "{hits:?}");
}

/// A bare reserved token in an output path is UNCONDITIONAL: the
/// output-path gate rejects it even when `strict_placeholders` is
/// disabled, so the plan-time gate must fail closed on it (unlike a
/// command/envvars/parameter token, which the switch can soften).
#[test]
fn unconditional_e024_covers_output_paths_only() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "out"
        log = "logs/out.log"
        output = ["{log}.txt"]
        shell = "echo hi > out.txt"

        [[rules]]
        name = "cmd"
        log = "logs/cmd.log"
        output = ["cmd.txt"]
        shell = "echo hi > cmd.txt 2> {log}"

        [[rules]]
        name = "env"
        log = "logs/env.log"
        envvars = { X = "{log}" }
        output = ["env.txt"]
        shell = "echo hi > env.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let unconditional = unconditional_reserved_placeholder_findings(&config);
    assert_eq!(unconditional.len(), 1, "{unconditional:?}");
    assert!(
        unconditional[0].contains("rule 'out'"),
        "only the output-path token is unconditional: {unconditional:?}"
    );

    // `{log[1]}` is namespaced, so the output-path residual check is
    // gated by `strict_placeholders` — not unconditional.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "out"
        log = "logs/out.log"
        output = ["{log[1]}.txt"]
        shell = "echo hi > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    assert!(
        unconditional_reserved_placeholder_findings(&config).is_empty(),
        "a namespaced log token is softened by the escape hatch"
    );

    // Always-substituted command tokens (`{threads}`, `{input}`, …) are
    // engine-reserved too: in an output path the residual gate rejects
    // them unconditionally (delta review item 4), while their use in a
    // command remains legitimate.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "threads_out"
        output = ["{threads}.txt"]
        shell = "echo hi > out.txt"

        [[rules]]
        name = "threads_cmd"
        output = ["cmd.txt"]
        shell = "echo {threads} {effective_threads} > cmd.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let unconditional = unconditional_reserved_placeholder_findings(&config);
    assert_eq!(unconditional.len(), 1, "{unconditional:?}");
    assert!(
        unconditional[0].contains("rule 'threads_out'") && unconditional[0].contains("{threads}"),
        "only the output-path command token is unconditional: {unconditional:?}"
    );

    // Bare `{input}`/`{output}` are outside the scanner's namespaced
    // I/O vocabulary (it requires a selector), but the output-path gate
    // rejects them all the same — the static scan must see them
    // (issue #1463 second delta review item 2).
    for token in ["{input}", "{output}"] {
        let toml = format!(
            "[workflow]\nname = \"test\"\n\n[[rules]]\nname = \"bare_io\"\n\
             input = [\"a.txt\"]\noutput = [\"{token}.txt\"]\nshell = \"true\"\n"
        );
        let config = WorkflowConfig::parse(&toml).unwrap();
        let unconditional = unconditional_reserved_placeholder_findings(&config);
        assert_eq!(unconditional.len(), 1, "{token}: {unconditional:?}");
        assert!(
            unconditional[0].contains("rule 'bare_io'") && unconditional[0].contains(token),
            "{token}: {unconditional:?}"
        );
    }
}

/// A log path referencing its own placeholder is a self-reference the
/// renderer deliberately keeps literal — the static gate must flag it
/// with the self-reference fix, not "declare log".
#[test]
fn e024_flags_a_self_referential_log_path() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "probe"
        log = "{log}.txt"
        output = ["probe.txt"]
        shell = "echo hi > probe.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let hit = result
        .diagnostics
        .iter()
        .find(|d| d.code == "E024")
        .expect("a self-referential log path must be flagged");
    assert!(
        hit.suggestion
            .as_deref()
            .unwrap_or_default()
            .contains("cannot reference"),
        "{hit:?}"
    );
}

#[test]
fn lint_when_unbound_wildcard_key_fires_w027() {
    // Issue #85: a `when` referencing `wildcard.<key>` that no pair/
    // group metadata or [[values]] table can bind now evaluates false
    // (the rule never runs) — the lint must say so instead of the
    // incident repeating silently.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "download_sra"
        output = ["raw/{sample}.fq"]
        when = "wildcard.input_type == 'srr'"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w027: Vec<&Diagnostic> = diagnostics.iter().filter(|d| d.code == "W027").collect();
    assert_eq!(
        w027.len(),
        1,
        "one W027 for unbound 'input_type', got: {diagnostics:?}"
    );
    assert!(w027[0].message.contains("input_type"));
    assert_eq!(w027[0].severity, Severity::Warning);
    assert_eq!(w027[0].rule.as_deref(), Some("download_sra"));
}

#[test]
fn lint_len_non_numeric_comparison_fires_w029() {
    // Issue #252: `len()` compares element counts; comparing against a
    // non-numeric literal is a silent always-false — warn.
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        gene_sets = ["hallmark"]

        [[rules]]
        name = "enrich"
        input = ["sets.txt"]
        output = ["out.txt"]
        when = "len(config.gene_sets) > 'few'"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let w029: Vec<&Diagnostic> = result
        .diagnostics
        .iter()
        .filter(|d| d.code == "W029")
        .collect();
    assert_eq!(w029.len(), 1, "one W029, got: {:?}", result.diagnostics);
    assert!(w029[0].message.contains("gene_sets"));
    assert_eq!(w029[0].severity, Severity::Warning);

    // Numeric comparisons never flag.
    let ok_toml = toml.replace("len(config.gene_sets) > 'few'", "len(config.gene_sets) > 0");
    let ok = WorkflowConfig::parse(&ok_toml).unwrap();
    assert!(
        validate_format(&ok)
            .diagnostics
            .iter()
            .all(|d| d.code != "W029")
    );
}

#[test]
fn lint_when_bindable_wildcard_keys_are_silent() {
    // Standard pair/group keys, declared metadata keys, and [[values]]
    // names are all bindable per instance — no W027.
    let toml = r#"
        [workflow]
        name = "test"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]
        metadata = { input_type = "srr" }

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"
        metadata = { source = "sra" }

        [[values]]
        name = "assembler"
        values = ["spades"]

        [[rules]]
        name = "sra_download"
        input = ["raw/{sample}.fq"]
        output = ["out/{sample}.fq"]
        when = "wildcard.input_type == 'srr'"
        shell = "echo {input}"

        [[rules]]
        name = "pair_step"
        input = ["reads/{pair_id}.fq"]
        output = ["out/{pair_id}.bam"]
        when = "wildcard.control != '' && wildcard.source == 'sra'"
        shell = "echo {input}"

        [[rules]]
        name = "value_step"
        input = ["x_{assembler}.txt"]
        output = ["y_{assembler}.txt"]
        when = "wildcard.assembler == 'spades'"
        shell = "echo {input}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w027: Vec<&Diagnostic> = diagnostics.iter().filter(|d| d.code == "W027").collect();
    assert_eq!(
        w027.len(),
        0,
        "declared metadata and values keys must not fire W027: {diagnostics:?}"
    );
}

/// Issue #1669 review: a rule's own `scatter.variable` is a valid
/// `wildcard.<key>` binding (evaluated per scatter instance at plan and
/// execution time), so W027 must not claim the rule never runs.
#[test]
fn lint_scatter_wildcard_when_is_silent() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "sc"
        input = ["in.txt"]
        output = ["out/{chr}.txt"]
        scatter = { variable = "chr", values = ["chr1", "chr2"] }
        when = "wildcard.chr == 'chr1'"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w027: Vec<&Diagnostic> = diagnostics.iter().filter(|d| d.code == "W027").collect();
    assert!(
        w027.is_empty(),
        "a rule's own scatter variable must satisfy W027: {diagnostics:?}"
    );
}

#[test]
fn lint_declared_sample_sources_are_silent() {
    // sample_pattern, sample groups, pairs, values tables, and engine
    // placeholders all keep the wildcard expandable — no W024.
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        sample_pattern = "data/{sample}.txt"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]
        metadata = { batch = "A" }

        [[pairs]]
        pair_id = "P1"
        experiment = "T1"
        control = "N1"
        metadata = { lane = "L1" }

        [[values]]
        name = "assembler"
        values = ["spades", "megahit"]

        [[rules]]
        name = "gen"
        input = ["data/{sample}_{batch}.txt"]
        output = ["out_{sample}.txt"]
        shell = "echo {threads} {input} {output} {assembler} {experiment} {pair_id} {lane} > {log}"

        [[rules]]
        name = "split_gen"
        input = ["x_{assembler}.txt"]
        output = ["y_{assembler}.txt"]
        scatter = { variable = "assembler", values = ["spades", "megahit"] }
        shell = "echo {assembler}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W024"),
        "no W024 expected, got: {diagnostics:?}"
    );
}

#[test]
fn lint_underscore_split_variable_is_not_literal() {
    // Transform split variables (`_`-prefixed) are engine-managed —
    // never flagged as undeclared.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "map"
        output = ["chunk_{_part}.txt"]
        shell = "echo {_part}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(!diagnostics.iter().any(|d| d.code == "W024"));
}

#[test]
fn undefined_config_refs_covers_all_surfaces() {
    // The shared E005 gate (issue #142 H1): shell, script, input,
    // output, and when must all flag an unknown `{config.*}` key.
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        good = "yes"

        [[rules]]
        name = "gen"
        input = ["{config.ineed_input}.txt"]
        output = ["{config.ineed_output}.txt"]
        script = "scripts/{config.ineed_script}.sh"
        shell = "echo {config.ineed_shell}"
        when = "config.ineed_when"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let rule = config.rules[0].clone();
    let diags = undefined_config_refs(&rule, &config);
    let codes: Vec<&str> = diags.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, vec!["E005"; 5], "one E005 per surface: {diags:?}");
    let joined = diags
        .iter()
        .map(|d| d.message.as_str())
        .collect::<Vec<_>>()
        .join(" | ");
    for key in [
        "ineed_shell",
        "ineed_script",
        "ineed_input",
        "ineed_output",
        "ineed_when",
    ] {
        assert!(joined.contains(key), "missing {key}: {joined}");
    }
    for d in &diags {
        assert_eq!(d.rule.as_deref(), Some("gen"));
        assert!(d.suggestion.is_some());
    }
    // Defined keys never flag.
    let defined_toml = r#"
        [workflow]
        name = "test"

        [config]
        good = "yes"

        [[rules]]
        name = "gen"
        input = ["{config.good}.txt"]
        output = ["{config.good}_out.txt"]
        shell = "echo {config.good}"
        when = "config.good"
    "#;
    let defined = WorkflowConfig::parse(defined_toml).unwrap();
    assert!(undefined_config_refs(&defined.rules[0], &defined).is_empty());
}

#[test]
fn lint_missing_log() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w004 = diagnostics
        .iter()
        .find(|d| d.code == "W004")
        .expect("W004 expected for shell rule without log");
    // Re-tiered to Info by #375 D5: the engine captures stdout/stderr
    // into job records regardless of `log`, so this is advisory.
    assert_eq!(w004.severity, Severity::Info);
}

#[test]
fn lint_w023_aggregated_per_command_source() {
    // #375 D5: one W023 per command source, not one per matching
    // pattern. This rule trips three idioms in each of two commands.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "noisy"
        output = ["out.txt"]
        shell = """
        v=$(echo 1) && old=$(echo 2); rm -rf staging/`basename $v`
        """
        pre_exec = "rm -rf tmp/$(pwd) && eval echo x | bash"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = validate_format(&config).diagnostics;
    let w023: Vec<_> = diagnostics.iter().filter(|d| d.code == "W023").collect();
    assert_eq!(
        w023.len(),
        2,
        "expected exactly one W023 per command source, got {w023:?}"
    );
    assert!(w023.iter().all(|d| d.severity == Severity::Warning));
    // Aggregated message names every matched idiom, not just the first.
    let shell_msg = w023
        .iter()
        .find(|d| d.message.starts_with("shell "))
        .expect("W023 for the shell command");
    assert!(shell_msg.message.contains("command substitution via $()"));
    assert!(
        shell_msg
            .message
            .contains("command substitution via backticks")
    );
    assert!(shell_msg.message.contains("recursive force removal"));
}

#[test]
fn when_bare_identifier_flagged_e018() {
    // Issue #791: an unrecognized bare identifier has no defined value, and
    // since issue #1717 the evaluator fails closed on it (the condition is
    // false and the rule never runs). The shared gate rejects it at
    // validate/lint time so a misspelled gate is loud, not silent.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step"
        when = 'params_mode == 1'
        output = ["out.txt"]
        shell = "echo ran > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diags = undefined_config_refs(&config.rules[0].clone(), &config);
    let e018: Vec<_> = diags.iter().filter(|d| d.code == "E018").collect();
    assert_eq!(e018.len(), 1, "bare identifier must fire E018: {diags:?}");
    assert_eq!(e018[0].severity, Severity::Error);
    assert!(e018[0].message.contains("params_mode"));
    assert!(
        e018[0].message.contains("fails closed"),
        "E018 message must state the fail-closed consequence: {}",
        e018[0].message
    );

    // Bare-identifier truthiness is equally undefined.
    let toml_truthy = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step"
        when = "foo"
        output = ["out.txt"]
        shell = "echo ran > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml_truthy).unwrap();
    let diags = undefined_config_refs(&config.rules[0].clone(), &config);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E018" && d.message.contains("foo")),
        "bare truthiness must fire E018: {diags:?}"
    );
}

#[test]
fn when_vocabulary_shapes_not_flagged_e018() {
    // Every documented `when` shape must stay clean.
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        mode = "WGS"
        min_reads = 1000
        gene_sets = ["a", "b"]
        samples = ["S1"]

        [[rules]]
        name = "cmp"
        when = 'config.mode == "WGS" && len(config.gene_sets) > 0'
        output = ["a.txt"]
        shell = "touch a.txt"

        [[rules]]
        name = "truthy"
        when = "config.samples"
        output = ["b.txt"]
        shell = "touch b.txt"

        [[rules]]
        name = "fns"
        when = 'file_exists("panel.vcf.gz") && reads_count("{sample}/trim.fq") > config.min_reads'
        output = ["c.txt"]
        shell = "touch c.txt"

        [[rules]]
        name = "placeholders"
        when = "{sample} != ''"
        output = ["d.txt"]
        shell = "touch d.txt"

        [[rules]]
        name = "literals"
        when = "'S1' == 'S1'"
        output = ["e.txt"]
        shell = "touch e.txt"

        [[rules]]
        name = "bools"
        when = "true"
        output = ["f.txt"]
        shell = "touch f.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    for rule in &config.rules {
        let diags = undefined_config_refs(rule, &config);
        assert!(
            !diags.iter().any(|d| d.code == "E018"),
            "rule '{}' must be clean: {diags:?}",
            rule.name
        );
    }
}

#[test]
fn when_braced_config_placeholder_clean_when_defined_e005_when_undefined() {
    // Issue #1717: the braced `{config.mode}` form in a `when` condition
    // must pass both E018 (unrecognized bare identifier) and E005 when the
    // key is declared under [config], and must fail E005 when it is not.
    let defined = r#"
        [workflow]
        name = "test"

        [config]
        mode = "a"

        [[rules]]
        name = "step"
        when = "{config.mode} == 'b'"
        output = ["out.txt"]
        shell = "echo ran > out.txt"
    "#;
    let config = WorkflowConfig::parse(defined).unwrap();
    let diags = undefined_config_refs(&config.rules[0].clone(), &config);
    assert!(
        !diags.iter().any(|d| d.code == "E018" || d.code == "E005"),
        "defined {{config.mode}} must be clean: {diags:?}"
    );
    let lint = lint_format(&config, None);
    assert!(
        !lint.iter().any(|d| d.code == "E018" || d.code == "E005"),
        "lint must not flag defined {{config.mode}}: {lint:?}"
    );

    let undefined = r#"
        [workflow]
        name = "test"

        [config]
        mode = "a"

        [[rules]]
        name = "step"
        when = "{config.nope} == 'b'"
        output = ["out.txt"]
        shell = "echo ran > out.txt"
    "#;
    let config = WorkflowConfig::parse(undefined).unwrap();
    let diags = undefined_config_refs(&config.rules[0].clone(), &config);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E005" && d.message.contains("nope")),
        "undefined {{config.nope}} must fire E005: {diags:?}"
    );

    // The E018 suggestion no longer implies `{...}` placeholders are opaque:
    // it mentions the braced config form the evaluator accepts.
    let bare = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step"
        when = 'params_mode == 1'
        output = ["out.txt"]
        shell = "echo ran > out.txt"
    "#;
    let config = WorkflowConfig::parse(bare).unwrap();
    let diags = undefined_config_refs(&config.rules[0].clone(), &config);
    let suggestion = diags
        .iter()
        .find(|d| d.code == "E018")
        .and_then(|d| d.suggestion.clone())
        .unwrap_or_default();
    assert!(
        suggestion.contains("{config."),
        "E018 suggestion should mention braced config keys: {suggestion}"
    );
    assert!(
        suggestion.contains("comparison operand (either side)"),
        "E018 suggestion should accept braced operands on either side: {suggestion}"
    );
}

#[test]
fn when_unknown_function_head_flagged_e018() {
    // An unknown `name(` call is an unrecognized atom — the evaluator
    // falls closed on it, so it must be flagged like a bare identifier.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step"
        when = "metadata_mode('sample_sheet.tsv') == 'paired'"
        output = ["out.txt"]
        shell = "echo ran > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diags = undefined_config_refs(&config.rules[0].clone(), &config);
    let e018: Vec<_> = diags.iter().filter(|d| d.code == "E018").collect();
    assert_eq!(e018.len(), 1, "unknown fn head must fire E018: {diags:?}");
    assert!(e018[0].message.contains("metadata_mode"));
}

#[test]
fn hyphenated_config_keys_wire_through_every_ref_scanner() {
    // Issue #1717 follow-up: the config-key grammar matches
    // `config/model.rs` — dotted and hyphenated keys such as `my-key`
    // are one reference, not a bare identifier split at the hyphen.
    // 1. W029 on a braced `len()` comparison.
    let len_toml = r#"
        [workflow]
        name = "test"

        [config]
        my-key = ["a"]

        [[rules]]
        name = "r"
        output = ["out.txt"]
        shell = "echo hi"
        when = "len({config.my-key}) > 'few'"
    "#;
    let config = WorkflowConfig::parse(len_toml).unwrap();
    let diags = undefined_config_refs(&config.rules[0], &config);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "W029" && d.message.contains("my-key")),
        "braced len({{config.my-key}}) must flag W029: {diags:?}"
    );
    assert!(
        diags.iter().all(|d| d.code != "E005" && d.code != "E018"),
        "defined hyphenated key must be clean: {diags:?}"
    );

    // 2. E005 for an undefined hyphenated key in a `when` comparison.
    let when_toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "r"
        output = ["out.txt"]
        shell = "echo hi"
        when = "config.my-key == 'x'"
    "#;
    let config = WorkflowConfig::parse(when_toml).unwrap();
    let diags = undefined_config_refs(&config.rules[0], &config);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E005" && d.message.contains("my-key")),
        "undefined config.my-key in when must fire E005: {diags:?}"
    );
    assert!(
        diags.iter().all(|d| d.code != "E018"),
        "config.my-key is a reference, not a bare identifier: {diags:?}"
    );

    // 3. E005 for an undefined hyphenated key in a shell placeholder.
    let shell_toml = r#"
        [workflow]
        name = "test"

        [config]
        my-key = "x"

        [[rules]]
        name = "r"
        output = ["out.txt"]
        shell = "echo {config.my-key} {config.other-key}"
    "#;
    let config = WorkflowConfig::parse(shell_toml).unwrap();
    let diags = undefined_config_refs(&config.rules[0], &config);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E005" && d.message.contains("other-key")),
        "undefined {{config.other-key}} in shell must fire E005: {diags:?}"
    );
    assert!(
        diags.iter().all(|d| !d.message.contains("'my-key'")),
        "defined {{config.my-key}} must be clean: {diags:?}"
    );
}

#[test]
fn workflow_stats_basic() {
    let config = WorkflowConfig::parse(sample_workflow()).unwrap();
    let stats = workflow_stats(&config);
    assert_eq!(stats.rule_count, 2);
    assert_eq!(stats.shell_rules, 2);
    assert_eq!(stats.dependency_count, 1);
    assert!(stats.environments.contains(&"conda".to_string()));
    assert!(stats.environments.contains(&"docker".to_string()));
    assert!(stats.wildcard_names.contains(&"sample".to_string()));
}

#[test]
fn format_roundtrip() {
    let config = WorkflowConfig::parse(sample_workflow()).unwrap();
    let formatted = format_workflow(&config);
    // The formatted output should be valid TOML that can be re-parsed
    let reparsed = WorkflowConfig::parse(&formatted).unwrap();
    assert_eq!(reparsed.workflow.name, config.workflow.name);
    assert_eq!(reparsed.rules.len(), config.rules.len());
}

/// Declarative `[config]` entries (`key = { default = … }`) populate the
/// internal `config_meta` map. That map must never leak into formatted
/// output: `config_meta` is not a .oxoflow top-level key, so a formatted
/// workflow that emitted it would fail reparse with E017. Instead the
/// declaration itself is re-emitted (issue #1832).
#[test]
fn format_omits_config_meta_and_output_reparses() {
    let src = r#"
[workflow]
name = "declarative"
version = "1.0.0"

[config]
threads = { default = 4, help = "thread count" }
results = "out"

[[rules]]
name = "step1"
output = ["{config.results}/done.txt"]
shell = "echo done > {config.results}/done.txt"
"#;
    let config = WorkflowConfig::parse(src).unwrap();
    assert!(
        !config.config_meta.is_empty(),
        "precondition: declarative entry populates config_meta"
    );
    let formatted = format_workflow(&config);
    assert!(
        !formatted.contains("config_meta"),
        "config_meta leaked into formatted output:\n{formatted}"
    );
    let reparsed = WorkflowConfig::parse(&formatted).unwrap_or_else(|e| {
        panic!("formatted declarative workflow must reparse: {e}\n{formatted}")
    });
    // The declaration survives (default + help), and the default remains the
    // runtime value for `{config.threads}`.
    let threads = &reparsed.config_meta["threads"];
    assert_eq!(threads.default.as_deref(), Some("4"));
    assert_eq!(threads.help.as_deref(), Some("thread count"));
    assert_eq!(
        reparsed.config.get("threads").and_then(|v| v.as_str()),
        Some("4")
    );
}

/// `format` output must be byte-identical across runs: WorkflowConfig has
/// HashMap fields whose iteration order is process-random, and a flaky
/// ordering makes the `--check` gate fail nondeterministically (it would
/// flag formatted files as dirty and pass unformatted ones by luck).
/// Mirrors `fingerprint_deterministic_regardless_of_hashmap_order` in
/// config_impact.rs.
#[test]
fn format_output_deterministic_regardless_of_hashmap_order() {
    // ≥2 config keys is the minimum for observable shuffling.
    let src = r#"
[workflow]
name = "multi-config"
version = "1.0.0"

[config]
alpha = "a"
bravo = "b"
charlie = "c"
delta = "d"
echo = "e"
foxtrot = "f"

[defaults]
threads = 4

[[rules]]
name = "step1"
output = ["{config.results}/done.txt"]
shell = "echo {config.alpha} > {config.results}/done.txt"
"#;
    // A single process serializes the same HashMap iteration order every
    // time, so compare against the Value-sorted canonical form instead of
    // a second in-process run: the assertion is that direct struct
    // serialization and the canonical roundtrip agree byte-for-byte,
    // i.e. the HashMap order reached the output unchanged.
    let config = WorkflowConfig::parse(src).unwrap();
    let formatted = format_workflow(&config);
    let value = toml::Value::try_from(&config).unwrap();
    let canonical = toml::to_string_pretty(&value).unwrap();
    assert_eq!(
        formatted, canonical,
        "format output must equal the Value-sorted canonical form"
    );
    // And the canonical form must itself reparse to the same workflow.
    let reparsed = WorkflowConfig::parse(&canonical).unwrap();
    assert_eq!(reparsed.config.len(), 6);
    assert_eq!(reparsed.rules.len(), 1);
}

#[test]
fn format_version_is_set() {
    let config = WorkflowConfig::parse(sample_workflow()).unwrap();
    let result = validate_format(&config);
    assert_eq!(result.format_version, FORMAT_VERSION);
}

#[test]
fn validation_result_methods() {
    let config = WorkflowConfig::parse(sample_workflow()).unwrap();
    let result = validate_format(&config);
    assert!(!result.has_errors());
    assert!(result.errors().is_empty());
}

#[test]
fn diagnostic_display() {
    let d = Diagnostic {
        severity: Severity::Error,
        message: "test error".to_string(),
        rule: Some("step1".to_string()),
        code: "E001".to_string(),
        suggestion: None,
        coercion_rule: None,
    };
    let s = format!("{}", d);
    assert!(s.contains("E001"));
    assert!(s.contains("error"));
    assert!(s.contains("step1"));
}

#[test]
fn severity_ordering() {
    assert!(Severity::Info < Severity::Warning);
    assert!(Severity::Warning < Severity::Error);
}

// -- verify_schema tests -------------------------------------------------

#[test]
fn verify_schema_valid() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
    "#;
    let result = verify_schema(toml);
    assert!(result.valid);
    assert!(result.diagnostics.is_empty());
}

#[test]
fn verify_schema_invalid_toml() {
    let result = verify_schema("this is not valid toml {{{");
    assert!(!result.valid);
    assert!(result.diagnostics.iter().any(|d| d.code == "S001"));
}

#[test]
fn verify_schema_missing_workflow() {
    let toml = r#"
        [[rules]]
        name = "step1"
    "#;
    let result = verify_schema(toml);
    assert!(!result.valid);
    assert!(result.diagnostics.iter().any(|d| d.code == "S002"));
}

#[test]
fn verify_schema_missing_workflow_name() {
    let toml = r#"
        [workflow]
        version = "1.0"
    "#;
    let result = verify_schema(toml);
    assert!(!result.valid);
    assert!(result.diagnostics.iter().any(|d| d.code == "S003"));
}

#[test]
fn verify_schema_rule_missing_name() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        shell = "echo hi"
    "#;
    let result = verify_schema(toml);
    assert!(!result.valid);
    assert!(result.diagnostics.iter().any(|d| d.code == "S005"));
}

#[test]
fn verify_schema_unknown_top_level_key() {
    let toml = r#"
        [workflow]
        name = "test"

        [custom_section]
        key = "value"
    "#;
    let result = verify_schema(toml);
    assert!(result.valid); // warnings don't make it invalid
    assert!(result.diagnostics.iter().any(|d| d.code == "S006"));
}

#[test]
fn verify_schema_format_version_set() {
    let toml = r#"
        [workflow]
        name = "test"
    "#;
    let result = verify_schema(toml);
    assert_eq!(result.format_version, FORMAT_VERSION);
}

#[test]
fn verify_schema_known_keys_no_warning() {
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        ref = "/ref.fa"

        [defaults]
        threads = 4

        [report]
        template = "default"
    "#;
    let result = verify_schema(toml);
    assert!(result.valid);
    assert!(!result.diagnostics.iter().any(|d| d.code == "S006"));
}

#[test]
fn verify_schema_s006_matches_parser_whitelist() {
    // The S006 list IS the parser's E017 whitelist
    // (`config::TOP_LEVEL_KEYS`) — a hand-copied lint list once drifted
    // and flagged the documented `[[values]]` section (and `metadata`,
    // `references`, `reference_dir`, `webhook`) as unknown while they
    // parsed fine. Every whitelisted section must lint clean.
    let bodies: &[(&str, &str)] = &[
        ("values", "[[values]]\nname = \"v\"\nvalues = [\"a\"]"),
        ("metadata", "[metadata]\nS1 = { tissue = \"tumor\" }"),
        ("references", "[references]\ngenome = \"hg38\""),
        ("reference_dir", "[reference_dir]\npath = \"refs\""),
        ("webhook", "[webhook]\nurl = \"https://example.com\""),
    ];
    for (section, body) in bodies {
        let toml = format!(
            "[workflow]\nname = \"test\"\n\n{body}\n\n[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo hi\"\n"
        );
        let result = verify_schema(&toml);
        assert!(
            !result.diagnostics.iter().any(|d| d.code == "S001"),
            "test fixture for [{section}] must be valid TOML or the S006 assert below is vacuous: {result:?}",
            section = section
        );
        assert!(
            !result.diagnostics.iter().any(|d| d.code == "S006"),
            "documented section [{section}] must not be flagged unknown: {result:?}"
        );
    }
}

// -- check_format_version tests ------------------------------------------

#[test]
fn check_format_version_exact_match() {
    assert!(check_format_version("1.0"));
}

#[test]
fn check_format_version_compatible() {
    assert!(check_format_version("1.1"));
    assert!(check_format_version("1.99"));
}

#[test]
fn check_format_version_incompatible() {
    assert!(!check_format_version("2.0"));
    assert!(!check_format_version("0.9"));
}

// -- format_workflow new fields roundtrip tests ---------------------------

#[test]
fn format_roundtrip_with_when() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "conditional"
        output = ["out.txt"]
        shell = "echo hi"
        when = "config.enabled"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(formatted.contains("when = \"config.enabled\""));
    let reparsed = WorkflowConfig::parse(&formatted).unwrap();
    assert_eq!(reparsed.rules[0].when.as_deref(), Some("config.enabled"));
}

#[test]
fn format_roundtrip_with_retries() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "flaky"
        output = ["out.txt"]
        shell = "echo hi"
        retries = 3
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(formatted.contains("retries = 3"));
    let reparsed = WorkflowConfig::parse(&formatted).unwrap();
    assert_eq!(reparsed.rules[0].retries, 3);
}

#[test]
fn format_roundtrip_with_temp_and_protected_output() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        output = ["sorted.bam"]
        shell = "sort input > sorted.bam"
        temp_output = ["unsorted.bam"]
        protected_output = ["sorted.bam"]
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(formatted.contains("temp_output"));
    assert!(formatted.contains("protected_output"));
    let reparsed = WorkflowConfig::parse(&formatted).unwrap();
    assert_eq!(reparsed.rules[0].temp_output, vec!["unsorted.bam"]);
    assert_eq!(reparsed.rules[0].protected_output, vec!["sorted.bam"]);
}

#[test]
fn format_roundtrip_with_input_function() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "dynamic"
        output = ["out.txt"]
        shell = "process"
        input_function = "get_inputs"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(formatted.contains("input_function = \"get_inputs\""));
    let reparsed = WorkflowConfig::parse(&formatted).unwrap();
    assert_eq!(
        reparsed.rules[0].input_function.as_deref(),
        Some("get_inputs")
    );
}

#[test]
fn format_roundtrip_with_scatter() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "per_sample"
        input = ["{sample}.bam"]
        output = ["{sample}.vcf"]
        shell = "call {input}"

        [rules.scatter]
        variable = "sample"
        values = ["S1", "S2"]
        gather = "merge"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(formatted.contains("[rules.scatter]"));
    assert!(formatted.contains("variable = \"sample\""));
    let reparsed = WorkflowConfig::parse(&formatted).unwrap();
    let scatter = reparsed.rules[0].scatter.as_ref().unwrap();
    assert_eq!(scatter.variable, "sample");
    assert_eq!(scatter.values, vec!["S1", "S2"]);
    assert_eq!(scatter.gather.as_deref(), Some("merge"));
}

#[test]
fn format_roundtrip_with_includes() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[include]]
        path = "common/qc.oxoflow"
        namespace = "qc"

        [[include]]
        path = "align.oxoflow"

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(formatted.contains("[[include]]"));
    assert!(formatted.contains("path = \"common/qc.oxoflow\""));
    assert!(formatted.contains("namespace = \"qc\""));
    let reparsed = WorkflowConfig::parse(&formatted).unwrap();
    assert_eq!(reparsed.includes.len(), 2);
    assert_eq!(reparsed.includes[0].namespace.as_deref(), Some("qc"));
}

#[test]
fn format_retries_zero_not_emitted() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(!formatted.contains("retries"));
}

// -- lint checks for new features ----------------------------------------

#[test]
fn lint_when_conditional_rule() {
    // The `when` key must be defined: an undefined one silently
    // disables the rule (evaluate_condition → false) — E005, the same
    // gate the run pre-execution check enforces (issue #142 H1).
    let toml = r#"
        [workflow]
        name = "test"
        description = "desc"
        author = "me"

        [config]
        enabled = "true"

        [[rules]]
        name = "step1"
        description = "conditional step"
        output = ["out.txt"]
        shell = "echo hi"
        when = "config.enabled"
        log = "step1.log"

        [rules.environment]
        conda = "env.yaml"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(result.valid);
}

#[test]
fn lint_scatter_rule() {
    let toml = r#"
        [workflow]
        name = "test"
        description = "desc"
        author = "me"

        [[rules]]
        name = "per_sample"
        description = "scatter step"
        input = ["{sample}.bam"]
        output = ["{sample}.vcf"]
        shell = "call {input}"
        log = "per_sample.log"

        [rules.scatter]
        variable = "sample"
        values = ["S1", "S2"]

        [rules.environment]
        conda = "env.yaml"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(result.valid);
}

#[test]
fn verify_schema_unknown_format_version() {
    let toml = r#"
        [workflow]
        name = "test"
        format_version = "99.0"
        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let result = verify_schema(toml);
    assert!(result.diagnostics.iter().any(|d| d.code == "S007"));
}

#[test]
fn diagnostic_with_suggestion() {
    let d = Diagnostic {
        severity: Severity::Warning,
        message: "missing description".to_string(),
        rule: Some("test".to_string()),
        code: "W003".to_string(),
        suggestion: Some("add description field".to_string()),
        coercion_rule: None,
    };
    let display = d.to_string();
    assert!(display.contains("hint: add description field"));
}

#[test]
fn lint_very_high_threads_no_memory() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        threads = 64
        output = ["out.txt"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(diagnostics.iter().any(|d| d.code == "W009"));
}

#[test]
fn lint_checkpoint_no_outputs() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "discover"
        shell = "find . -name '*.fastq'"
        checkpoint = true
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(diagnostics.iter().any(|d| d.code == "W010"));
}

#[test]
fn lint_checkpoint_with_outputs_no_w010() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "discover"
        output = ["samples.txt"]
        shell = "find . -name '*.fastq' > samples.txt"
        checkpoint = true
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(!diagnostics.iter().any(|d| d.code == "W010"));
}

// ---- W008: environment resolution chain -------------------------------------
// W008 must mirror WorkflowConfig::resolve_environment (env_group →
// rule.environment → defaults.environment): a rule that inherits a real
// environment is NOT "using the system environment".

#[test]
fn lint_w008_silent_for_defaults_inherited_environment() {
    let toml = r#"
        [workflow]
        name = "test"

        [defaults]
        environment = { conda = "envs/base.yaml" }

        [[rules]]
        name = "step1"
        input = ["in.txt"]
        output = ["out.txt"]
        shell = "cat {input} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W008"),
        "rule inheriting [defaults] environment must not be told it uses the system environment"
    );
}

#[test]
fn lint_w008_silent_for_env_group_membership() {
    let toml = r#"
        [workflow]
        name = "test"

        [env_groups.qc]
        conda = "envs/qc.yaml"

        [[rules]]
        name = "step1"
        input = ["in.txt"]
        output = ["out.txt"]
        shell = "cat {input} > {output}"
        env_group = "qc"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W008"),
        "rule with a defined env_group must not be told it uses the system environment"
    );
}

#[test]
fn lint_w008_fires_when_nothing_resolves() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        input = ["in.txt"]
        output = ["out.txt"]
        shell = "cat {input} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        diagnostics.iter().any(|d| d.code == "W008"),
        "rule with no environment anywhere in the chain must still be flagged"
    );
}

#[test]
fn secret_scanning_detects_aws_key() {
    let diags = scan_for_secrets("aws_access_key = AKIAIOSFODNN7EXAMPLE");
    assert!(!diags.is_empty());
    assert!(diags.iter().any(|d| d.message.contains("AWS")));
}

#[test]
fn secret_scanning_clean_config() {
    let diags = scan_for_secrets("reference = /data/hg38.fa\nthreads = 8");
    assert!(diags.is_empty());
}

// ---- W043: empty env_group selected by a rule (issue #1220) -------------

#[test]
fn lint_w043_fires_for_a_rule_selecting_an_empty_env_group() {
    let toml = r#"
        [workflow]
        name = "test"

        [env_groups.qc]

        [[rules]]
        name = "step1"
        input = ["in.txt"]
        output = ["out.txt"]
        shell = "cat {input} > {output}"
        env_group = "qc"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w043 = diagnostics
        .iter()
        .find(|d| d.code == "W043")
        .expect("W043 for a rule selecting an empty env_group");
    assert_eq!(w043.rule.as_deref(), Some("step1"));
    assert_eq!(w043.severity, Severity::Warning, "{w043:?}");
}

#[test]
fn lint_w043_silent_for_a_non_empty_env_group() {
    let toml = r#"
        [workflow]
        name = "test"

        [env_groups.qc]
        conda = "envs/qc.yaml"

        [[rules]]
        name = "step1"
        input = ["in.txt"]
        output = ["out.txt"]
        shell = "cat {input} > {output}"
        env_group = "qc"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W043"),
        "a populated env_group must not raise W043: {diagnostics:?}"
    );
}

// ---- W008: script/transform rules (issue #1486 C1) ---------------------

#[test]
fn lint_w008_fires_for_script_rule_without_environment() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "gen"
        input = ["in.txt"]
        output = ["out.txt"]
        script = "scripts/gen.py"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w008 = diagnostics
        .iter()
        .find(|d| d.code == "W008")
        .expect("a script rule with no environment runs in the bare system shell");
    assert_eq!(w008.rule.as_deref(), Some("gen"));
}

#[test]
fn lint_w008_fires_for_transform_rule_without_environment() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "chunked"
        input = ["in.txt"]
        output = ["out.txt"]
        transform = { split = { by = "part", values = ["a", "b"] }, map = "echo {part} > {output}" }
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w008 = diagnostics
        .iter()
        .find(|d| d.code == "W008")
        .expect("a transform rule with no environment runs in the bare system shell");
    assert_eq!(w008.rule.as_deref(), Some("chunked"));
}

#[test]
fn lint_w008_silent_for_script_rule_with_environment() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "gen"
        input = ["in.txt"]
        output = ["out.txt"]
        script = "scripts/gen.py"
        environment = { conda = "envs/base.yaml" }
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W008"),
        "a script rule declaring an environment must not raise W008: {diagnostics:?}"
    );
}

// ---- W044: GPU is not a local scheduling constraint (issue #1486 D1) ---

#[test]
fn lint_w044_fires_for_simple_gpu_declaration() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "train"
        input = ["in.txt"]
        output = ["model.pt"]
        shell = "python train.py"

        [rules.resources]
        gpu = 1
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w044 = diagnostics
        .iter()
        .find(|d| d.code == "W044")
        .expect("resources.gpu must warn that it is not locally enforced");
    assert_eq!(w044.rule.as_deref(), Some("train"));
    // Advisory: a cluster-targeted GPU workflow is legitimate, so this
    // must not trip `lint --strict`.
    assert_eq!(w044.severity, Severity::Info, "{w044:?}");
    assert!(
        w044.message.contains("metadata") && w044.message.contains("local"),
        "the warning must say GPU is metadata locally: {}",
        w044.message
    );
    assert!(
        w044.suggestion
            .as_deref()
            .is_some_and(|s| s.contains("resource_groups")),
        "the suggestion must name the enforced local mechanism: {w044:?}"
    );
}

#[test]
fn lint_w044_fires_for_gpu_spec_declaration() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "train"
        input = ["in.txt"]
        output = ["model.pt"]
        shell = "python train.py"

        [rules.resources.gpu_spec]
        count = 2
        model = "A100"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        diagnostics.iter().any(|d| d.code == "W044"),
        "resources.gpu_spec.count > 0 must raise W044: {diagnostics:?}"
    );
}

#[test]
fn lint_w044_silent_without_a_gpu_requirement() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "plain"
        input = ["in.txt"]
        output = ["out.txt"]
        shell = "cat {input} > {output}"

        [[rules]]
        name = "zero_gpu"
        input = ["in.txt"]
        output = ["zero.txt"]
        shell = "cat {input} > {output}"

        [rules.resources]
        gpu = 0
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W044"),
        "absent or zero GPU declarations must not raise W044: {diagnostics:?}"
    );
}

// ---- W045: declared script file does not exist (issue #1486 E2) --------

#[test]
fn lint_w045_missing_script_file_warns() {
    let dir = tempfile::tempdir().unwrap();
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "gen"
        output = ["out.txt"]
        script = "scripts/does_not_exist.py --out out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, Some(dir.path()));
    let w045 = diagnostics
        .iter()
        .find(|d| d.code == "W045")
        .expect("W045 for a missing script file");
    assert_eq!(w045.rule.as_deref(), Some("gen"));
    assert_eq!(w045.severity, Severity::Warning, "{w045:?}");
    assert!(
        w045.message.contains("scripts/does_not_exist.py"),
        "{w045:?}"
    );
    assert!(
        w045.suggestion
            .as_deref()
            .is_some_and(|s| s.contains("E025")),
        "the lint mirror names the validate error: {w045:?}"
    );
}

#[test]
fn lint_w045_silent_for_a_present_script_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(dir.path().join("scripts/here.py"), "print('x')\n").unwrap();
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "gen"
        output = ["out.txt"]
        script = "scripts/here.py --out out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, Some(dir.path()));
    assert!(
        !diagnostics.iter().any(|d| d.code == "W045"),
        "a present script must not raise W045: {diagnostics:?}"
    );
}

#[test]
fn lint_w045_requires_a_base_dir_and_skips_placeholders() {
    // Without a script base (web/bare-config callers) there is nothing
    // to resolve relative to; a placeholder path is resolved only at run
    // time. Both stay silent rather than guessing.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "gen"
        output = ["out.txt"]
        script = "scripts/{sample}.py"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    assert!(!lint_format(&config, None).iter().any(|d| d.code == "W045"));
    let dir = tempfile::tempdir().unwrap();
    assert!(
        !lint_format(&config, Some(dir.path()))
            .iter()
            .any(|d| d.code == "W045"),
        "a placeholder script path is not statically checkable"
    );
}

#[test]
fn lint_w045_skips_dynamic_and_scratch_declarations() {
    // Review findings: a shell-expanded token ($PWD/…, ~/…) is resolved
    // by the shell, and a scratch rule's script anchors to the run workdir
    // — neither may be hard-checked from the workflow dir. (A quoted literal
    // path is static and is checked like any other path.)
    let dir = tempfile::tempdir().unwrap();
    for script in [
        "$PWD/scripts/gen.sh",
        "~/scripts/gen.sh",
        "python $PWD/scripts/gen.py",
        "python -m missing_module",
    ] {
        let toml = format!(
            "[workflow]\nname = \"test\"\n\n[[rules]]\nname = \"gen\"\noutput = [\"out.txt\"]\nscript = '{script}'\n"
        );
        let config = WorkflowConfig::parse(&toml).unwrap();
        assert!(
            !lint_format(&config, Some(dir.path()))
                .iter()
                .any(|d| d.code == "W045"),
            "dynamic/unsupported script '{script}' must not raise W045"
        );
    }

    let quoted = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "gen"
        output = ["out.txt"]
        script = '"scripts/missing gen.sh"'
    "#;
    let config = WorkflowConfig::parse(quoted).unwrap();
    let quoted_diagnostics = lint_format(&config, Some(dir.path()));
    let w045 = quoted_diagnostics
        .iter()
        .find(|d| d.code == "W045")
        .expect("quoted literal script path must be checked");
    assert!(w045.message.contains("scripts/missing gen.sh"), "{w045:?}");

    let scratch = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "gen"
        output = ["out.txt"]
        scratch = true
        script = "scripts/missing.sh"
    "#;
    let config = WorkflowConfig::parse(scratch).unwrap();
    assert!(
        !lint_format(&config, Some(dir.path()))
            .iter()
            .any(|d| d.code == "W045"),
        "a scratch rule's script resolves against the run workdir"
    );
}

#[test]
fn lint_w045_checks_placeholder_gated_rules() {
    // The same gate the E025 unit test pins: a wildcard mention means the
    // verdict is per-instance, so lint must not treat the rule as
    // statically skipped.
    let dir = tempfile::tempdir().unwrap();
    let toml = r#"
        [config]
        run = false

        [workflow]
        name = "test"

        [[rules]]
        name = "gen"
        when = "config.run && {sample} == 'x'"
        output = ["out.txt"]
        script = "scripts/missing.sh"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    assert!(
        lint_format(&config, Some(dir.path()))
            .iter()
            .any(|d| d.code == "W045" && d.rule.as_deref() == Some("gen")),
        "a placeholder-gated missing script must still warn W045"
    );
}

// ---- E007: depends_on references non-existent rule ----------------------

#[test]
fn validate_e007_depends_on_nonexistent_rule() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        depends_on = ["nonexistent"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.valid);
    assert!(result.errors().iter().any(|d| d.code == "E007"));
}

#[test]
fn validate_e007_depends_on_valid_rule_no_error() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "setup"
        shell = "echo setup"

        [[rules]]
        name = "step1"
        depends_on = ["setup"]
        shell = "echo step1"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.errors().iter().any(|d| d.code == "E007"));
}

// ---- E008: extends references non-existent rule --------------------------

#[test]
fn validate_e008_extends_nonexistent_rule() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        extends = "nonexistent"
        shell = "echo hello"
    "#;
    // Bypass WorkflowConfig::parse: load-path resolution rejects this
    // before validate_format runs. The validator still owns E008 for
    // callers that construct or deserialize a config directly.
    let config: WorkflowConfig = toml::from_str(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.valid);
    assert!(result.errors().iter().any(|d| d.code == "E008"));
}

#[test]
fn validate_e008_extends_valid_rule_no_error() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "base_rule"
        shell = "echo base"

        [[rules]]
        name = "step1"
        extends = "base_rule"
        shell = "echo step1"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.errors().iter().any(|d| d.code == "E008"));
}

// ---- W012: retries without retry_delay ----------------------------------

#[test]
fn lint_w012_retries_without_retry_delay() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "flaky"
        retries = 3
        output = ["out.txt"]
        shell = "curl http://example.com > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(diagnostics.iter().any(|d| d.code == "W012"));
}

#[test]
fn lint_w012_retries_with_retry_delay_no_warning() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "flaky"
        retries = 3
        retry_delay = "10s"
        output = ["out.txt"]
        shell = "curl http://example.com > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(!diagnostics.iter().any(|d| d.code == "W012"));
}

// ---- W013: on_failure without retries -----------------------------------

#[test]
fn lint_w013_on_failure_without_retries() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        on_failure = "echo failed"
        output = ["out.txt"]
        shell = "process data"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(diagnostics.iter().any(|d| d.code == "W013"));
}

#[test]
fn lint_w013_on_failure_with_retries_no_warning() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        retries = 2
        on_failure = "echo failed"
        output = ["out.txt"]
        shell = "process data"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(!diagnostics.iter().any(|d| d.code == "W013"));
}

// ---- W014: depends_on references unknown rule ---------------------------

#[test]
fn lint_w014_depends_on_unknown_rule() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        depends_on = ["ghost"]
        output = ["out.txt"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(diagnostics.iter().any(|d| d.code == "W014"));
}

#[test]
fn lint_w014_depends_on_known_rule_no_warning() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "setup"
        shell = "echo setup"

        [[rules]]
        name = "step1"
        depends_on = ["setup"]
        output = ["out.txt"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(!diagnostics.iter().any(|d| d.code == "W014"));
}

// ---- diff_workflows tests -----------------------------------------------

#[test]
fn diff_identical_workflows() {
    let config = WorkflowConfig::parse(sample_workflow()).unwrap();
    let diffs = diff_workflows(&config, &config);
    assert!(diffs.is_empty());
}

#[test]
fn diff_added_rule() {
    let toml_a = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;
    let toml_b = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        shell = "echo hello"

        [[rules]]
        name = "step2"
        shell = "echo world"
    "#;
    let a = WorkflowConfig::parse(toml_a).unwrap();
    let b = WorkflowConfig::parse(toml_b).unwrap();
    let diffs = diff_workflows(&a, &b);
    assert!(diffs.iter().any(|d| d.description.contains("rule added")));
}

#[test]
fn diff_defaults_change_detected() {
    let toml_a = r#"
        [workflow]
        name = "test"

        [defaults]
        threads = 2

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;
    let toml_b = r#"
        [workflow]
        name = "test"

        [defaults]
        threads = 4

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;
    let a = WorkflowConfig::parse(toml_a).unwrap();
    let b = WorkflowConfig::parse(toml_b).unwrap();
    let diffs = diff_workflows(&a, &b);
    assert!(
        diffs
            .iter()
            .any(|d| d.category == "defaults" && d.description.contains("threads")),
        "defaults threads change must be detected: {diffs:?}"
    );
}

#[test]
fn diff_pairs_count_change_detected() {
    let toml_a = r#"
        [workflow]
        name = "test"

        [[pairs]]
        pair_id = "P1"
        experiment = "E1"
        control = "C1"

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;
    let toml_b = r#"
        [workflow]
        name = "test"

        [[pairs]]
        pair_id = "P1"
        experiment = "E1"
        control = "C1"

        [[pairs]]
        pair_id = "P2"
        experiment = "E2"
        control = "C2"

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;
    let a = WorkflowConfig::parse(toml_a).unwrap();
    let b = WorkflowConfig::parse(toml_b).unwrap();
    let diffs = diff_workflows(&a, &b);
    assert!(
        diffs.iter().any(|d| d.category == "pairs"),
        "pairs count change must be detected: {diffs:?}"
    );
}

#[test]
fn diff_pair_membership_swap_detected() {
    let toml_a = r#"
        [workflow]
        name = "test"

        [[pairs]]
        pair_id = "P1"
        experiment = "E1"
        control = "C1"

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;
    let toml_b = r#"
        [workflow]
        name = "test"

        [[pairs]]
        pair_id = "P1"
        experiment = "C1"
        control = "E1"

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;
    let a = WorkflowConfig::parse(toml_a).unwrap();
    let b = WorkflowConfig::parse(toml_b).unwrap();
    let diffs = diff_workflows(&a, &b);
    assert!(
        diffs.iter().any(|d| d.category == "pairs"),
        "swapping experiment/control within a pair must be detected: {diffs:?}"
    );
}

#[test]
fn diff_sample_group_membership_change_detected() {
    let toml_a = r#"
        [workflow]
        name = "test"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2", "S3"]

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;
    let toml_b = r#"
        [workflow]
        name = "test"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2", "S4"]

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;
    let a = WorkflowConfig::parse(toml_a).unwrap();
    let b = WorkflowConfig::parse(toml_b).unwrap();
    let diffs = diff_workflows(&a, &b);
    assert!(
        diffs.iter().any(|d| d.category == "sample_groups"),
        "replacing one sample with another (same count) must be detected: {diffs:?}"
    );
}

#[test]
fn diff_removed_rule() {
    let toml_a = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        shell = "echo hello"

        [[rules]]
        name = "step2"
        shell = "echo world"
    "#;
    let toml_b = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        shell = "echo hello"
    "#;
    let a = WorkflowConfig::parse(toml_a).unwrap();
    let b = WorkflowConfig::parse(toml_b).unwrap();
    let diffs = diff_workflows(&a, &b);
    assert!(diffs.iter().any(|d| d.description.contains("rule removed")));
}

#[test]
fn diff_changed_field() {
    let toml_a = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo hello"
        threads = 4
    "#;
    let toml_b = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo hello"
        threads = 16
    "#;
    let a = WorkflowConfig::parse(toml_a).unwrap();
    let b = WorkflowConfig::parse(toml_b).unwrap();
    let diffs = diff_workflows(&a, &b);
    assert!(
        diffs
            .iter()
            .any(|d| d.description.contains("threads changed"))
    );
}

#[test]
fn diff_changed_script_field() {
    // The `script` field is the script-file counterpart of `shell` —
    // a change there must surface in the diff just the same (live API
    // test: swapping old.sh → new.sh reported zero diffs).
    let toml_a = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        script = "old.sh"
    "#;
    let toml_b = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        script = "new.sh"
    "#;
    let a = WorkflowConfig::parse(toml_a).unwrap();
    let b = WorkflowConfig::parse(toml_b).unwrap();
    let diffs = diff_workflows(&a, &b);
    assert!(
        diffs
            .iter()
            .any(|d| d.description.contains("script changed"))
    );
}

// ---- format_workflow new-fields tests -----------------------------------

#[test]
fn format_workflow_includes_depends_on() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "setup"
        shell = "echo setup"

        [[rules]]
        name = "step1"
        depends_on = ["setup"]
        shell = "echo step1"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(formatted.contains("depends_on = [\"setup\"]"));
}

#[test]
fn format_workflow_converges_with_check() {
    // F-1 regression: format must be idempotent under parse — formatting
    // the output of format_workflow again must not change it, otherwise
    // `format` followed by `format --check` fails forever.
    let toml = r#"
        [workflow]
        name = "pairs"
        version = "1.0.0"

        [[pairs]]
        pair_id = "CASE_001"
        experiment = "EXP_01"
        control = "CTRL_01"

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let once = format_workflow(&config);
    assert!(
        !once.contains("paired_pairs_list"),
        "always-injected derived key must not be emitted: {once}"
    );
    assert!(!once.contains("paired_pairs_count"));
    let reparsed = WorkflowConfig::parse(&once).unwrap();
    let twice = format_workflow(&reparsed);
    assert_eq!(once, twice, "format(parse(format(x))) != format(x)");
}

#[test]
fn format_workflow_keeps_user_declared_lists() {
    // `samples_list` is NOT engine-injected-only: users may declare entries
    // that exist nowhere else, so the formatter must keep it verbatim.
    let toml = r#"
        [workflow]
        name = "lists"
        version = "1.0.0"

        [config]
        samples_list = "manual"

        [[rules]]
        name = "step1"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(
        formatted.contains("samples_list = \"manual\""),
        "user-declared samples_list must survive formatting"
    );
}

#[test]
fn format_workflow_includes_retry_delay() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        retries = 3
        retry_delay = "30s"
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(formatted.contains("retry_delay = \"30s\""));
    assert!(formatted.contains("retries = 3"));
}

#[test]
fn format_workflow_includes_on_success() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        on_success = "echo done"
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(formatted.contains("on_success = \"echo done\""));
}

#[test]
fn lint_warns_unlocked_environment() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"
        description = "test"
        author = "author"

        [[rules]]
        name = "align"
        description = "desc"
        shell = "echo hi"
        output = ["out.txt"]
        log = "log.txt"

        [rules.environment]
        conda = "envs/align.yaml"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w016 = diagnostics.iter().find(|d| d.code == "W016");
    assert!(w016.is_some(), "should warn about unlocked conda env");
    assert!(w016.unwrap().message.contains("lockfile"));
}

#[test]
fn format_workflow_includes_on_failure() {
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "step1"
        on_failure = "notify admin"
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let formatted = format_workflow(&config);
    assert!(formatted.contains("on_failure = \"notify admin\""));
}

// ---- E009: Path traversal detection ----------------------------------------

#[test]
fn validate_e009_path_traversal_in_output() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["../../../etc/passwd"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.valid);
    assert!(result.errors().iter().any(|d| d.code == "E009"));
}

#[test]
fn validate_e009_path_traversal_in_input() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        input = ["../../../data/secret.txt"]
        output = ["out.txt"]
        shell = "cat {input} > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.valid);
    assert!(result.errors().iter().any(|d| d.code == "E009"));
}

#[test]
fn validate_e009_no_error_for_safe_paths() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        input = ["data/input.txt"]
        output = ["results/output.txt"]
        shell = "cat {input} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.errors().iter().any(|d| d.code == "E009"));
}

// ---- E010: Undefined env_group references -----------------------------------

#[test]
fn validate_e010_undefined_env_group() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        input = ["in.txt"]
        output = ["out.txt"]
        shell = "cat {input} > {output}"
        env_group = "undefined_group"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.valid);
    assert!(result.errors().iter().any(|d| d.code == "E010"));
}

#[test]
fn validate_e010_defined_env_group_passes() {
    let toml = r#"
        [workflow]
        name = "test"

        [env_groups.qc]
        conda = "envs/qc.yaml"

        [[rules]]
        name = "step1"
        input = ["in.txt"]
        output = ["out.txt"]
        shell = "cat {input} > {output}"
        env_group = "qc"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.errors().iter().any(|d| d.code == "E010"));
}

// ---- W017: Absolute path warning -------------------------------------------

#[test]
fn validate_w017_absolute_path_in_output() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["/etc/output.txt"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(result.diagnostics.iter().any(|d| d.code == "W017"));
}

#[test]
fn validate_w017_absolute_path_in_input() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        input = ["/data/reference.fa"]
        output = ["out.txt"]
        shell = "cat {input} > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(result.diagnostics.iter().any(|d| d.code == "W017"));
}

#[test]
fn validate_w017_no_warning_for_relative_paths() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        input = ["data/input.txt"]
        output = ["results/output.txt"]
        shell = "cat {input} > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.diagnostics.iter().any(|d| d.code == "W017"));
}

// ---- W018: Home directory warning ------------------------------------------

#[test]
fn validate_w018_home_directory_in_output() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["~/output.txt"]
        shell = "echo hello"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(result.diagnostics.iter().any(|d| d.code == "W018"));
}

#[test]
fn validate_w018_home_directory_in_input() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        input = ["~/.ssh/id_rsa"]
        output = ["out.txt"]
        shell = "cat {input} > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(result.diagnostics.iter().any(|d| d.code == "W018"));
}

#[test]
fn validate_w018_no_warning_for_relative_paths() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        input = ["data/input.txt"]
        output = ["results/output.txt"]
        shell = "cat {input} > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(!result.diagnostics.iter().any(|d| d.code == "W018"));
}

// ---- Secret scanning patterns ----------------------------------------------

#[test]
fn secret_scanning_detects_stripe_key() {
    let diags = scan_for_secrets("api_key = sk-test123456789");
    assert!(diags.iter().any(|d| d.message.contains("Stripe")));
}

#[test]
fn secret_scanning_detects_github_token() {
    let diags = scan_for_secrets("token = ghp_1234567890abcdef");
    assert!(diags.iter().any(|d| d.message.contains("GitHub")));
}

#[test]
fn secret_scanning_detects_gitlab_token() {
    let diags = scan_for_secrets("token = glpat-1234567890abcdef");
    assert!(diags.iter().any(|d| d.message.contains("GitLab")));
}

#[test]
fn secret_scanning_detects_password_pattern() {
    let diags = scan_for_secrets("password = my_secret_password");
    assert!(diags.iter().any(|d| d.message.contains("password")));
}

#[test]
fn secret_scanning_detects_api_key_pattern() {
    let diags = scan_for_secrets("api_key = AKIAIOSFODNN7EXAMPLE");
    assert!(diags.iter().any(|d| d.message.contains("API key")));
}

// ---- W020-W022: Hook command safety -----------------------------------------

#[test]
fn lint_w020_pre_exec_dangerous_pattern() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        pre_exec = "echo $(whoami)"
        output = ["out.txt"]
        shell = "process data"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(diagnostics.iter().any(|d| d.code == "W020"));
}

#[test]
fn lint_w020_pre_exec_safe_no_warning() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        pre_exec = "mkdir -p output"
        output = ["out.txt"]
        shell = "process data"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(!diagnostics.iter().any(|d| d.code == "W021"));
}

#[test]
fn lint_w021_on_success_dangerous_pattern() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        on_success = "ls; rm -rf /"
        output = ["out.txt"]
        shell = "process data"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(diagnostics.iter().any(|d| d.code == "W021"));
}

#[test]
fn lint_w021_on_success_safe_no_warning() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        on_success = "echo completed"
        output = ["out.txt"]
        shell = "process data"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(!diagnostics.iter().any(|d| d.code == "W021"));
}

#[test]
fn lint_w022_on_failure_dangerous_pattern() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        retries = 1
        on_failure = "curl http://x.com`whoami`"
        output = ["out.txt"]
        shell = "process data"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(diagnostics.iter().any(|d| d.code == "W022"));
}

#[test]
fn lint_w022_on_failure_safe_no_warning() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        retries = 1
        on_failure = "notify admin"
        output = ["out.txt"]
        shell = "process data"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(!diagnostics.iter().any(|d| d.code == "W022"));
}

#[test]
fn lint_executes_without_declared_outputs() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "produce"
        shell = "echo data > sra/x.fastq"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        diagnostics.iter().any(|d| d.code == "W019"),
        "a rule executing a command with no declared outputs must warn: {diagnostics:?}"
    );
}

#[test]
fn lint_w021_script_content_referencing_output_without_edge() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(
        dir.path().join("scripts/merge.py"),
        "for f in 00_fastq/*.fastq.gz:\n    merge(f)\n",
    )
    .unwrap();
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "dump"
        output = ["00_fastq/{sample}.fastq.gz"]
        shell = "echo hi > 00_fastq/x.fastq.gz"

        [[rules]]
        name = "merge"
        script = "scripts/merge.py"
        output = ["merged.fastq.gz"]
    "#;
    let config: WorkflowConfig = toml::from_str(toml).unwrap();
    let diagnostics = lint_format(&config, Some(dir.path()));
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "W021" && d.rule.as_deref() == Some("merge")),
        "script content referencing dump's output dir must warn: {diagnostics:?}"
    );
}

#[test]
fn lint_w021_interpreter_led_script_content_referencing_output_without_edge() {
    // Issue #1486/#1623: an interpreter-led declaration executes the script
    // argument; W021 must read that file's content, not try to open a file
    // literally named `python scripts/merge.py`.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(
        dir.path().join("scripts/merge.py"),
        "for f in 00_fastq/*.fastq.gz:\n    merge(f)\n",
    )
    .unwrap();
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "dump"
        output = ["00_fastq/{sample}.fastq.gz"]
        shell = "echo hi > 00_fastq/x.fastq.gz"

        [[rules]]
        name = "merge"
        script = "python scripts/merge.py --out merged.fastq.gz"
        output = ["merged.fastq.gz"]
    "#;
    let config: WorkflowConfig = toml::from_str(toml).unwrap();
    let diagnostics = lint_format(&config, Some(dir.path()));
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "W021" && d.rule.as_deref() == Some("merge")),
        "interpreter-led script content must be scanned: {diagnostics:?}"
    );
}

#[test]
fn lint_no_w021_when_ordering_edge_exists() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(
        dir.path().join("scripts/merge.py"),
        "for f in 00_fastq/*.fastq.gz:\n    merge(f)\n",
    )
    .unwrap();
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "dump"
        output = ["00_fastq/{sample}.fastq.gz"]
        shell = "echo hi > 00_fastq/x.fastq.gz"

        [[rules]]
        name = "merge"
        depends_on = ["dump"]
        script = "scripts/merge.py"
        output = ["merged.fastq.gz"]
    "#;
    let config: WorkflowConfig = toml::from_str(toml).unwrap();
    let diagnostics = lint_format(&config, Some(dir.path()));
    assert!(
        !diagnostics.iter().any(|d| d.code == "W021"),
        "an existing depends_on edge must silence W020: {diagnostics:?}"
    );
}

#[test]
fn lint_w021_script_edge_reported_once_regardless_of_rule_count() {
    // Regression: the script-edge scan used to run once per rule inside
    // the per-rule loop, so an N-rule workflow emitted the same W021
    // diagnostic N times (live-checked: 3 rules → 3 copies).
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(
        dir.path().join("scripts/merge.py"),
        "for f in 00_fastq/*.fastq.gz:\n    merge(f)\n",
    )
    .unwrap();
    let toml = r#"
        [workflow]
        name = "test"
        version = "1.0.0"

        [[rules]]
        name = "dump"
        output = ["00_fastq/{sample}.fastq.gz"]
        shell = "echo hi > 00_fastq/x.fastq.gz"

        [[rules]]
        name = "unrelated"
        output = ["other/{sample}.txt"]
        shell = "echo other"

        [[rules]]
        name = "merge"
        script = "scripts/merge.py"
        output = ["merged.fastq.gz"]
    "#;
    let config: WorkflowConfig = toml::from_str(toml).unwrap();
    let diagnostics = lint_format(&config, Some(dir.path()));
    let script_edge_hits = diagnostics
        .iter()
        .filter(|d| d.code == "W021" && d.rule.as_deref() == Some("merge"))
        .count();
    assert_eq!(
        script_edge_hits, 1,
        "the same script-edge violation must be reported exactly once: {diagnostics:?}"
    );
}

#[test]
fn validate_flags_config_routed_cycle() {
    // Issue #466: a cycle routed through `{config.*}` templates was
    // invisible to E006 — the empty-config DAG build could not infer
    // the edges, so validate passed a workflow that deadlocks at run
    // time (run.rs builds the SAME dag with config values).
    let cycle = r#"
        [workflow]
        name = "test"

        [config]
        out = "res"

        [[rules]]
        name = "a"
        input = ["res/b.txt"]
        output = ["res/a.txt"]
        shell = "cp res/b.txt res/a.txt"

        [[rules]]
        name = "b"
        input = ["res/a.txt"]
        output = ["res/b.txt"]
        shell = "cp res/a.txt res/b.txt"
    "#;
    let config = WorkflowConfig::parse(cycle).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().any(|d| d.code == "E006"),
        "a config-routed cycle must be detected: {result:?}"
    );

    // Same shape, acyclic — no E006 (no false positives from the new
    // config-routed edges).
    let chain = cycle
        .replace("input = [\"res/b.txt\"]", "input = [\"raw.txt\"]")
        .replace("cp res/b.txt res/a.txt", "cp raw.txt res/a.txt");
    let config = WorkflowConfig::parse(&chain).unwrap();
    let result = validate_format(&config);
    assert!(
        !result.diagnostics.iter().any(|d| d.code == "E006"),
        "an acyclic config-routed chain must stay clean: {result:?}"
    );
}

#[test]
fn validate_flags_self_dependency() {
    // The DAG builder drops self-edges on purpose (directory write-back
    // patterns), so an explicit `depends_on = ["itself"]` must be caught
    // directly instead of silently disappearing into E006.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "a"
        shell = "echo a"
        depends_on = ["a"]
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "E006" && d.message.contains("depends on itself")),
        "a self-dependency must be flagged: {result:?}"
    );
}

#[test]
fn lint_config_routed_consumer_suppresses_leaf_flag() {
    // Issue #466: a producer whose only consumer reaches it through a
    // config-routed input used to look like a leaf — W007 suggested
    // marking it `target = true` even though it feeds downstream work.
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        out = "res"

        [[rules]]
        name = "produce"
        output = ["{config.out}/a.txt"]
        shell = "echo data > {config.out}/a.txt"

        [[rules]]
        name = "consume"
        input = ["res/a.txt"]
        output = ["res/final.txt"]
        shell = "cat res/a.txt > {config.out}/final.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics
            .iter()
            .any(|d| d.code == "W007" && d.rule.as_deref() == Some("produce")),
        "a config-routed consumer must make the producer a non-leaf: {diagnostics:?}"
    );
}

#[test]
fn validate_gated_off_rule_skips_existence_check() {
    // Issue #493 (sarek regression): a rule whose `when` evaluates
    // false under the current config can never run — its (absolute)
    // inputs must NOT hard-fail validate. Gate on -> the check applies.
    let dir = tempfile::tempdir().unwrap();
    let toml = |enabled: &str| {
        format!(
            r#"
[workflow]
name = "test"

[config]
prepare_reference = {0}
reference = "{1}/missing/ref.fa"

[[rules]]
name = "bwa_index"
input = ["{{config.reference}}"]
output = ["{{config.reference}}.bwt"]
when = "config.prepare_reference"
shell = "bwa index {{config.reference}}"
"#,
            enabled,
            dir.path().display()
        )
    };
    let config = WorkflowConfig::parse(&toml("false")).unwrap();
    let result = validate_format(&config);
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.code == "E010" || d.code == "W020"),
        "a when-gated-off rule's missing inputs must be silent: {result:?}"
    );

    let config = WorkflowConfig::parse(&toml("true")).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().any(|d| d.code == "E010"),
        "the same rule, gated on, must still be existence-checked: {result:?}"
    );
}

#[test]
fn validate_gated_off_rule_skips_existence_check_for_braced_config_operand() {
    // Issue #1717: the shared static gate probe resolves braced
    // `{config.<key>}` operands, so validate treats `{config.run} == true`
    // with run = false as gated off — while a gate that is true in the
    // current config keeps the existence check.
    let dir = tempfile::tempdir().unwrap();
    let toml = |when: &str, run: bool| {
        format!(
            r#"
[workflow]
name = "test"

[config]
run = {run}
reference = "{}/missing/ref.fa"

[[rules]]
name = "bwa_index"
input = ["{{config.reference}}"]
output = ["{{config.reference}}.bwt"]
when = "{when}"
shell = "bwa index {{config.reference}}"
"#,
            dir.path().display()
        )
    };
    for (when_off, when_live) in [
        ("{config.run} == true", "{config.run} == false"),
        ("true == {config.run}", "false == {config.run}"),
    ] {
        let config = WorkflowConfig::parse(&toml(when_off, false)).unwrap();
        let result = validate_format(&config);
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|d| d.code == "E010" || d.code == "W020"),
            "a braced-config-gated-off rule ({when_off}) must be skipped: {result:?}"
        );

        // The same config with the complementary gate is live: findings kept.
        let config = WorkflowConfig::parse(&toml(when_live, false)).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().any(|d| d.code == "E010"),
            "the complementary braced gate ({when_live}) is live and must be checked: {result:?}"
        );

        // And the original gate with run = true is live too.
        let config = WorkflowConfig::parse(&toml(when_off, true)).unwrap();
        let result = validate_format(&config);
        assert!(
            result.diagnostics.iter().any(|d| d.code == "E010"),
            "the braced gate ({when_off}) with run = true must be checked: {result:?}"
        );
    }
}

#[test]
fn lint_w045_checks_braced_config_gated_rules() {
    // Issue #1717: lint's `can_never_run` shares `condition_statically_disabled`
    // with validate/deep_check — a braced `{config.run} == true` gate with
    // run = false is statically off (W045 skipped), while the complementary
    // `{config.run} == false` gate stays live (W045 kept).
    let dir = tempfile::tempdir().unwrap();
    let lint_for = |when: &str| {
        let toml = format!(
            r#"
[config]
run = false

[workflow]
name = "test"

[[rules]]
name = "gen"
when = "{when}"
output = ["out.txt"]
script = "scripts/missing.sh"
"#
        );
        let config = WorkflowConfig::parse(&toml).unwrap();
        lint_format(&config, Some(dir.path()))
            .into_iter()
            .any(|d| d.code == "W045" && d.rule.as_deref() == Some("gen"))
    };
    assert!(
        !lint_for("{config.run} == true"),
        "a braced-config-gated-off missing script must not warn W045"
    );
    assert!(
        lint_for("{config.run} == false"),
        "the complementary braced gate is live and must still warn W045"
    );
    assert!(
        !lint_for("config.run == true"),
        "the bare config form agrees with the braced form"
    );
    assert!(
        lint_for("config.run == false"),
        "the bare complementary form agrees with the braced form"
    );
}

#[test]
fn validate_empty_scatter_rule_skips_existence_check() {
    // Issue #616: a scatter rule whose `values` +
    // `resolve_config_list(values_from)` resolve to zero values
    // produces zero instances — it can never run, so its inputs
    // (absolute or relative) must NOT fail validate. Empty-string
    // config values additionally rendered `{config.dir}/{config.file}`
    // to `/.txt` (absolute → E010 instead of W020).
    let dir = tempfile::tempdir().unwrap();
    let toml = |gene_set_dir: &str, background: &str, items: &str| {
        format!(
            r#"
[workflow]
name = "test"

[config]
txt_gene_set_dir = "{0}"
txt_gene_set_background = "{1}"
items = {2}

[[rules]]
name = "enrich"
input = ["{{config.txt_gene_set_dir}}/{{config.txt_gene_set_background}}.txt"]
output = ["enrich/{{item}}.tsv"]
shell = "Rscript enrich.R"

[rules.scatter]
variable = "item"
values_from = "config.items"
"#,
            gene_set_dir, background, items
        )
    };
    // Declared empty `values` also fan out to zero instances.
    let empty_values = r#"
[workflow]
name = "test"

[[rules]]
name = "enrich"
input = ["missing/input.txt"]
output = ["enrich/{item}.tsv"]
shell = "Rscript enrich.R"

[rules.scatter]
variable = "item"
values = []
"#;

    // 1. Empty config list (both values empty strings → the
    //    `{config.*}/{config.*}.txt` template renders to `/.txt`,
    //    the issue's exact repro; `items = []` makes
    //    `resolve_config_list` yield zero values) — must be silent.
    let config = WorkflowConfig::parse(&toml("", "", "[]")).unwrap();
    let result = validate_format(&config);
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.code == "E010" || d.code == "W020"),
        "an empty-scatter rule's missing inputs must be silent: {result:?}"
    );

    // 2. Non-empty config list → the input becomes a real
    //    per-value path and the check must fire (W020 for
    //    relative paths, E010 for absolute — tempdir is absolute).
    //    `items` resolves, so the scatter is NOT empty and the
    //    exemption must not swallow the check.
    let real_dir = dir.path().join("gene_sets");
    std::fs::create_dir(&real_dir).unwrap();
    let config = WorkflowConfig::parse(&toml(
        real_dir.to_str().unwrap(),
        "h.all.v2023.1.HGNC.symbols.gmt",
        r#"["h.all.v2023.1.HGNC.symbols"]"#,
    ))
    .unwrap();
    let result = validate_format(&config);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "W020" || d.code == "E010"),
        "the same rule with resolvable non-empty values must still be \
         existence-checked: {result:?}"
    );

    // 3. Declared empty `values` array → zero instances → silent.
    let config = WorkflowConfig::parse(empty_values).unwrap();
    let result = validate_format(&config);
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.code == "E010" || d.code == "W020"),
        "a values = [] scatter rule must skip the existence check: {result:?}"
    );

    // 4. UNRESOLVABLE `values_from` (missing config key) → NOT
    //    empty: the executor expands zero instances silently, so
    //    the check MUST stay active — a typo in `values_from` must
    //    surface instead of silently passing validate.
    let toml_unresolved = r#"
[workflow]
name = "test"

[[rules]]
name = "enrich"
input = ["/nonexistent/absolute/ref.txt"]
output = ["enrich/{item}.tsv"]
shell = "Rscript enrich.R"

[rules.scatter]
variable = "item"
values_from = "config.typo_key"
"#;
    let config = WorkflowConfig::parse(toml_unresolved).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().any(|d| d.code == "E010"),
        "an unresolvable values_from must keep the rule existence-checked: {result:?}"
    );
}

#[test]
fn validate_config_routed_producer_satisfies_concrete_input() {
    // Issue #467: the producer writes `{config.out}/x.txt`; the
    // concrete consumer input used to be flagged missing because
    // generated_by_upstream compared RAW strings. The input does not
    // exist on disk — the producer declaration must cover it.
    let dir = tempfile::tempdir().unwrap();
    let toml = format!(
        r#"
[workflow]
name = "test"

[config]
out = "{}"

[[rules]]
name = "produce"
output = ["{{config.out}}/x.txt"]
shell = "echo data > {{config.out}}/x.txt"

[[rules]]
name = "consume"
input = ["{}/x.txt"]
output = ["{{config.out}}/final.txt"]
shell = "cat res/x.txt > {{config.out}}/final.txt"
"#,
        dir.path().display(),
        dir.path().display()
    );
    let config = WorkflowConfig::parse(&toml).unwrap();
    let result = validate_format(&config);
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.code == "W020" || d.code == "E010"),
        "a concrete input produced under a config-routed template must not be \
         flagged missing: {result:?}"
    );
}

#[test]
fn validate_wildcard_producer_satisfies_concrete_input() {
    // Audit C2: a producer declaring `analysis/{sample}.stats.txt` produces
    // `analysis/sampleA.stats.txt`, but the concrete consumer input was
    // flagged W020 because producer matching compared expanded strings for
    // exact equality. The shared matcher is wildcard-aware (the same
    // template matching the DAG applies to concrete inputs).
    let toml = r#"
[workflow]
name = "test"

[[sample_groups]]
name = "all"
samples = ["sampleA", "sampleB"]

[[rules]]
name = "analyze"
input = ["processed/{sample}.clean.txt"]
output = ["analysis/{sample}.stats.txt"]
shell = "wc -l {input} > {output}"

[[rules]]
name = "aggregate"
input = ["analysis/sampleA.stats.txt", "analysis/sampleB.stats.txt"]
output = ["results/combined.txt"]
shell = "cat {input} > {output}"
"#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.code == "W020" || d.code == "E010"),
        "wildcard-produced intermediates must not be reported missing: {result:?}"
    );
    let produced =
        crate::format::expanded_produced_paths(&config).expect("the declared domain expands");
    assert!(
        produced.contains("analysis/sampleA.stats.txt"),
        "the shared helper must materialize the declared sample instance"
    );
    assert!(
        !produced.contains("analysis/sampleZ.stats.txt"),
        "a sample outside the declared domain is not produced"
    );
}

#[test]
fn validate_produced_directory_input_is_not_flagged_missing() {
    // Issue #1633: the DAG infers an edge from `qc/` to a producer writing
    // `qc/a.txt`; validate/lint must agree instead of reporting W020.
    let toml = r#"
[workflow]
name = "test"

[[rules]]
name = "qc"
input = []
output = ["qc_dir_1633/a.txt", "qc_dir_1633/sub/b.txt"]
shell = "mkdir -p qc_dir_1633/sub && touch qc_dir_1633/a.txt qc_dir_1633/sub/b.txt"

[[rules]]
name = "summary"
input = ["qc_dir_1633/", "qc_dir_1633/sub/"]
output = ["summary.txt"]
shell = "cat qc_dir_1633/a.txt > summary.txt"
"#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.code == "W020" || d.code == "E010"),
        "a produced directory input must not be flagged missing: {result:?}"
    );
}

#[test]
fn validate_unproduced_directory_and_file_inputs_still_flagged() {
    // Without a producer under the directory, or when the input is a file
    // (not directory syntax), the missing check is unchanged.
    let toml = r#"
[workflow]
name = "test"

[[rules]]
name = "qc"
input = []
output = ["qc_file_1633/a.txt"]
shell = "mkdir -p qc_file_1633 && touch qc_file_1633/a.txt"

[[rules]]
name = "summary"
input = ["qc_missing_1633/", "qc_file_1633/other.txt"]
output = ["summary.txt"]
shell = "cat qc_file_1633/a.txt > summary.txt"
"#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let w020: Vec<&str> = result
        .diagnostics
        .iter()
        .filter(|d| d.code == "W020")
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        w020.iter().any(|m| m.contains("qc_missing_1633/")),
        "a truly unproduced directory must still warn: {result:?}"
    );
    assert!(
        w020.iter().any(|m| m.contains("qc_file_1633/other.txt")),
        "an unproduced file under a produced directory must still warn: {result:?}"
    );
    assert!(
        !w020.iter().any(|m| m.contains("qc_file_1633/a.txt")),
        "the exact produced file must not warn: {result:?}"
    );
}

#[test]
fn validate_declared_dir_inputs_reach_w020() {
    // Issue #1633 review: declared `FilePatterns::Dir` inputs must take the
    // same W020 existence check as trailing-slash list inputs.
    let toml = r#"
[workflow]
name = "test"

[[rules]]
name = "prep"
input = []
output = ["data_declared_1633/a.txt"]
shell = "mkdir -p data_declared_1633 && touch data_declared_1633/a.txt"

[[rules]]
name = "mismatch"
input = { path = "data_declared_1633", pattern = "*.bam" }
output = ["out_mismatch.txt"]
shell = "true"

[[rules]]
name = "matching"
input = { path = "data_declared_1633", pattern = "*.txt" }
output = ["out_matching.txt"]
shell = "true"

[[rules]]
name = "absent"
input = { path = "data_absent_1633", pattern = "*.txt" }
output = ["out_absent.txt"]
shell = "true"
"#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    let w020: Vec<&str> = result
        .diagnostics
        .iter()
        .filter(|d| d.code == "W020")
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        w020.iter().any(|m| m.contains("data_declared_1633")),
        "a declared Dir input whose filter matches no producer output must warn: {result:?}"
    );
    assert!(
        w020.iter().any(|m| m.contains("data_absent_1633")),
        "an absent declared Dir input with no producer must warn: {result:?}"
    );
    assert_eq!(
        w020.iter()
            .filter(|m| m.contains("data_declared_1633") || m.contains("data_absent_1633"))
            .count(),
        2,
        "mismatch and absent warn once each; the matching filter stays silent: {result:?}"
    );
}

#[test]
fn validate_self_write_back_directory_input_is_flagged() {
    // Issue #1633 review: a rule writing `qc/report.txt` while reading `qc/`
    // is not satisfied by its own output.
    let toml = r#"
[workflow]
name = "test"

[[rules]]
name = "summary"
input = ["qc_self_1633/"]
output = ["qc_self_1633/report.txt"]
shell = "mkdir -p qc_self_1633 && echo report > qc_self_1633/report.txt"
"#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "W020" && d.message.contains("qc_self_1633/")),
        "self write-back directory input must be reported missing: {result:?}"
    );
}

#[test]
fn validate_shared_output_directory_input_is_not_flagged() {
    // Issue #1633 re-review: when an upstream rule declares the SAME path as
    // the consumer's own output under its input directory, directory
    // satisfaction must credit the upstream producer.
    let toml = r#"
[workflow]
name = "test"

[[rules]]
name = "prep"
input = []
output = ["qc_shared_1633/a.txt"]
shell = "mkdir -p qc_shared_1633 && touch qc_shared_1633/a.txt"

[[rules]]
name = "summary"
input = ["qc_shared_1633/"]
output = ["qc_shared_1633/a.txt"]
shell = "touch qc_shared_1633/a.txt"
"#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let result = validate_format(&config);
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.code == "W020" || d.code == "E010"),
        "a shared upstream output under the directory must satisfy it: {result:?}"
    );
}

#[test]
fn validate_checks_existence_of_config_routed_input() {
    // Issue #467: a pure `{config.reference}` input was never
    // existence-checked (`is_concrete` keyed on the RAW template).
    // Existing file → silent; nonexistent absolute path → E010.
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("ref.fa");
    std::fs::write(&real, b"ACGT").unwrap();
    let toml = |path: &str| {
        format!(
            r#"
[workflow]
name = "test"

[config]
reference = "{path}"

[[rules]]
name = "index"
input = ["{{config.reference}}"]
output = ["index/ref.fa.fai"]
shell = "samtools faidx {{config.reference}}"
"#
        )
    };
    let config = WorkflowConfig::parse(&toml(real.to_str().unwrap())).unwrap();
    let result = validate_format(&config);
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.code == "W020" || d.code == "E010"),
        "an existing config-routed input must pass silently: {result:?}"
    );

    let missing = toml(&format!("{}/nope.fa", dir.path().display()));
    let config = WorkflowConfig::parse(&missing).unwrap();
    let result = validate_format(&config);
    assert!(
        result.diagnostics.iter().any(|d| d.code == "E010"),
        "a nonexistent config-routed ABSOLUTE input must be E010: {result:?}"
    );
}

#[test]
fn lint_no_w019_for_declared_outputs() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "produce"
        output = ["x.fastq"]
        shell = "echo data > x.fastq"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(!diagnostics.iter().any(|d| d.code == "W019"));
}

#[test]
fn lint_no_w019_for_rule_with_dependents() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "produce"
        shell = "echo data > sra/x.fastq"

        [[rules]]
        name = "consume"
        input = ["sra/x.fastq"]
        output = ["out.txt"]
        shell = "cat sra/x.fastq > out.txt"
        depends_on = ["produce"]
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W019"),
        "an output-less rule with dependents already orders against them via \
         depends_on — W019's suggestion could never silence the warning: {diagnostics:?}"
    );
}

#[test]
fn lint_no_w019_when_condition_is_false() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "never_runs"
        when = "false"
        shell = "echo data > sra/x.fastq"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W019"),
        "a rule with when = \"false\" can never execute — missing outputs are moot: {diagnostics:?}"
    );
}

#[test]
fn lint_no_w019_when_gate_evaluates_false() {
    // #739: the gate verdict comes from the evaluator, not just the
    // literal "false" string — a config-false gate keeps W019 silent
    // for the same reason.
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        run_qc = false

        [[rules]]
        name = "never_runs"
        when = "config.run_qc"
        shell = "echo data > sra/x.fastq"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W019"),
        "a rule whose gate evaluates false can never execute: {diagnostics:?}"
    );
}

#[test]
fn lint_w019_for_transform_map_without_outputs() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "split_qc"

        [rules.transform]
        split = { by = "chr", values = ["1", "2"] }
        map = "echo processing {chr}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        diagnostics.iter().any(|d| d.code == "W019"),
        "a transform rule executes `map` but declares no outputs — it must warn: {diagnostics:?}"
    );
}

#[test]
fn lint_w019_suggestion_matches_new_semantics() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "produce"
        shell = "echo data > sra/x.fastq"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w019 = diagnostics
        .iter()
        .find(|d| d.code == "W019")
        .expect("shell rule without outputs and without dependents must warn");
    let suggestion = w019.suggestion.as_deref().unwrap_or_default();
    assert!(
        suggestion.contains("declare output = [...]"),
        "the suggestion must lead with declaring outputs, got: {suggestion}"
    );
    assert!(
        !suggestion.contains("every consumer"),
        "the old suggestion ('add depends_on to every consumer') could not silence \
         the warning once dependents skip it: {suggestion}"
    );
}

// ---- W035: Shell glob reads outside declared inputs ----

#[test]
fn lint_glob_reads_outside_declared_inputs_fires_w035() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        output = ["merged.counts.txt"]
        shell = "cat stats/*.count.txt > merged.counts.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w035: Vec<_> = diagnostics.iter().filter(|d| d.code == "W035").collect();
    assert_eq!(
        w035.len(),
        1,
        "one glob read must yield exactly one W035: {diagnostics:?}"
    );
    assert_eq!(w035[0].rule.as_deref(), Some("merge"));
    assert!(
        w035[0].message.contains("stats/*.count.txt"),
        "the message must name the offending glob, got: {}",
        w035[0].message
    );
    let suggestion = w035[0].suggestion.as_deref().unwrap_or_default();
    assert!(
        suggestion.contains("input = [") && suggestion.contains("expand_inputs"),
        "the suggestion must offer glob inputs and expand_inputs, got: {suggestion}"
    );
}

#[test]
fn lint_no_w035_when_glob_inputs_declared() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        input = ["stats/*.count.txt"]
        output = ["merged.counts.txt"]
        shell = "cat stats/*.count.txt > merged.counts.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W035"),
        "a declared glob input creates real DAG edges — no warning: {diagnostics:?}"
    );
}

#[test]
fn lint_no_w035_when_condition_is_false() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        when = "false"
        output = ["merged.counts.txt"]
        shell = "cat stats/*.count.txt > merged.counts.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W035"),
        "a rule with when = \"false\" can never execute — the glob is moot: {diagnostics:?}"
    );
}

#[test]
fn lint_no_w035_when_expand_inputs_declared() {
    // Inline table must stay on ONE line — TOML inline tables cannot
    // span lines.
    let toml = r#"
        [workflow]
        name = "test"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[rules]]
        name = "merge"
        expand_inputs = [{ pattern = "stats/{sample}.count.txt", variables = { sample = "config.samples_list" } }]
        output = ["merged.counts.txt"]
        shell = "cat stats/*.count.txt > merged.counts.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W035"),
        "expand_inputs is the documented fan-in fix for gather steps — no warning: {diagnostics:?}"
    );
}

#[test]
fn lint_no_w035_for_cleanup_and_find_patterns() {
    // Flag-argument patterns (`-name '*.tmp'`) and cleanup `rm` commands
    // are not data reads — they must stay silent.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "cleanup"
        output = ["done.txt"]
        shell = "rm -rf build/* && find data -name '*.tmp' -delete && touch done.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W035"),
        "rm targets and find -name pattern arguments are not data reads: {diagnostics:?}"
    );
}

#[test]
fn lint_no_w035_when_input_groups_declared() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        input_groups = [{ pattern = "stats/{sample}.count.txt", group_by = "sample" }]
        output = ["merged.counts.txt"]
        shell = "cat stats/*.count.txt > merged.counts.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W035"),
        "input_groups declare where the files come from — no warning: {diagnostics:?}"
    );
}

#[test]
fn lint_no_w035_when_input_function_declared() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        input_function = "get_inputs"
        output = ["merged.counts.txt"]
        shell = "cat stats/*.count.txt > merged.counts.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W035"),
        "input_function suppresses the glob-only heuristic (W035) — but W036 must fire instead: {diagnostics:?}"
    );
}

// ---- W036: input_function declared but never called ----
// The engine parses `input_function` and carries it through
// round-trips and impact fingerprints, but nothing resolves inputs
// dynamically at run time — the field's only effect today is to
// suppress W035, which reads like the engine will fill the input
// list later and it never will. W036 says so at lint time (issue
// #1013 E3).

#[test]
fn lint_w036_flags_declared_but_uncallable_input_function() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "merge"
        input_function = "get_inputs"
        output = ["merged.counts.txt"]
        shell = "cat stats/*.count.txt > merged.counts.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w036: Vec<_> = diagnostics.iter().filter(|d| d.code == "W036").collect();
    assert_eq!(w036.len(), 1, "exactly one W036: {diagnostics:?}");
    assert_eq!(w036[0].rule.as_deref(), Some("merge"));
    assert!(
        w036[0].message.contains("get_inputs"),
        "message names the declared function: {}",
        w036[0].message
    );
    assert!(
        w036[0].message.contains("no dynamic input resolution"),
        "message states the actual engine behavior: {}",
        w036[0].message
    );
}

#[test]
fn lint_no_w036_without_input_function() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "plain"
        input = ["in.txt"]
        output = ["out.txt"]
        shell = "cat in.txt > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W036"),
        "no input_function declared — no W036: {diagnostics:?}"
    );
}

// ---- W037: resource_hint.runtime / io_bound parsed but not consumed ----
// The memory estimator reads only `input_size` and `memory_scale`;
// `runtime` and `io_bound` are reserved knobs with no scheduler
// behavior behind them. W037 names the gap at lint time (issue
// #1013 E7).

#[test]
fn lint_w037_flags_reserved_resource_hint_fields() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "align"
        input = ["reads.fq"]
        output = ["aligned.bam"]
        shell = "bwa mem reads.fq > aligned.bam"

        [rules.resource_hint]
        input_size = "medium"
        memory_scale = 2.0
        runtime = "slow"
        io_bound = false
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w037: Vec<_> = diagnostics.iter().filter(|d| d.code == "W037").collect();
    assert_eq!(w037.len(), 1, "exactly one W037: {diagnostics:?}");
    assert_eq!(w037[0].rule.as_deref(), Some("align"));
    assert!(
        w037[0].message.contains("runtime and io_bound"),
        "message names both reserved fields: {}",
        w037[0].message
    );
    assert!(
        w037[0].message.contains("input_size and memory_scale"),
        "message states what IS consumed: {}",
        w037[0].message
    );
}

#[test]
fn lint_w037_names_only_the_declared_reserved_field() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "fastqc"
        input = ["sample.fq"]
        output = ["fastqc.html"]
        shell = "fastqc sample.fq"

        [rules.resource_hint]
        runtime = "fast"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w037: Vec<_> = diagnostics.iter().filter(|d| d.code == "W037").collect();
    assert_eq!(w037.len(), 1, "exactly one W037: {diagnostics:?}");
    assert!(
        w037[0].message.contains("runtime")
            && !w037[0].message.contains("and io_bound")
            && !w037[0].message.contains("io_bound"),
        "message names only runtime: {}",
        w037[0].message
    );
}

#[test]
fn lint_no_w037_with_only_consumed_hint_fields() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "align"
        input = ["reads.fq"]
        output = ["aligned.bam"]
        shell = "bwa mem reads.fq > aligned.bam"

        [rules.resource_hint]
        input_size = "large"
        memory_scale = 4.0
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W037"),
        "only consumed hint fields — no W037: {diagnostics:?}"
    );
}

// ---- W038: format_hint parsed but not consumed ----
// No I/O optimization or validation reads format_hint; only staging_mode
// delivers real FIFO staging — and `pipe = true` IS consumed: since #997
// it defaults the rule to `staging_mode = "stream_fifo"` for remote
// inputs, so it stays lint-silent (issue #1013 E4/E5, corrected after
// af4929c53 landed effective_staging_mode()).

#[test]
fn lint_w038_flags_format_hint_only() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "align"
        input = ["reads.fq"]
        output = ["aligned.bam"]
        shell = "bwa mem reads.fq > aligned.bam"
        format_hint = ["fastq", "bam"]
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w038: Vec<_> = diagnostics.iter().filter(|d| d.code == "W038").collect();
    assert_eq!(w038.len(), 1, "exactly one W038: {diagnostics:?}");
    assert_eq!(w038[0].rule.as_deref(), Some("align"));
    assert!(
        w038[0].message.contains("format_hint") && !w038[0].message.contains("pipe"),
        "message names only format_hint: {}",
        w038[0].message
    );
}

#[test]
fn lint_w038_does_not_flag_pipe_alone() {
    // `pipe = true` is consumed since #997: effective_staging_mode()
    // maps it to StreamFifo for remote inputs — flagging it would
    // false-positive on exactly the rules it benefits.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "qc"
        input = ["sample.fq"]
        output = ["qc.html"]
        shell = "fastqc sample.fq"
        pipe = true
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W038"),
        "pipe selects real staging behavior — no W038: {diagnostics:?}"
    );
}

#[test]
fn lint_no_w038_without_reserved_io_directives() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "align"
        input = ["reads.fq"]
        output = ["aligned.bam"]
        shell = "bwa mem reads.fq > aligned.bam"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W038"),
        "no reserved I/O directives — no W038: {diagnostics:?}"
    );
}

// ---- cache_key is now consulted (issue #194 §2.3) — the former W026 ----
// lint was removed when content-addressed reuse became real; a rule
// declaring `cache_key` must stay lint-silent.

#[test]
fn lint_cache_key_is_consulted_and_silent() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo hi > out.txt"
        cache_key = "my-content-key"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W026"),
        "W026 was removed with the cache_key implementation: {diagnostics:?}"
    );
}

// ---- W025: Deprecated rule-level threads/memory (issue #142 M12) ----

#[test]
fn lint_w025_flags_deprecated_rule_level_threads_memory() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo hi > out.txt"
        threads = 4
        memory = "8G"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w025 = diagnostics
        .iter()
        .find(|d| d.code == "W025")
        .expect("rule-level threads/memory must be flagged (issue #142 M12)");
    assert_eq!(w025.rule.as_deref(), Some("step1"));
    let suggestion = w025.suggestion.as_deref().unwrap_or_default();
    assert!(
        suggestion.contains("resources"),
        "the suggestion must point at [rules.resources], got: {suggestion}"
    );
}

#[test]
fn lint_w025_silent_for_resources_block() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo hi > out.txt"

        [rules.resources]
        threads = 4
        memory = "8G"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W025"),
        "resources-block keys must not be flagged"
    );
}

// W031 (issue #319): a consumer that reads the output of a when-gated
// producer, without a when gate of its own, leaves the
// consumer's inputs unresolvable at plan time whenever the gate is off
// (live: rnaseq multiqc vs pseudo-aligner producers, clindet tumor-only
// vs paired-only metrics, eager hostremoval vs mapper-gated outputs).
fn w031_count(diagnostics: &[Diagnostic]) -> usize {
    diagnostics.iter().filter(|d| d.code == "W031").count()
}

fn w034_count(diagnostics: &[Diagnostic]) -> usize {
    diagnostics.iter().filter(|d| d.code == "W034").count()
}

#[test]
fn lint_w034_flags_out_of_range_indices_but_not_in_range() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "caller"
        input = ["a.tsv", "b.tsv"]
        output = ["out.vcf"]
        shell = "call {input[5]} {input[5]} {output[3]} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w034_count(&diagnostics),
        2,
        "{{input[5]}} twice must dedup to one diagnostic and {{output[3]}} add a second: \
         {diagnostics:?}"
    );
    let hit = diagnostics.iter().find(|d| d.code == "W034").unwrap();
    assert_eq!(hit.rule.as_deref(), Some("caller"));
    assert!(
        hit.message.contains("{input[5]}") && hit.message.contains("only 2 inputs"),
        "message must name the token and the declared count: {}",
        hit.message
    );
    assert!(
        diagnostics
            .iter()
            .filter(|d| d.code == "W034")
            .any(|d| d.message.contains("{output[3]}")),
        "the output family must be checked too: {diagnostics:?}"
    );
}

#[test]
fn lint_w034_allows_in_range_and_bare_placeholders() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "caller"
        input = ["a.tsv", "b.tsv"]
        output = ["out.vcf"]
        shell = "call {input} {input[0]} {input[1]} {output} {output[0]} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w034_count(&diagnostics),
        0,
        "in-range indices and the bare forms are all substitutable: {diagnostics:?}"
    );
}

#[test]
fn lint_w034_flags_named_key_on_list_input() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "caller"
        input = ["tumor.bam", "normal.bam"]
        output = ["out.vcf"]
        shell = "call --tumor {input.tumor} {input} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w034_count(&diagnostics),
        1,
        "named access needs a map-form declaration; list inputs have no keys: {diagnostics:?}"
    );
}

#[test]
fn lint_w034_flags_unknown_map_key_but_allows_known() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "caller"
        input = { normal = "data/{sample}_N.bam", tumor = "data/{sample}_T.bam" }
        output = ["out.vcf"]
        shell = "call --tumor {input.tumer} --normal {input.normal} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w034_count(&diagnostics),
        1,
        "a typo'd map key must warn while declared keys pass: {diagnostics:?}"
    );
    let hit = diagnostics.iter().find(|d| d.code == "W034").unwrap();
    assert!(
        hit.message.contains("{input.tumer}"),
        "message must name the unknown token: {}",
        hit.message
    );
    let suggestion = hit.suggestion.as_deref().unwrap_or("");
    assert!(
        suggestion.contains("normal, tumor"),
        "suggestion must list the sorted declared keys: {suggestion}"
    );
}

#[test]
fn lint_w034_ignores_comment_lines() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "caller"
        input = ["a.tsv"]
        output = ["out.vcf"]
        shell = """
            # {input[9]} would interpolate the glob-annotated pattern
            call {input} > {output}
        """
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w034_count(&diagnostics),
        0,
        "comments are prose, not executed code — same rule as the runtime guard: \
         {diagnostics:?}"
    );
}

fn w039_count(diagnostics: &[Diagnostic]) -> usize {
    diagnostics.iter().filter(|d| d.code == "W039").count()
}

#[test]
fn lint_w039_flags_unrecognized_namespace_with_did_you_mean() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "batcher"
        input = ["a.tsv"]
        output = ["out.tsv"]
        shell = "process --batch {metadata.batch} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w039_count(&diagnostics),
        1,
        "a dotted namespace typo must warn exactly once: {diagnostics:?}"
    );
    let hit = diagnostics.iter().find(|d| d.code == "W039").unwrap();
    assert_eq!(hit.rule.as_deref(), Some("batcher"));
    assert!(
        hit.message.contains("{metadata.batch}"),
        "message must name the offending token: {}",
        hit.message
    );
    let suggestion = hit.suggestion.as_deref().unwrap_or("");
    assert!(
        suggestion.contains("{meta.batch}"),
        "prefix-extended typo gets a did-you-mean hint: {suggestion}"
    );
}

#[test]
fn lint_w039_allows_all_recognized_namespaces() {
    let toml = r#"
        [workflow]
        name = "test"
        [config]
        genome = "hg38"

        [[rules]]
        name = "everything"
        input = { reference = "ref.fa" }
        output = ["out.tsv"]
        params = { threads = 4 }
        shell = """
            echo {config.reference} {params.threads} {wildcard.sample} \
                {meta.sample_id} {values.item} {input.reference} {output}
        """
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w039_count(&diagnostics),
        0,
        "all seven recognized namespaces must stay silent in W039: {diagnostics:?}"
    );
}

#[test]
fn lint_w039_ignores_shell_text_and_numeric_braces() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "awk_user"
        input = ["a.tsv"]
        output = ["out.tsv"]
        shell = """
            awk '{print $1}' {input} | sort > {output}
            # {comments.look.like} this in comment lines
        """
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w039_count(&diagnostics),
        0,
        "awk brace text has whitespace inside braces and numeric braces are not \
         references; comment prose is stripped — none of these are W039: {diagnostics:?}"
    );
}

#[test]
fn lint_w039_flags_truncated_namespace() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "trunc"
        input = ["a.tsv"]
        output = ["out.tsv"]
        shell = "echo {conf.mode} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(w039_count(&diagnostics), 1, "{diagnostics:?}");
    let hit = diagnostics.iter().find(|d| d.code == "W039").unwrap();
    let suggestion = hit.suggestion.as_deref().unwrap_or("");
    assert!(
        suggestion.contains("{config.mode}"),
        "truncated namespace typo also gets a did-you-mean hint: {suggestion}"
    );
}

#[test]
fn lint_w039_ignores_comment_lines() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "annotator"
        input = ["a.tsv"]
        output = ["out.vcf"]
        shell = """
            # {metadata.batch} is set by the caller upstream
            call {input} > {output}
        """
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w039_count(&diagnostics),
        0,
        "comments are prose, not executed code — same rule as W034: {diagnostics:?}"
    );
}

#[test]
fn lint_w041_flags_meta_reference_without_sample_domain() {
    // Issue #1078 F1: the live TRUST4 rule. `{meta.bam_genomic}` in
    // input/output and no sample-domain binding anywhere — the rule
    // runs once and the token is unbound.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "trust4"
        input = ["{meta.bam_genomic}"]
        output = ["calls/{meta.case_id}.tsv"]
        shell = "trust4 {input[0]} > {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(w041_count(&diagnostics), 1, "{diagnostics:?}");
    let hit = diagnostics.iter().find(|d| d.code == "W041").unwrap();
    assert!(hit.message.contains("{meta."), "{}", hit.message);
    assert!(
        hit.suggestion
            .as_deref()
            .unwrap_or("")
            .contains("singleton"),
        "the opt-out must be named: {:?}",
        hit.suggestion
    );
}

#[test]
fn lint_w041_flags_sample_reference_only_in_log() {
    // The issue's second half: `{sample}` in log/shell does not bind a
    // sample domain when input/output carry no fan-out token.
    let toml = r#"
        [workflow]
        name = "test"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[rules]]
        name = "trust4"
        input = ["reads.fq"]
        output = ["calls.tsv"]
        log = "logs/{sample}.log"
        shell = "trust4 {input[0]} > {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(w041_count(&diagnostics), 1, "{diagnostics:?}");
    let hit = diagnostics.iter().find(|d| d.code == "W041").unwrap();
    assert_eq!(hit.rule.as_deref(), Some("trust4"));
}

#[test]
fn lint_w041_flags_input_only_meta_even_with_a_sample_domain() {
    // Only an OUTPUT meta reference implies a fan-out (issue #1078 F1):
    // with a constant output, an input-only meta reference stays
    // unbound and must be reported.
    let toml = r#"
        [workflow]
        name = "test"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[rules]]
        name = "report"
        input = ["{meta.bam_genomic}"]
        output = ["report.tsv"]
        shell = "report {input[0]} > {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(w041_count(&diagnostics), 1, "{diagnostics:?}");
}

#[test]
fn lint_w041_singleton_does_not_hide_a_sample_reference() {
    // `singleton = true` is the constant-METADATA opt-out; a `{sample}`
    // survivor has no value in any one-instance rule (issue #1078 M4).
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "bad"
        singleton = true
        input = ["raw/{sample}.fq"]
        output = ["out.tsv"]
        shell = "tool {input[0]} > {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(w041_count(&diagnostics), 1, "{diagnostics:?}");
}

#[test]
fn lint_w041_treats_a_declared_sample_pattern_as_a_source() {
    // Issue #1078 H4: linting in CI/editor without the data mounted must
    // not recommend the `sample_pattern` the workflow already declares.
    let toml = r#"
        [workflow]
        name = "test"
        sample_pattern = "data/{sample}.txt"

        [[rules]]
        name = "step"
        input = ["raw/{sample}.fq"]
        output = ["out/{sample}.tsv"]
        shell = "tool {input[0]} > {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(w041_count(&diagnostics), 0, "{diagnostics:?}");
}

#[test]
fn lint_w041_scatter_binds_its_own_variable_only() {
    // Issue #1078 M4: a scatter over `group` binds `{group}` but not
    // `{sample}`; a scatter over `pair_id` must not hide an unbound
    // `{sample}`.
    let bound = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "per_group"
        output = ["{group}.tsv"]
        shell = "tool > {output[0]}"
        scatter = { variable = "group", values = ["g1", "g2"] }
    "#;
    let config = WorkflowConfig::parse(bound).unwrap();
    assert_eq!(
        w041_count(&lint_format(&config, None)),
        0,
        "the scatter variable binds its own token"
    );

    let unbound = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "per_pair"
        output = ["{pair_id}.tsv"]
        shell = "tool {sample} > {output[0]}"
        scatter = { variable = "pair_id", values = ["p1", "p2"] }
    "#;
    let config = WorkflowConfig::parse(unbound).unwrap();
    assert_eq!(
        w041_count(&lint_format(&config, None)),
        1,
        "a scatter over pair_id must not hide an unbound {{sample}}"
    );
}

#[test]
fn lint_w041_scans_script_and_param_values() {
    // Issue #1078 M5: the issue says "anywhere"; a script path or a
    // params value carrying an unbound token must be reported too.
    let script = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "scripted"
        script = "scripts/{sample}.sh"
        output = ["out.tsv"]
    "#;
    let config = WorkflowConfig::parse(script).unwrap();
    assert_eq!(w041_count(&lint_format(&config, None)), 1);

    let param = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "param"
        output = ["out.tsv"]
        shell = "tool --sample {params.sample} > {output[0]}"
        [rules.params]
        sample = "{sample}"
    "#;
    let config = WorkflowConfig::parse(param).unwrap();
    assert_eq!(w041_count(&lint_format(&config, None)), 1);
}

#[test]
fn lint_w041_singleton_opt_out() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "report"
        singleton = true
        input = ["{meta.bam_genomic}"]
        output = ["report.tsv"]
        shell = "report {input[0]} > {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(w041_count(&diagnostics), 0, "{diagnostics:?}");
}

#[test]
fn lint_w041_silent_for_bound_sample_domain() {
    let toml = r#"
        [workflow]
        name = "test"

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[rules]]
        name = "trim"
        input = ["raw/{sample}.fq"]
        output = ["trimmed/{sample}.fq"]
        shell = "cutadapt {input[0]} > {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(w041_count(&diagnostics), 0, "{diagnostics:?}");
}

#[test]
fn lint_w041_ignores_shell_parameter_expansion() {
    // F7: `${sample}` is the shell's own variable syntax, not an
    // engine placeholder — it must never trigger W041.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "post"
        input = ["a.bam"]
        output = ["b.bam"]
        shell = "sample=post; echo ${sample} ${meta.id} > {output[0]}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(w041_count(&diagnostics), 0, "{diagnostics:?}");
}

fn w041_count(diagnostics: &[Diagnostic]) -> usize {
    diagnostics.iter().filter(|d| d.code == "W041").count()
}

#[test]
fn lint_w031_flags_ungated_consumer_of_gated_producer() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "salmon_quant"
        when = "config.pseudo_aligner == 'salmon'"
        output = ["pseudo/{sample}/quant.sf"]
        shell = "salmon quant"

        [[rules]]
        name = "multiqc"
        input = ["pseudo/{sample}/quant.sf"]
        output = ["multiqc_report.html"]
        shell = "multiqc ."
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        1,
        "ungated consumer of a when-gated producer must warn exactly once: {diagnostics:?}"
    );
    let hit = diagnostics.iter().find(|d| d.code == "W031").unwrap();
    assert_eq!(hit.rule.as_deref(), Some("multiqc"));
    assert!(
        hit.message.contains("salmon_quant") && hit.message.contains("quant.sf"),
        "message must name the producer and the matched output: {}",
        hit.message
    );
}

#[test]
fn lint_w031_flags_expand_inputs_consumer() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "salmon_quant"
        when = "config.pseudo_aligner == 'salmon'"
        output = ["pseudo/{sample}/quant.sf"]
        shell = "salmon quant"

        [[rules]]
        name = "multiqc"
        output = ["multiqc_report.html"]
        expand_inputs = [{ pattern = "pseudo/{sample}/quant.sf", variables = { sample = "config.samples" } }]
        shell = "multiqc ."
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        1,
        "expand_inputs templates must be matched like input templates: {diagnostics:?}"
    );
}

#[test]
fn lint_w031_flags_output_pattern_producer() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "discover_sets"
        when = "config.run_discovery == true"
        output_pattern = "sets/{set}.txt"
        shell = "discover"

        [[rules]]
        name = "combine_sets"
        input = ["sets/{set}.txt"]
        output = ["combined.txt"]
        shell = "cat {input} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        1,
        "a when-gated producer's output_pattern must warn unmatched consumers: {diagnostics:?}"
    );
}

#[test]
fn lint_w033_flags_output_collision_between_rules() {
    // Wildcards with different names over the same template must
    // collide (the dormant DAG check missed this pair).
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "caller_a"
        output = ["variants/{smp}.vcf"]
        shell = "call_a {smp} > {output}"

        [[rules]]
        name = "caller_b"
        output = ["variants/{sample}.vcf"]
        shell = "call_b {sample} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w033: Vec<_> = diagnostics.iter().filter(|d| d.code == "W033").collect();
    assert_eq!(
        w033.len(),
        1,
        "differently-named wildcards over the same template must collide: {diagnostics:?}"
    );
    let msg = &w033[0].message;
    assert!(
        msg.contains("'caller_a'") && msg.contains("'caller_b'"),
        "{msg}"
    );
}

#[test]
fn lint_w033_flags_literal_vs_wildcard_collision() {
    // A literal whose canonical shape differs from the wildcard
    // template (`results/report.txt` vs `results/{}.txt`) is a
    // distinct path — no flag. Identical canonical shapes still flag,
    // whether writers are gated or not.
    let distinct = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "staging"
        output = ["results/report.txt"]
        shell = "stage > {output}"

        [[rules]]
        name = "per_sample"
        output = ["results/{sample}.txt"]
        shell = "process {sample} > {output}"
    "#;
    let config = WorkflowConfig::parse(distinct).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W033"),
        "distinct canonical shapes are distinct paths: {diagnostics:?}"
    );

    let same_template = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "staging"
        output = ["results/{name}.txt"]
        shell = "stage > {output}"

        [[rules]]
        name = "per_sample"
        output = ["results/{sample}.txt"]
        shell = "process {sample} > {output}"
    "#;
    let config2 = WorkflowConfig::parse(same_template).unwrap();
    let diagnostics2 = lint_format(&config2, None);
    assert!(
        diagnostics2.iter().any(|d| d.code == "W033"),
        "two wildcard writers over one template must collide: {diagnostics2:?}"
    );
}

#[test]
fn lint_w033_flags_two_literal_writers() {
    // Literal vs wildcard with the same canonical shape is
    // impossible (a literal has no placeholders); the real literal
    // hazard is two rules writing the IDENTICAL literal path.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "writer_a"
        output = ["cohort.vcf"]
        shell = "a > {output}"

        [[rules]]
        name = "writer_b"
        output = ["cohort.vcf"]
        shell = "b > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        diagnostics.iter().any(|d| d.code == "W033"),
        "two literal writers of one path must collide: {diagnostics:?}"
    );
}

#[test]
fn lint_w033_does_not_flag_distinct_or_same_rule_templates() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "caller"
        output = ["variants/{sample}.vcf", "qc/{sample}.txt"]
        shell = "call > {output}"

        [[rules]]
        name = "annotate"
        input = ["variants/{sample}.vcf"]
        output = ["annotated/{sample}.vcf"]
        shell = "annotate {input} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W033"),
        "distinct templates and one-rule outputs must not collide: {diagnostics:?}"
    );
}

#[test]
fn lint_w033_output_pattern_participates() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "scatter_writer"
        output_pattern = "chunks/{chunk}.txt"
        shell = "split > {output}"

        [[rules]]
        name = "legacy_writer"
        output = ["chunks/{chunk_id}.txt"]
        shell = "write > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        diagnostics.iter().any(|d| d.code == "W033"),
        "output_pattern must be matched against plain outputs: {diagnostics:?}"
    );
}

#[test]
fn lint_w033_resolves_config_routed_outputs_before_comparing() {
    // `{config.*}` placeholders resolve against the parsed config
    // before canonicalization: a config-routed output and its
    // literal-shape counterpart collide when the values make them the
    // same path, and stay distinct when they do not.
    let collide = r#"
        [workflow]
        name = "test"

        [config]
        out_dir = "results"

        [[rules]]
        name = "routed_writer"
        output = ["{config.out_dir}/{sample}.txt"]
        shell = "a > {output}"

        [[rules]]
        name = "literal_writer"
        output = ["results/{sample}.txt"]
        shell = "b > {output}"
    "#;
    let config = WorkflowConfig::parse(collide).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        diagnostics.iter().any(|d| d.code == "W033"),
        "config-routed vs literal outputs over the same path must collide: {diagnostics:?}"
    );

    let distinct = r#"
        [workflow]
        name = "test"

        [config]
        out_dir = "results"
        alt_dir = "other"

        [[rules]]
        name = "routed_writer"
        output = ["{config.out_dir}/{sample}.txt"]
        shell = "a > {output}"

        [[rules]]
        name = "other_writer"
        output = ["{config.alt_dir}/{sample}.txt"]
        shell = "b > {output}"
    "#;
    let config = WorkflowConfig::parse(distinct).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W033"),
        "differently-valued config routes are distinct paths: {diagnostics:?}"
    );
}

#[test]
fn lint_w033_complementary_when_gates_downgrade_to_info() {
    // Issue #860: `wildcard.control != ''` vs `wildcard.control == ''`
    // (the tumor-only/paired mutect2 shape). Each rule runs exactly
    // when the other does not, so the pair never races — the
    // collision is unreachable at runtime and W033 becomes an
    // informational note naming the shared expression.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "mutect2_paired"
        when = "wildcard.control != ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "mutect2 {tumor} {normal} > {output}"

        [[rules]]
        name = "mutect2_tumoronly"
        when = "wildcard.control == ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "mutect2 {tumor} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let w033: Vec<_> = diagnostics.iter().filter(|d| d.code == "W033").collect();
    assert_eq!(
        w033.len(),
        1,
        "the pair must still be reported (as info): {diagnostics:?}"
    );
    assert_eq!(
        w033[0].severity,
        Severity::Info,
        "complementary empty-string gates downgrade W033 to info: {diagnostics:?}"
    );
    let msg = &w033[0].message;
    assert!(
        msg.contains("complementary on 'wildcard.control'") && msg.contains("not reachable"),
        "note must name the shared expression: {msg}"
    );
}

#[test]
fn lint_w033_compound_and_function_gates_keep_the_warning() {
    // Issue #860 review finding: the downgrade is proven ONLY for
    // bare `config.`/`wildcard.` references. A shared leading
    // disjunct short-circuits BOTH gates to Yes (`||` Kleene-OR), so
    // the pair can genuinely run concurrently — must stay a warning.
    let compound = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "writer_a"
        when = "config.paired || wildcard.control != ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "a > {output}"

        [[rules]]
        name = "writer_b"
        when = "config.paired || wildcard.control == ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "b > {output}"
    "#;
    let config = WorkflowConfig::parse(compound).unwrap();
    let diagnostics = lint_format(&config, None);
    let w033: Vec<_> = diagnostics.iter().filter(|d| d.code == "W033").collect();
    assert_eq!(w033.len(), 1, "still flagged: {diagnostics:?}");
    assert_eq!(
        w033[0].severity,
        Severity::Warning,
        "compound || gates keep the warning (shared disjunct short-circuits both to Yes): {diagnostics:?}"
    );

    // Function-call LHS: the evaluator does not decode `file_exists(...)`
    // as a bare comparison reference; with a trailing `!= ''`/`== ''` the
    // comparison is undecidable (since issue #1717 it decides false rather
    // than falling through to default-Yes), and the lint cannot prove the
    // pair complementary — must stay a warning.
    let function_call = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "writer_a"
        when = "file_exists('flag.txt') != ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "a > {output}"

        [[rules]]
        name = "writer_b"
        when = "file_exists('flag.txt') == ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "b > {output}"
    "#;
    let config2 = WorkflowConfig::parse(function_call).unwrap();
    let diagnostics2 = lint_format(&config2, None);
    let w033b: Vec<_> = diagnostics2.iter().filter(|d| d.code == "W033").collect();
    assert_eq!(w033b.len(), 1, "still flagged: {diagnostics2:?}");
    assert_eq!(
        w033b[0].severity,
        Severity::Warning,
        "function-call LHS keeps the warning (not a provable complement shape): {diagnostics2:?}"
    );

    // Unqualified identifier LHS (bare truthiness path, not the ops
    // loop) — outside the proven shape.
    let bare_name = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "writer_a"
        when = "control != ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "a > {output}"

        [[rules]]
        name = "writer_b"
        when = "control == ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "b > {output}"
    "#;
    let config3 = WorkflowConfig::parse(bare_name).unwrap();
    let diagnostics3 = lint_format(&config3, None);
    let w033c: Vec<_> = diagnostics3.iter().filter(|d| d.code == "W033").collect();
    assert_eq!(w033c.len(), 1, "still flagged: {diagnostics3:?}");
    assert_eq!(
        w033c[0].severity,
        Severity::Warning,
        "unqualified identifier LHS keeps the warning: {diagnostics3:?}"
    );
}

#[test]
fn lint_w033_still_warns_when_gates_are_not_complementary() {
    // Same expression, same operator — no complement.
    let same_op = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "a_writer"
        when = "wildcard.control != ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "a > {output}"

        [[rules]]
        name = "b_writer"
        when = "wildcard.control != ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "b > {output}"
    "#;
    let config = WorkflowConfig::parse(same_op).unwrap();
    let diagnostics = lint_format(&config, None);
    let w033: Vec<_> = diagnostics.iter().filter(|d| d.code == "W033").collect();
    assert_eq!(
        w033.len(),
        1,
        "identical gates still collide: {diagnostics:?}"
    );
    assert_eq!(
        w033[0].severity,
        Severity::Warning,
        "same-op gates keep the warning: {diagnostics:?}"
    );

    // Different expressions — exclusive-on-nothing proves nothing.
    let diff_expr = same_op.replace(
        "wildcard.control != ''\n            output",
        "config.mode != 'tumor'\n            output",
    );
    let config2 = WorkflowConfig::parse(&diff_expr).unwrap();
    let diagnostics2 = lint_format(&config2, None);
    let w033b: Vec<_> = diagnostics2.iter().filter(|d| d.code == "W033").collect();
    assert_eq!(w033b.len(), 1, "still flagged: {diagnostics2:?}");
    assert_eq!(
        w033b[0].severity,
        Severity::Warning,
        "different expressions keep the warning: {diagnostics2:?}"
    );

    // One writer ungated — the unconditional writer always races.
    let ungated = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "gated"
        when = "wildcard.control == ''"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "g > {output}"

        [[rules]]
        name = "always"
        output = ["vcf.raw/{pair_id}/{chr}.vcf.gz"]
        shell = "w > {output}"
    "#;
    let config3 = WorkflowConfig::parse(ungated).unwrap();
    let diagnostics3 = lint_format(&config3, None);
    let w033c: Vec<_> = diagnostics3.iter().filter(|d| d.code == "W033").collect();
    assert_eq!(w033c.len(), 1, "still flagged: {diagnostics3:?}");
    assert_eq!(
        w033c[0].severity,
        Severity::Warning,
        "one ungated writer keeps the warning: {diagnostics3:?}"
    );
}

#[test]
fn lint_w032_flags_secret_like_config_keys_without_sensitive_declaration() {
    let toml = r#"
        [workflow]
        name = "test"
        description = "x"
        author = "x"

        [config]
        api_token = "sk-supersecret"
        api_key = "AKIA-SECRET"
        password = "hunter2"
        db_password = "hunter2"
        ssh_key = "/home/u/.ssh/id_rsa"
        token = "bare-allowed"
        secret = "bare-allowed"
        monkey = "harmless"
        tokenize = "not-a-secret"
        password_length_hint = 32
        threads = 4

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo hi > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let flagged: Vec<&str> = diagnostics
        .iter()
        .filter(|d| d.code == "W032")
        .map(|d| d.message.as_str())
        .collect();
    for key in [
        "api_token",
        "api_key",
        "password",
        "db_password",
        "ssh_key",
        "token",
        "secret",
    ] {
        assert!(
            flagged.iter().any(|m| m.contains(&format!("'{key}'"))),
            "{key} must be flagged: {flagged:?}"
        );
    }
    for key in ["monkey", "tokenize", "password_length_hint", "threads"] {
        assert!(
            !flagged.iter().any(|m| m.contains(key)),
            "substring/segment false-positive '{key}' must not be flagged: {flagged:?}"
        );
    }
}

#[test]
fn lint_w032_silent_when_sensitive_declared() {
    let toml = r#"
        [workflow]
        name = "test"
        description = "x"
        author = "x"

        [config]
        api_token = { default = "sk-supersecret", sensitive = true }

        [[rules]]
        name = "step1"
        output = ["out.txt"]
        shell = "echo hi > out.txt"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert!(
        !diagnostics.iter().any(|d| d.code == "W032"),
        "declared-sensitive keys are the hardened path, not a defect: {diagnostics:?}"
    );
}

#[test]
fn lint_w031_silent_when_consumer_gated() {
    // The variant-pair fix shape (rnaseq multiqc/multiqc_pseudo): both
    // sides carry a when gate, so this is the repair, not the defect.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "salmon_quant"
        when = "config.pseudo_aligner == 'salmon'"
        output = ["pseudo/{sample}/quant.sf"]
        shell = "salmon quant"

        [[rules]]
        name = "multiqc_pseudo"
        when = "config.pseudo_aligner == 'salmon'"
        input = ["pseudo/{sample}/quant.sf"]
        output = ["multiqc_pseudo.html"]
        shell = "multiqc ."
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        0,
        "a when-gated consumer is the variant idiom, not the defect: {diagnostics:?}"
    );
}

#[test]
fn lint_w031_silent_when_consumer_never_runs() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "salmon_quant"
        when = "config.pseudo_aligner == 'salmon'"
        output = ["pseudo/{sample}/quant.sf"]
        shell = "salmon quant"

        [[rules]]
        name = "legacy_multiqc"
        when = "false"
        input = ["pseudo/{sample}/quant.sf"]
        output = ["legacy.html"]
        shell = "multiqc ."
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        0,
        "a rule that can never run has no plan-time input to break: {diagnostics:?}"
    );
}

#[test]
fn lint_w031_silent_for_optional_consumer() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "salmon_quant"
        when = "config.pseudo_aligner == 'salmon'"
        output = ["pseudo/{sample}/quant.sf"]
        shell = "salmon quant"

        [[rules]]
        name = "extra_qc"
        optional = true
        input = ["pseudo/{sample}/quant.sf"]
        output = ["extra_qc.txt"]
        shell = "qc"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        0,
        "optional rules are skipped on missing input by design: {diagnostics:?}"
    );
}

#[test]
fn lint_w031_silent_for_any_mode_consumer() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "bwa_mem"
        when = "config.mapper == 'bwa'"
        output = ["align/{sample}.bam"]
        shell = "bwa mem"

        [[rules]]
        name = "samtools_filter"
        optional = "any"
        input = ["align/{sample}.bam"]
        output = ["filtered/{sample}.bam"]
        shell = "samtools view -b {input} > {output}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        0,
        "optional = 'any' is the declared alternative-input pattern: {diagnostics:?}"
    );
}

#[test]
fn lint_w031_silent_for_input_groups_fallback() {
    // atacseq baseline-fallback idiom: the grouping declaration plus a
    // declared fallback input tolerates an absent gated producer.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "align"
        when = "config.do_align == true"
        output = ["bams/{sample}.bam"]
        shell = "align"

        [[rules]]
        name = "prep"
        input = ["bams/{sample}.bam"]
        input_groups = [{ pattern = "bams/{sample}.bam", group_by = "sample" }]
        output = ["prep/{sample}.txt"]
        shell = "prep"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        0,
        "input_groups consumers declare a disk-discovery fallback: {diagnostics:?}"
    );
}

#[test]
fn lint_w031_silent_for_ungated_producer() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "align"
        output = ["bams/{sample}.bam"]
        shell = "align"

        [[rules]]
        name = "call"
        input = ["bams/{sample}.bam"]
        output = ["calls/{sample}.vcf"]
        shell = "call"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        0,
        "an ungated producer's output is always materialized: {diagnostics:?}"
    );
}

#[test]
fn lint_w031_flags_literal_paths() {
    // A literal input of a when-gated producer is the same hazard as a
    // wildcard one: gate off ⇒ the file never appears ⇒ the consumer
    // cannot resolve its input (`cat: qc.txt: No such file or
    // directory`). Reported once per producer/consumer pair.
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "report_step"
        when = "config.with_report == true"
        output = ["report.html"]
        shell = "render"

        [[rules]]
        name = "publish"
        input = ["report.html", "report.html"]
        output = ["published.txt"]
        shell = "publish"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        1,
        "a literal input of a when-gated producer must warn exactly once: {diagnostics:?}"
    );
    let hit = diagnostics.iter().find(|d| d.code == "W031").unwrap();
    assert_eq!(hit.rule.as_deref(), Some("publish"));
    assert!(hit.message.contains("report_step") && hit.message.contains("report.html"));
}

#[test]
fn lint_w031_silent_for_unrelated_templates() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "align"
        when = "config.do_align == true"
        output = ["bams/{sample}.bam"]
        shell = "align"

        [[rules]]
        name = "qc"
        input = ["fastqc/{sample}_fastqc.html"]
        output = ["qc_summary.txt"]
        shell = "qc"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        0,
        "different templates never unify, wildcard names aside: {diagnostics:?}"
    );
}

#[test]
fn lint_w031_one_diagnostic_per_producer_consumer_pair() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "salmon_quant"
        when = "config.pseudo_aligner == 'salmon'"
        output = ["pseudo/{sample}/quant.sf", "pseudo/{sample}/lib_format_counts.json"]
        shell = "salmon quant"

        [[rules]]
        name = "multiqc"
        input = ["pseudo/{sample}/quant.sf", "pseudo/{sample}/lib_format_counts.json"]
        output = ["multiqc_report.html"]
        shell = "multiqc ."
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    assert_eq!(
        w031_count(&diagnostics),
        1,
        "multiple matched outputs of one producer must collapse to one warning: {diagnostics:?}"
    );
}

#[test]
fn lint_w031_suggestion_points_to_variant_idiom() {
    let toml = r#"
        [workflow]
        name = "test"

        [[rules]]
        name = "salmon_quant"
        when = "config.pseudo_aligner == 'salmon'"
        output = ["pseudo/{sample}/quant.sf"]
        shell = "salmon quant"

        [[rules]]
        name = "multiqc"
        input = ["pseudo/{sample}/quant.sf"]
        output = ["multiqc_report.html"]
        shell = "multiqc ."
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diagnostics = lint_format(&config, None);
    let hit = diagnostics.iter().find(|d| d.code == "W031").unwrap();
    let suggestion = hit.suggestion.as_deref().unwrap_or_default();
    assert!(
        suggestion.contains("multiqc") && suggestion.contains("when"),
        "the suggestion must name the consumer and the when-gate repair: {suggestion}"
    );
}

// ── Audit remediation: depth definition, secret patterns, ordering ─────

#[test]
fn workflow_stats_depth_agrees_with_dag_metrics() {
    // Both report LEVEL count now; format used `groups.len() - 1`, so a
    // single-node DAG read "Depth: 0" against dag.rs's "Depth: 1" /
    // "Critical path: 1 steps".
    let single = WorkflowConfig::parse(
        "[workflow]\nname = \"t\"\n[[rules]]\nname = \"only\"\nshell = \"echo\"\n",
    )
    .unwrap();
    assert_eq!(workflow_stats(&single).max_depth, 1);
    assert_eq!(
        workflow_stats(&single).max_depth,
        WorkflowDag::from_rules(&single.rules)
            .unwrap()
            .metrics()
            .unwrap()
            .max_depth
    );

    let chain = WorkflowConfig::parse(
        "[workflow]\nname = \"t\"\n\
         [[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"echo\"\n\
         [[rules]]\nname = \"b\"\ninput = [\"a.txt\"]\noutput = [\"b.txt\"]\nshell = \"echo\"\n\
         [[rules]]\nname = \"c\"\ninput = [\"b.txt\"]\noutput = [\"c.txt\"]\nshell = \"echo\"\n",
    )
    .unwrap();
    let stats = workflow_stats(&chain);
    assert_eq!(stats.max_depth, 3);
    assert_eq!(
        stats.max_depth,
        WorkflowDag::from_rules(&chain.rules)
            .unwrap()
            .metrics()
            .unwrap()
            .max_depth
    );
}

#[test]
fn secret_scanning_ignores_key_patterns_inside_words() {
    // `sk-` as a substring of an ordinary word is not a Stripe key —
    // every lint flagged `task-list` / `disk-usage` before.
    let diags = scan_for_secrets("steps = task-list, disk-usage, sk-\n");
    assert!(
        !diags.iter().any(|d| d.message.contains("Stripe")),
        "word-embedded `sk-` must not flag: {diags:?}"
    );
    // A real key shape still does.
    assert!(
        scan_for_secrets("api_key = sk-test123456789")
            .iter()
            .any(|d| d.message.contains("Stripe"))
    );
}

#[test]
fn workflow_diff_rule_changes_are_sorted() {
    // `HashSet::difference` iteration order is process-random; the diff
    // must be byte-stable.
    let a = WorkflowConfig::parse(
        "[workflow]\nname = \"t\"\nversion = \"1\"\n\
         [[rules]]\nname = \"zeta\"\nshell = \"echo\"\n\
         [[rules]]\nname = \"alpha\"\nshell = \"echo\"\n\
         [[rules]]\nname = \"mid\"\nshell = \"echo\"\n",
    )
    .unwrap();
    let b = WorkflowConfig::parse(
        "[workflow]\nname = \"t\"\nversion = \"1\"\n\
         [[rules]]\nname = \"new_b\"\nshell = \"echo\"\n\
         [[rules]]\nname = \"new_a\"\nshell = \"echo\"\n",
    )
    .unwrap();
    let diffs = diff_workflows(&a, &b);
    let removed: Vec<&str> = diffs
        .iter()
        .filter(|d| d.description.starts_with("rule removed"))
        .map(|d| d.description.as_str())
        .collect();
    assert_eq!(
        removed,
        vec![
            "rule removed: \"alpha\"",
            "rule removed: \"mid\"",
            "rule removed: \"zeta\""
        ]
    );
    let added: Vec<&str> = diffs
        .iter()
        .filter(|d| d.description.starts_with("rule added"))
        .map(|d| d.description.as_str())
        .collect();
    assert_eq!(
        added,
        vec!["rule added: \"new_a\"", "rule added: \"new_b\""]
    );
}

#[test]
fn undefined_config_refs_hoisted_patterns_all_fire_in_one_pass() {
    // The three patterns are process-wide `LazyLock` statics now; all
    // three must still fire from a single rule.
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        sets = ["a"]

        [[rules]]
        name = "r"
        input = ["{config.missing_input}.txt"]
        output = ["out.txt"]
        shell = "echo hi"
        when = "len(config.sets) > 'few'"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diags = undefined_config_refs(&config.rules[0], &config);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E005" && d.message.contains("missing_input")),
        "braced config ref must flag: {diags:?}"
    );
    assert!(
        diags
            .iter()
            .any(|d| d.code == "W029" && d.message.contains("sets")),
        "len(config.x) pattern must flag: {diags:?}"
    );
}

#[test]
fn w029_flags_braced_len_config_operand() {
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        sets = ["a"]

        [[rules]]
        name = "r"
        output = ["out.txt"]
        shell = "echo hi"
        when = "len({config.sets}) > 'few'"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diags = undefined_config_refs(&config.rules[0], &config);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "W029" && d.message.contains("sets")),
        "braced len({{config.x}}) pattern must flag W029: {diags:?}"
    );
    assert!(
        diags.iter().all(|d| d.code != "E005"),
        "a defined config key must not raise E005: {diags:?}"
    );

    // Numeric control: no W029 and no E005.
    let ok_toml = toml.replace("len({config.sets}) > 'few'", "len({config.sets}) > 0");
    let ok_config = WorkflowConfig::parse(&ok_toml).unwrap();
    let ok_diags = undefined_config_refs(&ok_config.rules[0], &ok_config);
    assert!(
        ok_diags
            .iter()
            .all(|d| d.code != "W029" && d.code != "E005"),
        "numeric braced len() comparison must be clean: {ok_diags:?}"
    );
}

/// Parse a one-rule workflow with the given `[config]` body and `when`, and
/// return `undefined_config_refs` for its rule.
fn when_diagnostics(config_toml: &str, when: &str) -> Vec<Diagnostic> {
    let escaped = when.replace('\\', "\\\\").replace('"', "\\\"");
    let toml = format!(
        r#"
        [workflow]
        name = "test"

        [config]
        {config_toml}

        [[rules]]
        name = "r"
        output = ["out.txt"]
        shell = "echo hi"
        when = "{escaped}"
    "#
    );
    let config = WorkflowConfig::parse(&toml)
        .unwrap_or_else(|e| panic!("workflow for `{when}` must parse: {e}"));
    undefined_config_refs(&config.rules[0], &config)
}

/// Issue #1717 follow-up: W029 accepts every threshold shape the evaluator
/// can resolve numerically, and stays silent on thresholds only known per
/// instance (`wildcard.*`, `{meta.*}`, `{sample}`) or owned by another
/// diagnostic (missing config key → E005).
#[test]
fn w029_accepts_every_numeric_threshold_shape() {
    let config = r#"
        sets = ["a"]
        flag = true
        min_int = 1
        min_float = 0.5
        min_num_str = "2"
    "#;
    for when in [
        "len(config.sets) > 0",
        "len(config.sets) > 2.5",
        "len(config.sets) >= 1.5e-3",
        "len(config.sets) >= '3'",
        "len(config.sets) == \"2\"",
        "len(config.sets) >= config.min_int",
        "len(config.sets) >= {config.min_int}",
        "len(config.sets) > config.min_float",
        "len(config.sets) > config.min_num_str",
        "len(config.sets) <= wildcard.k",
        "len(config.sets) <= {wildcard.k}",
        "len(config.sets) <= {meta.k}",
        "len(config.sets) <= {sample}",
        "len({config.sets}) > 1",
        "len(config.missing) > 0",
        "config.flag && len(config.sets) > 1",
        // `len(` text inside a quoted regex_extract pattern is data.
        "regex_extract(\"f\", \"len(config.sets) > fee\", 1) > 0",
        // A different identifier ending in `len` is not the builtin.
        "my_len(config.sets) > 'few'",
    ] {
        let diags = when_diagnostics(config, when);
        assert!(
            diags.iter().all(|d| d.code != "W029"),
            "unexpected W029 for `{when}`: {diags:?}"
        );
    }
    // A missing config key is E005's finding; paired with a non-numeric
    // threshold both the E005 and the W029 fire.
    let diags = when_diagnostics(config, "len(config.missing) > 'few'");
    assert!(diags.iter().any(|d| d.code == "E005"), "{diags:?}");
    assert!(
        diags
            .iter()
            .any(|d| d.code == "W029" && d.message.contains("config.missing")),
        "{diags:?}"
    );
}

/// Issue #1717 follow-up: W029 flags non-numeric thresholds (literals,
/// config values, booleans) with a suggestion that names the shapes the
/// evaluator actually accepts, and finds chained / parenthesized gates.
#[test]
fn w029_flags_non_numeric_threshold_shapes_with_actionable_suggestion() {
    let config = r#"
        sets = ["a"]
        other = ["b"]
        flag = true
        bad_str = "few"
        bad_bool = true
    "#;
    let cases = [
        ("len(config.sets) > 'few'", "against 'few'"),
        ("len(config.sets) > \"few\"", "against 'few'"),
        ("len(config.sets) > two", "against 'two'"),
        ("len(config.sets) > true", "against 'true'"),
        (
            "len(config.sets) > config.bad_str",
            "against 'config.bad_str'",
        ),
        (
            "len(config.sets) > {config.bad_str}",
            "against '{config.bad_str}'",
        ),
        (
            "len(config.sets) > config.bad_bool",
            "against 'config.bad_bool'",
        ),
        ("len(config.flag) > 'few'", "against 'few'"),
        ("config.flag && len(config.sets) > 'few'", "against 'few'"),
        ("(len(config.sets) > 'few')", "against 'few'"),
    ];
    for (when, expected) in cases {
        let diags = when_diagnostics(config, when);
        let w029: Vec<&Diagnostic> = diags.iter().filter(|d| d.code == "W029").collect();
        assert_eq!(w029.len(), 1, "one W029 expected for `{when}`: {diags:?}");
        assert_eq!(w029[0].severity, Severity::Warning);
        assert!(
            w029[0].message.contains("is not numeric") && w029[0].message.contains(expected),
            "`{when}`: {}",
            w029[0].message
        );
        let suggestion = w029[0].suggestion.as_deref().unwrap_or_default();
        assert!(
            suggestion.contains("whole or decimal") && suggestion.contains("<column>"),
            "suggestion must describe numeric and per-instance thresholds: {suggestion}"
        );
        assert!(
            !suggestion.contains("whole number"),
            "stale wording: {suggestion}"
        );
    }

    // Two non-numeric gates in one condition → one W029 each.
    let diags = when_diagnostics(
        config,
        "len(config.sets) > 'few' && len(config.other) >= 'lots'",
    );
    let w029: Vec<&Diagnostic> = diags.iter().filter(|d| d.code == "W029").collect();
    assert_eq!(w029.len(), 2, "{diags:?}");
    assert!(
        w029[0]
            .message
            .contains("len(config.sets) comparison against 'few'"),
        "{}",
        w029[0].message
    );
    assert!(
        w029[1]
            .message
            .contains("len(config.other) comparison against 'lots'"),
        "{}",
        w029[1].message
    );
}

/// Issue #1717 follow-up: the plan-time gate message names the class of
/// problem it found — undefined config variables (E005) vs invalid `when`
/// conditions (E018/W030) — while W029 stays lint-only.
#[test]
fn plan_gate_header_names_the_problem_class() {
    let workflow = |when: &str| -> WorkflowConfig {
        let escaped = when.replace('\\', "\\\\").replace('"', "\\\"");
        let toml = format!(
            r#"
            [workflow]
            name = "test"

            [config]
            sets = ["a"]

            [[rules]]
            name = "r"
            output = ["out.txt"]
            shell = "echo hi"
            when = "{escaped}"
        "#
        );
        WorkflowConfig::parse(&toml)
            .unwrap_or_else(|e| panic!("workflow for `{when}` must parse: {e}"))
    };

    // Clean workflow: no gate.
    assert!(plan_gate_error_message(&workflow("len(config.sets) > 0")).is_none());

    // W029 is lint-only: the evaluator decides the gate false and prunes the
    // rule; the plan gate never blocks the run.
    assert!(plan_gate_error_message(&workflow("len(config.sets) > 'few'")).is_none());

    // E018: unrecognized bare identifier → invalid-when header.
    let gate = plan_gate_error_message(&workflow("params_mode == 1")).expect("E018 gate");
    assert!(gate.starts_with(INVALID_WHEN_GATE_HEADER), "{gate}");
    assert!(!gate.contains(UNDEFINED_CONFIG_GATE_HEADER), "{gate}");
    assert!(gate.contains("rule 'r': "), "{gate}");
    assert!(
        gate.contains("unrecognized bare identifier 'params_mode'"),
        "{gate}"
    );

    // W030: malformed regex_extract call → invalid-when header.
    let gate =
        plan_gate_error_message(&workflow("regex_extract('f', '(', 1) > 0")).expect("W030 gate");
    assert!(gate.starts_with(INVALID_WHEN_GATE_HEADER), "{gate}");
    assert!(gate.contains("malformed regex_extract call"), "{gate}");

    // W048: malformed json_value call → invalid-when header.
    let gate = plan_gate_error_message(&workflow("json_value('f', '/n') > 0")).expect("W048 gate");
    assert!(gate.starts_with(INVALID_WHEN_GATE_HEADER), "{gate}");
    assert!(gate.contains("malformed json_value call"), "{gate}");

    // E005: undefined config reference → undefined-config header (unchanged).
    let gate = plan_gate_error_message(&workflow("config.missing > 0")).expect("E005 gate");
    assert!(gate.starts_with(UNDEFINED_CONFIG_GATE_HEADER), "{gate}");

    // Mixed E005 + E018 + W029: undefined-config header, the E005 and E018
    // findings, never the lint-only W029.
    let gate =
        plan_gate_error_message(&workflow("len(config.missing) > 'few' && params_mode == 1"))
            .expect("mixed gate");
    assert!(gate.starts_with(UNDEFINED_CONFIG_GATE_HEADER), "{gate}");
    assert!(gate.contains("missing"), "{gate}");
    assert!(gate.contains("params_mode"), "{gate}");
    assert!(
        !gate.contains("W029") && !gate.contains("is not numeric"),
        "lint-only W029 must not join the plan gate: {gate}"
    );
    assert_eq!(gate.matches("fix before running").count(), 1, "{gate}");
}

// ---- Issue #1718: E005 for {config.*} in environment specs ---------------

#[test]
fn undefined_config_refs_in_env_specs_are_e005() {
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        img = "/opt/tools.sif"

        [env_groups.tools]
        singularity = "{config.nope}"

        [env_groups.ok]
        singularity = "{config.img}"

        [defaults.environment]
        conda = "{config.missing_default}"

        [[rules]]
        name = "uses_group"
        env_group = "tools"
        shell = "echo hi"

        [[rules]]
        name = "inline_env"
        shell = "echo hi"

        [rules.environment]
        singularity = "{config.inline_missing}"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    let diags = undefined_config_env_refs(&config);
    let env_group_diag = diags
        .iter()
        .find(|d| d.code == "E005" && d.message.contains("nope"))
        .expect("env_group undefined config ref must be E005");
    assert!(
        env_group_diag.message.contains("tools"),
        "env_group E005 message must name the group: {}",
        env_group_diag.message
    );
    assert!(
        env_group_diag
            .suggestion
            .as_deref()
            .is_some_and(|s| s.contains("define 'nope' in the [config] section")),
        "suggestion must keep the standard E005 wording: {:?}",
        env_group_diag.suggestion
    );
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E005" && d.message.contains("missing_default")),
        "defaults.environment undefined ref must be E005: {diags:?}"
    );
    let inline_diags = undefined_config_refs(&config.rules[1], &config);
    assert!(
        inline_diags
            .iter()
            .any(|d| d.code == "E005" && d.message.contains("inline_missing")),
        "inline rule environment undefined ref must be E005: {inline_diags:?}"
    );
    assert!(
        !diags.iter().any(|d| d.message.contains("'img'")),
        "defined config key in env_group must not flag: {diags:?}"
    );

    // The whole-workflow plan gate includes the env-level diagnostics under
    // the undefined-config header and validate surfaces them as E005 too.
    let gate = plan_gate_error_message(&config).expect("gate must fire");
    assert!(
        gate.starts_with(UNDEFINED_CONFIG_GATE_HEADER),
        "E005 findings use the undefined-config header: {gate}"
    );
    assert!(
        gate.contains("nope") && gate.contains("tools"),
        "gate must mention the undefined key and group: {gate}"
    );
    assert!(
        gate.contains("inline_missing"),
        "gate must include inline environment refs: {gate}"
    );
    let validation = validate_format(&config);
    assert!(
        validation
            .diagnostics
            .iter()
            .any(|d| d.code == "E005" && d.message.contains("nope")),
        "validate_format must report env_group E005: {:?}",
        validation.diagnostics
    );

    // The mechanical fixer declares the missing key.
    let (fixed, notes) = fix_undefined_config_keys(toml.to_string());
    assert!(
        notes.iter().any(|n| n.contains("nope")),
        "fixer must declare env_group key: {notes:?}"
    );
    assert!(fixed.contains("nope = \"nope\""), "fixed toml: {fixed}");
    let fixed_config = WorkflowConfig::parse(&fixed).unwrap();
    assert!(
        undefined_config_env_refs(&fixed_config).is_empty(),
        "fixed workflow must be E005-clean"
    );
}

#[test]
fn defined_config_refs_in_env_specs_are_clean() {
    let toml = r#"
        [workflow]
        name = "test"

        [config]
        img = "/opt/tools.sif"

        [env_groups.tools]
        singularity = "{config.img}"

        [[rules]]
        name = "r"
        env_group = "tools"
        shell = "echo hi"
    "#;
    let config = WorkflowConfig::parse(toml).unwrap();
    assert!(undefined_config_env_refs(&config).is_empty());
    assert!(plan_gate_error_message(&config).is_none());
}

// ---- Wave 10 #1832/#1833: format round-trips authored input ---------------

/// True when `formatted` defines `key` as a `[config]` entry (plain key or
/// declarative sub-table), without matching rule text that merely mentions
/// the placeholder.
fn formatted_lines_define_key(formatted: &str, key: &str) -> bool {
    formatted.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with(&format!("{key} ="))
            || trimmed.starts_with(&format!("{key}="))
            || trimmed == format!("[config.{key}]")
    })
}

#[test]
fn format_roundtrips_declarative_config_fields() {
    // Every ConfigDef field (default, required, help, sensitive, type,
    // choices, range, must_exist) must survive format → reparse: the
    // flattened runtime value alone loses the declaration (issue #1832).
    let src = r#"
[workflow]
name = "declarative-full"
version = "1.0.0"

[config]
threads = { default = 4, help = "thread count", type = "int", range = "1..16" }
mode = { default = "dna", choices = ["dna", "rna"], help = "mode" }
db = { required = true, type = "path", must_exist = true, help = "reference db" }
token = { default = "dummy", sensitive = true, help = "hidden" }
results = "out"

[[rules]]
name = "step1"
output = ["{config.results}/done.txt"]
shell = "echo {config.threads} {config.mode} {config.db} > {config.results}/done.txt"
"#;
    let config = WorkflowConfig::parse(src).unwrap();
    assert_eq!(
        config.config_meta.len(),
        4,
        "precondition: four declarative keys"
    );
    assert!(config.sensitive_config_keys().contains("token"));

    let formatted = format_workflow(&config);
    assert!(
        !formatted.contains("config_meta"),
        "config_meta must never leak into formatted output:\n{formatted}"
    );
    let reparsed = WorkflowConfig::parse(&formatted).unwrap_or_else(|e| {
        panic!("formatted declarative workflow must reparse: {e}\n{formatted}")
    });

    // Declaration fields survive verbatim.
    assert_eq!(reparsed.config_meta.len(), 4, "formatted:\n{formatted}");
    let threads = &reparsed.config_meta["threads"];
    assert_eq!(threads.default.as_deref(), Some("4"));
    assert_eq!(threads.help.as_deref(), Some("thread count"));
    assert_eq!(threads.type_.as_deref(), Some("int"));
    assert_eq!(threads.range.as_deref(), Some("1..16"));

    let mode = &reparsed.config_meta["mode"];
    assert_eq!(mode.default.as_deref(), Some("dna"));
    assert_eq!(
        mode.choices.as_deref(),
        Some(&["dna".to_string(), "rna".to_string()][..])
    );
    assert_eq!(mode.help.as_deref(), Some("mode"));

    let db = &reparsed.config_meta["db"];
    assert!(db.required, "required must survive: {db:?}");
    assert!(db.must_exist, "must_exist must survive: {db:?}");
    assert_eq!(db.type_.as_deref(), Some("path"));
    assert_eq!(db.default, None);

    let token = &reparsed.config_meta["token"];
    assert!(token.sensitive, "sensitive must survive: {token:?}");
    assert_eq!(token.default.as_deref(), Some("dummy"));
    assert!(
        reparsed.sensitive_config_keys().contains("token"),
        "sensitive key must stay masked after format"
    );

    // The plain key and runtime default are preserved; the engine's flattened
    // runtime value for a required-without-default key is empty.
    assert_eq!(
        reparsed.config.get("results").and_then(|v| v.as_str()),
        Some("out")
    );
    assert_eq!(
        reparsed.config.get("threads").and_then(|v| v.as_str()),
        Some("4")
    );
    assert_eq!(reparsed.config.get("db").and_then(|v| v.as_str()), Some(""));

    // The declaration itself is emitted (no `required = false`/`sensitive =
    // false`/`must_exist = false` noise for the keys that did not set them).
    assert!(formatted.contains("sensitive = true"), "{formatted}");
    assert!(!formatted.contains("required = false"), "{formatted}");
    assert!(!formatted.contains("sensitive = false"), "{formatted}");
    assert!(!formatted.contains("must_exist = false"), "{formatted}");

    // Idempotence: format(parse(format(x))) == format(x).
    assert_eq!(
        formatted,
        format_workflow(&reparsed),
        "format must be a fixed point"
    );
}

#[test]
fn format_preserves_validation_enforcement_after_roundtrip() {
    // A formatted `required = true` / `choices` workflow must still reject
    // bad values and missing required keys (the issue's failure scenario).
    let src = r#"
[workflow]
name = "enforce"
version = "1.0.0"

[config]
db = { required = true, help = "reference db" }
mode = { default = "dna", choices = ["dna", "rna"] }

[[rules]]
name = "step1"
shell = "echo {config.db} {config.mode}"
"#;
    let formatted = format_workflow(&WorkflowConfig::parse(src).unwrap());
    let mut reparsed = WorkflowConfig::parse(&formatted)
        .unwrap_or_else(|e| panic!("formatted workflow must reparse: {e}\n{formatted}"));

    // Missing required key fails closed.
    let err =
        crate::config::apply_config_overrides(&mut reparsed, &std::collections::HashMap::new())
            .expect_err("required key must still fail after format");
    assert!(err.contains("db"), "error names the required key: {err}");

    // Invalid choice fails closed.
    let mut overrides = std::collections::HashMap::new();
    overrides.insert("db".to_string(), "/tmp/ref.fa".to_string());
    overrides.insert("mode".to_string(), "bad".to_string());
    let err = crate::config::apply_config_overrides(&mut reparsed, &overrides)
        .expect_err("invalid choice must still fail after format");
    assert!(
        err.contains("mode"),
        "error names the invalid choice: {err}"
    );
}

#[test]
fn format_omits_engine_injected_sample_group_lists() {
    // #1833: [[sample_groups]] must not materialize samples_list /
    // samples_<group> into the formatted file; a later edit to the group
    // must drive the expansion instead of union-merging with stale values.
    let src = r#"
[workflow]
name = "groups"
version = "1.0.0"

[[sample_groups]]
name = "g1"
samples = ["S1", "S2"]

[[rules]]
name = "step1"
shell = "echo {config.samples_list} {config.samples_g1}"
"#;
    let dir = tempfile::tempdir().unwrap();
    let wf_path = dir.path().join("groups.oxoflow");
    std::fs::write(&wf_path, src).unwrap();
    let config = WorkflowConfig::from_file(&wf_path).unwrap();
    assert_eq!(
        config.config.get("samples_list").and_then(|v| v.as_str()),
        Some("S1,S2"),
        "precondition: from_file injects samples_list"
    );
    let formatted = format_workflow(&config);
    assert!(
        !formatted.contains("[config"),
        "engine-injected sample lists must not create a [config] table:\n{formatted}"
    );
    assert!(
        !formatted_lines_define_key(&formatted, "samples_list"),
        "samples_list is engine-injected and must not be emitted:\n{formatted}"
    );
    assert!(
        !formatted_lines_define_key(&formatted, "samples_g1"),
        "samples_<group> is engine-injected and must not be emitted:\n{formatted}"
    );

    // Editing the group in the formatted source behaves like a fresh file.
    let edited = formatted.replace("\"S2\"", "\"S3\"");
    assert_ne!(edited, formatted, "the edit must land: {formatted}");
    let edited_path = dir.path().join("groups-edited.oxoflow");
    std::fs::write(&edited_path, &edited).unwrap();
    let reparsed = WorkflowConfig::from_file(&edited_path).unwrap();
    assert_eq!(
        reparsed.config.get("samples_list").and_then(|v| v.as_str()),
        Some("S1,S3"),
        "edited group must expand to the new samples only"
    );
    assert_eq!(
        reparsed.config.get("samples_g1").and_then(|v| v.as_str()),
        Some("S1,S3")
    );
}

#[test]
fn format_omits_engine_injected_pair_lists() {
    // #1833: [[pairs]] must not materialize pairs_list / paired_pairs_list /
    // paired_pairs_count / samples_list; deleting a pair after format must
    // drop it from the derived lists.
    let src = r#"
[workflow]
name = "pairs-fmt"
version = "1.0.0"

[[pairs]]
pair_id = "P1"
experiment = "N1"
control = "T1"

[[pairs]]
pair_id = "P2"
experiment = "N2"

[[rules]]
name = "step1"
shell = "echo {config.pairs_list} {config.paired_pairs_list} {config.paired_pairs_count}"
"#;
    let dir = tempfile::tempdir().unwrap();
    let wf_path = dir.path().join("pairs.oxoflow");
    std::fs::write(&wf_path, src).unwrap();
    let config = WorkflowConfig::from_file(&wf_path).unwrap();
    assert_eq!(
        config.config.get("pairs_list").and_then(|v| v.as_str()),
        Some("P1,P2"),
        "precondition: from_file injects pairs_list"
    );
    let formatted = format_workflow(&config);
    assert!(
        !formatted.contains("[config"),
        "engine-injected pair lists must not create a [config] table:\n{formatted}"
    );
    for key in [
        "pairs_list",
        "paired_pairs_list",
        "paired_pairs_count",
        "samples_list",
    ] {
        assert!(
            !formatted_lines_define_key(&formatted, key),
            "engine-injected key `{key}` must not be emitted:\n{formatted}"
        );
    }
    assert!(
        !formatted.contains("[pairs.metadata]"),
        "empty pair metadata must not be emitted:\n{formatted}"
    );
    assert!(
        !formatted.contains("[sample_groups.metadata]"),
        "empty group metadata must not be emitted:\n{formatted}"
    );

    // Delete the P2 pair from the formatted source: fresh parse must see
    // only P1 in the derived lists.
    let p2_start = formatted
        .find("[[pairs]]\npair_id = \"P2\"")
        .or_else(|| formatted.find("pair_id = \"P2\""))
        .expect("P2 block present");
    // Cut from the opening [[pairs]] preceding P2 through the next section.
    let block_start = formatted[..p2_start]
        .rfind("[[pairs]]")
        .expect("P2 table start");
    let block_end = formatted[p2_start..]
        .find("\n\n[[")
        .map(|offset| p2_start + offset + 1)
        .unwrap_or(formatted.len());
    let mut edited = String::new();
    edited.push_str(&formatted[..block_start]);
    edited.push_str(&formatted[block_end..]);
    let edited_path = dir.path().join("pairs-edited.oxoflow");
    std::fs::write(&edited_path, &edited).unwrap();
    let reparsed = WorkflowConfig::from_file(&edited_path)
        .unwrap_or_else(|e| panic!("edited pair source must load: {e}\n{edited}"));
    assert_eq!(
        reparsed.config.get("pairs_list").and_then(|v| v.as_str()),
        Some("P1")
    );
    assert_eq!(
        reparsed
            .config
            .get("paired_pairs_list")
            .and_then(|v| v.as_str()),
        Some("P1")
    );
    assert_eq!(
        reparsed
            .config
            .get("paired_pairs_count")
            .and_then(|v| v.as_integer()),
        Some(1)
    );
    assert_eq!(
        reparsed.config.get("samples_list").and_then(|v| v.as_str()),
        Some("N1,T1")
    );
}

#[test]
fn format_omits_engine_injected_reference_config_keys() {
    // #1833: reference_dir-derived paths and [[references]] keyed config.<name>
    // are engine-injected and must not be baked into the formatted source.
    let toml = r#"
reference_dir = "/refs"

[workflow]
name = "refs"
version = "1.0.0"

[[rules]]
name = "step1"
shell = "echo {config.reference_fasta} {config.star_index}"
"#;
    let dir = tempfile::tempdir().unwrap();
    let wf_path = dir.path().join("refs.oxoflow");
    std::fs::write(&wf_path, toml).unwrap();
    let config = WorkflowConfig::from_file(&wf_path).unwrap();
    assert!(
        config.is_injected_config_key("reference_fasta"),
        "precondition: the reference-derived path is injected"
    );
    let formatted = format_workflow(&config);
    assert!(
        !formatted_lines_define_key(&formatted, "reference_fasta"),
        "derived reference path must not be emitted:\n{formatted}"
    );
    let formatted_path = dir.path().join("refs-formatted.oxoflow");
    std::fs::write(&formatted_path, &formatted).unwrap();
    let reparsed = WorkflowConfig::from_file(&formatted_path)
        .unwrap_or_else(|e| panic!("formatted reference workflow must load: {e}\n{formatted}"));
    assert_eq!(
        reparsed
            .config
            .get("reference_fasta")
            .and_then(|v| v.as_str()),
        Some("/refs/genome.fa"),
        "reparse re-injects the derived reference path"
    );
}

#[test]
fn format_omits_metadata_file_rows_but_keeps_inline_rows() {
    // #1833: rows loaded from metadata_file must not be serialized into the
    // formatted file; inline [metadata.<id>] rows are authored and survive.
    let dir = tempfile::tempdir().unwrap();
    let meta_path = dir.path().join("meta.tsv");
    std::fs::write(&meta_path, "sample\tage\nS1\t30\nS2\t40\n").unwrap();
    let wf_path = dir.path().join("wf.oxoflow");
    std::fs::write(
        &wf_path,
        r#"
[workflow]
name = "meta"
version = "1.0.0"
metadata_file = "meta.tsv"

[metadata.S9]
age = "99"

[[rules]]
name = "step1"
shell = "echo {meta.age}"
"#,
    )
    .unwrap();
    let config = WorkflowConfig::from_file(&wf_path).unwrap();
    assert!(
        config.metadata.contains_key("S1"),
        "precondition: file rows loaded"
    );
    assert!(
        config.metadata.contains_key("S9"),
        "precondition: inline row present"
    );

    let formatted = format_workflow(&config);
    assert!(
        !formatted.contains("[metadata.S1]") && !formatted.contains("[metadata.S2]"),
        "metadata_file rows must not be baked into the formatted file:\n{formatted}"
    );
    assert!(
        formatted.contains("[metadata.S9]") && formatted.contains("age = \"99\""),
        "inline metadata rows must survive:\n{formatted}"
    );

    // Editing the file after format behaves like a fresh workflow: S1's row
    // is gone (not kept by a baked-in inline row).
    let rewritten = dir.path().join("wf-formatted.oxoflow");
    std::fs::write(&rewritten, &formatted).unwrap();
    std::fs::write(&meta_path, "sample\tage\nS2\t99\n").unwrap();
    let reloaded = WorkflowConfig::from_file(&rewritten).unwrap();
    assert!(
        !reloaded.metadata.contains_key("S1"),
        "file row must not be resurrected: {:?}",
        reloaded.metadata
    );
    assert_eq!(
        reloaded
            .metadata
            .get("S2")
            .and_then(|r| r.get("age"))
            .map(String::as_str),
        Some("99")
    );
    assert_eq!(
        reloaded
            .metadata
            .get("S9")
            .and_then(|r| r.get("age"))
            .map(String::as_str),
        Some("99"),
        "inline row preserved"
    );
}

#[test]
fn format_reparsed_declarative_with_json_style_and_converges() {
    // Declarative defaults that were authored as non-strings are stringified
    // by parse (scalars → string), so format re-emits `default = "4"` and
    // reparsing stays convergent.
    let src = r#"
[workflow]
name = "scalar-defaults"
version = "1.0.0"

[config]
flag = { default = false }
count = { default = 3 }
ratio = { default = 0.5 }

[[rules]]
name = "step1"
shell = "echo {config.flag} {config.count} {config.ratio}"
"#;
    let config = WorkflowConfig::parse(src).unwrap();
    let formatted = format_workflow(&config);
    let reparsed = WorkflowConfig::parse(&formatted).unwrap();
    assert_eq!(
        reparsed.config_meta["flag"].default.as_deref(),
        Some("false")
    );
    assert_eq!(reparsed.config_meta["count"].default.as_deref(), Some("3"));
    assert_eq!(
        reparsed.config_meta["ratio"].default.as_deref(),
        Some("0.5")
    );
    assert_eq!(formatted, format_workflow(&reparsed));
}
