# oxo-flow import

> **Migrating a whole pipeline? Start here:** [Migrating from Nextflow or Snakemake](../how-to/migrate-from-nextflow-snakemake.md) walks the decision tree, the gate sequence, and the fidelity checklist. This page is the command reference.

Transpile a **supported deterministic subset** of Nextflow DSL2 or Snakemake
into a native `.oxoflow` workflow, or import a `CITATION.cff` file into the
workflow `[citation]` table.

## Usage

```
oxo-flow import [OPTIONS] <SOURCE>
```

## Description

`oxo-flow import` extracts process/rule definitions, resource directives,
environments, literal I/O patterns, and shell bodies into `.oxoflow`. It is a
**deterministic translator, not an interpreter**: there is no semantic parity
with the source engine, and every construct outside the documented subset is a
hard error that names the construct (parse-level errors carry a source line). The importer never invents a path, drops
a semantic directive, or writes a workflow it could not translate.

Before returning, the generated TOML is parsed and statically validated by the
engine (`WorkflowConfig::parse` + `validate_format`). If the emitter ever
produces an unrunnable workflow, the import fails and no output file is written.

### CITATION.cff

`oxo-flow import CITATION.cff` imports the `[citation]` table from a Citation
File Format file (CFF 1.2.0). Without `--into`, it emits a minimal workflow
(`[workflow]` name/version plus `[citation]`); with `--into workflow.oxoflow`,
it updates the top-level `[citation]` table **in place** in the source TOML:
comments, formatting, `[[include]]` directives, and every other table are left
untouched. The existing `[citation]` table is replaced (never duplicated), or a
new one is added when the workflow has none. Because the source is edited
directly rather than reloaded, include modules are never inlined and
load-time-resolved data (such as `pairs_file` or `sample_pattern` discoveries)
is never materialized. `--from citation-cff` is accepted as an alias for
`--from cff`. `[[references]]` is not populated from CFF. A missing or
non-1.2.0 `cff-version` is rejected with a clear error. See
[citation metadata](../reference/workflow-format.md#citation--citation-metadata).

Imported CFF values are normalized so the emitted workflow can always be
re-exported: author fields and optional strings (`doi`, `url`,
`repository-code`, `version`, `date-released`, `license`, `abstract`, `type`)
are trimmed, blank optional values become unset, and blank `keywords` entries
are dropped. A blank plain author or a structured author whose fields are all
blank is rejected with a clear error.

CFF fields that are not represented in `[citation]` are not stored. Unknown
top-level fields (for example `identifiers` or `preferred-citation`), unknown
structured-author fields (for example `alias` or `post-code`), and a custom
`message` each produce a warning on stderr in the human path and an entry in
`warnings` in `--json` (so `accepted` is `false`); exporting afterwards uses
the default CFF `message` and omits the unmapped fields.

## What is translated

### Nextflow DSL2

| Construct | Behavior |
|---|---|
| `process NAME { … }` | One rule per process (name lowercased) |
| `cpus` / `memory` / `time` | `resources.threads` / `resources.memory` / `resources.time_limit`; unparseable or dynamic values are errors |
| `disk` / `queue` | `resources.disk` / `resources.partition` |
| `scratch true` | `scratch = true` |
| `maxRetries N` | `retries = N` |
| `errorStrategy 'terminate'` / `'retry'` | Accepted; `ignore` / `finish` are errors |
| `conda` / `container` | `environment` (literal specs only; dynamic values are errors) |
| `module` | `environment.modules` (HPC modules) |
| `env NAME, "value"` / `env 'NAME=value'` | `envvars` |
| `tag` | Ignored (cosmetic) |
| `label` / `publishDir` | Warning: resource settings from `nextflow.config` and output publishing are not imported |
| `when: task.ext.when == null \|\| task.ext.when` | Accepted with a warning (the rule runs unconditionally); any other `when` is an error |
| `stub:` | Ignored with a warning (test-only body) |
| `input: path/file` channels | Literal patterns or workflow-supplied variables; `val`/`tuple val` metadata is ignored |
| `output: path/file` | **Every** path expression on the declaration, including tuple members; `emit:` labels are kept |
| `script:` / `shell:` | Double-quoted, triple-quoted, and single-quoted bodies |
| `$task.cpus` | `{threads}` |
| `$task.ext.args` / `def args = task.ext.args ?: ''` | `{config.ext_args}`, with `[config] ext_args = ""` emitted |
| `$task.ext.prefix` / `def prefix = task.ext.prefix ?: "${meta.id}"` / `${meta.id}` | `{sample}` |
| Declared input variables (`$reads`, `${reads}`) | `{input}` / `{input[N]}` by declaration position |
| `versions.yml` output | Skipped (the engine records versions separately) |
| Workflow wiring | Call, pipe, channel-variable, upstream-output, and upstream-emit forms (table below) |

**Hard errors (no output written):**

- `include` / `includeConfig` (the include graph is not followed; concatenate
  the files or import each module).
- Dynamic `cpus`/`memory`/`time`/`container`/`conda`, `errorStrategy
  'ignore'|'finish'`, `maxForks`, `cache`, `storeDir`, `beforeScript`,
  `afterScript`, `resourceLimits`, `machineType`, `accelerator`,
  `clusterOptions`, `penv`, `exec:`, and unknown process directives.
- `stdin` and `env(...)` inputs.
- A bare output glob (`path("*.bam")`): the produced filename is unknown, and
  guessing would mistranslate the pipeline. Use an input-anchored expression
  (`${reads}.bam`, `${meta.id}.bam`) or a concrete filename.
- Indexed input references (`${reads[0]}`, `$reads[0]`): oxo-flow exposes
  whole inputs, not per-file tuple indexing. Split the channel or hand-port.
- Unresolved interpolations (`${params.x}`, unknown `meta.*`, `task.ext.*`
  other than args/prefix, `Channel.*` in a script, project/runtime paths).
- A single-quoted script that references a declared input variable: Nextflow
  does not interpolate single-quoted strings, so mapping the variable would
  change the command.
- Fan-in and mixed outputs: a wildcard input that appears in **no** output of
  the rule (e.g. `expand("quant/{sample}.sf", …)` feeding a constant
  `results/report.txt`, or `rules.<name>.output` into a constant output), or a
  wildcard fan-out whose output set mixes wildcard and constant paths (e.g.
  `out/{sample}.bam` plus `reports/summary.txt`). Every instance would write
  the constant output, and a wildcard input with no matching output has no
  fan-out source. Use the engine's `expand_inputs` fan-in construct
  (workflow-format reference) or hand-port the rule.
- A process declared with `path` inputs but never invoked in a `workflow {}`
  block (the input source is unknown).
- A process invoked more than once in the workflow block.
- Input globs with more than one `*` or character classes, and multi-output
  `PROC.out` selections without `.out.<emit>`.

### Snakemake

| Construct | Behavior |
|---|---|
| `rule NAME:` | One rule per rule block; duplicate names are errors |
| `input:` / `output:` | Quoted literal patterns; fan-OUT `expand("pattern/{wildcard}", …)` where the rule's output carries the same wildcard; `rules.<name>.output` (single-output rules only) |
| `temp(…)` / `protected(…)` / `ancient(…)` | `temporary` + `temp_output`, `protected_output`, `ancient` |
| `touch(…)` | Treated as a plain output with a warning (the engine verifies declared outputs exist) |
| `threads:` / `priority:` / `retries:` | Rule fields |
| `resources: mem_mb, mem_gb, time/runtime, gpu, disk_mb` | `resources` (exact MB; other resource keys are errors). Snakemake `runtime`/`time` is an integer number of **seconds** (a Python int literal: `120`, `+120`, `1_000`), so it imports as a duration: `runtime=120` → `time_limit = "120s"`; a non-integer value (`-5`, `1.5`, `2h`) is a named resource error |
| `conda:` / `container:` / `singularity:` / `envmodules:` | `environment`; container wins over conda (warning); combining `envmodules` with conda/container is an error |
| `log:` / `benchmark:` | Rule `log` / `benchmark` fields; `{log}` / `{benchmark}` placeholders are translated |
| `envvars:` | `envvars` — only explicit `NAME: <value>` assignments; names-only `envvars:` is an out-of-subset error (see below) |
| `localrules:` / global `wildcard_constraints:` | Rule flags / `[wildcard_constraints]` |
| `shell:` | Single-line and triple-quoted bodies |
| `{input}` / `{input.name}` / `{output.name}` / `{wildcards.X}` / `{threads}` | Engine placeholders (`{input[N]}` by declared position) |
| `rule all` (target-only sink) | Dropped with a warning; an oxo-flow rule with no command would be rejected by `validate` |

**Hard errors (no output written):** `params:`, `run:`, `script:`, `notebook:`,
per-rule `wildcard_constraints:`, `shadow:`, `group:`, `default_target:`,
`handlers:`, `include:`, `subworkflow`, `module`, `use rule`, `configfile:`,
`ruleorder:`, `onsuccess:`, `onerror:`, `directory(...)`, lambda/config/params/
checkpoints-based dynamic input/output, names-only `envvars:` (bare names are
an ambient existence assertion with no value; oxo-flow has no per-rule
ambient passthrough — declare `NAME: <value>` explicitly, or list the name in
`OXO_FLOW_ENV_PASSTHROUGH` on the oxo-flow side), escaped `{{...}}` shell
literals that collapse into an engine placeholder token (`{{input}}`,
`{{params.x}}`, `{{log}}`, …) or a wildcard name declared by the imported
workflow's input/output patterns (`{{unit}}` when a pattern contains
`{unit}`) — oxo-flow has no brace-escape mechanism, so the literal cannot be
preserved), unknown directives, unknown
resource keys, duplicate rule names, fan-in/mixed outputs (a wildcard input
with no matching output wildcard, or wildcard inputs alongside a constant
output that every instance would overwrite — use `expand_inputs` or
hand-port), and `{params.*}` / `{resources.*}` / `{rule}` /
`{checkpoints.*}` placeholders in `shell:`.

For a fan-out `expand(pattern, key=[...])`, the explicit value list is **not
materialized**: the pattern is imported, but the wildcard domain must be
declared with `sample_pattern`, `[[sample_groups]]`, `[[pairs]]`, or
`[[values]]` before running.

A Snakemake `shell:` body is a Python format string, so doubled braces are
escapes that collapse before the shell runs: `{{`/`}}` import as literal
`{`/`}` (e.g. awk `BEGIN{{n=0}}` becomes `BEGIN{n=0}` and `{{n++}}` becomes
`{n++}`), while single-brace Snakemake placeholders still become engine
placeholders. `{{{input}}}` becomes a literal `{`, the engine `{input}`
placeholder, and a literal `}`, because the outer escapes do not form a
token. An escaped literal that DOES collapse into an engine placeholder
token (`{{input}}`, `{{output}}`, `{{params.x}}`, `{{config.k}}`,
`{{values.v}}`, `{{meta.c}}`, `{{log}}`, `{{memory}}`, `{{chunks}}`, and
the other engine-recognized forms) **or** into any wildcard name declared by
the imported workflow's input/output patterns (`{{unit}}` when some pattern
contains `{unit}`; the check is workflow-wide and conservative across
rules) is a **hard error**: oxo-flow has no brace-escape mechanism, so the
engine would substitute the collapsed text at render time (or fail the
strict placeholders gate), and the imported workflow would not run the
source command. Rewrite the shell so the escaped braces do not spell an
engine placeholder or a declared wildcard name, or hand-port the rule.
Brace text the importer does not recognize
(bash `${VAR}`, brace expansion, awk `{print $1}`) passes through
unchanged, as does a single unmatched `}`.

The wildcard half of that check can only see names the imported patterns
declare. A binding name introduced **after** import by hand — adding a
`[[sample_groups]]` metadata column, a `[[values]]` table, or a new
wildcard in an edited pattern — cannot be seen at import time; if such a
name matches a collapsed `{{...}}` literal in a shell, the renderer can
still substitute it. Avoid introducing new binding names that collide with
literal brace text in imported shells.

## Nextflow wiring forms

The importer resolves a process's input channels, in the order the process
declares them, from exactly these forms:

| Form | Example | Result |
|---|---|---|
| Call, direct source | `COUNT(Channel.fromPath("data/*.txt"))` | input `data/{sample}.txt` + `sample_pattern` |
| Call, channel variable | `reads = Channel.fromPath("data/*.txt")` then `COUNT(reads)` | same as above |
| Pipe, direct source | `Channel.fromPath("data/*.txt") \| COUNT` | same as above |
| Pipe, channel variable | `reads \| COUNT` | same as above |
| Upstream output | `ALIGN(TRIM.out)` | input = TRIM's single output pattern; adds `depends_on = ["trim"]` |
| Upstream emit | `ALIGN(TRIM.out.bam)` | input = TRIM's `emit: bam` output pattern; adds the edge |
| Upstream-output pipe | `TRIM.out.bam \| ALIGN` | same as `TRIM.out.bam` above |

Wiring is positional: argument *i* feeds the process's *i*-th declared `path`
input, and the argument count must match the declaration count. Any other
wiring expression aborts the import with the construct named.

## After importing

The import warnings are the migration checklist. Always run the static gates
in order:

```bash
oxo-flow validate pipeline.oxoflow
oxo-flow lint pipeline.oxoflow
oxo-flow dry-run pipeline.oxoflow
```

`validate` checks the workflow contract and BioTypes, `lint` reports best
practices, and `dry-run` previews the resolved commands and missing inputs.
None of them executes a tool or proves scientific equivalence — see
[Migrating from Nextflow or Snakemake](../how-to/migrate-from-nextflow-snakemake.md)
for the full checklist.

When `--from` is omitted, `oxo-flow import` auto-detects the source format. A
file named `CITATION.cff`, any `*.cff` file, or content containing a
`cff-version:` line is treated as CFF; otherwise the format is detected from
the file extension (`.nf` for Nextflow, `Snakefile` or `.smk` for Snakemake) or
through content inspection.

## Options

| Option | Description |
|--------|-------------|
| `<SOURCE>` | Path to the Nextflow (`.nf`), Snakemake (`Snakefile`, `.smk`), or `CITATION.cff` source file |
| `--from <FORMAT>` | Explicit source format: `nextflow`/`nf`, `snakemake`/`smk`, or `cff`/`citation-cff` (auto-detected if omitted) |
| `--into <WORKFLOW>` | Update the imported `[citation]` table in place in an existing `.oxoflow` workflow, preserving all other content (CFF import only) |
| `-o, --output <OUTPUT>` | Output `.oxoflow` file (prints to stdout if omitted). Existing files are never overwritten |
| `--json` | Emit one machine-readable JSON document on stdout (see [JSON output](#json-output)) instead of raw TOML |

## Measured execution equivalence (real-world corpus)

`scripts/import-execution-equivalence.sh` runs each supported fixture's
SOURCE engine and the IMPORTED `.oxoflow` workflow on identical planted inputs
and compares the complete produced-artifact path→SHA-256 map (planted inputs,
workflow seeds, and engine metadata are excluded). When the imported workflow
declares literal outputs, each must also be present in both arms, and a
fixture whose `execution` block pins a container must import to that same
container (scheme-insensitive); otherwise the fixture is SKIPPED. A fixture is
MATCHED only when **both** arms genuinely execute and produce artifacts; a
missing runtime, missing environment backend, or non-zero exit is SKIPPED with
the reason — never MATCHED. Two executed arms that write nothing are an
explicit NO_ARTIFACTS verdict.

As of 2026-11-27, two real-world fixtures execute on both arms and match:

- an nf-core `samtools/faidx` module (upstream commit cited in the fixture),
  run as Nextflow `-with-docker` versus imported; and
- a community Snakemake tutorial `index_reference` rule, run with
  `--use-singularity` versus imported.

Both arms used the pinned `htslib_samtools:1.25` image and produced a
byte-identical `.fai` (SHA-256 `696683592f087bb9aa2bf8cb2b9bd85df1b482c809c3770d86c9450d629d6cfe`).
The measured tally over the eight supported fixtures was executed 2 /
matched 2 / drifted 0 / skipped 6; every skip is explained in the report
(missing backends, one non-DSL2 source, one imported arm without a planted
BAM), and no skip is counted as a match. See
[`import-execution-realworld-2026-11-27.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/import-execution-realworld-2026-11-27.md).

```bash
# source vs imported on identical inputs (engine binaries must be on PATH)
scripts/import-execution-equivalence.sh --bin ./target/debug/oxo-flow
# falsifiable: exit non-zero only if an executed fixture drifted
scripts/import-execution-equivalence.sh --strict --bin ./target/debug/oxo-flow
# non-vacuity gate: exit 3 when NO fixture executed (all SKIPPED), so an
# all-skipped report cannot be mistaken for a pass
scripts/import-execution-equivalence.sh --require-executed --bin ./target/debug/oxo-flow
# both gates: runs must have happened AND no executed fixture may drift
scripts/import-execution-equivalence.sh --strict --require-executed --bin ./target/debug/oxo-flow
```

`--strict` and `--require-executed` are independent: `--strict` fails on
**drift** (exit 1) only for fixtures that actually executed — an all-SKIPPED
run under `--strict` still exits 0 — while `--require-executed` fails on
**vacuity** (exit 3) when every fixture was SKIPPED because no runtime or
backend was present. Passing both demands that runs happened *and* that
nothing drifted. The default remains report-only.
With `--require-executed`, a harness that did not produce a completed report
(any runner status other than 0, 1, or 3) is surfaced instead of being
swallowed by report-only mode; usage errors (including a missing `--bin`
value) exit 2.

## Examples

Transpile a Nextflow pipeline and print to stdout:

```bash
oxo-flow import main.nf
```

Transpile a Snakemake pipeline to a file:

```bash
oxo-flow import Snakefile -o workflow.oxoflow
```

Transpile with an explicit format:

```bash
oxo-flow import custom_pipeline.txt --from nextflow -o pipeline.oxoflow
```

Emit a machine-readable translation verdict instead of raw TOML:

```bash
oxo-flow import Snakefile --json
```

Import a `CITATION.cff` into an existing workflow:

```bash
oxo-flow import CITATION.cff --into workflow.oxoflow -o updated.oxoflow
```

## JSON output

`--json` emits one JSON document on stdout describing the translation, so CI and
tooling can assert what was accepted and what was lost without parsing colored
stderr. The colored human warnings and the raw TOML echo are suppressed — stdout
stays a single JSON document. The exit code is unchanged (a translation warning
is a report, not a failure). With `-o`, the file is still written and the
document is still emitted.

| Field | Description |
|-------|-------------|
| `tool` | Always `"oxo-flow import"` |
| `source` | The source path that was transpiled |
| `format` | Detected or requested source format: `nextflow`, `snakemake`, or `cff` |
| `accepted` | `true` when no translation warnings were produced; `false` when a source construct was not mapped faithfully (including unmapped CFF fields or a non-default CFF `message`) |
| `warnings` | Ordered array of `{ "message": "..." }` objects, one per translation loss (empty when `accepted` is `true`) |
| `toml` | The generated oxo-flow TOML workflow |

```json
{
  "tool": "oxo-flow import",
  "source": "Snakefile",
  "format": "snakemake",
  "accepted": false,
  "warnings": [
    {
      "message": "line 7: `benchmark:` becomes a declared path, but oxo-flow does not auto-populate benchmark files — the rule's command must write it"
    }
  ],
  "toml": "[workflow]\nname = \"bwa_mem_pipeline\"\n..."
}
```

> **Next:** [Migrating a whole pipeline from Nextflow or Snakemake](../how-to/migrate-from-nextflow-snakemake.md)
