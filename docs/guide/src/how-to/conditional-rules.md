# Conditional Rule Execution with `when`

This guide explains how to use the `when` field to skip rules based on configuration values.

## Problem

A single pipeline often needs to adapt to different inputs: WGS vs. WES sequencing modes, optional annotation steps, or analysis paths that depend on coverage thresholds.  Without conditional syntax, you either ship multiple pipeline files or rely on shell-level `if` statements that obscure the workflow structure.

## Solution: `when` expressions

Add a `when` field to any rule.  The expression is evaluated against your `[config]` section at execution time.  When `when` evaluates to `false`, the rule is **not removed from the DAG** — it stays in the graph but is **skipped at execution time** (reported as `Skipped` in the run output), so its outputs are not produced.

```toml
[[rules]]
name  = "fastqc"
when  = "config.run_qc"
input = ["raw/sample_R1.fq.gz"]
output = ["qc/sample_fastqc.html"]
shell = "fastqc {input[0]} -o qc/"
```

## Expression Syntax

### Simple truthiness

```toml
when = "config.run_qc"        # true if truthy: boolean true, non-zero number, or non-empty string other than "false"/"0"
when = "!config.skip_step"    # true if skip_step is falsy
```

### Comparisons

```toml
when = 'config.mode == "WGS"'          # string equality
when = 'config.mode != "WES"'          # string inequality
when = "config.min_coverage >= 20"     # numeric (>=, >, <=, <)
when = "config.threads == 8"           # numeric equality
```

### Boolean equality

```toml
when = "config.run_annotation == true"
when = "config.dry_run == false"
```

### File existence

```toml
when = 'file_exists("panel_of_controls.vcf.gz")'
```

Relative paths resolve against the **workflow root** (the workflow file's
directory) — the same root every other engine path uses — so the gate reads
the same no matter which directory you launch `oxo-flow` from. Absolute
paths pass through unchanged.

### Data-dependent gates (runtime functions)

`when` can also inspect files produced earlier in the same run — the gate
becomes data-dependent. Seven read-only functions are
available in `when` strings:

| Function | Reads | Returns |
|---|---|---|
| `len(value)` | config/wildcard value or quoted string literal | item count, character count, or key count |
| `reads_count(path)` | FASTQ (plain or `.gz`) | record count (lines ÷ 4, truncated) |
| `wc_lines(path)` | any text file (plain or `.gz`) | line count of the decompressed content |
| `file_size(path)` | any file | size in bytes |
| `regex_extract(path, pattern, group?)` | any text file | number parsed from the first regex match, an integer or a decimal such as `92.7` (group defaults to 0 = whole match; the captured text must be a number) |
| `json_value(path, field)` | a JSON file (plain or `.gz`) | the number at `field`, with a slash between the levels: `auc`, `summary/after_filtering/total_reads`, `samples/0/depth` ([details](../reference/workflow-format.md#data-dependent-when-gates)) |
| `file_exists(path)` | — | truth probe — `true` only when the path exists (don't write `== 1`) |

```toml
[[rules]]
name  = "downsample_qc"
when  = "reads_count('trimmed/{sample}.fq.gz') > config.min_reads"
input = ["trimmed/{sample}.fq.gz"]
output = ["qc/downsample_report.txt"]
shell = "seqkit stats {input[0]} > {output[0]}"
```

**Phase semantics.** The file is resolved against the run workdir (absolute
paths pass through; `{sample}` and other wildcards expand from the
instance context). Because a gate may reference a file its producer has
not written yet, the two phases behave differently:

- **Planning** (`oxo-flow dry-run`, DAG build): a runtime-function atom
  whose file is missing — or whose file is an output of this run but
  still holds a previous run's stale value — makes the whole gate defer:
  it evaluates to `true` and the rule stays in the plan to be judged
  again at execution time. The defer propagates through `!`, `&&`, `||`
  and parentheses (three-valued logic), so a negated or chained gate is
  never pruned at plan time just because its file is not ready.
- **Execution**: a missing or unreadable file makes the condition
  evaluate to `false` (fail-closed) — a gate that cannot count what it
  was asked to count does not run the rule.
- **Cluster dispatch (`run --profile`):** the same execution-time check runs
  on the submit host when a rule's declared dependencies have settled and the
  rule is about to be submitted (issue #1627). A runtime-false gate is recorded
  as `Skipped` (`condition evaluated to false`) without creating a scheduler
  job, and its dependents are released exactly as in a local run. A panicked
  evaluator is recorded `Failed` (exit `-1`, no `when` verdict) and keeps its
  dependents blocked; an interrupted evaluation is recorded `Cancelled` and
  counts as a failed rule for the run outcome. A required failure or
  cancellation follows the fail-fast contract (dispatch halts and in-flight
  jobs are cancelled unless `--keep-going`), ending through the same
  required-failure halt error a settled required failure produces when rules
  remain unrun. Plan-time
  pruning still applies first, so a rule whose gate is already false at
  planning is never dispatched. Declare the producer as an upstream dependency
  (an input/output edge or `depends_on`) so the re-check runs after it
  finishes.

Verdicts are recorded in the checkpoint's `when_verdicts` map; when a
threshold like `config.min_reads` changes between runs, only instances
whose recorded verdict actually flipped are invalidated (see "Resume &
checkpoints"). A when-false verdict also removes the rule from the
checkpoint's `failed_rules` set — a gated-off rule is never counted as a
failure, and `oxo-flow status` reports such rules under **Skipped (when
condition false)** (`skipped_by_when` in `--json`), never as ✗ Failed.

**Scope limits.** These functions are intentionally restricted to pure
file reads — no shell, no globbing beyond `{wildcard}` expansion, and
`reads_count` assumes 4-line FASTQ records (BAM/CRAM input is out of
scope for now — it needs a BGZF parser, not line arithmetic). Only
`when` strings may call them; `shell`, `input`,
and `output` still cannot read the filesystem at plan time.

### Wildcard-scoped conditions (`wildcard.<key>`)

Conditions can reference the per-instance expansion context through the
`wildcard.` prefix — the same values that drive `{pair_id}`, `{experiment}`,
`{control}`, `{sample}`, `{group}`, `[[values]]` table names, and a rule's
own `scatter.variable` fan-out:

```toml
when = "wildcard.control != ''"     # only pairs with a control sample
when = "wildcard.control == ''"     # tumor-only pairs
when = "wildcard.group == 'case' && config.min_coverage >= 20"
when = "wildcard.chr == 'chr1'"     # scatter variable (scatter.variable = "chr")
```

How non-matching instances are handled depends on the fan-out kind:

- **Pairs / sample groups / `[[values]]`** — evaluated per expansion combo at
  DAG build time; a non-matching instance never enters the DAG
  (snakemake-style per-sample morphing), rather than being planned and
  skipped at execution. A rule whose pair/group scope is expressed only in
  `when` (no `{pair_id}`/`{sample}` in its paths) still fans out per combo.
- **Scatter (`scatter.variable`)** — the scatter variable is bound after the
  pair/group/value pass, so a `wildcard.<scatter_var>` predicate is deferred
  during that filtering and evaluated once per scatter instance at plan time
  and execution. Non-matching scatter instances stay in the DAG and report
  `skip-when-condition` / are skipped at execution instead of being dropped at
  expansion. This applies to pure-scatter rules and to rules that also fan
  out by pairs, sample groups, or `[[values]]`. Use the dotted
  `wildcard.<scatter_var>` form in `when` (not `{<scatter_var>}`).

Notes:

- `control`/`normal`/`tumor` are always present — a pair without a control
  expands them to the empty string, so `wildcard.control != ''` exactly
  separates paired from tumor-only pairs.
- Optional wildcards (`experiment_type`, `tumor_type`) expand to the empty
  string when unset.
- `config.` conditions keep the execution-time flow (planned, then skipped
  when false); the two scopes compose with `&&`.
- `{config.<key>}` and `{wildcard.<key>}` are accepted as `when` operands
  (the evaluator normalizes them to their bare `config.<key>` /
  `wildcard.<key>` forms). In `input_groups` rules, bare `{sample}`-style
  instance placeholders in `when` are baked per instance as quoted literals
  (or `true`/`false` in truthiness positions) before evaluation; in
  pair/group/`[[values]]` fan-out use `wildcard.<key>` or
  `{wildcard.<key>}`.
- Unbound wildcard comparisons evaluate false; `oxo-flow lint` flags a
  `when` referencing a key no pair/group, `[[values]]`, or scatter variable
  can bind as **W027**.

**Runtime file probes and runtime readers in per-instance conditions (`W047`).** A per-instance
condition that mixes a `wildcard.<key>` (or `{meta.<column>}`) predicate with
a runtime file atom such as `file_exists('results/reference/.long_contig.flag')`
or a runtime reader (`wc_lines`, `reads_count`, `file_size`, `regex_extract`,
`json_value`) is still decided at DAG build time for pair/group/`[[values]]` fan-out (the
`wildcard.`/`{meta.}` rule). On a
fresh workdir the flag a producer rule writes during the run does not exist
yet, so the plan-time verdict is false and that instance never enters the
plan. A later producer cannot re-admit a dropped instance — the
complementary `!file_exists(...)` twin may be planned and then skip at
runtime once the flag exists, leaving no output. `dry-run` and `run` therefore
emit **W047** naming the rule, the referenced `wildcard.<key>` /
`{meta.<column>}` context and values (`wildcard_context` / `meta_context`
in the structured record), the authored condition, the expanded concrete
missing path(s), and any producing rule; the same structured warning appears
under `plan_warnings` in `--json`. Workarounds: ensure the positive
missing path exists before planning (e.g. `touch results/reference/.long_contig.flag`),
arrange inputs so it exists when the plan is built, or replace the runtime
file term with a plan-time predicate (`config.*`, `wildcard.*`, `{meta.*}`).
Ordinary plan-time pruning for a non-matching wildcard or config flag stays
silent — W047 fires only when an undecidable runtime file atom actually
caused the drop. A rule's own `scatter.variable` is bound after that
filtering, so scatter instances are evaluated at plan time and execution
instead: non-matching instances skip rather than drop, and a missing runtime
file defers at plan time.

Polarity and attribution shape the remediation: only positively-polarity,
non-pending missing targets are offered for pre-creation. A missing target
under `!file_exists(...)` is already satisfied by its absence and is never
reported or offered for pre-creation (pre-creating it would close the
gate); a drop depending on both `!file_exists('a.flag')` and
`file_exists('b.flag')` names only `b.flag`. Runtime-reader paths are
recorded after wildcard expansion (`counts/S1.txt`, never
`counts/{sample}.txt`). Pending outputs and `produced_by` match CONCRETE
instantiated output paths expanded over the workflow's domain values
(sample groups, pairs, `[[values]]`, scatter) — never raw templates: with a
single sample `S1`, a producer declaring `out/{sample}.txt` produces
`out/S1.txt`, so stale or missing `out/summary.txt` is ordinary (not
pending) and is not attributed to the producer. A stale pending output
(exists on disk and is a concrete output of this run) is reported even under
a negated runtime reader such as
`!(wc_lines('counts.txt') > 100)`; pending-output paths use non-pre-create
wording (`pending output path(s) not yet regenerated`, explaining that a
producer regenerates them during the run), whereas a missing negated
`file_exists` or missing non-pending reader stays unreported. A runtime
`output_pattern` consumer instantiated mid-run uses the same warning with
runtime-phase wording (`during runtime output_pattern instantiation`), and
`run --json` carries it even though it was recorded after planning.

**Scope and emission notes.** W047 is produced only while a per-instance
`when` is evaluated during wildcard or runtime `output_pattern` expansion.
A non-wildcard rule-level `when` is not filtered from the plan (it has no
per-instance expansion), so it is evaluated at execution time, is never
dropped from the plan, and does not emit W047. The core emits the warning
with `tracing::warn!`, so any command that expands wildcards (`validate`,
`lint`, `touch`, `dry-run --samples`, ...) may print the W047 line once per
process; repeated expansions of the same warning are deduplicated, and the
structured `plan_warnings` JSON key is surfaced by `dry-run --json` and
`run --json`. Rule-level pending detection (for a non-instanced condition
such as `when = "wc_lines('out/S1.txt') > 100"`) also uses concrete
instance outputs, so an uninstantiated name matching a raw wildcard template
is not falsely deferred. Each expansion keeps at most 100 distinct warnings
and suppresses exact duplicates.

```toml
[workflow]
# samplesheet.csv: one row with Normal fastqs, one without
pairs_file = "samplesheet.csv"

[[rules]]
name   = "paired_mapping"
when   = "wildcard.control != ''"
input  = ["reads/{pair_id}.fq.gz"]
output = ["bam/{pair_id}.paired.bam"]
shell  = "mapper --paired {input[0]} -o {output[0]}"

[[rules]]
name   = "tumor_only_mapping"
when   = "wildcard.control == ''"
input  = ["reads/{pair_id}.fq.gz"]
output = ["bam/{pair_id}.tumor_only.bam"]
shell  = "mapper --tumor-only {input[0]} -o {output[0]}"
```

### Length checks (`len(...)`)

```toml
when = "len(config.gene_sets) > 0"   # list is non-empty
when = "len(config.samples) >= 2"    # at least two samples
when = "len(config.gene_sets)"       # truthy shorthand for len > 0
when = "len('a.txt') > 1"            # quoted literal: 5 characters
```

`len()` counts array items, string characters, or table keys. A missing
config key has length 0, so `len(config.x) == 0` covers both an empty list
and an undefined key. Note that a bare `config.gene_sets` is **true even
for an empty array** (the value exists) — use `len(...) > 0` when emptiness
must gate the rule. Quoted string literals count their characters; unquoted
path-like terms are not implicit file reads (use `file_size`, `wc_lines`, or
`reads_count` for file data).

The comparison threshold can be a number (whole or decimal, bare or quoted),
a numeric `config.<key>` value, or a per-instance `wildcard.<key>` /
`{meta.<column>}` value. A non-numeric threshold (for example `'few'`) fails
closed and is flagged by `lint` as W029; it does not abort the run — the rule
is simply skipped like any other false `when`. The same threshold forms apply
to `regex_extract(...)`, `json_value(...)`, `reads_count(...)`,
`wc_lines(...)`, and `file_size(...)`.

### Logical operators

```toml
when = "config.run_qc && config.min_coverage >= 20"
when = 'config.mode == "WGS" || config.mode == "WES"'
when = '(config.run_annotation && config.min_coverage >= 20) || config.force_annotate'
```

Parentheses, `&&`, and `||` inside single- or double-quoted string arguments are data, not expression syntax. A regex pattern in `regex_extract(...)` can use capture groups and escaped literal parentheses (`\(`, `\)`) inside grouping without confusing the parser — for example `(config.platform == 'illumina' && regex_extract('x.flagstat', '^(\d+) \+ \d+ mapped \(', 1) > config.min_mapped) || ...` groups as written (in a TOML basic-string `when`, double the backslashes as usual), so the `\x28` workaround is unnecessary.

## Practical Example

```toml
[config]
sequencing_mode = "WGS"
run_qc          = true
min_coverage    = 35
target_bed      = ""

[[rules]]
name = "align"
# No `when` — always runs
input = ["raw/sample_R1.fq.gz"]
output = ["aligned/sample.bam"]
shell = "bwa mem ref.fa {input[0]} > {output[0]}"

[[rules]]
name  = "fastqc"
when  = "config.run_qc"
input = ["raw/sample_R1.fq.gz"]
output = ["qc/fastqc.html"]
shell = "fastqc {input[0]} -o qc/"

[[rules]]
name   = "wgs_coverage"
when   = 'config.sequencing_mode == "WGS"'
input  = ["aligned/sample.bam"]
output = ["qc/sample.mosdepth.summary.txt"]
shell  = "mosdepth qc/sample aligned/sample.bam"

[[rules]]
name   = "wes_coverage"
when   = 'config.sequencing_mode == "WES" && config.target_bed != ""'
input  = ["aligned/sample.bam"]
output = ["qc/sample.mosdepth.summary.txt"]
shell  = "mosdepth --by {config.target_bed} qc/sample aligned/sample.bam"

[[rules]]
name  = "annotate"
when  = "config.run_qc && config.min_coverage >= 20"
input = ["variants/sample.vcf.gz"]
output = ["annotated/sample.vcf.gz"]
shell = "vep --input_file {input[0]} --output_file {output[0]}"
```

With `sequencing_mode = "WGS"` and `run_qc = true` and `min_coverage = 35`:

- `align` — runs
- `fastqc` — runs (`run_qc` is true)
- `wgs_coverage` — runs (`sequencing_mode == "WGS"`)
- `wes_coverage` — **skipped** (`sequencing_mode != "WES"`)
- `annotate` — runs (`run_qc && min_coverage >= 20`)

## Checking Which Rules Will Run

Use `oxo-flow dry-run` to preview the execution plan:

```bash
oxo-flow dry-run my-pipeline.oxoflow
```

Note that dry-run **does** evaluate `when` conditions: rules whose condition
is false appear in the plan marked `[skip: when condition false]`, and the
summary counts them under `will skip`. At execution time the same rules are
skipped and reported as `Skipped` in the run output.

## Full Example

See [`examples/gallery/11_conditional_workflow.oxoflow`](https://github.com/Traitome/oxo-flow/blob/main/examples/gallery/11_conditional_workflow.oxoflow) for a complete WGS/WES adaptive pipeline that demonstrates most `when` expression types (truthiness, string comparisons, `&&`, `>=`).
