# Quick Start

This quickstart tutorial gets you from zero to a running pipeline in under five minutes. It assumes you have already [installed oxo-flow](./installation.md).

---

## 1. Initialize a project

```bash
oxo-flow init my-pipeline
cd my-pipeline
```

```
✓ Created new project at my-pipeline
  my-pipeline/my-pipeline.oxoflow
  my-pipeline/envs/example.yaml
  my-pipeline/scripts/example.sh
  my-pipeline/data/input.txt
  my-pipeline/.gitignore

  Next steps: To run your first workflow:
    cd my-pipeline
    oxo-flow run my-pipeline.oxoflow
```

The project layout is:

```
my-pipeline/
├── my-pipeline.oxoflow    # Starter workflow (1 rule: hello_world)
├── envs/example.yaml      # Example conda environment spec
├── scripts/example.sh     # Example helper script
├── data/input.txt         # Starting input data
├── results/               # Output directory (empty; created by init)
└── .gitignore             # Bioinformatics-aware ignore file
```

---

## 2. Define a simple workflow

Open `my-pipeline.oxoflow` and replace its contents:

```toml
[workflow]
name = "my-pipeline"
version = "0.1.0"
description = "A simple two-step demo"

[defaults]
threads = 2

[[rules]]
name = "create_data"
input = []
output = ["data/greeting.txt"]
shell = "echo 'Hello from oxo-flow!' > data/greeting.txt"

[[rules]]
name = "transform"
input = ["data/greeting.txt"]
output = ["results/uppercase.txt"]
shell = "tr '[:lower:]' '[:upper:]' < data/greeting.txt > results/uppercase.txt"
```

This workflow has two rules:

1. **create_data** — writes a text file (no input files required)
2. **transform** — converts the file to uppercase (depends on `create_data`'s output)

oxo-flow infers the dependency automatically because `transform`'s input matches `create_data`'s output.

This hand-written version follows the teaching order (`[workflow]` first). `oxo-flow format` emits the canonical form instead — sections sorted alphabetically (`[[rules]]` before `[workflow]`) with comments dropped — so `oxo-flow format --check` reports the file as needing formatting until you format it once (see [`format`](../commands/format.md#check-formatting-in-ci)).

!!! tip "Output directories are created automatically"
    oxo-flow creates parent directories for every declared `output` before running the rule — no `mkdir -p` needed in your shell commands. The `data/` and `results/` directories are created by the engine if they are missing.

---

## 3. Validate

```bash
oxo-flow validate my-pipeline.oxoflow
```

```
✓ my-pipeline.oxoflow — 2 rules, 1 dependency
```

!!! warning "Warnings are the signal — the exit code is not"

    `validate` exits `0` even when it warns. A missing input file, a
    `sample_pattern` that matches no files, or a `{sample}` wildcard with no
    sample source declared (no `sample_pattern`, `[[sample_groups]]`, or
    `[[pairs]]`) — all are warnings under the `✓` line, not errors. For
    example, adding an input that no rule produces (`raw/sample1_R1.fastq.gz`)
    to `transform` prints:

    ```
    ✓ my-pipeline.oxoflow — 2 rules, 1 dependency

      ⚠ Warning: The following input files do not exist:
        - raw/sample1_R1.fastq.gz
    ```

    The `✓ ... — N rules, M dependencies` line only says the workflow
    *parsed*. Read the warnings, and let `run` be the gate: it exits non-zero
    when a rule's input is absent or its wildcards cannot be bound.

---

## 4. Dry-run

Preview the execution plan without running anything:

```bash
oxo-flow dry-run my-pipeline.oxoflow
```

```
Info: Using workflow file: my-pipeline.oxoflow
⚠ no checkpoint at ./.oxo-flow/checkpoint.json — treating every rule as never completed
Plan: would run: 2 | skip: 0 | completed: 0 (DAG size: 2)
  1. create_data  [run: never completed]
     threads=2
     outputs: ["data/greeting.txt"]
     command: echo 'Hello from oxo-flow!' > data/greeting.txt
  2. transform  [run: never completed]
     threads=2
     outputs: ["results/uppercase.txt"]
     command: tr '[:lower:]' '[:upper:]' < data/greeting.txt > results/uppercase.txt

Summary: 2 rules, total 4 threads declared, max 2 threads/rule

To execute:  oxo-flow run my-pipeline.oxoflow -j 1
```

??? note "The banner is TTY-gated"
    On an interactive terminal, `dry-run`, `run`, and `graph` print a
    two-line banner first: `oxo-flow v0.38.1 — Rust-native bioinformatics
    pipeline engine` and the repository URL
    `https://github.com/Traitome/oxo-flow`. When stderr is redirected
    (pipes, CI, log capture) both lines are suppressed — the run log header
    and `--version` still carry version provenance — so the transcripts on
    this page, copied from redirected output, do not show them.

??? note "Reading the plan"
    - `Info: Using workflow file: …` names the workflow being planned.
    - `⚠ no checkpoint at ./.oxo-flow/checkpoint.json …` appears until the
      workflow has run once. After a run the same slot shows `Checkpoint:
      ./.oxo-flow/checkpoint.json (modified …)` and completed rules are
      marked `[skip: up to date]`.
    - `[run: never completed]` marks a rule with no recorded completion in
      the checkpoint.
    - `To execute:` prints the run command with the `-j` value suggested for
      this workflow on this machine.

---

## 5. Execute

```bash
oxo-flow run my-pipeline.oxoflow
```

```
Info: Using workflow file: my-pipeline.oxoflow
DAG: 2 rules in dependency order
  1. create_data
  2. transform
  Running: create_data
  ✓ create_data (0.0s)
  Running: transform
  ✓ transform (0.0s)

Done: 2 succeeded, 0 skipped, 0 failed
✓ Report snapshot: …/.oxo-flow/reports/report-20261224-130925.json
✓ 2 output files verified (42B total)
```

??? note "Progress lines depend on the output stream"
    `Running:` / `✓` progress lines print when stderr is **not** an
    interactive terminal; in a TTY an animated progress bar replaces them.
    The `✓ Report snapshot:` line after `Done:` prints on every run and names
    the JSON snapshot written under `.oxo-flow/reports/` in your working
    directory (see [Run output & logs](../commands/run.md#report-snapshots)).
    `✓ N output files verified (XB total)` is the output-manifest check of
    the declared outputs. INFO-level tracing lines (workflow start, JSON
    events) are elided here for readability.

---

## 6. Check the results

You are already inside `my-pipeline/` (step 1 changed into it), so read the
output directly:

```bash
cat results/uppercase.txt
# HELLO FROM OXO-FLOW!
```

!!! success "What to verify"
    After running your first workflow, check these to confirm success:

    1. **Output files exist**: `ls results/` shows `uppercase.txt`
    2. **Content is correct**: The file contains `HELLO FROM OXO-FLOW!`
    3. **Run recorded**: `Done:` reports `0 failed`, and the run log is at
       `.oxo-flow/logs/oxo-flow.log`

If the output doesn't match expectations, see the [Troubleshooting Guide](../how-to/troubleshooting.md).

---

## 7. Visualize the DAG

oxo-flow provides multiple ways to visualize your workflow's structure.

### Terminal View (Default)

The default `graph` command prints a stylized ASCII or tree representation directly to your terminal:

```bash
oxo-flow graph my-pipeline.oxoflow
```

```text
┌──────────────────────────────────────────────┐
│  Workflow DAG: 2 rules, 1 dependency         │
│  Depth: 2, Width: 1, Critical path: 2 steps  │
└──────────────────────────────────────────────┘

Level 0 (sequential)
     create_data
     │
     ▼
Level 1 (sequential)
     transform [depends: create_data]

Critical path: create_data → transform
```

### Graphviz (DOT) Export

For complex pipelines, you can export to Graphviz DOT format for high-resolution rendering:

```bash
oxo-flow graph my-pipeline.oxoflow --format dot
```

```dot
digraph {
    0 [ label = "create_data"]
    1 [ label = "transform"]
    0 -> 1 [ ]
}
```

Write the DOT to a file, then render it if you have Graphviz installed (macOS: `brew install graphviz`):

```bash
oxo-flow graph my-pipeline.oxoflow -f dot -o dag.dot
# ✓ Graph saved to dag.dot
dot -Tpng -o dag.png dag.dot
```

---

## What Just Happened?

1. oxo-flow parsed the `.oxoflow` TOML into a validated workflow definition
2. The DAG engine matched `transform`'s input to `create_data`'s output and built the graph
3. `run` executed the rules in dependency order, creating output directories and verifying declared outputs afterwards
4. The checkpoint and the report snapshot under `.oxo-flow/` record what ran

---

## Web Interface

Start the web server for a browser-based workflow experience:

```bash
# Personal mode (localhost, no auth)
oxo-flow serve

# Team mode (multi-user, OAuth2)
oxo-flow serve --mode team

# HPC mode (cluster submit panel, scheduler auto-detected)
oxo-flow serve --mode hpc
```

Open `http://localhost:8080` to access the web UI with:

- DAG visualization with live status
- Pipeline validation and execution monitoring
- AI-powered pipeline generation from natural language
- Real-time resource metrics and diagnostics

See [Deployment Modes](../how-to/deploy-modes.md) for detailed configuration.

---

## Next Steps

- **Run a pilot first**: on a workflow with a sample dimension, try
  `oxo-flow run pipeline.oxoflow --samples first:2` to run the full
  pipeline on two samples before scaling up — see
  [Pilot runs](../commands/run.md#pilot-runs-and-scale-up).
- [Your First Workflow](./first-workflow.md) — build a real bioinformatics pipeline with environments
- [Variant Calling Pipeline](./variant-calling.md) — complete NGS analysis tutorial
- [Workflow Gallery](../gallery/index.md) — 17 complete, validated example workflows
- [Create a Workflow](../how-to/create-workflow.md) — reference guide for `.oxoflow` authoring
- [Command Reference](../commands/index.md) — all CLI subcommands and options
