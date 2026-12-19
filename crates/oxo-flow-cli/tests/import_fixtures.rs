//! Fixture-corpus gate for `oxo-flow import`.
//!
//! Every `*.ok.{nf,smk}` fixture must import AND survive the documented
//! static gates (`validate`, `lint`, `dry-run`). Every `*.err.{nf,smk}`
//! fixture must fail with a hard error whose text contains the marker on
//! its `# EXPECT-ERROR:` line, and must not leave an output file behind.

use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::rule::EnvironmentSpec;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/import")
}

fn fixtures(dir: &str, suffix: &str) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(fixtures_root().join(dir))
        .unwrap_or_else(|error| panic!("fixtures directory {dir}: {error}"))
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(suffix))
        })
        .collect();
    entries.sort();
    entries
}

fn run(args: &[&str], dir: &Path) -> (bool, String, String) {
    let out = oxo().args(args).current_dir(dir).output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn parse_json(stdout: &str, context: &str) -> Value {
    serde_json::from_str(stdout)
        .unwrap_or_else(|error| panic!("{context} must emit one JSON document ({error}): {stdout}"))
}

#[test]
fn supported_import_fixtures_import_and_pass_the_static_gates() {
    let work = tempfile::tempdir().unwrap();
    let mut checked = 0usize;
    for (dir, suffix) in [("nextflow", ".ok.nf"), ("snakemake", ".ok.smk")] {
        for source in fixtures(dir, suffix) {
            let stem = source.file_stem().unwrap().to_string_lossy();
            let output = work.path().join(format!("{dir}-{stem}.oxoflow"));
            let (ok, _stdout, stderr) = run(
                &[
                    "import",
                    "--quiet",
                    source.to_str().unwrap(),
                    "-o",
                    output.to_str().unwrap(),
                ],
                work.path(),
            );
            assert!(
                ok,
                "import must accept fixture {}: {stderr}",
                source.display()
            );

            // Static acceptance is not fidelity: parse the generated
            // workflow and assert path-level invariants plus per-fixture
            // golden substrings, so junk like `[\"A\", \"B\"])` can never
            // pass the corpus gate again.
            let toml = std::fs::read_to_string(&output).unwrap();
            let config = WorkflowConfig::parse(&toml).unwrap_or_else(|error| {
                panic!("{} generated invalid TOML: {error}", source.display())
            });
            let file_name = source.file_name().unwrap().to_str().unwrap();
            assert_fixture_invariants(file_name, &toml, &config);
            // Issue #1649: validate/dry-run stat-check the selected
            // environment spec file (local conda/mamba YAML, pixi manifest).
            // The imported workflow lives in the shared work tempdir, so
            // materialize minimal valid spec files for every referenced
            // file-backed environment before the static gates run.
            materialize_env_spec_files(&config, work.path());
            materialize_source_inputs(&config, work.path());
            if file_name == "expand.ok.smk" {
                assert!(
                    stderr.contains("explicit value list is not materialized"),
                    "expand() with explicit values must warn: {stderr}"
                );
            }

            let (ok, stdout, stderr) = run(
                &["validate", "--json", output.to_str().unwrap()],
                work.path(),
            );
            assert!(ok, "validate must pass for {}: {stderr}", source.display());
            let document = parse_json(&stdout, "validate");
            assert_eq!(
                document["valid"],
                Value::Bool(true),
                "validate report for {}: {document}",
                source.display()
            );

            let (ok, stdout, stderr) =
                run(&["lint", "--json", output.to_str().unwrap()], work.path());
            assert!(ok, "lint must pass for {}: {stderr}", source.display());
            let document = parse_json(&stdout, "lint");
            assert_eq!(
                document["passed"],
                Value::Bool(true),
                "lint report for {}: {document}",
                source.display()
            );

            // Issue #1153 WF-02: dry-run now fails closed when a declared
            // sample domain binds zero instances — the temp dir carries no
            // data files for the imported `sample_pattern`. Declare one
            // sample (`--samples NAME` on a workflow without declared
            // groups is the documented template-workflow form) so the
            // preview has a binding; the static-acceptance intent of this
            // corpus gate is unchanged.
            let needs_sample_binding = config.workflow.sample_pattern.is_some()
                && config.sample_groups.is_empty()
                && config.pairs.is_empty();
            let dry_run_args: Vec<&str> = if needs_sample_binding {
                vec![
                    "dry-run",
                    "--json",
                    "--samples",
                    "SAMPLE01",
                    output.to_str().unwrap(),
                ]
            } else {
                vec!["dry-run", "--json", output.to_str().unwrap()]
            };
            let (ok, stdout, stderr) = run(&dry_run_args, work.path());
            assert!(
                ok,
                "dry-run must succeed for {}: {stderr}",
                source.display()
            );
            parse_json(&stdout, "dry-run");
            checked += 1;
        }
    }
    assert!(checked >= 4, "expected at least 4 supported fixtures");
}

#[test]
fn unsupported_import_fixtures_fail_with_a_named_hard_error() {
    let work = tempfile::tempdir().unwrap();
    let mut checked = 0usize;
    for (dir, suffix) in [("nextflow", ".err.nf"), ("snakemake", ".err.smk")] {
        for source in fixtures(dir, suffix) {
            let content = std::fs::read_to_string(&source).unwrap();
            let marker = content
                .lines()
                .find_map(|line| {
                    line.strip_prefix("# EXPECT-ERROR:")
                        .or_else(|| line.strip_prefix("// EXPECT-ERROR:"))
                })
                .map(str::trim)
                .unwrap_or_else(|| panic!("{} needs an # EXPECT-ERROR: line", source.display()));

            let output = work.path().join(format!(
                "{dir}-{}.oxoflow",
                source.file_stem().unwrap().to_string_lossy()
            ));
            let (ok, _stdout, stderr) = run(
                &[
                    "import",
                    "--quiet",
                    source.to_str().unwrap(),
                    "-o",
                    output.to_str().unwrap(),
                ],
                work.path(),
            );
            assert!(
                !ok,
                "unsupported fixture {} must fail the import",
                source.display()
            );
            assert!(
                stderr.to_lowercase().contains(&marker.to_lowercase()),
                "error for {} must name `{marker}`: {stderr}",
                source.display()
            );
            assert!(
                !output.exists(),
                "a failed import must not write {}",
                output.display()
            );
            checked += 1;
        }
    }
    assert!(checked >= 6, "expected at least 6 unsupported fixtures");
}

/// Materialize minimal valid spec files for every file-backed environment
/// referenced by the generated workflow, relative to `base_dir` (the work
/// tempdir the workflow lives in). The corpus fixtures are source-only
/// imports — their referenced conda/mamba YAML and pixi manifests do not
/// exist on disk — so validate/dry-run's static spec-file gate (issue #1649)
/// would otherwise correctly reject them.
fn materialize_env_spec_files(config: &WorkflowConfig, base_dir: &Path) {
    let mut environments: Vec<EnvironmentSpec> = Vec::new();
    for rule in &config.rules {
        if let Some(env) = config.resolve_environment(rule) {
            environments.push(env);
        }
    }
    for reference in &config.references {
        if let Some(env) = reference.environment.as_ref() {
            environments.push(env.clone());
        }
    }
    if let Some(env) = config.defaults.environment.as_ref() {
        environments.push(env.clone());
    }
    for env in config.env_groups.values() {
        environments.push(env.clone());
    }

    for env in &environments {
        for spec in [env.conda.as_deref(), env.mamba.as_deref()] {
            let Some(spec) = spec else { continue };
            if EnvironmentSpec::inline_conda_packages(spec).is_some()
                || !EnvironmentSpec::spec_is_file_backed(spec)
                || EnvironmentSpec::spec_is_remote(spec)
            {
                continue;
            }
            materialize_minimal_spec(
                base_dir,
                spec,
                "name: imported\ndependencies:\n  - python\n",
            );
        }
        if let Some(spec) = env.pixi.as_deref() {
            materialize_minimal_spec(base_dir, spec, "[project]\nname = \"imported\"\n");
        }
    }
}

/// Materialize placeholder external source inputs for dry-run's
/// missing-required-source gate (issue #1646). The corpus fixtures are
/// source-only imports with no data tree, so their declared entry inputs are
/// absent; static acceptance needs files on disk without changing the
/// imported workflow's structure. Inputs produced by another rule are left
/// alone (the DAG supplies them), as are remaining wildcard templates that
/// expansion has not bound to a concrete instance.
fn materialize_source_inputs(config: &WorkflowConfig, base_dir: &Path) {
    let config_vars = config.config_placeholder_values();
    let produced = oxo_flow_core::readiness::produced_paths(config);

    // The harness previews sample_pattern workflows with `--samples SAMPLE01`
    // (the documented template-workflow form), so the matching source file
    // makes that instance concrete and present.
    if let Some(pattern) = config.workflow.sample_pattern.as_deref() {
        let expanded =
            oxo_flow_core::executor::checkpoint::expand_config_in_path(pattern, &config_vars);
        let sample_path = expanded.replace("{sample}", "SAMPLE01");
        if !sample_path.contains('{')
            && !oxo_flow_core::storage::StoragePath::parse(&sample_path).is_remote()
        {
            materialize_fixture_file(base_dir, Path::new(&sample_path), "fixture\n");
        }
    }

    for rule in &config.rules {
        for input in rule.input.to_vec() {
            let expanded =
                oxo_flow_core::executor::checkpoint::expand_config_in_path(&input, &config_vars);
            if expanded.is_empty()
                || expanded.contains('{')
                || expanded.starts_with(".oxo-flow/chunks")
                || produced.contains(&expanded)
                || oxo_flow_core::storage::StoragePath::parse(&expanded).is_remote()
            {
                continue;
            }
            // Literal glob inputs (an imported `data/*.bam` form) need one
            // concrete file for the pattern to resolve.
            let concrete = expanded
                .replace("**", "fixture")
                .replace('*', "fixture")
                .replace('?', "x");
            materialize_fixture_file(base_dir, Path::new(&concrete), "fixture\n");
        }
    }
}

/// Write `contents` to a relative spec path under `base_dir`, creating parent
/// directories. Absolute paths are left untouched so the harness never writes
/// outside its tempdir; existing files are kept.
fn materialize_minimal_spec(base_dir: &Path, spec: &str, contents: &str) {
    materialize_fixture_file(base_dir, Path::new(spec), contents);
}

fn materialize_fixture_file(base_dir: &Path, relative: &Path, contents: &str) {
    if relative.is_absolute() {
        return;
    }
    let path = base_dir.join(relative);
    if path.exists() {
        return;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, contents).unwrap();
}

fn assert_fixture_invariants(file_name: &str, toml: &str, config: &WorkflowConfig) {
    for rule in &config.rules {
        assert!(
            rule.shell
                .as_deref()
                .is_some_and(|shell| !shell.trim().is_empty()),
            "{}: rule '{}' must have a translated shell",
            file_name,
            rule.name
        );
        for path in rule
            .input
            .to_vec()
            .iter()
            .chain(rule.output.to_vec().iter())
        {
            assert!(!path.is_empty(), "{}: empty path", file_name);
            for junk in ['[', ']', '"', '=', ','] {
                assert!(
                    !path.contains(junk),
                    "{}: rule '{}' path {path:?} contains parser junk {junk:?}",
                    file_name,
                    rule.name
                );
            }
        }
    }

    let required: &[&str] = match file_name {
        "expand.ok.smk" => &[
            r#"input = ["raw/{sample}.fastq"]"#,
            r#"output = ["quant/{sample}.sf"]"#,
        ],
        "rnaseq.ok.smk" => &[
            r#"input = ["data/{sample}_1.fastq.gz", "data/{sample}_2.fastq.gz"]"#,
            "{input[0]} {input[1]}",
            "{output[0]}",
        ],
        "nfcore_module.ok.nf" => &[
            r#"input = ["data/{sample}.fastq.gz"]"#,
            r#"output = ["{sample}_fastqc.html", "{sample}_fastqc.zip"]"#,
            "ext_args = \"\"",
        ],
        "rnaseq.ok.nf" => &[
            r#"depends_on = ["trim"]"#,
            r#"input = ["{sample}.trimmed.fastq.gz"]"#,
            r#"output = ["{sample}.bam"]"#,
        ],
        "samtools_sort.ok.nf" => &[
            r#"input = ["data/{sample}.bam"]"#,
            r#"output = ["{sample}.bam"]"#,
            r#"memory = "8G""#,
            r#"time_limit = "4h""#,
            "samtools sort",
        ],
        "nfcore_faidx.ok.nf" => &[
            r#"input = ["GENOME_PATH/genome.fna"]"#,
            r#"output = ["GENOME_PATH/genome.fna.fai"]"#,
            r#"memory = "2G""#,
            r#"environment = { docker = "community.wave.seqera.io/library/htslib_samtools:1.25--704fb80d75745bd4" }"#,
            "samtools",
        ],
        "training_faidx.ok.smk" => &[
            r#"input = ["GENOME_PATH/GCF_000001215.4_Release_6_plus_ISO1_MT_genomic.fna"]"#,
            r#"output = ["GENOME_PATH/GCF_000001215.4_Release_6_plus_ISO1_MT_genomic.fna.fai"]"#,
            r#"environment = { docker = "community.wave.seqera.io/library/htslib_samtools:1.25--704fb80d75745bd4" }"#,
            "samtools faidx",
        ],
        "rseqc_stat.ok.smk" => &[
            r#"input = ["results/star/{sample}-{unit}/Aligned.sortedByCoord.out.bam"]"#,
            r#"output = ["results/qc/rseqc/{sample}-{unit}.stats.txt"]"#,
            r#"environment = { conda = "../envs/rseqc.yaml" }"#,
            "bam_stat.py",
        ],
        // OPT-19 corpus expansion (2026-12-06): goldens for the new fixtures.
        "nfcore_samtools_flagstat.ok.nf" => &[
            r#"input = ["data/{sample}.bam"]"#,
            r#"output = ["{sample}.flagstat.txt"]"#,
            r#"memory = "4G""#,
            "samtools flagstat",
        ],
        "nfcore_bcftools_chain.ok.nf" => &[
            r#"depends_on = ["bcftools_filter"]"#,
            r#"output = ["{sample}.filtered.vcf.gz"]"#,
            r#"output = ["{sample}.bcftools_stats.txt"]"#,
            r#"environment = { docker = "community.wave.seqera.io/library/bcftools:1.21--h32e694e_1" }"#,
        ],
        "nfcore_stub_env.ok.nf" => &[
            r#"output = ["{sample}.fastq_stats.txt"]"#,
            "retries = 3",
            "\"MIN_DEPTH\" = \"2\"",
            "grep -c",
        ],
        "nfcore_hpc_modules.ok.nf" => &[
            r#"environment = { modules = ["samtools/1.19", "bedtools/2.31.1"] }"#,
            r#"partition = "short""#,
            "scratch = true",
            r#"memory = "6G""#,
        ],
        "nfcore_multiqc.ok.nf" => &[
            r#"input = ["qc/{sample}.txt"]"#,
            r#"output = ["{sample}_multiqc_report.html"]"#,
            r#"environment = { docker = "community.wave.seqera.io/library/multiqc:1.25.1--hdfd78af_0" }"#,
        ],
        "posix_stats.ok.nf" => &[
            r#"input = ["data/sample1.fastq.gz"]"#,
            r#"output = ["stats/sample1.stats.txt"]"#,
            r#"memory = "1G""#,
        ],
        "samtools_view_header.ok.nf" => &[
            r#"input = ["data/sample1.sam"]"#,
            r#"output = ["out/sample1.header.sam"]"#,
            "--no-PG",
        ],
        "samtools_index.ok.smk" => &[
            r#"input = ["data/{sample}.bam"]"#,
            r#"output = ["{sample}.bam.bai"]"#,
            r#"memory = "8000M""#,
        ],
        "protected_ancient.ok.smk" => &[
            r#"protected_output = ["results/{sample}.final.txt"]"#,
            r#"ancient = ["refs/genome.fa"]"#,
            r#"log = "logs/finalize/{sample}.log""#,
        ],
        "temp_chain.ok.smk" => &[
            "temporary = true",
            r#"temp_output = ["trimmed/{sample}_1.fastq.gz", "trimmed/{sample}_2.fastq.gz"]"#,
            r#"environment = { conda = "envs/subread.yaml" }"#,
            r#"input = ["trimmed/{sample}_1.fastq.gz"]"#,
        ],
        "hpc_envmodules.ok.smk" => &[
            r#"environment = { modules = ["salmon/1.10.0"] }"#,
            r#"output = ["quant/{sample}.sf"]"#,
            r#"time_limit = "120s""#,
        ],
        "singularity_container.ok.smk" => &[
            r#"environment = { docker = "biocontainers/samtools:v1.19.2_cv1" }"#,
            r#"memory = "4000M""#,
        ],
        "conda_chain_resources.ok.smk" => &[
            "priority = 1",
            "retries = 2",
            r#"resources = { disk = "1000M" }"#,
            r#"input = ["aligned/{sample}.bam"]"#,
            r#"output = ["aligned/{sample}.bam.bai"]"#,
        ],
        "posix_stats.ok.smk" => &[
            r#"input = ["data/sample1.fastq.gz"]"#,
            r#"output = ["stats/sample1.stats.txt"]"#,
            // Snakemake format escapes collapse before exec (#1546): the
            // emitted shell must be the mawk-safe single-brace awk program.
            "BEGIN{n=0}",
            "{n++}",
            "END{print n",
        ],
        "samtools_view_header.ok.smk" => &[
            r#"input = ["data/sample1.sam"]"#,
            r#"output = ["out/sample1.header.sam"]"#,
            "--no-PG",
        ],
        other => panic!("{other} has no golden assertions"),
    };
    for needle in required {
        assert!(
            toml.contains(needle),
            "{file_name}: generated workflow must contain {needle:?}:\n{toml}"
        );
    }

    let forbidden: &[&str] = match file_name {
        "expand.ok.smk" => &[r#"["A""#, r#""])"#],
        _ => &[],
    };
    for needle in forbidden {
        assert!(
            !toml.contains(needle),
            "{file_name}: generated workflow must not contain {needle:?}:\n{toml}"
        );
    }
}
