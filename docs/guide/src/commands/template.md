# oxo-flow template

Generate a workflow from a predefined gallery template.

## Usage

```
oxo-flow template [OPTIONS] [TEMPLATE]
```

## Description

Lists available templates when called without arguments. When a template name
is provided, generates a `.oxoflow` file based on that template, substituting
the workflow name appropriately.

`TEMPLATE` is matched by its exact stem (`03_parallel_samples`) or by its
descriptive name — the stem without its numeric prefix (`parallel_samples`).
A partial suffix is not an alias: `rnaseq` is refused rather than silently
resolving to one of the two RNA-seq templates, and the error lists the
nearest stems (`did you mean: 06_rnaseq_quantification,
09_single_cell_rnaseq?`).

Templates are drawn from the [Workflow Gallery](../gallery/index.md) and range
from a one-rule hello-world to reference-scale multi-omics pipelines. The
gallery is embedded in the binary at build time, so it works identically
whether oxo-flow is installed from a release or run from a source checkout.
Like the gallery files, a generated template keeps its teaching comments and
is not in canonical `format` form, so `oxo-flow format --check` reports it as
needing formatting as generated — format your edited copy once before
enforcing `--check` (see [`format`](format.md#check-formatting-in-ci)).

Templates that reference auxiliary files copy them next to the generated
workflow, so the generated pipeline is immediately complete and runnable.
This covers report scripts and report templates (`09_single_cell_rnaseq`,
`11_conditional_workflow`, `14_paired_experiment_control`,
`15_paired_experiment_control_pairs`) as well as the conda environment
definitions referenced by `conda = "envs/..."` in templates 04-15.

## Options

| Option | Description |
|--------|-------------|
| `-o, --output <OUTPUT>` | Output file or directory (a trailing slash forces a directory, created if missing). Defaults to the current directory with the template's name minus its numeric prefix (e.g. `01_hello_world` → `hello_world.oxoflow`) |
| `--ai` | Generate the workflow with AI from a natural language description |
| `--force` | With `--ai`: overwrite an existing destination without confirmation. Without it, an existing destination is confirmed on an interactive terminal and refused in non-interactive sessions. The guard runs before any paid generation |
| `--from-url <URL>` | URL(s) to use as reference material for AI generation (repeatable) |
| `--from-file <PATH>` | File(s) to use as reference material for AI generation (repeatable) |
| `--ai-max-retries <N>` | Maximum AI correction rounds for the generation orchestrator — knowledge lookups and correction passes share this budget (default: 10, overridable via `[ai] max_retries` in the config; the flag accepts an integer 0-100 and rejects values outside that range at argument parsing, the config value must be an integer 0-100, and a resolved budget of `0` is clamped to one round so the first provider call still happens). This bounds **generation** rounds; the recovery-side `--ai-max-retries` on [`run`](run.md#options)/[`dry-run`](dry-run.md#options)/[`resume`](resume.md#options) (default 1, failed-call recovery attempts) is a separate knob |
| `--ai-team-profile <PROFILE>` | Generation team profile: `compact` (one agent + engine gates, default) or `full` (adds the task contract, the deterministic Curator brief, and an independent review pass with a bounded fix). Overrides `[ai] team_profile` in the config |
| `--ai-attempts <N>` | Fresh-draw attempts for the whole generation (best-of-N: up to N independent tries; the first one passing the deterministic gates wins, so later attempts are only paid when earlier ones fail) [default: 1] |
| `--ai-contract-feedback` | Harness-scoped: also run the engine's BioTypes (`TYPE-*`), scientific-preflight (`SCI-*`), and `deep_check` (`D00*`) contract checks inside the generation loop and feed back **blocking** findings as correction rounds. Advisory findings are not fed back (deep-check D003/D004, unverifiable TYPE-008/009/010, operational `SCI-*`); looping on them exhausted the correction budget in the 2026-11-28 development-set campaign. Off by default (normal users get syntax + structural feedback only, unchanged); the ablation harness enables it for Arm C (`full-contract`) and omits it for Arm B (`syntax-only`) |

## Examples

```bash
# List all available templates
oxo-flow template

# Generate the hello-world template in the current directory
oxo-flow template 01_hello_world

# Generate to a specific file
oxo-flow template 06_rnaseq_quantification -o my_rnaseq.oxoflow

# Generate into a specific directory
oxo-flow template 07_wgs_germline -o projects/wgs/
```

## Available Templates

| Name | Description |
|------|-------------|
| `01_hello_world` | Minimal single-rule workflow |
| `02_file_pipeline` | Linear three-step file processing |
| `03_parallel_samples` | Parallel sample processing with wildcards |
| `04_scatter_gather` | Chromosome-based scatter-gather pattern |
| `05_conda_environments` | Multi-environment workflow |
| `06_rnaseq_quantification` | RNA-seq quantification pipeline |
| `07_wgs_germline` | WGS germline variant calling |
| `08_multiomics_integration` | Multi-omics integration |
| `09_single_cell_rnaseq` | Single-cell RNA-seq processing |
| `10_transform_operator` | Transform operator demo |
| `11_conditional_workflow` | Conditional execution |
| `12_cohort_analysis` | Cohort-level QC aggregation |
| `13_simple_variant_calling` | Simple germline variant calling |
| `14_paired_experiment_control` | Somatic variant calling (single pair) |
| `15_paired_experiment_control_pairs` | Somatic variant calling (multiple pairs) |
| `16_16s_qiime2_amplicon` | 16S amplicon analysis with QIIME2 |
| `17_typed_variant_calling` | Typed germline variant calling (`[types.*]` contracts on every edge) |

## See Also

- [Workflow Gallery](../gallery/index.md) — detailed explanations of each template
- [oxo-flow init](init.md) — scaffold a new project from scratch
