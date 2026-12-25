# How-to Guides Overview

The How-to Guides are task-oriented recipes for readers who already have oxo-flow running and need to accomplish a specific job — authoring a particular kind of workflow, operating a run on a cluster, or diagnosing a failure.

Each guide is written to stand on its own: it states the problem, shows the solution, and points to the relevant command or format reference. If you are new to oxo-flow, work through the [Tutorials](../tutorials/index.md) first; if you want to browse complete examples, start with the [Workflow Gallery](../gallery/index.md).

The guides are grouped into two sub-groups in the navigation — **Authoring Workflows** for designing `.oxoflow` files, and **Running & Operating** for environments, execution, reporting, and maintenance.

---

## Authoring Workflows

| Guide | What it covers |
|-------|----------------|
| [Create a Workflow](create-workflow.md) | Authoring an `.oxoflow` file from project scaffolding through the `[workflow]`, `[config]`, `[defaults]`, and rule sections |
| [Build on the Web Canvas](web-editor.md) | Editing workflows on the interactive node canvas in Guided or Canvas mode, with TOML remaining the single source of truth |
| [Editor Setup](editor-setup.md) | Configuring editors for `.oxoflow` files — the VS Code extension, plain TOML associations, and schema-backed completion |
| [Migrate from Nextflow/Snakemake](migrate-from-nextflow-snakemake.md) | The end-to-end migration path using `oxo-flow import`: decision tree, gate sequence, and fidelity checklist for the supported deterministic subset |
| [Conditional Rules](conditional-rules.md) | Skipping rules at execution time with `when` expressions evaluated against `[config]` |
| [Experiment-Control Pairing](experiment-control-pairing.md) | Expanding rules per case with `[[pairs]]` and the `{experiment}`, `{control}`, and `{pair_id}` placeholders |
| [Cohort Sample Groups](cohort-sample-groups.md) | Per-sample and per-group analyses across a cohort with `[[sample_groups]]`, group metadata, and cohort-level aggregation |

---

## Running & Operating

| Guide | What it covers |
|-------|----------------|
| [Use Environments](use-environments.md) | Practical recipes for conda, mamba, pixi, docker, singularity, venv, and HPC modules, and reusing environments across rules |
| [Run on a Cluster](run-on-cluster.md) | Running on SLURM, PBS, SGE, and LSF plus Kubernetes, AWS Batch, GCP Batch, and Tencent Batch, with `run --profile` or `cluster submit` |
| [Resource Tuning](resource-tuning.md) | Declaring threads, memory, GPU, and disk; resource budgets; CPU oversubscription warnings; using DAG metrics |
| [Concurrent Runs](concurrent-runs.md) | Running the same workflow concurrently across workdirs and users, and what is shared versus per-workdir |
| [Generate Reports](generate-reports.md) | Producing HTML, JSON, Markdown, and PDF reports from execution truth, with sections, templates, and R-friendly exports |
| [Troubleshooting](troubleshooting.md) | Common issues and fixes for parsing, execution, wildcards, environments, DAG construction, and checkpoint resume |
| [China Mirrors](china-mirrors.md) | Configuring package mirrors (conda, PyPI, pixi, Docker, Cargo, Git) for mainland-China networks |
| [Agent Safety & Workspace Discipline](agent-safety.md) | The operating contract for AI agents: read-only inputs, snapshot-and-journal mutation, and protected data trees |
| [Desktop App Packaging](desktop-app.md) | How the desktop shell works and how the `.app`, `.dmg`, `.deb`, `.rpm`, and `.AppImage` packages are built |

---

## Not sure where to start?

If you are new to oxo-flow, begin with the [Tutorials](../tutorials/index.md) — the guided path starts at [Installation](../tutorials/installation.md). If you learn best from working examples, browse the [Workflow Gallery](../gallery/index.md) instead.
