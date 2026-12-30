# Workflow Gallery

The Workflow Gallery is a curated collection of complete, validated example workflows that progress from fundamental concepts to reference-scale bioinformatics pipelines. Every workflow in this gallery passes `oxo-flow validate` and demonstrates real CLI output.

Use this gallery to learn oxo-flow incrementally — each example builds on concepts from the previous one.

For larger reference workflows — ports of popular nf-core & Snakemake pipelines, original designs, and community submissions — see the **[oxo-flow-community catalog](https://oxo-flow-community.github.io/)**.

---

## Learning Path

| # | Workflow | Complexity | Concepts Covered |
|---|----------|-----------|------------------|
| 01 | [Hello World](hello-world.md) | ⭐ | Minimal rule, shell commands, output files |
| 02 | [File Pipeline](file-pipeline.md) | ⭐⭐ | Multi-rule DAG, input/output chaining, config variables |
| 03 | [Parallel Samples](parallel-samples.md) | ⭐⭐ | Wildcard expansion, fan-out/fan-in, resource declarations |
| 04 | [Scatter-Gather](scatter-gather.md) | ⭐⭐⭐ | Data partitioning, parallel chunk processing, result merging |
| 05 | [Environment Management](environment-mgmt.md) | ⭐⭐⭐ | Per-rule conda, docker, and singularity environments |
| 06 | [RNA-seq Quantification](rnaseq.md) | ⭐⭐⭐⭐ | Complete transcriptomics pipeline, STAR, featureCounts, MultiQC |
| 07 | [WGS Germline Calling](wgs-germline.md) | ⭐⭐⭐⭐⭐ | GATK best practices, BQSR, HaplotypeCaller, VEP annotation |
| 08 | [Multi-Omics Integration](multiomics.md) | ⭐⭐⭐⭐⭐ | WGS + RNA-seq + Methylation, branching DAG, cross-omics integration |
| 09 | [Single-Cell RNA-seq](single-cell-rnaseq.md) | ⭐⭐⭐⭐ | Droplet-based scRNA-seq, 10x Genomics, CellRanger, Seurat |
| 10 | [Transform Operator](transform-operator.md) | ⭐⭐⭐ | Unified split → map → combine, scatter-gather in a single rule |
| 11 | [Conditional Execution](conditional-workflow.md) | ⭐⭐⭐ | `when` conditions, WGS/WES mode switching, config-gated branches |
| 12 | [Cohort Analysis](cohort-analysis.md) | ⭐⭐⭐⭐ | Multi-group samples, cohort-level joint genotyping, QC aggregation, per-rule environments |
| 13 | [Germline Variant Calling](simple-variant-calling.md) | ⭐⭐⭐⭐ | Per-sample GATK chain: FastQC/fastp → BWA-MEM2 → BQSR → HaplotypeCaller |
| 14 | [Paired Experiment-Control](paired-experiment-control.md) | ⭐⭐⭐⭐⭐ | Single-pair somatic calling: Mutect2, FilterMutectCalls, VEP, report |
| 15 | [Paired Experiment-Control (Pairs)](paired-experiment-control-pairs.md) | ⭐⭐⭐⭐⭐ | The `[[pairs]]`-driven scalable version of 14 |
| 16 | [16S Amplicon (QIIME2)](16s-qiime2.md) | ⭐⭐⭐⭐ | QIIME2 artifact chaining, DADA2 denoising, phylogenetic diversity |
| 17 | [Typed Germline Variant Calling](typed-variant-calling.md) | ⭐⭐⭐⭐ | BioType contracts: `[types.*]` / `[rules.types]` on every crossing edge |

---

## Quick Start

Every gallery workflow can be validated, inspected, and dry-run using the oxo-flow CLI:

```bash
# Validate a workflow
oxo-flow validate examples/gallery/01_hello_world.oxoflow

# Preview the execution plan
oxo-flow dry-run examples/gallery/02_file_pipeline.oxoflow

# Visualize the DAG
oxo-flow graph examples/gallery/06_rnaseq_quantification.oxoflow

# Lint for best practices
oxo-flow lint examples/gallery/07_wgs_germline.oxoflow
```

!!! note "`graph` shows the template DAG, `dry-run` shows the expanded DAG"
    `oxo-flow graph` displays the workflow *before* wildcard/sample/scatter
    expansion — use it to inspect the rule-level structure. `oxo-flow dry-run`
    shows the fully expanded DAG with all per-sample/per-chromosome job
    instances and their concrete dependencies. For gallery workflows with
    `[[sample_groups]]`, `scatter`, or `expand_inputs`, the two views differ.

---

## Reading the example output

- **Input data and environments.** Paths such as `/data/references/...` and `raw/` in the examples are placeholders; replace them with your own data. `validate` warns about the missing inputs and still exits 0; `dry-run` renders the plan but refuses missing required source inputs (exit non-zero, no suggested run command) until real data is staged — optional rules with absent inputs are classified as skipped, not missing. The `examples/envs/*.yaml` environment specs ship in [`examples/envs/`](https://github.com/Traitome/oxo-flow/tree/main/examples/envs).
- **Reading `validate` output.** The `✓` line is what matters — `validate` exits 0 and the workflow is well-formed. Warnings about missing `raw/` files or output directories are expected until data is staged.
- **Gallery files are commented teaching examples.** Each `examples/gallery/*.oxoflow` file keeps `[workflow]` first and carries explanatory comments, so it is intentionally not in canonical `oxo-flow format` form: `oxo-flow format --check` reports it as needing formatting as shipped, and running `format` in place would drop the comments. Use `oxo-flow format <file> -o canonical.oxoflow` to produce a canonical copy without touching the example (see [`format`](../commands/format.md#check-formatting-in-ci)).

## Skill Progression

### Beginner (Workflows 01–02)
Learn the fundamental building blocks: rules, shell commands, inputs, outputs, and how oxo-flow resolves dependencies automatically from file paths.

### Intermediate (Workflows 03–05)
Master wildcards for multi-sample processing, scatter-gather parallelism patterns, and per-rule environment isolation with conda, docker, and singularity.

### Advanced (Workflows 06–10)
Build reference-scale bioinformatics pipelines covering RNA-seq, whole-genome sequencing, multi-omics integration, and single-cell analysis with checkpoint-driven reporting and complex DAG topologies, plus the unified `transform` operator for scatter-gather parallelism.

### Applied Patterns (Workflows 11–17)
Reference pipelines for real study designs: condition-gated branches, population cohorts with cohort-level joint genotyping, per-sample germline calling, paired tumor/control somatic calling (single pair and `[[pairs]]`-scaled), 16S amplicon analysis with QIIME2, and a fully typed pipeline whose biological contracts are checked at preflight.

---

## All Workflows Are Tested

Every workflow in this gallery is validated as part of oxo-flow's continuous integration pipeline. The validation output shown in each page is the actual CLI output — not simulated.

```
$ oxo-flow validate examples/gallery/01_hello_world.oxoflow
✓ examples/gallery/01_hello_world.oxoflow — 1 rule, 0 dependencies

$ oxo-flow validate examples/gallery/08_multiomics_integration.oxoflow
✓ examples/gallery/08_multiomics_integration.oxoflow — 8 rules, 7 dependencies
```

!!! note "Validation vs live execution"
    CI *validates* every gallery workflow (parse, DAG construction, lint).
    A growing subset is additionally **executed live** on real/simulated
    data with documented results — see each page's "live-run verified"
    notes (e.g. [16S Amplicon](16s-qiime2.md), [WGS Germline](wgs-germline.md),
    [Scatter-Gather](scatter-gather.md)). Where a live run surfaced
    environment- or data-dependent caveats (sklearn classifier gates,
    VQSR variance requirements, metadata format rules), those pages
    document the exact errors and remediations so the same pitfalls are
    self-diagnosable.
