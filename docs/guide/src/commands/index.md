# Command Reference Overview

The `oxo-flow` binary exposes 41 subcommands. This section has one page per subcommand, documenting its usage, arguments, options, exit codes, and examples, grouped by the task the command serves.

Every command accepts the global flags (`--verbose`, `--quiet`, and `--no-color`, with `--json` available on the commands that support it); each page states what it accepts. For a guided introduction to the most common commands, start with the [Tutorials](../tutorials/index.md) instead.

Use the table below to jump straight to a command by task, or scroll to the sub-group that matches what you are doing.

---

## Find a command by task

| Task | Commands |
|------|----------|
| Run a workflow | [`oxo-flow run`](run.md), [`oxo-flow dry-run`](dry-run.md), [`oxo-flow resume`](resume.md) |
| Watch or inspect a run | [`oxo-flow status`](status.md), [`oxo-flow wait`](wait.md), [`oxo-flow debug`](debug.md), [`oxo-flow clean`](clean.md) |
| Start or validate a project | [`oxo-flow init`](init.md), [`oxo-flow validate`](validate.md), [`oxo-flow lint`](lint.md), [`oxo-flow test`](test.md), [`oxo-flow diff`](diff.md), [`oxo-flow touch`](touch.md) |
| Generate or format a workflow | [`oxo-flow template`](template.md), [`oxo-flow format`](format.md), [`oxo-flow ai`](ai.md) |
| Manage environments | [`oxo-flow env`](env.md) |
| Run on a cluster or in batches | [`oxo-flow cluster`](cluster.md), [`oxo-flow batch`](batch.md) |
| Report and prove results | [`oxo-flow report`](report.md), [`oxo-flow provenance`](provenance.md), [`oxo-flow lock`](lock.md), [`oxo-flow audit`](audit.md) |
| Convert or share workflows | [`oxo-flow import`](import.md), [`oxo-flow export`](export.md), [`oxo-flow export-dsl`](export-dsl.md), [`oxo-flow export-cwl`](export-cwl.md), [`oxo-flow publish`](publish.md), [`oxo-flow pull`](pull.md), [`oxo-flow verify-data`](verify-data.md) |
| Visualize the DAG | [`oxo-flow graph`](graph.md) |
| Start the web server | [`oxo-flow serve`](serve.md), [`oxo-flow runs`](runs.md) |
| Look up diagnostics or knowledge | [`oxo-flow diagnostics`](diagnostics.md), [`oxo-flow knowledge`](knowledge.md) |
| Prepare an agent workspace | [`oxo-flow agent-docs`](agent-docs.md), [`oxo-flow info`](info.md), [`oxo-flow config`](config.md), [`oxo-flow schema`](schema.md), [`oxo-flow completions`](completions.md), [`oxo-flow license`](license.md) |

---

## Core Execution

| Command | Purpose |
|---------|---------|
| [`oxo-flow run`](run.md) | Execute a workflow |
| [`oxo-flow dry-run`](dry-run.md) | Preview execution without running any commands (alias `plan`), including the incremental plan when a checkpoint exists |
| [`oxo-flow resume`](resume.md) | Resume an interrupted workflow from a checkpoint file |
| [`oxo-flow status`](status.md) | Show execution status from a checkpoint file, with optional per-rule timings |
| [`oxo-flow wait`](wait.md) | Block until a run in a workdir finishes, then report its outcome |
| [`oxo-flow runs`](runs.md) | Manage the per-run workspace trees created by web runs |
| [`oxo-flow clean`](clean.md) | Clean workflow outputs and temporary files |
| [`oxo-flow debug`](debug.md) | Show each rule with its fully resolved shell command, outputs, and dependencies |
| [`oxo-flow completions`](completions.md) | Generate shell completions for oxo-flow |

---

## Authoring & Validation

| Command | Purpose |
|---------|---------|
| [`oxo-flow init`](init.md) | Initialize a new workflow project with a starter `.oxoflow` file, directory structure, and `.gitignore` |
| [`oxo-flow validate`](validate.md) | Validate a `.oxoflow` workflow file: TOML syntax, rule definitions, and DAG construction including cycle detection |
| [`oxo-flow lint`](lint.md) | Run best-practice linting checks on a `.oxoflow` file |
| [`oxo-flow format`](format.md) | Reformat a `.oxoflow` file into canonical TOML form, in place by default (`-o` writes elsewhere, `--check` verifies) |
| [`oxo-flow template`](template.md) | Generate a workflow from a predefined template or via AI |
| [`oxo-flow ai`](ai.md) | AI status, self-test, setup, and three-layer workflow explanation |
| [`oxo-flow touch`](touch.md) | Mark workflow outputs as up-to-date without re-executing rules |
| [`oxo-flow diff`](diff.md) | Compare two `.oxoflow` workflow files and show differences |
| [`oxo-flow schema`](schema.md) | Output the JSON Schema for the `.oxoflow` format |

---

## Environments & Cluster

| Command | Purpose |
|---------|---------|
| [`oxo-flow env`](env.md) | Manage software environments: list backends or workflow environments, check readiness, create, and clean up the shared store |
| [`oxo-flow cluster`](cluster.md) | Manage cluster job submission and monitoring: write job scripts, check status, cancel, and fetch logs |
| [`oxo-flow batch`](batch.md) | Execute a command template in parallel across multiple items |

---

## Analysis & Reporting

| Command | Purpose |
|---------|---------|
| [`oxo-flow report`](report.md) | Generate reports from workflow execution, including the normalized resource ledger |
| [`oxo-flow provenance`](provenance.md) | Verify output file integrity using stored checksums, diff checkpoints, attest a run, or export an RO-Crate |
| [`oxo-flow audit`](audit.md) | Verify a hash-chained audit export offline, with no database access |
| [`oxo-flow lock`](lock.md) | Generate or verify a workflow-level lockfile (`oxo-flow.lock`) |
| [`oxo-flow diagnostics`](diagnostics.md) | List the diagnostic catalogs: runtime failure patterns and `SCI-*` rules |
| [`oxo-flow knowledge`](knowledge.md) | Query the embedded knowledge base (Bioconda, nf-core, skills, docs) |

---

## Data & Graph

| Command | Purpose |
|---------|---------|
| [`oxo-flow import`](import.md) | Transpile a Nextflow DSL2 or Snakemake pipeline, or import a `CITATION.cff` `[citation]` table |
| [`oxo-flow export`](export.md) | Export a workflow to a container definition, a standalone TOML file, or a `CITATION.cff` file |
| [`oxo-flow export-dsl`](export-dsl.md) | Export a `.oxoflow` workflow back to Nextflow DSL2 (round-trip subset) |
| [`oxo-flow export-cwl`](export-cwl.md) | Export a concrete `.oxoflow` workflow to CWL v1.2 for archival |
| [`oxo-flow graph`](graph.md) | Output the workflow DAG for visualization in terminal, DOT, tree, Mermaid, or metro-map format |
| [`oxo-flow verify-data`](verify-data.md) | Verify a data tree against a vendor md5 sidecar |
| [`oxo-flow pull`](pull.md) | Pull a published bundle or clone a workflow repository from a remote source |
| [`oxo-flow publish`](publish.md) | Bundle a workflow with its environment files into a verifiable archive |
| [`oxo-flow test`](test.md) | Run a workflow's pre-flight checks (validate, lint, dry-run, optional deep checks), optionally executing it |

---

## Platform & Web

| Command | Purpose |
|---------|---------|
| [`oxo-flow serve`](serve.md) | Start the web interface server |
| [`oxo-flow info`](info.md) | Derive catalog metadata from a workflow file |
| [`oxo-flow agent-docs`](agent-docs.md) | Scaffold agent-facing docs (`AGENTS.md`, `CLAUDE.md`, `SKILL.md`) into a project |
| [`oxo-flow config`](config.md) | Inspect and manage workflow configuration |
| [`oxo-flow license`](license.md) | Verify or display license status |
