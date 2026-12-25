# Tutorials Overview

The Tutorials section is the guided path for anyone new to oxo-flow: first-time users who want to see a workflow run, and pipeline authors who prefer to learn the file format by building examples step by step.

The tutorials are designed to be worked through in order — each one assumes the skills of the previous page and introduces a few more concepts. If you already know the task you need to perform, the [How-to Guides](../how-to/index.md) and [Command Reference](../commands/index.md) are organized by task instead.

Start with [Installation](installation.md) if the `oxo-flow` binary is not on your machine yet. Everything after that can be completed with a text editor and a terminal.

---

## Learning path

| Tutorial | What you will learn | Prerequisites |
|----------|---------------------|---------------|
| [Installation](installation.md) | Install the `oxo-flow` binary from a pre-built release, with Conda, Cargo, Docker, or from source; verify the installation and set up optional tools | Linux or macOS; a Rust toolchain only if you install with Cargo or build from source |
| [Quick Start](quickstart.md) | Initialize a project, write a two-rule workflow, then validate, preview, and run it — the page aims to get from zero to a running pipeline in under five minutes | oxo-flow installed |
| [Your First Workflow](first-workflow.md) | Build a FASTQ quality-control pipeline from scratch with FastQC, fastp, and MultiQC: config variables, per-rule environments, wildcard sample expansion, and automatic dependencies | oxo-flow installed; paired-end FASTQ files (or test files); conda or mamba |
| [Writing Custom Scripts](custom-scripts.md) | Embed Python, R, or Bash scripts with the `script` directive: interpreter detection, `{params.*}` placeholders, and how script edits invalidate completed rules | oxo-flow installed; conda or mamba for the example environment |
| [Environment Management](environment-management.md) | The eight environment backends, declaring an environment per rule, mixing backends in one workflow, and checking environment readiness | oxo-flow installed |
| [Variant Calling Pipeline](variant-calling.md) | Build a paired tumor-normal somatic variant calling pipeline from raw FASTQ files to filtered VCF: multiple environments, `[[pairs]]` expansion, resource overrides, retries, and a report | oxo-flow installed; tumor-normal FASTQ files, an indexed reference, and resource VCFs supplied by you; conda or mamba |

---

## After the tutorials

When you have worked through the learning path, the rest of the guide opens up:

- [Workflow Gallery](../gallery/index.md) — 17 complete, validated example workflows from a minimal rule to reference-scale pipelines.
- [How-to Guides](../how-to/index.md) — task-oriented recipes for authoring, operating, and troubleshooting real runs.
- [Command Reference](../commands/index.md) — every CLI subcommand, its options, and its exit codes.
- [Architecture & Design](../reference/index.md) — how the engine, environments, web platform, and AI companion work underneath.
