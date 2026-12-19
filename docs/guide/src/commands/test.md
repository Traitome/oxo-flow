# oxo-flow test

Run a workflow in test mode: validate + lint + dry-run (+ optional deep checks).

## Usage

```
oxo-flow test [OPTIONS] <WORKFLOW>
```

## Description

Performs a full pre-flight check on a workflow:

1. **Validate** — syntax and semantic correctness
2. **Lint** — best-practice checks (warnings for missing descriptions, logs, etc.)
3. **Dry-run** — preview the execution plan without running commands
4. **Deep checks** (with `--deep`) — script files, environment definition
   files, system-backend binaries, and reference data

With `--deep`, the preliminary validate and dry-run steps skip the static
environment-spec preflight so environment definition files stay D002
warnings (files may be provisioned outside the repository); the deep check
reports them instead.

This is the recommended command to run before executing a workflow to
catch issues early.

---

## Options

| Option | Short | Default | Description |
|---|---|---|---|
| `--output` | — | — | Output file path to verify after the run (fails with exit code 1 if the file is not found) |
| `--run` | — | — | Execute the workflow after validation and lint (runs for real) |
| `--jobs` | `-j` | `1` | Number of parallel jobs (only with `--run`) |
| `--samples` | — | — | Same sample-selection semantics as [`run`](run.md#options): `@path` **replaces** the workflow's samples from a samplesheet, `+@path` **appends**; names **filter** (or **declare** when the workflow ships no samples), `first:N` and `ready` **filter**. Repeatable, comma-separated |
| `--workdir` | `-d` | — | Working directory for the test run (default: the workflow file's directory) |
| `--profile` | — | — | Execution profile for the `--run` step (same merge semantics as `run`) |
| `--target` | `-t` | — | Run only specific target rules (repeatable, prefix matching) — applies to the `--run` step |
| `--timeout` | — | `0` | Timeout per job in seconds (0 = disabled) — applies to the `--run` step |
| `--retry` | — | `0` | Number of times to retry failed jobs — applies to the `--run` step |
| `--keep-going` | `-k` | — | Continue execution when a job fails — applies to the `--run` step |
| `--deep` | — | — | Run deep health checks (script files, env YAML files, backend binaries, reference data) |

---

## Deep checks (`--deep`)

`--deep` detects **pipeline rot** — files and tools the workflow references
but that no longer exist. Without it, a half-year-old workflow fails hours
into a run; with it, the problem is found in seconds:

```
$ oxo-flow test pipeline.oxoflow --deep
  Scripts:
    ✗ script file not found: scripts/seurat_analysis.R (rule: clustering_analysis) [D001]
      hint: add the file to the repository or fix the path
  Environments:
    ⚠ conda environment YAML not found: envs/seurat.yaml (rule: clustering_analysis) [D002]
  Binaries:
    ✓ 2 command(s) found in PATH
  References:
    ⚠ reference path not found: /data/references/GRCh38/genome.fa (rule: bwa_mem2_align) [D004]

Deep check summary: 1 error, 3 warnings
```

### Check categories

| Code | Severity | Check | Rationale |
|---|---|---|---|
| `D001` | error | Script file exists (`script =` first token, plain interpreter invocations like `Rscript scripts/x.R`, explicit-path commands) | A missing script fails deterministically at run time |
| `D002` | warning | Environment definition exists (conda/mamba YAML, venv directory, `venv_requirements`, `pixi.toml`) | Environment files may be provisioned outside the repository |
| `D003` | warning | System-backend binaries are in `PATH` | PATH is machine-specific (HPC module systems, containers) |
| `D004` | warning | Reference data exists (path-like `[config]` values used in commands, `reference_dir`-derived tool indexes, `[[references]]` outputs) | Data can arrive later — see incremental arrival |
| `D005` | warning | Biological header contract matches `[rules.types]` annotations (only for files that exist and are declared with a `[types.*]` spec or a type expression — e.g. FASTQ read groups, BAM sort order, VCF reference build) | Header introspection is evidence-based; a mismatch is a data-level contract violation, not a workflow error |
| `D006` | warning | A `[[reference_db]]` entry's declared `checksum` matches the reference file on disk (only when the entry declares a `checksum` and a local `source` path that exists) | A declared checksum that no longer matches the file is a silent reproducibility/provenance failure |

Shell commands and explicit-path probes resolve against the workflow
file's directory (or `--workdir`), the same base the executor runs them
from. A relative `script =` file is the exception: the executor anchors it
to the workflow directory whenever the run workdir differs, so D001 judges
it there too (a `scratch = true` rule keeps `--workdir`). `{config.x}`
placeholders are expanded; paths that still contain `{sample}` wildcards or
shell expansions (`$PWD`, `~`) are skipped and reported by
`validate`/`dry-run` instead.

Under `--deep`, the D001 check owns declared `script =` file existence
(it also scans plain interpreter invocations in `shell`, and resolves the
script file with the executor's base), so the composed validation step
does not apply the plan-time
[E025](../reference/glossary.md#diagnostic-codes) gate — otherwise the
first step would preempt the deep check. A plain `oxo-flow validate` still
reports a missing `script =` file as E025.

### When-gated rules

A rule whose `when` gate is statically false under the current `[config]`
never executes, so deep checks **skip it entirely** — no D001–D006
findings for paths only a skipped rule would touch, and its shell tokens
do not trigger the `reference_dir`-derived tool-index probes (the gate
verdict comes from the engine's own condition evaluator, the same call
the readiness check makes). Gates that reference `{sample}` wildcards or
`{meta.*}` columns are decided per instance during expansion and cannot
be judged on the raw workflow file, so those rules keep their findings.

### Machine-readable output

With `--json`, one combined JSON document is emitted on stdout — a `steps`
array covering **all** steps (validate / lint / dry-run, `deep-check` when
`--deep`, `run` when `--run`, `output` when `--output` is checked), plus
per-step sub-documents under `reports` (currently `deep-check`), so CI can
gate on either surface. The document also carries the `workflow` path and
the aggregate `status`:

```bash
oxo-flow test pipeline.oxoflow --deep --json | jq '.reports."deep-check"'
# { "command": "deep-check", "diagnostics": [...], "error_count": 1,
#   "warning_count": 3, "passed": false }
```

Each diagnostic has `severity`, `code`, `message`, `rule`, `suggestion`,
and `path` fields. Fail CI on `code == "D001"` — warnings are
machine-specific and should not gate.

### What `--deep` deliberately does not check

- Only the **first command of each line** is probed for binaries; no
  `&&`/`|`/`;` pipeline parsing.
- Script paths embedded in inline-code expressions
  (`Rscript -e "rmarkdown::render('templates/x.Rmd')"`) are not parsed —
  plain interpreter invocations are. Shell builtins and coreutils
  (`echo`, `mkdir`, `cat`, `grep`, …) are never probed.
- Container images (`docker`, `singularity`) and module names are not
  checked — they are not repository files.

---

## Examples

### Quick pre-flight check

```bash
oxo-flow test pipeline.oxoflow
```

### Run the full test suite including execution

```bash
oxo-flow test pipeline.oxoflow --run -j 4 --output results.txt
```

### Health-check a pipeline before piloting it

```bash
oxo-flow test pipeline.oxoflow --deep
oxo-flow test pipeline.oxoflow --deep --json   # CI preflight gate
```

## Exit Codes

- `0` — all checks passed (warnings do not fail; an optional rule flagged as
  skipped for absent inputs does not fail the dry-run step)
- `1` — validation, lint, or a `D001` deep-check finding (see above); a
  failed `--run` step, a missing `--output` file, or a `dry-run` refusal
  (E011 shell-safety block, missing required source input) also exits `1`

The general `run` exit-code contract is documented in
[`run`](run.md#exit-codes).

## See Also

- [oxo-flow validate](validate.md) — validate only
- [oxo-flow lint](lint.md) — lint only
- [oxo-flow dry-run](dry-run.md) — preview execution
- [oxo-flow env](env.md) — check environment backends

!!! note "Not to be confused with `oxo-flow ai test`"

    This command tests a **workflow** (validate + lint + dry-run, optionally
    `--deep` and `--run`). The separate `oxo-flow ai test` command tests the
    **AI integration itself** (provider connectivity, generation, analysis) —
    see [AI-Powered CLI](../reference/ai-cli.md).
