# Workflow Format

The `.oxoflow` file format is oxo-flow's TOML-based workflow definition language. This page provides the complete specification, design philosophy, and syntax rules.

---

## Design Principles

The `.oxoflow` format is built on four core principles:

1.  **Declarative over Imperative** — Define *what* should happen (inputs, outputs, tools), not *how* to orchestrate it. The engine handles the execution logic.
2.  **Explicit is better than Implicit** — Every dependency and environment should be clearly visible. No hidden global state.
3.  **Composition over Inheritance** — Reuse logic through modular `include` directives and rule templates rather than complex inheritance hierarchies.
4.  **Traceability by Default** — The format structure directly supports generating provenance and audit trails (workflow checksums, per-rule input manifests, output hashes).

---

## TOML Primer

oxo-flow uses the **TOML (Tom's Obvious, Minimal Language)** format. If you are new to TOML, here are the three essential concepts used in `.oxoflow` files:

1.  **Key-Value Pairs**: `key = "value"`. Strings must be in quotes.
2.  **Tables**: `[name]` defines a section (an object/map).
3.  **Arrays of Tables**: `[[name]]` defines a list of sections. In oxo-flow, rules are defined using double brackets because a workflow contains multiple rules.

For more details, see the [Official TOML Specification](https://toml.io/).

---

## File Extension

Workflow files must use the `.oxoflow` extension (e.g., `qc_pipeline.oxoflow`).

---

## Top-level Structure

```toml
reference_dir = "..."   # Optional: base directory for auto-derived reference paths
[workflow]          # Required: metadata
[config]            # Optional: user variables (plain or declarative form)
[defaults]          # Optional: rule defaults
[report]            # Optional: report configuration
[[include]]         # Optional: include external workflow files
[[references]]      # Optional: auto-built indexes and reference data
[[rules]]           # Required: one or more rules
[types.*]           # Optional: biological type contracts referenced by rules
[[pairs]]           # Optional: experiment-control pairs
[[sample_groups]]   # Optional: multi-sample groups
[[values]]          # Optional: named value lists for parameter wildcards
[metadata]          # Optional: per-sample metadata columns ({meta.<column>})
[workflow.metadata_schema] # Optional: validated contract for the metadata table (META-*)
[resource_budget]   # Optional: resource caps (max_jobs clamps concurrency; max_threads/max_memory cap both local runs and cluster submissions; max_cost stops new dispatch at a spend cap)
[env_groups]        # Optional: named reusable environment specs
[resource_groups]   # Optional: shared resource pools (API limits, DB connections)
[wildcard_constraints] # Optional: regex patterns to constrain wildcard values
[cluster]           # Optional: HPC cluster profile (SLURM, PBS, SGE, LSF, k8s, AWS/GCP/Tencent Batch)
[[reference_db]]    # Optional: tracked reference database versions
[citation]          # Optional: citation metadata (DOI, authors, etc.)
[ai]                # Optional: AI companion settings (provider, model, skills activation — see the AI CLI reference)
[plugins]           # Optional: plugin configuration (parsed but not executed in v0.38.1; see Plugin System)
[webhook]           # Optional: workflow-level webhook notifications
[engine]            # Optional: disk-pressure guard + scratch routing + protected data trees + placeholder gate
```

`reference_dir` is a bare top-level key, so it must appear before the first
`[table]` header; it is also accepted inside `[config]`. See
[Auto-Derivation from `reference_dir`](#auto-derivation-from-reference_dir).

---

## `[[include]]` — Modular Workflow Composition

Include external workflow files to enable modular, reusable workflow design:

```toml
[[include]]
path = "common/qc.oxoflow"
namespace = "qc"

[[include]]
path = "align.oxoflow"
```

| Field | Type | Required | Description |
|---|---|---|---|
| `path` | String | **Yes** | Path to the included `.oxoflow` file |
| `namespace` | String | No | Optional namespace prefix for included rule names |

Use a local path or a `repo` + `ref` pinned include. Raw `http://` and `https://`
URLs in `path` are rejected without making a network request; mutable remote
content would bypass both module pinning and the engine's network safety
boundary.

Local path endpoints are **fail-closed**:

- An include that declares `repo` but omits `ref` is refused ("pin the module
  version") — an unpinned module is mutable content, the same hazard as a raw
  URL.
- A local `path` is canonicalized and required to stay inside the workflow
  root (the directory containing the workflow — the include base of the host
  file, not the including module's own subdirectory). `..` segments, absolute
  paths, and symlinks that point outside that directory are refused. A
  legitimate in-tree nested `../` include is still accepted; only an alias
  that escapes the whole workflow root is refused. A module file cannot
  silently read a sibling tree (or the host's secrets) through a path alias.
- The same containment governs `repo` + `path` includes: the resolved
  repository-relative `path` is canonicalized and required to stay inside the
  pinned module cache checkout, so a `..` (or absolute) alias cannot read a
  file outside the module cache.
- A self-including or mutually-including cycle is refused at the include depth
  cap with a "circular includes" error.

### Namespace Behavior

When a `namespace` is specified:

1. All rule names from the included file are prefixed: `namespace::rule_name`
2. Internal `depends_on` references within the included file are automatically prefixed
3. External `depends_on` references (to rules outside the included file) remain unchanged

**Example:**

```toml
# qc.oxoflow
[[rules]]
name = "fastqc"
input = ["{sample}.fastq.gz"]
output = ["qc/{sample}_fastqc.html"]
shell = "fastqc {input}"

[[rules]]
name = "trim"
input = ["{sample}.fastq.gz"]
output = ["trimmed/{sample}.fastq.gz"]
depends_on = ["fastqc"]  # Internal reference - will become "qc::fastqc"
shell = "fastp {input} -o {output}"
```

```toml
# main.oxoflow
[[include]]
path = "qc.oxoflow"
namespace = "qc"

[[rules]]
name = "align"
input = ["trimmed/{sample}.fastq.gz"]
depends_on = ["qc::trim"]  # Reference to included rule with namespace
shell = "bwa mem ref.fa {input} > aligned/{sample}.bam"
```

Resulting rules: `qc::fastqc`, `qc::trim`, `align`

### Interface Contracts

An `[[include]]` may declare a typed interface — what the host must wire
in, what the module exposes, and config defaults it reads.
All checks run at **validation time**; execution semantics are unchanged,
and includes without a contract behave exactly as before.

```toml
# qc.oxoflow
[[rules]]
name = "fastqc"
input = ["raw/{sample}.fq.gz"]      # the module's NEED
output = ["qc/{sample}_fastqc.html"]
shell = "fastqc {input} -o {output}"

[[rules]]
name = "internal"
input = ["qc/{sample}_fastqc.html"]
output = ["qc/{sample}.bin"]        # internal — not declared below
shell = "true"

# main.oxoflow
[[include]]
path = "qc.oxoflow"
namespace = "qc"
inputs  = ["raw/{sample}.fq.gz"]    # host MUST produce these
outputs = ["qc/{sample}_fastqc.html"]  # module EXPOSES these
params  = { threads = "4" }         # config defaults (host values win)

[[rules]]
name = "download"
output = ["raw/{sample}.fq.gz"]     # wires the declared input
shell = "true"
```

| Field | Type | Description |
|---|---|---|
| `inputs` | Array of String | File patterns the host must wire into the module. A concrete declared input (no `{`-wildcard) that no rule produces fails validation with the gap named; wildcarded declared inputs are not statically checkable (a `{sample}` input forms no DAG edge — the placeholder only resolves at run time) — the host is responsible for wiring them |
| `outputs` | Array of String | Files the module exposes to the host. A declared output not produced by a module rule fails validation; a host rule reading a module-internal file that is **not** declared here produces an encapsulation warning. Wildcarded host inputs are matched structurally (identical literal prefix and suffix, e.g. `qc/{sample}.tmp`), so patterns that could address the same files warn too; patterns that resolve to different literals are not statically checkable |
| `params` | Table | Defaults for config keys the module reads, filled in profile-style (`or_insert` — explicit host values win). The module's own `[config]` entries fill any remaining gaps: a module declaring `[config] trim_quality = "20"` keeps that default when included without `params`, while any host value (its own `[config]` table or `[[include]]` `params`) still wins. A key referenced but defined nowhere remains an [E005](glossary.md#diagnostic-codes) error |
| `name` | String | Module identity for partial runs (`run --module <name>`). Defaults to the included file's stem (`rules/20_germline.oxoflow` → `20_germline`), so existing composed workflows are addressable without changes |
| `repo` + `ref` | String pair | Pin the included path to a git repository at a tag/branch/commit: `repo = "https://github.com/org/oxo-flow-modules"`, `ref = "v0.38.1"`, `path = "rules/qc.oxoflow"`. Any git URL works (https/ssh/file://); github.com clones fall back to China mirrors. Checkouts are cached under `~/.cache/oxo-flow/modules/<repo>@<ref>@<hash>` (the hash disambiguates confusable repo/ref pairs; `OXO_FLOW_MODULE_CACHE` overrides the cache root) — versioned modules, reproducible composition. The checkout's resolved HEAD SHA is recorded per include in the checkpoint (`include_resolutions`) and listed in the run report's Provenance section, proving which module content a run/resume pair actually used (branch/tag pins re-fetch on every activation) |

### Sample Domain in Modules (`sample_groups` / `pairs`)

A module may declare its own `[[sample_groups]]` or `[[pairs]]` so that its
wildcarded rules (`{sample}`, `{pair_id}`, `{experiment}`, …) fan out
without the host having to re-declare them. These declarations are merged
into the host workflow at include time and behave exactly as if the host
had written them:

```toml
# rules/germline.oxoflow — module declares its own sample domain
[[sample_groups]]
name = "all"
samples = ["S1", "S2"]

[[rules]]
name = "align"
input = ["reads/{sample}_R1.fastq"]
output = ["aligned/{sample}.sam.txt"]
shell = "cat {input[0]} > {output[0]}"
```

Merge semantics:

- Identifiers (`group name`, `pair_id`) are **workflow-global** — they are
  not namespaced by the module. Two modules that both need a group named
  `all` share it, exactly as two host-side sections would.
- **Identical duplicate declarations** (same identifier, same content)
  collapse into one with a warning naming the group/pair — the same
  cross-source semantics as duplicate host-side declarations.
- **Conflicting declarations** (same identifier, different content) fail
  with a config error naming both sides, because fan-out would produce
  colliding task/output paths.
- A module's `sample_pattern` in `[workflow]` is **ignored** (warning):
  sample_pattern is a filesystem scan relative to the workflow root, which
  is meaningless from a module file — and flatly wrong for repo-cached
  includes. Declare it in the host `[workflow]` section instead; the
  discovered samples are visible to every module rule.

---

## `[workflow]` — Metadata

```toml
[workflow]
name = "my-pipeline"
version = "1.0.0"
description = "A short description"
author = "Your Name"
```

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `name` | String | **Yes** | — | Pipeline name |
| `version` | String | No | `"0.1.0"` | Semantic version |
| `description` | String | No | — | Human-readable description |
| `author` | String | No | — | Author name or email |
| `interpreter_map` | Table | No | `{}` | Custom interpreter mapping for script extensions |
| `genome_build` | String | No | — | Genome reference build identifier (e.g., `"GRCh38"`, `"hg38"`) |
| `min_version` | String | No | — | Minimum engine version required to load this workflow: an older engine refuses it at parse time (compares major.minor.patch; a two-component `"0.21"` is compared as `"0.21.0"`) |
| `format_version` | String | No | — | Format specification version for compatibility |
| `pairs_file` | String | No | — | External TSV/CSV/JSON file defining experiment-control pairs |
| `sample_groups_file` | String | No | — | External TSV/CSV/JSON file defining sample groups |
| `metadata_file` | String | No | — | External TSV/CSV/JSON file of per-sample metadata columns, addressed as `{meta.<column>}` (see [Sample Metadata](#sample-metadata-metadata_file)) |
| `metadata_schema` | Table | No | — | Validated contract for the metadata table: id column, required/typed/unique/enumerated/regex-checked columns, extra-column policy, and sample/pair coverage (see [Metadata Contract](#metadata-contract-workflowmetadata_schema)) |
| `pairs_pattern` | String | No | — | File glob pattern for auto-discovering pairs (e.g., `"aligned/{pair_id}/{exp}_vs_{ctrl}.bam"`) |
| `sample_pattern` | String | No | — | File glob pattern for auto-discovering samples (e.g., `"raw/{sample}_R1.fastq.gz"`) |
| `on_complete` | String | No | — | Shell command run once after the whole workflow completes successfully (no failed rules). Rendered with `{config.*}` and the counters `{succeeded}`/`{failed}`/`{skipped}` plus `{workdir}`; runs in the workflow root with the workflow `shell_prelude`. Best-effort: a failing hook warns, never changes the run status. Also runs on `oxo-flow run --profile <name>`; rejected by `cluster submit`. |
| `on_error` | String | No | — | Shell command run once after the workflow reaches a terminal state with at least one failed rule. Same rendering and best-effort semantics as `on_complete`; also runs on `oxo-flow run --profile <name>` and is rejected by `cluster submit`. |
| `profile_mode` | String | No | `"fill"` | How `profiles/<name>.toml` values merge into the workflow config: `"fill"` fills in only keys the workflow does not set (existing values always win); `"override"` lets the profile replace workflow values (nested tables deep-merge, scalars/arrays replace wholesale). |

### Workflow-Level Terminal Hooks

`on_complete` / `on_error` mirror the rule-level `on_success` / `on_failure`
hooks at the whole-workflow level — the nf-core `workflow.onComplete` /
snakemake `onerror` pattern (completion emails, cleanup, notifications):

```toml
[workflow]
name = "my-pipeline"
version = "1.0.0"
on_complete = "notify 'run done: {succeeded} succeeded, {failed} failed' --tag {config.project}"
on_error = "notify 'run FAILED: {failed} failed' --tag {config.project} && tar czf failed-run.tar.gz {workdir}/logs"
```

Both hooks run exactly once per terminal workflow outcome — `oxo-flow run`
on the local path, and `oxo-flow run --profile <name>` on the cluster path
(issue #1599) — including `--keep-going` runs and an all-up-to-date rerun
that submits nothing; `on_complete` fires only when no rule failed,
`on_error` otherwise. An interrupted run or a cost-budget halt selects
`on_error`. A web-initiated run spawns the same `oxo-flow run` CLI as a
subprocess (the web server has no run loop of its own), so these hooks fire
there too. Placeholders: every `[config]` key is available as
`{config.<key>}`, plus `{succeeded}`, `{failed}`, `{skipped}`, and
`{workdir}`. Unknown keys stay literal.

Standalone `oxo-flow cluster submit` renders job scripts only and does
**not** run these hooks; a workflow that declares `on_complete`/`on_error`
is **rejected at plan time** there, naming the offending hook, rather than
silently dropped — remove the hooks or use `oxo-flow run --profile <name>`
(or a local `oxo-flow run`) instead. Rule-level hooks on the cluster path
are described under [Lifecycle Hooks](#lifecycle-hooks).

**Cross-run chaining.** A command in `on_complete` runs synchronously
inside the finishing run (bounded by `OXO_FLOW_HOOK_TIMEOUT_SECS`, default
300 s), so a downstream `oxo-flow run` started there keeps the upstream
process alive until it finishes — or is killed at the hook deadline. For
decoupled chaining, detach the downstream run and block on it from a
supervisor with [`oxo-flow wait`](../commands/wait.md):

```toml
[workflow]
name = "upstream"
on_complete = "oxo-flow run validate.oxoflow --workdir {workdir}/validate --background"
```

```bash
oxo-flow run upstream.oxoflow
oxo-flow wait --workdir ./validate --timeout 3600   # 0 ok, 1 failed, 3 timeout
```

The hook is best-effort: a failing `on_complete` never changes the
upstream run's status, so drive automation from the `wait` exit code.
Keeping both steps in one workflow (`depends_on`) remains the simplest
in-process chain.

### Custom Interpreters (`interpreter_map`)

By default, oxo-flow auto-detects interpreters based on file extensions:

- `.py` → `python`
- `.py3` → `python3`
- `.R`, `.r` → `Rscript`
- `.sh`, `.bash` → `bash`
- `.jl` → `julia`
- `.pl` → `perl`
- `.rb` → `ruby`
- `.qmd`, `.Rmd`, `.rmd` → `quarto render`
- `.ipynb` → `jupyter nbconvert --to notebook --execute`
- `.smk` → `snakemake`
- `.nextflow` → `nextflow run`
- `.wdl` → `miniwdl run`

You can override or extend this mapping in the `[workflow]` section:

```toml
[workflow]
name = "custom-interpreters"

[workflow.interpreter_map]
".m" = "octave"
".sas" = "sas"
".py" = "/opt/conda/bin/python"  # Override default
```

This mapping applies only to the [`script`](#script-execution-script) field.
Every mapped interpreter value is validated against the same interpreter-path
rules as an explicit `interpreter` field (see
[Interpreter Path Validation](#interpreter-detection)) when the
workflow loads, so an unsafe mapping refuses `validate`, `dry-run`, and
`run` alike.

---

## `[config]` — Configuration Variables

User-defined key-value pairs accessible in rules as `{config.<key>}`. Every
config key can be overridden from the CLI.

Two forms are supported:

```toml
[config]
reference = "/data/ref/hg38.fa"             # plain value (implicit default)
samples_dir = "raw_data"
results_dir = "results"
min_quality = "30"
```

Values are TOML strings, integers, booleans, or arrays. String interpolation
in rules uses `{config.key}` syntax; array values render as space-joined
lists in the shell.

Several keys are **engine-injected**:

- `config.samples_list` (all sample names, comma-joined) and
  `config.pairs_list` (all pair ids, comma-joined) — use them in
  `expand_inputs` to gather across samples or pairs without maintaining a
  parallel list by hand. A user-declared `config.samples_list` is
  union-merged with the discovered samples, and the two lists are also
  rewritten by `--samples` filtering.
- `config.paired_pairs_list` (pair ids whose control is non-empty,
  comma-joined) and `config.paired_pairs_count` (their count, an integer,
  `0` for a tumor-only cohort) — the paired subset of `[[pairs]]`.
  Use `paired_pairs_list` in `expand_inputs` to scope cohort aggregation
  rules to genuinely paired pairs, and gate paired-only cohort rules with
  `when = "config.paired_pairs_count != 0"` (unquoted — the comparison
  evaluator parses an integer rhs directly and treats `'0'` as unparseable)
  so a tumor-only cohort skips
  them instead of referencing unproducible inputs. "Paired" means a
  non-empty control string: TSV/CSV `pairs_file` rows keep blank control
  cells as empty strings. Both keys always exist (empty list / `0` when no
  pair has a control) and follow the same `--samples`-filter rewriting and
  invalidation-diff exemption as `pairs_list`. They are computed by the
  engine from `[[pairs]]` — declaring `paired_pairs_list` or
  `paired_pairs_count` in `[config]` (plain or declarative) is rejected at
  load with a config error, unlike `samples_list` / `pairs_list` which are
  union-merged with a user declaration.
- `config.samples_<group>` (one per `[[sample_groups]]` entry).
- `config.<reference name>` (each `[[references]]` entry's `output`) and,
  with `reference_dir`, the ten derived paths (`reference_fasta`,
  `gene_annotation`, `bwa_index`, `bwamem2_index`, `bowtie2_index`,
  `star_index`, `hisat2_index`, `minimap2_index`, `gatk_dict`,
  `samtools_faidx`). Explicit `[config]` entries with the same names are
  never overwritten.

### Declarative Form (inline table)

For user-facing parameters, use the declarative inline-table form. Declared
keys become automatic CLI flags (`--<key> <value>`), can be required, and
carry metadata:

```toml
[config]
database  = { required = true, help = "Path to the BLAST database" }
threshold = { default = "1e-5", help = "E-value cutoff" }
mode      = { default = "dna", choices = ["dna", "rna"], type = "string" }
samples   = { required = true, type = "path", must_exist = true }
```

### Fields

| Field | Type | Description |
|---|---|---|
| `default` | String | Default value when not provided via CLI |
| `required` | Bool | If `true`, the value must be provided at runtime (default: `false`) |
| `help` | String | Human-readable description shown in error messages |
| `sensitive` | Bool | Mask the value as `***` in captured rule output, recorded commands, checkpoint/report snapshots, and error summaries — before they reach the web UI or AI recovery (default: `false`). Every non-empty value is masked; values of 4+ characters also mask their base64, percent-encoded, and JSON-escaped forms |
| `type` | String | Expected value type for validation: `"string"`, `"int"`, `"float"`, `"bool"`, `"path"` |
| `choices` | Array of String | Allowed values (requires `type = "string"`) |
| `range` | String | Numeric range `"min..max"` (requires `type = "int"` or `"float"`) |
| `must_exist` | Bool | Path must exist on disk (requires `type = "path"`) |

### Usage in Rules

Values are accessible as `{config.<name>}` in shell commands, input/output
paths, and `when` conditions:

> **`sensitive = true` and execution artifacts.** A sensitive
> value is not only masked in captured output — on the cloud cluster backends
> (`run --profile <NAME>` with `[cluster] backend = "kubernetes"`,
> `"aws-batch"`, `"gcp-batch"`, or `"tencent-batch"`, and the same backends
> via `cluster submit -b …`) it is also routed out of the rendered job body
> before any manifest is built. Each value becomes a numbered
> `OXO_FLOW_SENSITIVE_<n>` environment reference, identical across every rule
> and every array element. Names are assigned once per run: values are
> ordered longest-first (then lexically), and values shorter than 4
> characters stay on the command line because they cannot be replaced
> safely. The value itself must come from the backend's secret channel:
>
> - **Kubernetes** — the manifest attaches `env[].valueFrom.secretKeyRef`
>   pointing at the Secret `oxoflow-secrets` (key = the variable name).
>   Create it in the job's namespace before submitting:
>   `kubectl create secret generic oxoflow-secrets --from-literal=OXO_FLOW_SENSITIVE_0=<value>`.
> - **AWS Batch** — the SubmitJob payload has no secrets field; map each
>   `OXO_FLOW_SENSITIVE_<n>` name on the job definition's
>   `containerProperties.secrets` (or `environment`).
> - **GCP Batch** — the engine already emits
>   `taskSpec.environment.secretVariables` entries for every routed
>   `OXO_FLOW_SENSITIVE_<n>` name; what it cannot invent is the Secret
>   Manager path, because the project is yours. Provide it with
>   `OXO_FLOW_SECRET_REFS`, a `NAME=REFERENCE` map (`;`, `,`, or newline
>   separated; malformed entries are warned and skipped, never guessed),
>   e.g.
>   `OXO_FLOW_SECRET_REFS='OXO_FLOW_SENSITIVE_0=projects/my-project/secrets/token/versions/latest'`.
>   Grant the Batch service account `roles/secretmanager.secretAccessor`
>   on the referenced secrets.
> - **Tencent Batch** — `Task.EnvVars` is plaintext-only and SubmitJob has
>   no secret-reference field (Tencent's `Authentications` are a COS-mount
>   mechanism, not environment variables). The CVM image or job
>   environment must provide each `OXO_FLOW_SENSITIVE_<n>` name; the
>   reference expands empty otherwise and the rule fails.
>
> Local `docker`/`singularity` runs forward the same variables by name
> (`docker run -e NAME`, and `APPTAINERENV_NAME`/`SINGULARITYENV_NAME` in the
> child environment), so the value never enters the container argv either.
> A sensitive value that is itself an absolute host path keeps its automatic
> read-only bind mount: the mount is expanded from the routed
> variable by the host shell
> (`-v "$OXO_FLOW_SENSITIVE_<n>":"$OXO_FLOW_SENSITIVE_<n>":ro`), so the
> wrapper string and the rule shell's argv carry only the reference. The
> docker client itself necessarily receives the expanded path as the mount
> source — a bind mount cannot be expressed without the runtime seeing the
> path — and a value embedded inside a longer path is skipped (with a
> warning) instead of re-materializing the value literally.
> Without the operator-side secret the reference expands empty and the rule
> fails — loudly, instead of leaking the value into the artifact.
>
> The **HPC scheduler backends** (`slurm`, `pbs`, `sge`, `lsf`) route the
> same way, through a channel of their own: before a rule is submitted the
> driver writes a private `0o600` env file next to the run
> (`<rule>.<n>.secrets.env`) holding only the references that rule's command
> actually uses, and the generated job script sources it inside the
> `env -i` wrapper before running the command. The scheduler script body
> therefore carries `$OXO_FLOW_SENSITIVE_<n>`, never the literal, and the
> value is never visible to `squeue`/`qstat`/`bjobs` or to the batch system's
> own logs. Array jobs get one env file per rule (shared across the array's
> elements), refreshed on resubmission and removed when the chunk settles. A
> `sensitive = true` value that is also shorter than 4 characters still stays
> literal on the command line, exactly as on the cloud path.

```toml
[[rules]]
name = "blast"
shell = "blastn -db {config.database} -evalue {config.threshold} -query {input} -out {output}"
```

A `{config.<key>}` reference to a key that is defined nowhere — the
`[config]` section, a CLI override, or the engine-injected keys above — is
an **[E005](glossary.md#diagnostic-codes) error**. `run` and `dry-run` hard-fail at plan time, before the
DAG is built: `workflow references undefined config variables — fix before
running: …`, listing each offending rule and field. The scan covers shell
commands, script paths, input/output paths, `log`, `benchmark`,
`output_pattern`, lifecycle hooks, `when` conditions, and every environment
spec string (`environment.conda`, `environment.singularity`, … on a rule's
inline environment, and `[env_groups.<name>]` / `[defaults] environment`
fields, reported as `environment: env_group '<name>' singularity references
undefined config variable '<key>'`). This gate is
separate from the execution-time placeholder gate (`[engine]
strict_placeholders`) and is **not** softened by `strict_placeholders =
false` or `OXO_FLOW_STRICT_PLACEHOLDERS=0` — an undefined key has no value
to warn about, so the run aborts before any rule is planned. `validate` and
`lint` report the same problem as the static [E005](glossary.md#diagnostic-codes) diagnostic, which is why
the documented validate → dry-run → run path catches it first.

The same plan-time gate (shared by `run`, `dry-run`, and web run admission)
also rejects invalid `when` conditions before the DAG is built: an
unrecognized bare identifier (E018) or a malformed `regex_extract(...)` (W030)
or `json_value(...)` (W048) call fails under the header `workflow has invalid when conditions — fix
before running: …`. The undefined-config header above is used whenever at
least one finding is an E005. W029 (a `len(config.<key>)` comparison against
a non-numeric threshold) is lint-only: the gate evaluates false and the rule
is pruned like any other false `when`, never a plan-time abort.

### CLI

```bash
# Provide a required value (direct flag form)
oxo-flow run pipeline.oxoflow --database refs/nt

# Attached form
oxo-flow run pipeline.oxoflow --database=refs/nt

# Key=value form directly after the workflow file
oxo-flow run pipeline.oxoflow database=refs/nt

# Override several values
oxo-flow run pipeline.oxoflow --database refs/nt --threshold 1e-3

# Legacy --arg form (still supported)
oxo-flow run pipeline.oxoflow --arg database=refs/nt --arg threshold=1e-3
```

### Precedence

CLI override > declared `default` > error if `required` and unset.

An override key that differs from a declared key only by hyphens vs underscores
resolves onto the declared spelling: with `threads_max = { default = "4" }` in
`[config]`, `--threads-max=8` sets `threads_max` (and the `--threads-max 8`
space form is accepted too). This matters most for `sensitive` keys — masking
and the checkpoint snapshot are keyed on the declared spelling — but it applies
to every declared key. Keys matching nothing declared are untouched.

---

## `[[references]]` — Auto-Built Indexes & Reference Data

`[[references]]` is for **external, pre-staged** reference artifacts: the
engine builds them when missing, before the rule DAG runs. In-workflow
derivations (e.g. a STAR index produced by an upstream rule) must flow
through normal rule `output`/`input` edges instead — a reference entry
cannot consume rule outputs because references are built before the DAG
exists.

Declare reference artifacts (indexes, data files) that the engine auto-builds
when missing. Each `[[references]]` entry specifies a source, output, and build
command. The engine tracks built state in `.oxo-flow/reference-checkpoint.json`
and never rebuilds unnecessarily: each entry stores a fingerprint of the
definition plus the config values its build command references. The source
file's **content state** joins the fingerprint: size and mtime for every
source, plus a content hash for files up to 64 MiB — so for those files even
a timestamp-preserving same-path replacement (`cp -p`, `rsync -t`, `git
checkout`) triggers a rebuild; larger sources are guarded by size + mtime.
Editing the build/source/output, changing a referenced config value, or
touching the source file also triggers a rebuild, and rules that consume the
artifact through declared `input` paths (plus their downstream) are
invalidated so their outputs are regenerated.

When `reference_dir` is set, eight standard indexes are auto-derived without
explicit `[[references]]` blocks: samtools faidx, BWA, BWA-MEM2, Bowtie2,
minimap2, STAR, HISAT2, and the GATK sequence dictionary (see the
[auto-derivation table](#auto-derivation-from-reference_dir) below).

Use `--skip-ref-build` to skip automatic reference building.

### Syntax

```toml
[[references]]
name = "bwa_index"
source = "{reference_dir}/genome.fa"
output = "{reference_dir}/bwa/genome.fa"
build = "mkdir -p {reference_dir}/bwa && bwa index -p {output} {source}"
threads = 8
memory = "8G"
description = "BWA index for alignment"

[references.environment]
conda = "envs/bwa.yaml"
```

### Fields

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | String | Yes | Unique name (used for checkpoint tracking) |
| `source` | String | No | Source file for freshness checks |
| `output` | String | Yes | Path to the built artifact |
| `build` | String | Yes | Shell command to produce output from source |
| `threads` | Integer | No | CPU threads for the build command |
| `memory` | String | No | Memory limit (e.g., `"64G"`) |
| `description` | String | No | Human-readable description |
| `environment` | Table | No | Environment providing the build tool — same spec as `[rules.environment]` (conda/mamba/docker/…). Without it the build runs in the bare system shell, so builds that need workflow tools (`bowtie2-build`, `STAR --runMode genomeGenerate`, …) **must** declare one. The environment is created on first use and shared with rules through the same cache. |

### Built-in Builder Templates

Instead of a handwritten `build` shell, name one of the built-in
templates — the engine expands it into a canonical command (any string
containing whitespace or shell syntax is treated as a handwritten
command and passes through unchanged):

| Template | Produces |
|---|---|
| `samtools_faidx` | `.fai` index |
| `picard_dict` | `.dict` sequence dictionary |
| `bwa_index` | BWA's five index files (`.amb/.ann/.bwt/.pac/.sa`; the prefix is derived from `output`) |
| `star_index` | STAR genome directory (`output` = `--genomeDir`) |
| `bismark_index` | Bismark `Bisulfite_Genome` directory (`source` = FASTA directory) |

```toml
[[references]]
name = "genome_bwa"
source = "refs/genome.fa"
output = "refs/genome.fa.bwt"
build = "bwa_index"
threads = 8
```

Unknown template names, missing outputs, and duplicate reference names
are rejected at `validate`. Additionally, every reference injects a
keyed config value — `config.<name>` = its `output` — so rules consume
the artifact as `{config.genome_bwa}` without repeating paths.

### Auto-Derivation from `reference_dir`

When `[config]` contains `reference_dir` and no explicit `[[references]]` blocks
are declared, the engine automatically derives eight standard references:

| Name | Output |
|---|---|
| `samtools_faidx` | `{reference_dir}/genome.fa.fai` |
| `bwa_index` | `{reference_dir}/bwa/genome.fa.bwt` |
| `bwamem2_index` | `{reference_dir}/bwamem2/genome.fa.0123` |
| `bowtie2_index` | `{reference_dir}/bowtie2/genome.fa.1.bt2` |
| `minimap2_index` | `{reference_dir}/genome.fa.mmi` |
| `star_index` | `{reference_dir}/star/SAindex` |
| `hisat2_index` | `{reference_dir}/hisat2/genome.fa.1.ht2` |
| `gatk_dict` | `{reference_dir}/genome.dict` |

`reference_dir` also auto-derives config defaults such as
`reference_fasta` (`{reference_dir}/genome.fa`) and `gene_annotation`
(`{reference_dir}/genes.gtf`). Users can override any auto-derived reference
by declaring it explicitly.

### CLI

```bash
# Auto-build missing references
oxo-flow run pipeline.oxoflow -j 16

# Skip reference building (assume pre-built)
oxo-flow run pipeline.oxoflow --skip-ref-build
```

---

## `[defaults]` — Default Settings

Applied to all rules unless explicitly overridden:

```toml
[defaults]
threads = 4
memory = "8G"
environment = { conda = "envs/base.yaml" }
shell_prelude = "set -euo pipefail"
```

| Field | Type | Description |
|---|---|---|
| `threads` | Integer | Default CPU thread count |
| `memory` | String | Default memory allocation |
| `environment` | Table | Default environment specification |
| `shell_prelude` | String | Shell text prepended to every rule command, hook, reference build, and cluster job script on its own line — e.g. `set -euo pipefail` for fail-fast shells. **Opt-in**: empty by default, so existing workflows keep their exact command text. Applies inside environment wrappers (containers, conda) on every execution path. `pipefail` requires bash (the engine falls back to `sh` only when bash is absent) |
| `time_limit` | String | Default wall-time limit (e.g. `"48h"`) applied to every rule whose `resources.time_limit` is unset — the cluster-path SBATCH `-t` value |
| `staging_mode` | String | Default remote input staging mode (`"eager"`, `"stream_fifo"`/`"stream"`, `"passthrough"`) for rules that don't set their own `staging_mode` — see [Remote staging and upload](cloud-storage.md#remote-staging-and-upload) |

### Conda/mamba environment naming

For file-backed env specs the conda/mamba env name is derived as
`<stem-or-yaml-name>-<hash8>`, where `hash8` is the first 8 hex chars
of the SHA-256 of the YAML **content**. Relative env file
specs (`conda`, `mamba`, `pixi`, `venv_requirements`) resolve against
the **workflow directory** — the single base for relative paths in the
workflow file; with `--workdir` the engine anchors them
automatically, so rule shells running from the workdir still find the
specs. `venv` (a directory the backend creates in the workdir) and
`conda_prefix`/`mamba_prefix` (an environment store outside the
workflow tree) stay relative to the workdir. Two workflows that
ship different YAMLs under the same name therefore build into distinct
envs instead of silently sharing one prefix; identical content keeps
the same name, so specs still deduplicate. Non-file specs (plain names
or inline strings) keep their plain name. Note: the first run after
this convention shipped rebuilds envs once under the new names —
remove the old plain-named envs with `conda env remove -n <old>` if
disk space matters.

---

## `[report]` — Report Configuration

Configure report generation behavior. Reports are built by a pluggable section system — each section is produced by a `ReportSectionGenerator`. Use `sections` to control which generators run.

```toml
[report]
template = "report.html"
sections = ["universal", "workflow-info", "commands", "clinical-compliance"]
```

| Field | Type | Description |
|---|---|---|
| `template` | String | Report template: the built-in name `"report.html"`, or a template file path (workflow directory first, then cwd). Applies to HTML output only; a render failure warns and falls back to the default renderer |
| `format` | Array | Default output format for `oxo-flow report`. Precedence: explicit `-f` wins; else a recognizable `-o` extension (`json`, `md`, `pdf`); else the **first** `format` entry (`html`, `json`, `md`, `pdf`); else `html`. Multiple entries use the first and warn about the extras (fail under `--strict`) |
| `sections` | Array | Report sections to include. If empty (or omitted), all applicable generators run. Available built-in IDs: `universal`, `execution-status`, `failure-diagnosis`, `ai-repair`, `clinical-compliance`, `workflow-info`, `commands`, `file-manifest`, `environment`, `metrics`, `sample-matrix`, `provenance`, `task-summary`, `software-versions`, `rule-captions`, `aggregate-metrics` — 16 in total (run `oxo-flow report --list-sections` for the live list) |

### How Sections Work

Each section ID maps to a registered `ReportSectionGenerator`:

| Section ID | Description | When Active |
|-----------|-------------|-------------|
| `universal` | Dashboard with QC indicators and task counts | Always |
| `workflow-info` | Name, version, author, config, sample/pair counts | Always |
| `commands` | Expanded shell commands for every rule | Always |
| `file-manifest` | Input and output file listings | Always |
| `environment` | Available backends and oxo-flow version | Always |
| `ai-repair` | AI repair loop: applied fix, verification rerun attempt and outcome | Only with a checkpoint repair record |
| `clinical-compliance` | Static capability and audit-statement section; it does not generate variant classifications, ACMG/AMP interpretations, or clinical conclusions | Only for clinical-domain workflows, or when explicitly listed in `[report].sections` |
| `execution-status` | Per-rule execution status and benchmark metrics | Only with checkpoint |
| `software-versions` | Declared software per rule, nf-core-style: docker `image:tag`, module `tool/version`, env files with sha256 hashes — static declaration, runtime package versions deliberately not recorded (see [Reporting](reporting-system.md#software-versions-section)) | When any rule declares an environment |
| `rule-captions` | Per-rule `report` annotations rendered as markdown — see [Rule Captions](#rule-captions) | When any rule declares `report` |
| `aggregate-metrics` | MultiQC-style sample × metric matrix across tools, plus `*_mqc.json` custom content | When metric or custom-content files are found |

The domain (DNA-seq, RNA-seq, epigenomics, or generic) is auto-detected from tool names in the workflow. Custom generators can be registered programmatically.

### Rule Captions

A rule can carry a `report` annotation — caption text rendered in the report's `rule-captions` section (the Snakemake `report()` equivalent). Two TOML forms:

```toml
[[rules]]
name = "qc"
shell = "fastp -i {sample}.fq"
# Inline caption (markdown allowed):
report = """
# QC summary
Reads trimmed with fastp; per-sample Q30 below.
"""

[[rules]]
name = "align"
shell = "bwa mem -t {threads} {input} > {output}"
# Structured form: a markdown/text file relative to the workdir,
# and/or an inline caption (at least one of the two):
report = { file = "notes/alignment.md", caption = "Alignment QC" }
```

At render time each executed rule instance contributes one markdown subsection, ordered by rule declaration order:

- The checkpoint's execution-time caption wins — it is what the run actually read (`report.file` content is captured when the rule completes, so a later edit to the file does not silently change a finished report).
- Without an execution record (dry run, or a checkpoint from before this feature), the declared annotation is resolved at report time: inline caption first, then `report.file` relative to the workdir.
- A missing or unreadable `report.file` never fails the report — the rule simply contributes no caption.

Captions render as literal text/markdown, not interpreted HTML: in the
Markdown report they appear as a fenced block, and in the HTML report as an
escaped `<pre>` — deliberately XSS-safe, so image links, scripts, and other
inline HTML inside a caption are shown verbatim rather than executed.
Embedding figures is not supported (the report's own aggregate-metrics
section can render inline SVG charts from declared metrics).

---

## `[[rules]]` — Rule Definitions

Each `[[rules]]` entry defines a pipeline step. The double brackets indicate a TOML array of tables.

### Basic example

```toml
[[rules]]
name = "align"
input = ["{sample}_R1.fastq.gz", "{sample}_R2.fastq.gz"]
output = ["aligned/{sample}.bam"]
environment = { conda = "envs/alignment.yaml" }
shell = "bwa mem -t {threads} {config.reference} {input} | samtools sort -o {output}"

[rules.resources]
threads = 16
memory = "32G"
```

### All fields

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | String | **Yes** | Unique rule identifier |
| `input` | Array of strings | No | Input file paths. Optional (defaults to empty) — a rule with no `input` is legal (e.g. a pure producer or a setup step; pair it with `depends_on` when ordering matters) |
| `output` | Array of strings | No | Output file paths. Optional (defaults to empty) — a shell-only rule with no declared outputs validates and runs; pair with `depends_on` for ordering. Entries are literal paths: glob metacharacters such as `?`, `[`, or `*` in an ordinary output are filename characters, not patterns (only `protected_output` honors shell globs) |
| `output_pattern` | String | No | Runtime-discovered output pattern: outputs enumerated by a filesystem scan after the rule completes; downstream consumers of its wildcard instantiate per discovered value. A `[[values]]` wildcard in the pattern is a plan-time fan-out trigger instead. Mutually exclusive with `output`/`transform`/`input_groups` — see [Runtime-Discovered Outputs](#runtime-discovered-outputs-output_pattern) |
| `shell` | String | No | Shell command to execute |
| `script` | String | No | Script file path with optional arguments (auto-detects the interpreter), or an interpreter-led command form such as `python scripts/gen.py --arg` |
| `description` | String | No | Human-readable description of what this rule does |
| `report` | String or Table | No | Report annotation rendered by the `rule-captions` report section. Inline text: `report = "# QC summary\nReads trimmed with fastp."` (markdown allowed). Or a table: `report = { file = "notes/qc.md", caption = "Alignment QC" }` where `file` is a markdown/text file resolved relative to the workdir (at least one of `file`/`caption` required) — see [Rule Captions](#rule-captions) |
| `threads` | Integer | No | *(Deprecated)* CPU threads — use `resources.threads` instead. Still honored, but `oxo-flow lint` flags it with a W025 suggestion to move it under `[rules.resources]` |
| `memory` | String | No | *(Deprecated)* Memory allocation — use `resources.memory` instead. Still honored, but `oxo-flow lint` flags it with a W025 suggestion to move it under `[rules.resources]` |
| `resources` | Table | No | Full resource specification (threads, memory, gpu, disk, time_limit, partition, groups) |
| `environment` | Table | No | Environment specification |
| `transform` | Table | No | Unified scatter-gather operator (split → map → combine) |
| `when` | String | No | Conditional expression — skip rule when `false`. May call read-only runtime functions (`reads_count`, `wc_lines`, `file_size`, `file_exists`, `regex_extract`, `json_value`) that inspect files in the run workdir; see [Data-Dependent `when` Gates](#data-dependent-when-gates) |
| `envvars` | Table | No | Dictionary of environment variables to inject |
| `params` | Table | No | User-defined parameters for shell templates |
| `pre_exec` | String | No | Command to run *before* the main shell command |
| `on_success` | String | No | Command to run after rule succeeds |
| `on_failure` | String | No | Command to run after rule fails (all retries exhausted) |
| `retries` | Integer | No | Number of retry attempts on failure (default: 0) |
| `interpreter` | String | No | Explicit interpreter for script execution |
| `checkpoint` | Boolean | No | Enable checkpoint re-entry after this rule completes (requires `checkpoint_manifest`) |
| `checkpoint_manifest` | String | No | Path (relative to workdir, `{config.x}`-expanded) of the TOML manifest the checkpoint rule writes at runtime to declare new samples |
| `scatter` | Table | No | Fan-out parallel execution over a variable with optional gather |
| `expand_inputs` | Table | No | Cartesian product expansion of input patterns |
| `input_groups` | Array of tables | No | Group files by a pattern wildcard into one per-group instance (the Nextflow `groupTuple` pattern) — see [Input Groups](#input-groups-input_groups) |
| `priority` | Integer | No | Execution priority (higher = runs first; default: 0) |
| `target` | Boolean | No | Default target: `run`/`dry-run` without an explicit `-t`/`--module` builds the rules marked `target = true` **and their transitive producers**; with no marked rule the full DAG runs (an explicit `-t` always wins) |
| `required` | Boolean | No | Pipeline fails if this rule fails, even without downstream deps |
| `optional` | Boolean | No | Rule is skipped (no error) when its inputs don't exist — literal globs count as missing only when they match nothing |
| `benchmark` | String | No | Per-instance benchmark file: after the rule completes, the engine writes its sampled metrics (wall time, peak RSS, memory limit, CPU seconds, retries) as JSON to this path — engine wildcards in the path resolve per instance, and a failed write never fails the rule |
| `log` | String | No | Log file path for the rule's log. The engine creates its parent directory (on local runs and on cluster scripts, per rule instance after wildcard/config expansion), expands `{config.x}`/wildcards in the path, and wires the `{log}` placeholder in the shell (rendered workdir-relative; absolute under `scratch = true`) — but **populating the file is the rule's job**, typically via `2> {log}` in the shell, so it carries content only when the tool writes to stderr (the captured stdout/stderr tails live in the checkpoint's `rule_runs` regardless). A tool that self-logs to its own location leaves the declared log empty; that never means diagnostics were lost, and a succeeded rule whose declared log *and* both captured tails are all empty earns one Info hint that the tool likely self-logs |
| `group` | String | No | Reserved metadata: cluster array grouping keys on the rule's template name by design; this label is round-tripped for external tooling |
| `cache_key` | String | No | Content-addressed output reuse: cached outputs are restored when the key, inputs, outputs, and rendered command hash identically to a previous run |
| `input_function` | String | No | Declared function name for dynamic input resolution — **not yet called**: the engine performs no dynamic input resolution, so the input list stays exactly as declared, and `lint` flags every use with `W036`. Declare inputs statically (`input`, glob inputs, `expand_inputs`) instead |
| `rule_metadata` | Table | No | Domain-specific metadata (assay, organism, etc.) — a round-tripped surface for external tooling; the engine itself does not render it |
| `types` | Table | No | Biological type contracts for the rule's channels: `inputs` / `outputs` maps from a channel name (or `default`) to a type expression. Violations fail validation and abort `run` before any compute — see [Biological Type Contracts](#biological-type-contracts-types) |
| `env_group` | String | No | Reference to a named environment in `[env_groups]` |
| `depends_on` | Array | No | Explicit rule-level dependencies (by rule name) |
| `extends` | String | No | Inherit settings from a base rule |
| `retry_delay` | String | No | Delay between retries (e.g., `"5s"`, `"30s"`, `"2m"`) |
| `temp_output` | Array | No | Scratch artifacts the rule itself overwrites (e.g. `.tmp.bam`). Cleaned when the rule **fails** (so a stale partial never masquerades as a completed run); they persist on success — mark `temporary = true` for success-path deletion |
| `temporary` | Boolean | No | Delete the rule's outputs after a fully successful run once every dependent has completed, recording a tombstone so a future run regenerates them on demand (leaf rules keep their outputs) |
| `scratch` | Boolean | No | Execute in an isolated per-instance scratch directory: inputs render as absolute paths, declared outputs written there move back to the main workdir and are verified, and the scratch is removed on success (preserved with a path note on failure). Use for tools that write fixed filenames or pollute the workdir. The scratch location can be offloaded to a configured `[engine]` scratch tier — see [Scratch tier ladder](#scratch-tier-ladder). Local-executor-only: cluster paths reject workflows whose runnable rules declare `scratch = true` before any submission |
| `singleton` | Boolean | `false` | Declare a deliberate one-instance rule. A rule without a sample-domain binding in `output` runs exactly once; `singleton = true` silences the `lint` [W041](../reference/glossary.md#diagnostic-codes) warning for an unbound `{meta.<column>}` and opts out of the `{meta.<column>}`-implied sample fan-out. It does **not** soften the execution-time placeholder gate — a `{meta.*}` token that survives rendering (more than one metadata row and no sample-like binding) is still fatal, as are `{sample}`/`{group}`/`{input…}` survivors. A one-row metadata table is the supported constant read; use `{config.<key>}` for a true workflow constant |
| `protected_output` | Array | No | Outputs the engine must never destroy: failure invalidation skips them (no delete, no move-aside to `<name>.oxo-failed`) and `oxo-flow clean` refuses them with a `(protected — skipped)` diagnostic, even with `--force`. Unlike ordinary `output` paths, entries here are patterns: exact paths, `{wildcard}` patterns (`results/{sample}.bam`), and shell globs (`results/*.bam` — `*` does not cross `/`) are all honored, and glob forms also act as DAG producer claims matching concrete/glob-input/directory consumers, with directory filters and glob inputs matched by pattern overlap (`ref/*.secret` overlaps `a*` and `ref/a*.secret`). Patterns the glob parser rejects (`***`, `a**b` mid-component forms, unterminated `[a-b` ranges, classes containing `/` such as `ref/[/]`/`ref/[a/b]`) fail workflow validation — a protection typo is a hard error, never a silently unprotected file; patterns and candidate outputs normalize `./` and repeated `/` like other glob paths. Advisory in the remaining sense that the rule's own command can still overwrite them on a rerun |
| `tags` | Array | No | Categorization tags (e.g., `["qc", "alignment"]`) |
| `ancient` | Array | No | Inputs excluded from freshness tracking and input manifests — they never trigger re-execution (reference files; an engine wildcard in a declaration matches the expanded input structurally) |
| `localrule` | Boolean | No | Pin the rule to local execution: cluster paths (`run --profile` with a `[cluster]` block, `oxo-flow cluster submit` real/`--dry-run`, and cluster-routed `dry-run --profile`, which marks the plan non-runnable/non-zero) refuse such rules — they fail before any submission/script write, naming every offender, because skipping them would unblock dependents while their outputs never materialize. Run workflows that use `localrule` on the local path (`oxo-flow run`); mixed local+cluster execution in one run needs a scheduler-side local executor and is not built yet (see [Resource Tuning](../how-to/resource-tuning.md)) |
| `format_hint` | Array | No | Parsed and validated but **not yet used** by the engine (planned for I/O optimization); `oxo-flow lint` flags every use with **W038** |
| `pipe` | Boolean | No | Selects `staging_mode = "stream_fifo"` by default for **remote** inputs: each remote input is downloaded and streamed into a named FIFO while the rule runs (local inputs are unaffected — they are read in place); an explicit `staging_mode` on the same rule wins. Equivalent to `staging_mode = "stream_fifo"` |
| `staging_mode` | String | No | Remote input staging mode for this rule: `"eager"` (default — download the full object to local scratch before the rule runs), `"stream_fifo"`/`"stream"` (stream on demand through a FIFO without buffering to disk), or `"passthrough"` (alias `pass_through` — leave the raw remote URI untouched for tools with native cloud I/O). Overrides the `[defaults]` / `[engine]` staging_mode for this rule — see [Remote staging and upload](cloud-storage.md#remote-staging-and-upload) |
| `checksum` | String | No | Opt the rule's outputs into checksum recording and content verification: `"sha256"` or `"md5"`. The expanded outputs are hashed at completion and recorded in the checkpoint's `checksums` map (`<algorithm>:<hex>`) — **without** needing `--provenance`. The freshness gate recomputes each recorded output with its declared algorithm, so tampered content re-executes even when the mtime looks fresh, and `oxo-flow provenance verify` re-verifies with the recorded algorithm. Invalid algorithms are rejected at parse time. Rules without the field are only recorded under `--provenance` (sha256) |
| `resource_hint` | Table | No | Resource estimation hints for dynamic scheduling — `input_size` and `memory_scale` feed the memory estimator; `runtime` and `io_bound` are parsed but **not consumed** by anything today, and `lint` flags them with `W037` |

> **Run-path field validation.** Rule *names* (charset:
> alphanumeric, `_`, `-`, `:`), `resources.memory`/`memory` formats
> (`<number><G|M|K|T>`), thread counts and `retry_delay` formats are
> validated when the workflow is parsed — an invalid value fails the run
> before any expansion or rendering, so values from a third-party
> `[[include]]` can never reach the rendered docker/scheduler/shell
> command line. Design-level checks (GPU/backend pairing,
> `output_pattern` consistency) stay at expansion time where their
> context-aware diagnostics run.

**Note:** When a rule declares outputs, at least one of `shell`, `script`, or `transform` must be provided. If both `shell` and `script` are defined, they execute sequentially: shell first, then script.

### Environment specification

Declare one backend per rule by default (uncomment the one you need). To ship
an explicit, opt-in priority/fallback chain, declare several backends
together **with** a `prefer = [...]` order — see
[Backend priority and fallback](#backend-priority-and-fallback) below.

```toml
[[rules]]
name = "example"
# Conda
environment = { conda = "envs/tools.yaml" }

# # Pixi
# environment = { pixi = "envs/pixi.toml" }

# # Docker
# environment = { docker = "biocontainers/bwa:0.7.17" }

# # Singularity
# environment = { singularity = "docker://biocontainers/bwa:0.7.17" }

# # Python venv
# environment = { venv = ".venv/" }

# # HPC modules
# environment = { modules = ["gcc/11.2.0", "openmpi/4.1.1"] }

# # Mamba / micromamba (auto-detects binary, same YAML format as conda)
# environment = { mamba = "envs/qc.yaml", mamba_prefix = ".oxo-flow/envs" }

# # Conda with custom prefix
# environment = { conda = "envs/qc.yaml", conda_prefix = ".oxo-flow/envs" }

# # venv with custom requirements file
# environment = { venv = ".venv/", venv_requirements = "envs/dev-requirements.txt" }

# # Reference a named environment group (defined in [env_groups])
# env_group = "qc_env"
```

#### Backend priority and fallback

A single-backend environment stays the default and the strictest form: it
never falls back to another backend. A rule may declare several runnable
backends together **only** with an explicit `prefer = [...]` priority list
(issue #1605):

```toml
environment = { pixi = "envs/pixi.toml", conda = "envs/tools.yaml", prefer = ["pixi", "conda"] }
```

At run time the resolver walks the candidates in `prefer` order and selects
the first backend usable on the execution host (binary present and runtime
usable — Docker also checks that the daemon answers); later entries are an
opt-in fallback, not a silent substitution. `prefer` entries must be known
backend names (`mamba`, `conda`, `pixi`, `docker`, `singularity`, `venv`,
`modules`, `system`), unique, and at least one must be eligible; `system` is
always eligible and is the explicit host-shell opt-in. Declaring multiple
backends without `prefer`, an invalid `prefer`, a `prefer` that selects
nothing, `modules` combined with another backend, or an operator preference
that excludes every declared backend is validation error
[E026](../reference/glossary.md#diagnostic-codes) — also a plan-time gate
for `run`/`dry-run`/`cluster submit`, lock paths, and `env list <workflow>`.
`prefer` is accepted on a rule's `environment`,
`[defaults].environment`, and `[env_groups.*]`.

The operator can override the workflow's selection without editing the
workflow: `OXO_FLOW_ENV_PREFER` (comma-separated backend names) wins over
the workflow's `[cluster] environment_prefer` list. An operator override
replaces the author's `prefer` and restricts eligibility to declared
backends named in it (plus `system` when listed); if it excludes every
declared backend the run fails closed with an actionable diagnostic. Static
spec-file checks (conda/mamba YAML, pixi manifest) apply only to the
candidate(s) in contention for selection — the first host-usable candidate,
or every eligible candidate when none is usable (issue #1649) — so a selected
candidate's missing or invalid spec fails closed while an unused fallback's
spec does not fail the run, `env check`, `validate`, or `dry-run`. The
selected backend is recorded on the checkpoint
(`rule_runs.<rule>.selected_backend`), named by `report`, and switching it —
by editing `prefer`, exporting a different operator preference, or losing a
preferred binary on the host (capability fallback) — invalidates completed
rules like any other environment change. On cluster paths the job-script
wrapping is chosen from the submit host's resolver view (compute-node
availability is not probed; `run` preflight is the local fail-closed gate).
The workflow lock and checkpoint `env_lock_identity` are attributed to the
backend the resolver selects on the host that produced them, so `run
--locked` refuses to silently fall back to a backend different from the
pinned one.

**`container` is not an environment key (E017).** Several neighboring
workflow dialects call the image field `container`; `.oxoflow` names the
backend explicitly. Write `environment = { docker = "image:tag" }` or
`environment = { singularity = "docker://image:tag" }`. The hint is scoped
to environment tables (`[rules.*.environment]`, inline
`environment = { ... }`, `[defaults].environment`,
`[[references]] #N.environment`, and `[env_groups.*]`); a `container` key
anywhere else stays an ordinary unknown key. The vendor-only 10x pipelines
(`cellranger`, `cellranger-arc`, `spaceranger`) have no Bioconda package —
run them from an image you supply and pin its tag. RCTD's `spacexr` R
package is available from Bioconda as `r-spacexr` (currently 2.2.1) and
from Bioconductor: prefer `environment = { conda = "bioconda::r-spacexr=<version>" }`
or a pinned R image; a run-time `remotes::install_github(...)` needs
network and is not reproducible.

**Setup runs with the operator's environment (accepted risk).**
The commands that create or verify an environment (`conda env create -f`,
`pixi install`, `python3 -m venv` plus `pip install -r`, and their
teardown/retry forms) inherit the full ambient environment of the
`oxo-flow` process. Rule shells do not: they run under a cleared
environment plus a fixed allowlist (see
[Rule execution environment](../commands/run.md#rule-execution-environment)),
so a rule with no declared `envvars` cannot read ambient credentials.
Setup is different by design: its inputs are workflow-authored executable
content that can already run arbitrary code as the operator (sdist build
backends, conda post-link scripts), so hiding the environment would be
cosmetic; it is kept because conda, pip, and pixi need proxy, mirror,
index, and CA-certificate configuration to provision anything. The
practical boundary is not to run workflows you do not trust. See
[the environment system reference](environment-system.md).

**Container shell:** `docker`/`singularity` rules run under `bash` inside
the container when the image provides it (falling back to `sh` otherwise).
nf-core-derived images ship bash, and their scripts rely on bash features
(`set -o pipefail`, `[[ ]]`) that the container default `sh` (often dash)
rejects — the re-exec shim keeps these scripts working unmodified.

**Container daemon configuration:** rule shells run under a
cleared environment (see
[`[engine]` — Runtime Disk-Pressure Guard](#engine-runtime-disk-pressure-guard)),
and the local `docker run` / `apptainer exec` wrapper executes inside that
shell. So that a remote docker daemon, an operator-configured image cache,
or site bind mounts keep working, a rule whose selected backend is
`docker` or `singularity` (following the `prefer` order when several are
declared) automatically re-admits these ambient variables (when set):

- Docker CLI: `DOCKER_HOST`, `DOCKER_CONFIG`, `DOCKER_CERT_PATH`,
  `DOCKER_TLS_VERIFY`, `DOCKER_BUILDKIT`
- Apptainer/Singularity: `APPTAINER_CACHEDIR`, `SINGULARITY_CACHEDIR`,
  `APPTAINER_BIND`, `SINGULARITY_BIND`, `APPTAINER_TMPDIR`,
  `SINGULARITY_TMPDIR`, `APPTAINER_LOCALCACHEDIR`,
  `SINGULARITY_LOCALCACHEDIR`

The list is exact-name, never a `DOCKER_*`/`APPTAINER_*` prefix — an
unknown future credential-bearing variable is not admitted by accident —
and it applies only to container rules: the bare (non-container) path's
allowlist is unchanged. The rule's declared
[`envvars`](#environment-variables-envvars) still win over the ambient
copy. Anything else a container tool needs (a proxy setting, a private
registry token, a site variable) requires a rule-level `envvars` entry or
the operator-level `OXO_FLOW_ENV_PASSTHROUGH` list. No `podman` backend is
wired, so `PODMAN_*` is not admitted.

**Cloud job environment:** cloud rules (Kubernetes, AWS
Batch, GCP Batch, Tencent Batch) do not run as shell commands of the
submitting process. The engine writes only the rendered rule command into
the manifest/spec (the Kubernetes Job `args`, the AWS Batch
`containerOverrides.command`, the GCP Batch runnable, or the Tencent
`Task.Application.Command`), so the job's environment is:

- the container image's own `ENV` (or the VM image's environment for a
  GCP Batch script runnable), plus
- the rule's declared `envvars`, which travel inside the command as
  `export K='V'` lines, plus
- the `OXO_FLOW_SENSITIVE_<n>` references for `sensitive = true` config
  values (resolved from the backend's own secret channel).

The submit host's ambient environment is never forwarded: a generated
body carries no `env`/`environment` channel for ambient state (only the
sensitive-value references above create one), and the submit-side CLI
(`kubectl`, `aws`, `gcloud`, `tccli`) runs in the operator's own process
environment, which is likewise never written into the job. Regression
tests pin the boundary per backend
(`kubernetes_job_body_carries_no_submit_host_environment`,
`aws_batch_job_body_carries_no_submit_host_environment`,
`gcp_batch_job_body_carries_no_submit_host_environment`,
`test_sensitive_value_never_in_tencent_batch_body`).

**Stale pixi.lock fallback:** a rule declared with
`environment = { pixi = "envs/pixi.toml" }` installs from the committed
`pixi.lock` beside that manifest. When the pinned package builds have
vanished upstream (fetch 404/410), the engine re-solves from the manifest,
parks the fresh solution as `pixi.lock.new` beside the committed lock
(never silently overwriting it), and marks the run's environment
reproducibility as **degraded** in the report. Adoption, the package-level
diff warning, and the `--strict-envs` opt-out are covered in
[Stale pixi.lock fallback](../commands/run.md#stale-pixilock-fallback).

**Inline conda package lists:** besides a YAML path, a conda/mamba spec may
be a channel-qualified **package list** — the concise form for rules whose
environment is a handful of pinned tools:

```toml
[[rules]]
name = "qc"
environment = { conda = "bioconda::fastp=0.23.4 bioconda::samtools=1.24" }
```

Whitespace- or comma-joined packages are the same list. Every package must
be channel-qualified (`channel::name=version`) and match the strict package
charset — the tokens are rendered as separate `conda create` arguments, so
shell metacharacters are still rejected (E016). The env name is derived
from the first package plus a content hash of the whole list: identical
package sets share one environment, a changed set builds a fresh one.
Specs without `::` (paths, lockfiles) keep the YAML-path semantics.

**Singularity spec shapes:** a `singularity` spec is either a **pull URI**
(`docker://`, `library://`, `oras://`, `https://`) — the engine pulls and
converts it to a SIF in the workdir on first use, reusing the SIF when it
exists — or a **local SIF path** (e.g. a site image store's
`/data/images/bwa_0.7.17.sif`), which is used as-is with no pull step. A
local path that does not exist fails the rule with a clear diagnostic. On
the cluster path (SLURM, PBS, SGE, LSF), a pull URI is resolved on the
submit host before any job script is rendered: pulled mirror-aware
(`OXO_REGISTRY_MIRRORS`) into `<env-cache>/<derived>.sif` (default
`<workdir>/.oxo-flow/env-cache`, `run --cache-dir`), accepted from a
pre-staged SIF there, or mapped through `[cluster.singularity_sifs]` — a
`[cluster]` table mapping workflow-declared pull URIs to absolute
pre-staged SIF paths shared with compute nodes
(`"docker://..." = "/shared/sifs/...sif"`). The cache dir and mapped SIF
paths must live on a filesystem shared with compute nodes. Pulled SIFs carry
a `.source.json` sidecar (declared URI, size, SHA-256) verified once per
submission for each unique SIF/spec on cache hits; pre-staged SIFs without
one are accepted, while mismatches fail closed. Distinct declared URIs
resolving to the same SIF path during one submission (including mapped paths
alongside cache-derived ones) fail closed; mapped targets are operator-
explicit and not source-record verified, and changing a mapping does not
invalidate completed rules. Digest-pinned URIs
(`docker://repo/image@sha256:...`) are recommended when tag mutability
matters. The job script execs the resolved local SIF path, so compute nodes
need no registry access; a missing local SIF path or resolution failure
aborts before submission (and `--skip-env-setup` disables submit-host
pulls). `cluster submit` also accepts `--singularity-sif URI=PATH`.
Kubernetes renders container environments as pod images (#1388); cloud batch
backends are unchanged. See [Run on a cluster](../how-to/run-on-cluster.md#environment-wrapping).

**GPU passthrough (`gpus`):** `environment = { docker = "nvcr.io/nvidia/clara-parabricks:4.4.0-1", gpus = "all" }`
passes the host's GPU devices to the container via docker's
`--gpus <value>` (also `"0"` or `"device=0,1"`). Requires
nvidia-container-toolkit on the host. Declaring `gpus` without a docker
image is a validation error — the flag would otherwise be silently
ignored on system/conda backends. Effective selection is checked too:
`validate` rejects (`E002`) a spec whose statically selected backend (author
`prefer`, operator preference) is not docker, and `run`/`dry-run`/`cluster
submit` plus lock generation and `run --locked` fail closed when the
resolver's host-effective selection would land on a non-docker backend
(e.g. a host-capability fallback), so `gpus` is never silently dropped.
(Singularity `--nv` passthrough is not implemented yet; `gpus` with a
`singularity` image is rejected for now.)

#### Named Environment Groups (`[env_groups]`)

Instead of repeating the same environment spec across multiple rules, define
named groups once in `[env_groups]` and reference them via `env_group`:

```toml
[env_groups.qc_env]
conda = "envs/qc.yaml"

[env_groups.align_env]
conda = "envs/alignment.yaml"

[[rules]]
name = "fastqc"
env_group = "qc_env"
input = ["raw/{sample}.fastq.gz"]
output = ["qc/{sample}_fastqc.html"]
shell = "fastqc {input} -o qc/"
```

Rules using `env_group` inherit the full environment specification from the
named group. The `env_group` spec takes precedence over an inline
`[rules.environment]`; the inline spec is only used when no `env_group` is set
(or the named group does not exist), followed by `[defaults] environment`.

A group that is **declared but empty** (`[env_groups.<g>]` with no backend key)
still wins the selection and contributes nothing, so the rule silently runs in
the system environment — `env list` labels it `system` with no other signal.
`lint` reports this as warning `W043` on every rule that selects the empty
group (the group name reads as isolation while the shell gets the bare host).

This precedence is the execution precedence, not just a listing convenience:
`run`, `dry-run`, cluster submission, and the run monitor's DAG status fold
the winning spec onto each rule before scheduling, and `env list` / `env check`
call the same resolver — so a rule declaring both an `env_group` and an inline
`environment` is reported AND executed with the group's backend. (Before
the listing honored the group while execution silently used the
inline spec.) The web editor's rule summaries and DAG canvas resolve each
rule's environment through the same `resolve_environment`, so
the canvas paints the `env_group` backend the run executes rather than the
losing inline spec it used to read.

**`{config.<key>}` in environment specs (issue #1718).** Every string field of
an environment spec — `conda`, `mamba`, `pixi`, `docker`, `gpus`,
`singularity`, `venv`, `modules` entries, `conda_prefix`, `mamba_prefix`,
`venv_requirements`, `prefer` entries — expands `{config.<key>}` against the
live `[config]` table (CLI overrides and profile defaults included), whether
the spec comes from the rule's inline `environment`, an `env_group`, or
`[defaults] environment`:

```toml
[config]
ref_image = "docker://sbgenomics/bwa:0.7.17"

[env_groups.align_env]
singularity = "{config.ref_image}"

[[rules]]
name = "align"
env_group = "align_env"
# runs with singularity = "docker://sbgenomics/bwa:0.7.17"
```

The raw templates stay on `[env_groups]` / `[defaults] environment` (and on an
inline rule `environment` until `apply_defaults` materializes the expanded
spec onto the rule). Every override and profile merge happens before
`apply_defaults`, so the effective spec a run executes always reflects the
final `[config]` table. As everywhere else, a reference to a key absent from
`[config]` is [E005](glossary.md#diagnostic-codes) at `validate` and at the
`run`/`dry-run` plan-time gate.

### Environment Variables (`envvars`)

Inject rule-specific environment variables directly into the execution context:

```toml
[[rules]]
name = "deep_learning"
shell = "python train.py"

[rules.envvars]
CUDA_VISIBLE_DEVICES = "0"
PYTHONPATH = "./src"
```

Variables defined here are available to the main `shell` command as well as all lifecycle hooks (`pre_exec`, etc.).

### Parameters (`params`)

Define custom variables for use in shell templates. Unlike `[config]`, which is global, `params` are specific to a single rule and take precedence during interpolation:

```toml
[[rules]]
name = "count_reads"
shell = "samtools view -c -q {params.min_qual} {input} > {output}"

[rules.params]
min_qual = 20
```

### Script Execution (`script`)

The `script` field allows you to execute external script files (Python, R, etc.) with automatic interpreter detection.

```toml
[[rules]]
name = "analyze"
script = "scripts/analysis.py --min-quality {params.q}"
interpreter = "python3" # Optional: overrides auto-detection
```

The script file is the first token, or — for an interpreter-led
declaration (`python scripts/gen.py`, `bash scripts/x.sh`,
`/usr/bin/env python scripts/x.py`, `/usr/bin/python3 scripts/gen.py`,
`python3.11 scripts/x.py`) — the script argument after the interpreter;
the remaining tokens (and the interpreter itself) are the command
prefix/arguments. The file is part of the rule's identity: the
engine fingerprints its **content** as well as its path, so an in-place
edit re-executes the rule on the next run, and the workflow lock pins the
same digest (`LOCK-008` on drift). For these static checks, shell-expanded
tokens (`$PWD/…`, `~/…`, `$VAR`, backticks, unquoted wildcards/operators),
engine placeholders still present, and forms with no identifiable script file
(`python -m module`, inline code) are dynamic: they get no content tag, no
lock pin, and no existence error. A shell-quoted or backslash-escaped literal
path (spaces, parentheses, and other punctuation inside one shell word) is
static and is checked/pinned like any other path — the same token the executor
anchors. (`$`, backticks, and engine `{...}` placeholders are conservatively
dynamic even inside quotes.) Wildcard/config expansion runs before a run
fingerprints the rule, so expanded per-instance script files are
content-checked; the as-authored
wildcard declaration seen by `validate`/`lint` and the lock is not statically
resolvable. A static path that does not exist is a plan-time error (`validate`
E025, lint W045).

At execution an interpreter-led declaration runs as written: the declared
interpreter prefix — or the explicit `interpreter` override, which replaces
the declared interpreter token even when no script file is identifiable
(`python -m module`, a dynamic path, inline code); an `env -S` split-string
token that bundles flags (`'python3 -u'`) is left intact rather than dropping
those flags — invokes the script file, only the script-path token is anchored
to the workflow directory when `--workdir` differs (a shell-quoted script path
is anchored as one shell word), and every remaining token is passed through
as arguments. The interpreter token and arguments are never treated as the
script path or prefixed with the workflow root. Flags that take a separate
value (`python -X utf8`, `python -W ignore`, `bash -o pipefail`, `perl -I lib`,
`julia --threads auto`, `ruby --dump insns`, `Rscript --encoding UTF-8`,
`bash --rcfile file`, `env -u NAME`) are consumed with their values and never
mistaken for the script path; plain `R`'s `--file=FILE`/`-f FILE` form names
the script file itself and is checked and anchored at its value. `Rscript`
supports neither `--file=FILE` nor `-f FILE`; its space-separated
`Rscript --file FILE` leaves `FILE` as the positional script (Rscript warns
and runs it), so that form is checked and anchored too; other invalid
`--file`/`-f` forms are not treated as scripts. Julia's `--project`,
`--optimize`, `--debug-info`, and `--min-optlevel` take only attached values:
standalone flags keep the next token as the script
(`julia --project scripts/x.jl`, `julia --optimize scripts/x.jl`). Short
`-O`/`-g` require a level argument (`-O2`/`-O 2`, `-g1`/`-g 1`), so
`julia -O scripts/x.jl` consumes the path as the level value rather than
resolving it as a script. Inline code or module forms (`bash -c`/`-lc`,
`python -c`/`-Bc`/`-m`, `julia -m`/`--module`, `perl -e`/`-ne`) are never
treated as script files. An `env -S` split string
that selects inline code or a module (`'python3 -m pkg'`,
`'bash -c ...'`) is a no-script form; a script path embedded inside the split
string itself is not anchored or statically checked. A path-qualified first
token that shares an interpreter basename (`scripts/R`, `scripts/env`,
`scripts/bash`) is a bare script path unless its path looks like an
interpreter location (a `bin`/`shims` component or an `/opt` path), so its
path-like arguments are not mistaken for script files. A bare script path
keeps the detection order below and prepends the resolved interpreter. A form
with no identifiable script file runs as the declared shell command without
script anchoring; no existence error, content tag, or lock pin applies to it.
A relative glob in a bare script path is prefixed so the shell expands it
under the workflow root; shell-expanded tokens (`$PWD/…`, `~/…`, `$VAR`) stay
for the shell to resolve and are not anchored.

**Interpreter Detection Order:**

1.  **Explicit `interpreter` field** on the rule. For an interpreter-led
    `script` declaration this replaces the declared interpreter token
    (preserving flags and an `/usr/bin/env` wrapper; an `env -S` split string
    that bundles flags in one token is left intact); for a bare script path it
    chooses the interpreter prefix.
2.  **Custom `[workflow.interpreter_map]`** in the metadata (bare script
    paths only).
3.  **Built-in defaults** based on file extension (bare script paths only).

**Interpreter Path Validation:** every explicit rule-level `interpreter`
and every value in `[workflow.interpreter_map]` that contains a path
separator is validated when the workflow loads. Bare command names
(`python`, `Rscript`) are always allowed; absolute paths must live under a
safe directory (`/usr/bin`, `/usr/local/bin`, `/bin`, `/opt`, `/home`,
`/Users`). Rejected: relative paths containing a separator (`./evil`,
`bin/evil`), paths whose prefix merely resembles a safe directory
(`/home_evil/x`, `/opt_bad/x`), Windows drive-letter/backslash paths, and
anything containing `..`.
A rejected value is a **hard error**: workflow loading/validation refuses
the workflow (`oxo-flow validate` reports the load-time validation error
and exits non-zero; the formatter's rule-validation diagnostic family is
`E002`), so `validate`, `dry-run`, and `run` all refuse it before any plan
or command is produced — including rules that would otherwise be skipped
for missing optional inputs or fresh outputs. At run time command
construction re-checks the value as defense in depth rather than silently
running the script under an auto-detected interpreter.

### Lifecycle Hooks

Hooks allow you to run auxiliary logic at different stages of a rule's life:

```toml
[[rules]]
name = "process_data"
shell = "python process.py"
pre_exec = "mkdir -p tmp_workspace"
on_success = "echo 'Success!' | slack-notify"
on_failure = "rm -rf tmp_workspace && echo 'Cleanup done'"
retries = 3
```

- **`pre_exec`**: Runs *before* the main command. If it fails, the rule is aborted.
- **`on_success`**: Runs only after the main command completes with exit code 0.
- **`on_failure`**: Runs if the main command fails, *after* all `retries` have been exhausted.

Hook commands support the same `{config.x}` / `{input}` / `{output}` placeholder expansion as `shell`.

**Cluster submission (issue #1599).** On `oxo-flow run --profile <name>`,
`pre_exec` is rendered into the job script — after the `envvars` exports and
`shell_prelude` and before the rule body, in a subshell whose guard writes a
`.started` marker under `.oxo-flow/pre_exec/<token>/<hash>` *before* the hook
runs and an `.ok` marker only *after* it succeeds; any failure — including `exec` replacing the shell,
`trap - EXIT; false`, or a signal kill — leaves `.started` without `.ok` and
aborts the job before the rule runs (fail-fast, matching the local executor;
the subshell keeps `set -e` active inside a multiline hook). Markers are keyed
by a per-submission token and removed after the rule settles, so a stale
marker can never suppress a later legitimate `on_failure`. `on_success` /
`on_failure` run on the submit host when the scheduler settles the rule:
`Success` fires `on_success`, `Failed` / `TimedOut` fire `on_failure`, and
`Cancelled` / `Skipped` fire neither. A failed `pre_exec` means the rule never
started, so the settle step suppresses `on_failure` (matching the local
executor). An interrupt (Ctrl-C / SIGTERM / SIGHUP) records the in-flight
rules it cancels as `Failed` (`interrupted by <signal>`) and fires their
`on_failure` once; a poll timeout likewise records the cancelled in-flight
rules as `Failed` (`poll timeout exceeded`) and fires their `on_failure` once.
Settle-time rule and workflow hooks
(`on_success` / `on_failure` / `on_complete` / `on_error`) are best-effort (a
hook failure or timeout only warns). Standalone `oxo-flow cluster submit`
renders scripts only: it applies `shell_prelude` and the same unbound
placeholder gate and per-submission marker token as `run --profile`; it
accepts `pre_exec` (embedded in the generated script) but **rejects**
`on_success`/`on_failure` at plan time, naming the offending rule and field,
instead of silently dropping them on the scheduler; workflow-level
`on_complete`/`on_error` are rejected there the same way.

Hooks are bounded like rule shells: their stdout/stderr is captured through the same
capped collector (a chatty hook can no longer grow the engine's memory without
limit), and each hook gets a timeout — 300 s by default, overridable with
`OXO_FLOW_HOOK_TIMEOUT_SECS` (invalid or `0` values fall back to the default).
A `pre_exec` hook that trips the timeout aborts the rule (same as a failed
`pre_exec`); settle-time rule-level and workflow-level hooks time out as a
warning, since they are best-effort. Inline `pre_exec` in a cluster job script
runs under the job shell itself, so the scheduler/job governs its time — the
CLI hook timeout does not separately apply there, and a cluster `pre_exec` has
no cluster-side timeout.

**Output validation:** After a rule's shell command exits successfully (exit code 0),
oxo-flow verifies that all declared `output` files exist on disk. If any declared output
is missing — for example, because a multi-step shell script's cleanup step masked an
earlier tool failure — the rule is treated as **failed** (with exit code sentinel `-1`)
and the `on_failure` hook runs instead of `on_success`. This prevents silently broken
rules from being checkpointed as "completed" and skipped on resume.

---

### Resources (extended)

For rules needing GPU, disk, or time limits, use the `resources` sub-table:

```toml
[[rules]]
name = "gpu_task"
input = ["data.h5"]
output = ["model.pt"]
shell = "python train.py"

[rules.resources]
threads = 8
memory = "64G"
gpu = 1
disk = "200G"
time_limit = "48h"
```

Declared `disk` requirements are checked against the working directory's
free space before a run starts — a shortfall prints a warning (the run
proceeds; the warning exists so long jobs don't fail mid-pipeline).

| Field | Type | Example | Description |
|---|---|---|---|
| `threads` | Integer | `8` | Number of CPU threads |
| `memory` | String | `"16G"` | Memory allocation |
| `gpu` | Integer | `1` | Number of GPUs — mapped to cluster scheduler directives, but **metadata-only on the local executor unless** the run enables a local GPU capacity with `--max-gpus` / `OXO_FLOW_MAX_GPUS` (see [Local GPU capacity](#local-gpu-capacity)); `lint` reports it as `W044` |
| `disk` | String | `"200G"` | Local disk space |
| `time_limit` | String | `"48h"` | Wall-time limit |
| `partition` | String | `"gpu"` | HPC partition/queue to submit to. Must be a single token: non-empty, no control/ANSI escape characters, no whitespace or comma, and not starting with `-` (rejected at load time, issue #1794) |
| `groups` | Table | `{db_conn = 1}` | Resource group consumption tracking |
| `numa_node` | Integer | `0` | Pin the command to a specific NUMA node via `numactl` (topology is discovered at run start when any rule sets this or `numa_pin`; see [NUMA pinning](#numa-pinning)) |
| `numa_pin` | Bool | `true` | Auto-select the optimal NUMA node for the rule's memory request and wrap the command with `numactl` |

---

## Resource Management

### Declaration vs Enforcement

Local execution treats the declarations as **scheduling constraints**, not as
OS-level isolation: the engine admits rules against a resource pool so
concurrent rules do not oversubscribe what they declared, but it does not wrap
a rule in a cgroup that enforces the declaration. On HPC/cluster backends the
declarations are translated to scheduler directives and the scheduler enforces
them.

**Enforced by the local scheduler:**

- `threads` — reserved from the pool for the rule's lifetime. Pool capacity is
  the detected CPU count (affinity/cgroup aware), or `--max-threads` /
  `[resource_budget] max_threads` when set. Two rules whose combined
  reservations exceed the pool do not run together.
- `memory` — reserved the same way (a rule with no `memory` reserves 0). Pool
  capacity is detected RAM + swap clamped to any cgroup memory limit, or
  `--max-memory` / `[resource_budget] max_memory` when set. Two rules whose
  combined declared memory exceeds the pool do not run together.
- `[resource_groups]` consumed through `resources.groups` — a hard capacity
  pool: a request above the declared `max` fails fast, and at capacity the
  `wait` policy queues (the waiter queue is strict FIFO — priority aging
  orders only the ready list, not this queue) or fails. This is the enforced
  mechanism for any consumable the built-in pool does not model.
- `gpu` / `gpu_spec` — **only when the run opts in** with `--max-gpus N` (or
  `OXO_FLOW_MAX_GPUS=N`): a capacity-level pool admits at most `N` GPU units
  across concurrently running rules. Demand is
  `max(resources.gpu, resources.gpu_spec.count)` and the reservation is
  `min(demand, N)`, so an over-capacity rule reserves the whole pool and runs
  alone (see [Local GPU capacity](#local-gpu-capacity)).
- `time_limit` — the rule's process tree is killed at the deadline (SIGTERM,
  then SIGKILL after a grace period) and the rule fails with the timeout
  diagnosis.

A request larger than the whole pool is clamped to the pool for admission, so
the rule runs alone rather than alongside a neighbour that would exceed the
pool. The declaration is a scheduling reservation, not a hard cap: a tool
that consumes more memory than it declared can still be OOM-killed by the OS.

The capacity advisory `run`/`dry-run` print is a separate host-fit check, not
the scheduler's verdict: it compares each rule's declared threads and memory
against the CPU count from `num_cpus::get()` and the host's total RAM from
`sysinfo`, not against the executor's pool ceilings. It does not apply
`--max-threads`/`--max-memory` or `[resource_budget]` caps, and its memory
figure excludes the pool's swap and cgroup adjustments. The two can therefore
disagree: on a host whose `num_cpus::get()` reports at least 8 threads, 8
threads under `--max-threads 4` is clamped to the pool and runs alone without
an advisory; on a host with 8G RAM + 8G swap and no tighter cgroup memory
limit (so the pool stays at 16G), 9G prints the host-RAM warning yet can
still run beside a 6G rule. Treat the advisory as a host-fit hint; the pool
is the scheduling truth.

**Not enforced locally by default:**

- `gpu` / `gpu_spec` — unless the run sets a local GPU capacity, a GPU
  declaration is metadata on the local path and neither gates dispatch nor
  serializes GPU rules (the local executor prints a warning when such a rule
  starts, and `lint` reports `W044`). Enable capacity-level enforcement with
  `--max-gpus N` / `OXO_FLOW_MAX_GPUS=N`, declare a
  `[resource_groups.<pool>]` pool and consume it through `resources.groups`,
  or run through a cluster profile that maps the GPU directive.
- `disk` — checked against the workdir volume before the run (a shortfall
  prints a warning) and monitored by the `[engine]` disk-pressure guard; it is
  never a per-rule reservation or a scheduler directive.
- `partition` — cluster selection, ignored by the local executor. Validated at load time like the profile `partition` (a plain partition/queue token: non-empty, no control/ANSI escape characters, no whitespace or comma, not starting with `-`); see the `[cluster]` section below.
- `numa_node` / `numa_pin` — applied by wrapping the command with `numactl`
  (CPU/memory placement), not a scheduling reservation.

**HPC clusters:**

- Resources translated to scheduler directives (SLURM, PBS, SGE, LSF, k8s,
  AWS Batch). GPU mapping is per backend: SLURM/PBS/SGE prefer `gpu_spec`
  when present, LSF reads only `resources.gpu` (a `gpu_spec`-only rule warns
  and renders no directive), and Kubernetes/AWS Batch prefer `resources.gpu`
  and fall back to `gpu_spec.count`. GCP Batch's generator omits the
  allocation-policy accelerator fields, and
  Tencent Batch's API has no GPU field — see
  [execution backends](execution-backends.md#gpu-mapping).
- Scheduler enforces limits - jobs requesting more than allocated will fail
- No submit-host capacity warnings: the job runs on a scheduler node, so the
  submit host's RAM/thread count is not the relevant ceiling

### Local GPU capacity

A GPU declaration has three distinct meanings, and they must not be confused:

1. **Cluster declaration** — `resources.gpu` / `resources.gpu_spec` render the
   backend's scheduler directive (see the per-backend mapping above). The
   scheduler allocates the actual devices.
2. **Local scheduling demand** — **opt-in**. `oxo-flow run --max-gpus N` (or
   `OXO_FLOW_MAX_GPUS=N`; the flag wins) turns the declaration into a
   capacity-level constraint: at most `N` GPU units may be held by
   concurrently running rules. A rule's demand is
   `max(resources.gpu, resources.gpu_spec.count)` — the fields are alternative
   spellings, never summed — and its reservation is `min(demand, N)`. A rule
   whose demand exceeds `N` reserves the whole pool and runs alone. Release
   credits the stored reservation on success, failure, and cancellation.
   On reservation, the rule is pinned to the lowest free logical device
   indices (`0..N-1`) via `CUDA_VISIBLE_DEVICES` and `HIP_VISIBLE_DEVICES`;
   a rule's explicit `envvars` entries for those keys win. Pinning covers
   host-process backends (`system`, `conda`, `mamba`, `pixi`, `venv`,
   `modules`) and Singularity/Apptainer, which inherits the host environment
   into the container. Docker does not forward the variables; its own
   `environment.gpus` flag controls device exposure there.
   Unset or `0` disables the pool (the historical metadata-only behavior),
   and an explicit `--max-gpus 0` overrides a set env; a non-numeric or
   negative `OXO_FLOW_MAX_GPUS` is a hard error on the local path. The pool
   is **local-only** (`run --profile` ignores flag/env with a warning,
   without parsing the env, and leaves the rendered GPU directives unchanged)
   and **per run** (two independent `oxo-flow run` processes do not
   coordinate; that would need a host daemon).
3. **Docker passthrough** — `environment.gpus` is unrelated to scheduling: it
   renders `docker run --gpus <value>` for the container runtime and is not
   counted as demand by the local pool.

The local pool does **not** enumerate physical GPUs or isolate device
memory/compute. Device assignment is logical: the reserved slot maps to a
visibility index, which assumes the host exposes at least `N` devices and
that the tool honors `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES`. Vendor
topology enumeration was researched and is not uniformly available (NVML is
NVIDIA-only; AMD/Intel expose CLI/sysfs interfaces; Apple provides no
visibility environment), so the engine does not pretend to manage physical
devices — see
[LIMITATIONS.md](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md).

### Cost budget (`[resource_budget] max_cost`)

`[resource_budget]` also carries an optional spend cap that turns the
resource ledger from accounting into enforcement. `max_cost` stops
scheduling **new** ready rules once the run's
accrued cost reaches the declared amount — it never kills or rolls back a
rule that is already in flight.

```toml
[resource_budget]
max_cost = { amount = 10.0, currency = "USD", cpu_second_rate = 0.0001, gb_second_rate = 0.00002 }
```

| Field | Type | Required | Description |
|---|---|---|---|
| `amount` | Number | Yes | The spend cap, in `currency`. Must be greater than `0` |
| `currency` | String | Yes | A non-empty label (ISO-ish, e.g. `"USD"`). Compared for **equality only** — there is no FX conversion |
| `cpu_second_rate` | Number | No | Cost per accrued CPU-second |
| `gb_second_rate` | Number | No | Cost per accrued GB-second (`max_rss_bytes / 1e9 * wall_time_secs`, summed per rule) |
| `on_unknown` | String | No | Behavior when accrual cannot be computed — `"refuse"` (the default, fail-closed) or `"report"`. Any value other than these two is rejected at validation (a load-time config error naming both legal values), never silently treated as `"report"` |

At least one rate must be present and **strictly positive** when `max_cost` is
declared. A rate of `0` is allowed *alongside* a positive one (that metric
contributes `0` to the accrual), but an absent rate means that metric is
simply **not priced**, and a budget whose only rates are `0` is rejected — it
would accrue a constant `0` and never trip. The whole table is validated at
load time (like `max_threads`/`max_memory`), so `validate`, `lock`, `lint`,
`run`, `dry-run`, the cluster path, and web admission all reject a malformed
budget with the same message. Unknown keys inside `max_cost` (inline table,
dotted keys, or a `[resource_budget.max_cost]` sub-table) are rejected with
`E017` and a did-you-mean suggestion, like any other table.

Cost is accrued from user-declared rates — never vendor billing — over the
rules that actually executed in the current invocation:

```text
accrued = cpu_second_rate * sum(rule.cpu_seconds)
        + gb_second_rate   * sum(max_rss_bytes/1e9 * wall_time_secs)
```

**Unknown is never zero.** If a configured rate depends on a metric that any
executed rule did not report, the accrual is `null` (never `0`) and the
offending rule names are listed. A budgeted run then either refuses
(`on_unknown = "refuse"`, the fail-closed default) or keeps running and
reports the unbounded residual (`on_unknown = "report"`). Under `"report"`
the cap does **not** bind while the accrual is unknown — the run continues to
dispatch, and at completion the unknown residual is surfaced in the run
summary (`--json` `cost_budget` with `accrued: null`, `unknown_rules`,
`on_unknown: "report"`, and `pending_ready: []`), a `Cost budget:` console
line naming the offending rules, and the ledger's `cost_accrual` — so it is
never silently ignored but is also not enforced. A currency
mismatch between the budget and a rule's own reported cost is **always**
fail-closed.

Enforcement happens at the scheduler dispatch gate — the same place the
disk-pressure guard withholds new work:

- When `accrued >= limit` (or accrual is unknown under `refuse`), no new
  ready rule is dispatched. In-flight rules run to completion; they are not
  killed or rolled back.
- Once nothing is in flight and no new work may dispatch, the run aborts
  observably with the structured run status `cost_budget_exceeded` — the
  same shape as the disk-pressure Hold abort: the checkpoint is saved, a
  message names the method, the accrued amount (or "unknown"), the cap, and
  any unknown residual, then the run exits non-zero. A latched budget stop
  takes precedence over the DAG deadlock diagnosis (exactly as the
  disk-pressure Hold park does): a capped run whose remaining rules are
  blocked on a failed upstream ends as the budget outcome, never as a
  "Deadlock detected" mis-report.
- A cap breach on the run's LAST settle leaves nothing stranded: the run
  then ends by its own counts (`completed` or `failed`), but the `--json`
  summary carries the `cost_budget` detail (final accrual against the cap)
  and the console says so loudly — a terminal breach is never invisible,
  locally or on the cluster path.
- A run that completed under `on_unknown = "report"` with an unknown accrual
  carries the same `cost_budget` detail with `accrued: null` and
  `pending_ready: []` and prints a `Cost budget:` line naming the offending
  rules; its status and exit code stay governed by the run's own counts.
- A workflow with no `max_cost` behaves byte-identically to before.
- The cluster path (`run --profile`) enforces the same accrual and stops new
  submissions at the cap. Its cost stop is identified by the driver's own
  error carrying the gate's message — a deadline or stall failure that
  follows a latched cap keeps its real identity and is never re-labelled as
  a budget stop.

See [Resource budgets](../how-to/resource-tuning.md#resource-budgets) for
the operational walk-through and
[`report` → Resource ledger](../commands/report.md#resource-ledger-resource-ledger)
for the `budget` / `cost_accrual` fields the ledger surfaces.

### Platform Detection

| Platform | Thread Detection | Memory Detection |
|---|---|---|
| Linux | `num_cpus` crate | `sysinfo` crate |
| macOS | `num_cpus` crate | `sysinfo` crate |

### Validation Warnings

When a rule declares resources exceeding system capacity, oxo-flow emits warnings during validation but does not block execution:

```
⚠️  rule 'bwa_align' requests 128 threads but system has 64 (will oversubscribe)
⚠️  rule 'big_sort' requests 128GB but system has 32GB (may OOM)
```

This allows intentional oversubscription for testing or when user knows better.

### Cleanup Behavior

oxo-flow automatically cleans up temporary outputs:

| Scenario | Cleanup |
|---|---|
| Success + `temp_output` | Kept — no success-path cleanup runs; mark `temporary = true` instead if you want outputs deleted after the run |
| Failure + `temp_output` | Cleaned to prevent stale partial files |
| Failure + declared `output` | Partial outputs created by the failed attempt are deleted; **all** pre-existing declared outputs are moved aside as `<name>.oxo-failed` (modified or untouched — a stale file from an earlier run era would otherwise block the re-execution the recorded failure schedules with `File exists` errors) |
| Transform with `cleanup=true` | Chunk files cleaned after the whole run finishes successfully (kept on failed runs for debugging). The map rules are tombstoned like `temporary` outputs: a re-run skips them while the combine stays complete, and regenerates them via cascade-up when the combine needs them again |
| Success + `temporary = true` | Outputs deleted after the run once every dependent rule has completed; a tombstone is recorded in the checkpoint so a later run that needs the outputs regenerates the rule first (lazy cascade-up). Leaf rules (no dependents) keep their outputs. With `[engine]` thresholds configured, this post-run deletion only fires when free space is below `reclaim_free_disk` at run end — with disk comfortable the outputs are kept so later runs skip the producer (see the [engine] notes). For `output_pattern` rules, deletion is per recorded instance (only the concrete paths that ran and completed); patterns that cannot be expanded produce a warning naming the rule instead of a silent no-op. If a dependent has not completed yet, the outputs are kept and a warning names the rule and its pending dependents — a later run (or resume) cleans them up once the dependents finish |

`temporary` is for whole intermediates (e.g. multi-GB per-sample BAMs kept
only until the queue-level callers finish): the deletion is checkpoint-aware,
so a plain re-run skips the rule and does NOT regenerate the file — it comes
back only when a dependent actually needs it again.

**Failed-rule output invalidation.** A rule that fails mid-write must never
leave partial outputs that the freshness gate would mistake for a completed
run. Before executing, the engine snapshots each declared output's existence
and modification time; when the rule fails (non-zero exit, timeout, or
missing outputs after an exit-0 shell), the declared outputs are
invalidated: files created during the attempt are deleted, and every
pre-existing declared output moves aside as `<name>.oxo-failed` — modified
or untouched. The recorded failure schedules a re-execution,
and a stale file surviving at the declared path would block that re-run
inside the script (`ln: File exists`, `mv: cannot move ... File exists`);
move-aside keeps it recoverable, and `protected_output` remains the escape
hatch for files that must survive any failure. The next run then
re-executes the rule instead of skipping it as up-to-date. Note this
covers failures the engine observes; a hard kill (`SIGKILL`) mid-rule can
still leave outputs behind, since no cleanup code runs — the `--rerun`
flag is the escape hatch for that case.

### Timeout Enforcement

On Unix systems (Linux, macOS), a timeout kill walks the rule's **process
subtree** rather than a process group — rules deliberately run inside the
run's process group ("one run = one process group"), so the engine snapshots
parent→child links via sysinfo and signals each descendant individually,
deepest first: SIGTERM to the whole subtree, a 10-second grace poll for
survivors, a re-scan for descendants spawned during the window, then SIGKILL
to whatever remains:

```toml
[rules.resources]
time_limit = "4h"  # SIGTERM → grace → SIGKILL escalation after 4 hours
```

### GPU Specification

For detailed GPU requirements:

```toml
[rules.resources.gpu_spec]
count = 2
model = "A100"           # SLURM: --gres=gpu:a100:2
memory_gb = 40           # SLURM: --mem-per-gpu=40G
compute_capability = "8.0"  # For filtering (not scheduler directive)
```

Note: PBS/SGE GPU syntax varies by site. Use `extra_args` for site-specific flags.

GPU declarations are **metadata by default** on the local executor: without
an opt-in they neither gate dispatch nor serialize GPU rules (`lint` reports
the advisory `W044` and a local run warns when the rule starts). Pass
`--max-gpus N` (or set `OXO_FLOW_MAX_GPUS=N`) to turn the declaration into a
local **capacity pool**: demand is `max(resources.gpu,
resources.gpu_spec.count)`, and each admitted rule is pinned to distinct
logical device indices through `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES`
(explicit `envvars` win). This is capacity plus best-effort device pinning,
not memory/compute isolation; Docker does not forward those variables, while
host-process backends and Singularity/Apptainer do. Use a cluster profile
for scheduler-mapped GPU directives, or `[resource_groups]` +
`resources.groups` for a named local pool. See [Local GPU
capacity](#local-gpu-capacity).
Backend mapping differs: SLURM/PBS/SGE prefer `gpu_spec` when present
(falling back to `resources.gpu`), LSF reads only `resources.gpu` (a
`gpu_spec`-only rule warns and renders no directive), and Kubernetes/AWS
Batch prefer `resources.gpu` (falling back to `gpu_spec.count`). Full backend
coverage, including the GCP Batch and Tencent Batch omissions, is in
[execution backends](execution-backends.md#gpu-mapping).

### Resource Hints

When exact requirements unknown, provide hints for estimation:

```toml
[rules.resource_hint]
input_size = "medium"     # small (~1GB), medium (~10GB), large (~100GB), xlarge (~500GB)
memory_scale = 2.0        # Estimated memory = input_size × scale
runtime = "slow"          # reserved: parsed, but not consumed by the scheduler — `lint` flags it with W037
io_bound = true           # reserved: parsed, but not consumed by the scheduler — `lint` flags it with W037
```

Memory estimation formula: `estimated_mb = input_size_mb × memory_scale`. The
`runtime` and `io_bound` hints are reserved scheduler knobs: only
`input_size` and `memory_scale` are consumed today, and `lint` flags every
use of the reserved two with `W037`. For enforced limits declare
`resources.time_limit` / `resources.memory` / `resources.threads` instead.

### NUMA pinning

On multi-socket hosts, rules can be pinned to a NUMA node so memory
bandwidth stays local to the cores running the job:

```toml
[[rules]]
name = "bwa_align"
# ...
[rules.resources]
numa_pin = true          # auto-select the node with the most free memory
# or: numa_node = 0      # pin to an explicit node id
```

- Setting `numa_pin` or `numa_node` on any rule — or `numa_aware = true` in
  the `[engine]` section — triggers hardware topology discovery when the run
  starts (Linux sysfs / macOS sysctl).
- At execution the command is wrapped with `numactl --cpunodebind=<node>
  --membind=<node>`. The node is the explicit `numa_node`, or auto-selected:
  the first node whose memory fits the rule's request, falling back to the
  node with the most memory (node `0` as a last resort).
- Topology discovery is Linux/macOS only; on other platforms the wrapper is
  skipped.

---

## Script Execution

`shell` commands run through `bash` (falling back to `sh` when bash is
unavailable), so bashisms — brace expansion, `[[ ]]` conditionals, process
substitution, `$(( ))` arithmetic — work in rule shells.

### Script Field

Execute a script file instead of (or in addition to) a shell command:

```toml
[[rules]]
name = "analysis"
input = ["data.csv"]
output = ["results.json"]
script = "scripts/analyze.py"  # Auto-detects interpreter from extension
```

When both `shell` and `script` are defined, they execute sequentially: **shell first, then script**.

```toml
[[rules]]
name = "qc_and_report"
shell = "fastqc {input} -o qc/"
script = "reports/qc_report.qmd"  # Runs after shell completes
```

### Interpreter Detection

oxo-flow automatically detects the interpreter from script file extension:

| Extension | Interpreter | Notes |
|-----------|-------------|-------|
| `.py` | `python` | Python script |
| `.R` / `.r` | `Rscript` | R script |
| `.jl` | `julia` | Julia script |
| `.sh` / `.bash` | `bash` | Shell script |
| `.pl` | `perl` | Perl script |
| `.rb` | `ruby` | Ruby script |
| `.qmd` | `quarto render` | Quarto document |
| `.Rmd` / `.rmd` | `quarto render` | R Markdown |
| `.ipynb` | `jupyter nbconvert --to notebook --execute` | Jupyter notebook |
| `.smk` | `snakemake` | Snakemake workflow |
| `.nextflow` | `nextflow run` | Nextflow script |
| `.wdl` | `miniwdl run` | WDL workflow — **delegated execution, not WDL interop**: the rule shells out to the `miniwdl` binary like any other tool; oxo-flow neither parses nor generates WDL (see `LIMITATIONS.md`) |

### Explicit Interpreter Override

Override auto-detection with `interpreter` field:

```toml
[[rules]]
name = "custom_python"
script = "analyze.py3"
interpreter = "python3.11"  # Override default python
```

### Custom Interpreter Map

Configure custom interpreter mappings at workflow level:

```toml
[workflow]
name = "pipeline"

[workflow.interpreter_map]
".m" = "octave"        # MATLAB/Octave
".sas" = "sas"         # SAS
".do" = "stata-mp"     # Stata
".stan" = "cmdstan"    # Stan
```

---

## Additional Rule Fields

### Output Management

| Field | Type | Description |
|-------|------|-------------|
| `temp_output` | Array | Scratch artifacts cleaned when the rule fails; persist on success (see Cleanup Behavior) |
| `protected_output` | Array | Outputs the engine never deletes or moves aside on failure; `clean` also refuses them. Exact paths, `{wildcard}` patterns, and shell globs are all honored (see the rule-field table above) |
| `temporary` | Boolean | Delete the rule's outputs after a fully successful run once every dependent has completed (tombstone + lazy regeneration; leaf rules keep outputs) |

```toml
[[rules]]
name = "align"
output = ["aligned/{sample}.bam", "aligned/{sample}.bam.bai"]
temp_output = ["aligned/{sample}.tmp.bam"]  # Cleaned if the rule fails; kept on success
temporary = true                             # Delete aligned/*.bam once all callers finish
```

#### Directory outputs

Directories are valid outputs — declare them with a trailing slash
(or a bare directory name). Everything a rule writes inside that
directory counts as produced, which is the idiomatic way to capture
tool-generated side directories such as `multiqc_data/` and
`multiqc_plots/`:

```toml
[[rules]]
name = "multiqc"
output = [
    "results/multiqc/multiqc_report.html",
    "results/multiqc/multiqc_data/",
    "results/multiqc/multiqc_plots/",
]
```

Declaring directories matters for two reasons: downstream rules and the
report see the whole directory as available, and the executor checks
declared outputs after the shell exits — a rule that exits 0 while a
declared output (file or directory) is missing is marked as **failed**.
Conversely, do not declare directories the shell only uses as scratch:
an undeclared directory that the rule recreates on re-run is lost on
resume.

### Execution Control

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `depends_on` | Array | — | Explicit rule dependencies (not inferred from files) |
| `localrule` | Boolean | `false` | Pin the rule to local execution — cluster paths refuse to submit it (fail fast before any submission, naming the rule) |
| `checkpoint` | Boolean | `false` | Enable checkpoint re-entry (requires `checkpoint_manifest`; the rule must not use `{sample}`/`{group}`) |

**DAG edge inference** — edges form when a rule's `input` paths match
another rule's `output` paths, for every input form: template paths,
`expand_inputs` patterns (both the expanded concrete paths at run time
and the raw patterns in the template-level graph — multiqc-style
aggregators therefore connect to their contributors even in
`graph -f dot` without `--expanded`), glob patterns
(`raw/*.fastq.gz`), and directory inputs (every producer writing under
that directory). The same directory matching governs the missing-source,
readiness, validate, and lint checks: a directory input (`qc/`, an
extensionless path, or a declared `{ path = ..., pattern = ... }` input)
is satisfied when any rule declares an output under it, even before the
directory exists in a fresh workdir. A directory input is satisfied by any
upstream rule declaring an output under it; the consuming rule's own
write-back outputs under its input directory do not satisfy it unless an
upstream rule also declares that same shared path. Wildcard-bearing
inputs that name their placeholders differently from the producer still
connect when the templates are identical apart from the wildcard names at the same positions
(`bqsr/{experiment}/{experiment}.bam` matches
`bqsr/{sample}/{sample}.bam`) — every `{...}` placeholder is
canonicalized to `{}` before the final comparison.
Templates differing in shape or in any literal segment never connect.
Rules that declare the SAME output string (shared
bins/staging directories — e.g. two assembler variants emitting into one
`GenomeBinning/<tool>/bins` dir) link ALL of their producers: every
consumer of the shared path is ordered after every writer.
`depends_on` remains available for ordering that files cannot express,
and duplicate edges are deduplicated.

```toml
[[rules]]
name = "setup"
shell = "mkdir -p results"
depends_on = []  # Run first, before file-based dependencies

[[rules]]
name = "local_only"
shell = "echo 'local task'"
localrule = true  # never submitted by cluster paths; run this workflow via `oxo-flow run`
```

### Input Groups (`input_groups`)

Group many files of one sample (or any pattern key) into a **single**
per-key rule instance whose `{input}` renders all of them — the Nextflow
`groupTuple` pattern. Unblocks lane-merging (`cat` a sample's lane files
in one step), library merging, and multi-file per-sample catalog steps.

```toml
[[rules]]
name = "lanemerge"
input_groups = [
    { pattern = "results/adapterremoval/{sample}_{lane}_R1.fastq.gz",
      group_by = "sample",
      keep = "lane" }
]
output = ["results/merged/{sample}_R1.fastq.gz"]
shell = "cat {input} > {output}"
```

- `pattern` — path glob with `{wildcard}` placeholders, relative to the
  workflow file's directory (the same root `sample_pattern` scans). A
  bare `*` outside `{wildcard}` spans is a **segment-local glob**:
  `raw/{sample}_*_R1.fastq.gz` groups every lane file of a
  sample without enumerating lane names — the CAT_FASTQ shape, where the
  per-sample file count is not known ahead of time and no `[[values]]`
  table can list it. `**` is **cross-segment recursion**:
  `raw/{sample}/**.fq` groups every fq of a sample at any depth. The
  idiomatic `**/` form also matches zero directories (`raw/**/{sample}.fq`
  matches `raw/S1.fq` with an empty star value), and inside a `**`
  pattern a `{wildcard}` span is pinned to a single segment — so the
  recursive star, not the group key, absorbs the extra path components.
  In star-free patterns a `{wildcard}` span may still span a separator by
  design (`\S+`); segment locality applies to bare `*` and `**` patterns
  only.
- `group_by` — the wildcard that names each group. One instance is
  created per discovered group value. May also be a metadata column,
  `group_by = "meta.<column>"` — see below.
- `keep` — optional restriction: which *other* pattern wildcards are
  bound to the group's **first** (sorted) file and become available as
  `{wildcard}` placeholders in `output`/`shell`. Omitted = all other
  wildcards. A string or an array of strings is accepted. Not allowed
  with `group_by = "meta.<column>"` (metadata-grouped instances bind only
  the column name).
- `{input}` — all matched files of the group, space-joined in stable
  sorted order (files sort by path; the first sorted file supplies the
  `keep` bindings, so results never depend on readdir order).
- `{input_group.<wildcard>}` — a captured per-group value as a list
  (space-joined), e.g. `{input_group.lane}` renders `L1 L2`. These are
  **lists**: use them in shell loops/commands, not as single paths.
- Files are discovered at **plan time** from two sources: files already
  on disk under the workflow root, and the literal outputs of upstream
  rules — so a producer rule declared earlier in the file (e.g. a
  per-`{sample}_{lane}` rule) flows straight into the group's `{input}`,
  with DAG edges inferred from those plan-time-known paths.
- Regular `input` entries coexist: group files render first, declared
  inputs append after them in `{input}`.
- A group key with zero files instantiates **nothing** — the rule is
  skipped for that key with a warning (no instance = nothing to run).
- When the workflow declares a sample domain (`[[sample_groups]]`,
  `sample_pattern`, or `[[pairs]]`), `group_by = "sample"` group keys
  must be in that domain — keys outside it are pruned with a warning. A key whose value is an underscore-suffixed form of a declared
  sample (`S1_REP1` for declared `S1`) is kept: replicate-suffix naming
  folds by base id, the same convention the group pattern itself uses.

v1 constraints: at most **one** `input_groups` entry per rule;
`**` recursion is supported in `pattern` (a bare `*` stays within one
segment; `**/` also matches zero directories);
producers must be declared **before** their `input_groups` consumer;
the `keep` wildcard bindings come from the first sorted file only (the
captured per-group values of every file stay available via
`{input_group.*}`); `{config.x}` placeholders in `pattern` resolve
against the workflow config. A producer whose output is a directory
pattern (e.g. `results/star/{sample}/`) contributes only the directory
path itself to the candidate pool — files inside it do not match
`input_groups` patterns (declare the producer's files as outputs to
group them). An **absolute** pattern (a `{config.x}` override making
the expanded pattern absolute, issue #425) matches producer outputs
that share its literal directory prefix — the common shape where the
producer's output template expands from the same absolute `out_dir`
(issue #1675) — and emits absolute paths into `{input}`; producer
outputs outside that prefix never match.

```toml
# A multiqc-style aggregator over grouped files: one instance per
# sample, receiving every fastQC zip of that sample.
[[rules]]
name = "multiqc"
input_groups = [
    { pattern = "qc/fastqc_{sample}_{replicate}.zip", group_by = "sample" }
]
output = ["qc/multiqc_{sample}.html"]
shell = "multiqc {input} -o qc -n {output}"
```

#### Grouping by metadata column

`group_by = "meta.<column>"` groups the matched files by a
[`metadata_file`](#sample-metadata-metadata_file) column value instead of
a pattern wildcard — the chipseq multi-antibody pattern, where the BAMs of
several samples carry the same antibody and one peak-calling instance per
antibody is wanted:

```toml
[workflow]
metadata_file = "samples.tsv"   # sample  antibody
#                                S1       H3K27ac
#                                S2       H3K27ac
#                                S3       Input

[[rules]]
name = "peaks"
input_groups = [
    { pattern = "results/mapping/{sample}.bam", group_by = "meta.antibody" }
]
output = ["peaks/{antibody}.bed"]
shell = "macs2 callpeak -t {input} -n {antibody} --outdir peaks && echo {input_group.sample}"
```

- One instance per distinct column value: `peaks_H3K27ac` receives
  `results/mapping/S1.bam results/mapping/S2.bam` and
  `peaks_Input` receives `results/mapping/S3.bam`.
- The group key binds under the **column name** (`{antibody}`), not
  `{sample}` — a metadata-grouped instance has no single sample. Files
  whose row has an empty column value are skipped.
- Outputs must not reference pattern wildcards (`{sample}` in an output
  is a plan-time error); the per-group sample names stay available as
  `{input_group.sample}`.
- `keep` is rejected with `group_by = "meta.<column>"` — the column name
  is the instance's only binding.

### Retry Configuration

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `retries` | Integer | 0 | Number of automatic retry attempts |
| `retry_delay` | String | — | Delay between retries (`"5s"`, `"30s"`, `"2m"`) |

```toml
[[rules]]
name = "network_task"
shell = "curl https://api.example.com/data"
retries = 3
retry_delay = "30s"
```

### Input/Output Hints

| Field | Type | Description |
|-------|------|-------------|
| `ancient` | Array | Inputs excluded from freshness tracking and input manifests — they never trigger re-execution |
| `format_hint` | Array | Parsed but **not yet used** by the engine (planned for I/O optimization); `oxo-flow lint` flags every use with **W038** |
| `pipe` | Boolean | Defaults the rule to `staging_mode = "stream_fifo"` for remote inputs (real FIFO streaming); explicit `staging_mode` wins |
| `checksum` | String | `"sha256"` or `"md5"` — records the rule's output checksums (prefixed with the algorithm) without `--provenance`; the freshness gate and `provenance verify` re-verify with the recorded algorithm |

```toml
[[rules]]
name = "align"
input = ["reads/{sample}.fastq.gz", "ref/hg38.fa"]
ancient = ["ref/hg38.fa"]  # never triggers rebuild, however new the file is
# format_hint is accepted but has no effect yet — `oxo-flow lint` flags it
# with W038; `pipe = true` selects stream_fifo staging for remote inputs
```

### Organization

| Field | Type | Description |
|-------|------|-------------|
| `tags` | Array | Categorization tags (`["qc", "alignment"]`) |
| `extends` | String | Base rule to inherit settings from |

```toml
[[rules]]
name = "align_default"
tags = ["alignment", "production"]

[rules.resources]
threads = 8
memory = "32G"

[[rules]]
name = "align_fast"
extends = "align_default"  # Inherits threads, memory, tags

[rules.resources]
threads = 16  # Override inherited value
```

`extends` chains may be multi-level: base rules are resolved first, so a
grandchild receives values its parent only inherits. The base rule may live in
an `[[include]]`d file; when that include declares a `namespace`, `extends`
references to rules inside the same module are qualified automatically
(`base` → `<namespace>::base`). Resolution happens at load time — after any
available `[[include]]` sources are merged and before validation, DAG
construction, and the per-rule fingerprints recorded in the checkpoint are
derived. The CLI (`run`/`dry-run`/`validate`/`graph`) resolves includes from
disk; the web API resolves staged `include_files` on run creation
(`POST /api/runs`), while the single-document parse/validate endpoints accept
one TOML text — a base rule that lives in a file they cannot see is a load
error, never a silently missing rule.

### Priority and Targeting

| Field | Type | Description |
|-------|------|-------------|
| `priority` | Integer | Execution priority (higher runs first; default: 0) |
| `target` | Boolean | Default target: built by `run`/`dry-run` when no explicit `-t`/`--module` is given (marked rules + their transitive producers; none marked → full DAG) |

```toml
[[rules]]
name = "critical_step"
priority = 10   # Runs ahead of lower-priority rules
target = true   # built by `run`/`dry-run` when no -t is given
```

### Optional and Required Rules

| Field | Type | Description |
|-------|------|-------------|
| `optional` | Boolean or `"any"` | `true`: the rule is skipped (no error) when ANY declared input is missing — literal globs count as missing only when they match nothing. `"any"`: the rule runs when AT LEAST ONE declared input exists and is skipped only when none do — the alternative-input pattern, e.g. a consumer that accepts whichever mapper/aligner wrote the file. `false` (default): every input must exist |
| `required` | Boolean | If `false`, a failure of this rule does not fail the run: the failure is recorded and listed, its dependents are blocked, and the run exits 0 (best-effort / continue-on-error, e.g. QC steps). Defaults to `true` — required failures fail the run (or, with `--keep-going`, keep it running but still exit non-zero with the failures listed: keep-going changes scheduling, never the verdict) |

```toml
[[rules]]
name = "experimental"
optional = true     # Skip if input data is absent
required = false    # Failure is reported but does not fail the run

[[rules]]
name = "filter_bam"
# Run when any of the mapper-specific BAMs exists (bwa writes *_PE.mapped.bam,
# bwamem/bt2/circularmapper write {sample}.mapped.bam); skip only when none do.
optional = "any"
input = [
    "results/mapping/bwa/{sample}_PE.mapped.bam",
    "results/mapping/bwa/{sample}.mapped.bam",
    "results/mapping/bt2/{sample}.mapped.bam",
]
```

When a rule is skipped because none of its optional inputs exist, non-optional
dependents are skipped too ("blocked by skipped upstream dependency") instead of
executing a doomed shell command on missing files. In the local executor, a
dependent whose own `when` condition is decided false at plan time is exempt:
the gate is evaluated before blocked-dependency classification (matching
`dry-run`), so the rule skips with `condition evaluated to false` /
`skip-when-condition` and is neither blocked nor failed. A runtime-reader gate
that defers at plan time (`reads_count`/`wc_lines`/`file_size`/`regex_extract`/`json_value`
over missing or pending files) is not decided false and stays subject to
blocked classification.

Plan-time optional classification (`dry-run`, `validate --json`) is
planned-producer aware (issue #1667): an optional input is satisfiable when it
exists on disk **or** is covered by a declared output of an earlier rule in
topological plan order (exact path, glob-input match, protected shell-glob
claim, or directory path; `{config.*}` expanded) that will run or preserve
its outputs. Ordinary `output` entries are literal file paths: a producer of
`data[1].txt` or `data?.txt` never claims `data1.txt`. Plain inputs containing
glob metacharacters are shell-glob patterns: `input = ["data[1].txt"]` matches
`data1.txt`, not the literal filename `data[1].txt` (escape it as
`data[[]1].txt` to match the literal file). Syntactically valid plain
glob-shaped inputs are not flagged as literal missing paths by validate/W020;
matching and zero-match globs follow the same shell-glob semantics as
dry-run/run, while malformed plain globs (`ref/[abc`, `ref/a**b`, or classes
containing `/` such as `ref/[/]`/`ref/[a/b]`) are reported missing
consistently.
`protected_output` declarations are DAG producer claims too — including
shell-glob forms such as `ref/*.secret`, which match concrete/glob/directory
consumers, match overlapping directory filters and glob inputs by pattern
overlap (`a*`, `ref/a*.secret`), and satisfy the missing-source gate — so a
consumer ordering on a producer's protected side effect always gets a real
dependency edge and the producer runs first regardless of rule names or
`priority`; fan-out `protected_output` templates are concretized with the same
per-instance bindings readiness uses. That plan-time overlap is optimistic
pattern satisfaction, not concrete-file proof: a producer declaring
`ref/*.secret` that writes only `ref/a.secret` can make an overlapping `b*`
consumer planned as runnable while `run` checks the actual files and skips it;
disjoint patterns are still rejected. Protected patterns and candidate outputs
normalize `./`, repeated `/`, and `/./` like other glob paths (so
`./ref/*.secret` protects `ref/a.secret` on failure invalidation, reclaim, and
GC), root-dot spellings such as `[.]` normalize like `./` in overlap
containment, parent spellings resolving to `..` are rejected, and classes
containing `/` are rejected like any other glob component.
Only outputs that still exist on disk count for
preserved/up-to-date or fresh-skipped rules; preserved shell-glob declarations
expand to their concrete existing files, so a surviving sibling never proves a
deleted path. Preserved/tombstone `Skipped`
dominates optional missing inputs unless a recorded non-ancient input went
missing (manifest invalidation); `ancient` inputs never invalidate a preserved
rule (issue #1668). Producers skipped by a false
`when`, zero scatter fan-out, tombstone deletion, or an optional skip
themselves do not satisfy a consumer, and a non-optional rule blocked by a
skipped optional chain produces nothing (#1624), so a downstream optional rule
fed by a blocked rule is `SkippedOptional` and the skipped-optional chain
propagates; dry-run reports the blocked non-optional rule as `skip`
(`skip-blocked-optional-dependency`). The optional-input gate runs before
freshness in the executor, so an optional rule with an existing fresh output
but an absent optional input is still `SkippedOptional` rather than
`skip-fresh`. A patterned
`input = { path = "...", pattern = "..." }` directory input (required or
optional) is satisfied only by a directory containing an entry matching the
filter (or a planned output matching it); a filter matching a directory entry
(including an empty subdirectory) counts as present, while a directory with no
matching entry is missing consistently across readiness, dry-run,
validate/W020, and the run preflight/executor. The filter is
`{config.*}`-expanded, supports glob character classes/ranges (`[ab]`,
`[0-9]`, `[!a]`) and literal `]`/`-` edge cases like `glob::glob`, and `**` is
recursive in both the filesystem walk and the producer/overlap matcher: a `**`
component matches any depth including zero, so trailing `/**` matches direct
files as well as nested ones while requiring at least one component, and
patterns ending in `/` match directory entries. Recursive patterns normalize
`./`, repeated `/`, and `/./` like `glob::glob`, and literal prefixes
(including bracket-escaped literal components such as `qc[[]1]`) prune the
walk to their own subtree; bracket-escaped spellings that would resolve to
`..` (`[.][.]`, `[.].`, `.[.]`) do not traverse parents (only a raw `..`
component does). Directory-input path spellings normalize `.`/`./`, repeated
`/`, and `/./` for both declared paths and literal producer outputs; a
relative-root directory input matches only relative outputs strictly below it,
and an empty expanded input (for example `{config.extra}` defaulting to `""`)
contributes no edge or missing-source requirement. The recursive walk follows
symlinked directories with ancestor-chain cycle detection — distinct aliases
are each enumerated while loops terminate; patterns whose literal root
resolves through a loop alias to a lexical ancestor (for example
`b/loop/**/*.txt` with `b/loop -> ..`) are excluded entirely rather than
traversed. It skips unreadable child subtrees with a warning (deduplicated per
path for the process lifetime; each CLI command is a separate process) so
readable matches survive; an unreadable literal root yields no matches
(snapshot/collection reports the root read error), and non-recursive patterns
keep `glob::glob` stat semantics, so `*/` can match an unreadable child
directory that recursive `**/` skips. Matched unreadable child directories in
non-recursive patterns are skipped during manifest collection while readable
matches remain recorded. Unfiltered directory inputs follow snapshot branch
semantics: a real directory must be listable, a stat-able symlink to a
directory is accepted as a single entry, and a declared `FilePatterns::Dir` on
a regular file is missing/skipped consistently; a listable but
non-traversable directory (for example mode `400`) remains present, skips
stat-inaccessible children with warnings, and may record an empty or partial
manifest (best-effort change tracking). It excludes dangling symlinks and
non-UTF-8 names so they never count as present, including in unfiltered
directory scans (unfiltered `FilePatterns::Dir` manifests also track readable
files under unreadable children); malformed filters such as `[abc`, `a**b`,
or classes containing `/` (`ref/[/]`, `ref/[a/b]`) match nothing and are
unresolvable consistently across dry-run, validate, readiness, and run. A
fixed directory name with glob
metacharacters (e.g. `qc[1]`) is matched literally, including a
`FilePatterns::Dir` with no `pattern` (whose contents are still tracked in
the input manifest and whose absence is a missing source). `validate --json` reads
the default checkpoint read-only and silently for tombstone/preserved-output
parity with dry-run. A clean-tree
preview therefore agrees with `run` for concrete planned producers: an
optional rule whose input an earlier planned rule will write is planned to run
rather than `skip-optional-inputs`. Protected-glob overlap is the documented
exception — optimistic pattern overlap can plan an overlapping optional
consumer while `run` skips it because the producer's concrete files do not
match.

A skipped optional rule is **not** a failure when nothing required depends on
it: the run succeeds and counts the rule as skipped. However, if a **required**
(`required = true`, the default) non-optional dependent is blocked because an
optional upstream rule was skipped for missing inputs — directly or
transitively through an intermediate blocked rule, including one marked
`required = false` — the run fails instead of reporting `completed` with the
dependent's declared output missing. The exit code is non-zero, `--json`
reports `status: "failed"` with each blocked required rule in `results.failed`
(and `results.blocked`), and the failure summary names the blocked rule
together with the skipped optional upstream and its skip reason. `dry-run`
mirrors this verdict: the plan is not runnable and `blocked` carries a
`code: "OPTIONAL_DEPENDENCY"` / `kind: "optional_dependency"` entry naming the
blocked required rule (`rule`), the direct skipped upstream dependency
(`dependency`), the root skipped optional producer (`optional_upstream`), its
`missing` inputs, a `message`, and a `suggestion`. Optional dependents and
`required = false` dependents do not make the plan non-runnable. The blocked
rules are persisted as failed in the checkpoint so `status` and `resume` see
the incomplete state; a later run proceeds normally once an input satisfies
the optional producer. To keep a dependent best-effort, declare
`required = false` on it (the block is reported but the run exits 0 — note
that a required rule downstream of that best-effort rule is still blocked and
fails); make the dependent optional (or gate it with a `when` condition so the
rule evaluates its own gate first — in the local executor a dependent whose
gate is decided false at plan time is skipped by that gate before
blocked-dependency classification in both `dry-run` and `run`; runtime-reader
conditions that defer at plan time remain subject to the blocked check, and
`run --profile` prunes plan-time gated-off rules from submission); give an
`optional = "any"` rule an unconditional fallback input so it still produces
its output; or consume the optional output only when present.

In the **local executor**, a dependent whose own `when` condition is decided
false at plan time is skipped by that gate before blocked-dependency
classification: `dry-run` reports it as `skip / when condition false` (never
as a `BlockedOptionalDependency`), `run` counts it only as skipped (never in
`results.failed` or `results.blocked`), and it neither fails the run nor makes
the plan non-runnable — even when the optional producer upstream skipped or an
intermediate was blocked. This precedence applies to required,
`required = false`, and optional dependents alike, and matches the local
executor, which evaluates `when` before optional-input and blocked handling
once the gate is decided. Runtime-reader conditions that defer at plan time
(`reads_count`/`wc_lines`/`file_size`/`regex_extract`/`json_value` over missing or pending
files) are not decided false then: preview and local `run` still classify a
required dependent blocked when an optional upstream skipped, because blocked
classification precedes the executor's runtime gate. On the `run --profile`
cluster path, plan-time gated-off rules are pruned from submission and omitted
from cluster result counts (not counted as skipped), and the driver's blocked
propagation runs before the dispatch-time runtime `when` gate, so a
runtime-false rule downstream of a failed upstream can be recorded blocked
there.

This skipped-optional skip/blocked accounting and required-failure verdict are
a **local-executor** contract: `run --profile` (the cluster driver) does not
run the local `optional_inputs_missing` gate, so cluster jobs follow the
cluster scheduler's own status semantics instead.

### Logging and Benchmarking

| Field | Type | Description |
|-------|------|-------------|
| `log` | String | File path for the rule's log. The engine only expands the `{log}` placeholder in the shell (rendered workdir-relative; absolute under `scratch = true`) and creates the file's parent directory — populating the file is the rule's job, typically `2> {log}` (stderr) in the shell |
| `benchmark` | String | Per-instance benchmark file — the engine writes its sampled metrics as JSON here after the rule completes |

```toml
[[rules]]
name = "align"
log = "logs/align_{sample}.log"
benchmark = "benchmarks/align_{sample}.json"  # per-instance JSON, written by the engine
shell = "bwa mem ... 2> {log}"
```

### Job Grouping and Caching

| Field | Type | Description |
|-------|------|-------------|
| `group` | String | Reserved metadata: cluster array grouping keys on the rule's template name by design; this label is round-tripped for external tooling |
| `cache_key` | String | Content-addressed output reuse: cached outputs are restored when the key, inputs, outputs, and rendered command hash identically to a previous run |

```toml
[[rules]]
name = "variant_call"
group = "variant_calling"       # reserved metadata (grouping keys on the template name)
cache_key = "vc_v2.0"           # Content cache key — outputs are reused when content is identical
```

### Dynamic Input Resolution

| Field | Type | Description |
|-------|------|-------------|
| `input_function` | String | Included in the rule fingerprint but **not yet called** — no dynamic input resolution is performed today, and `lint` flags every use with `W036` (use `expand_inputs` or `output_pattern` for dynamic inputs) |

### Arbitrary Metadata

| Field | Type | Description |
|-------|------|-------------|
| `rule_metadata` | Table | Domain-specific metadata (assay type, organism, protocol, etc.) — a round-tripped surface for external tooling; the engine itself does not render it |

```toml
[[rules]]
name = "wgs_align"
[rules.rule_metadata]
assay = "WGS"
organism = "Homo sapiens"
protocol = "Illumina_NovaSeq_6000"
```

### Scatter-Gather (Legacy)

The `scatter` field provides fan-out parallelism over a variable with optional
gather. For new workflows, prefer the unified
[`transform`](#transform-unified-scatter-gather-operator) operator.

| Field | Type | Description |
|-------|------|-------------|
| `scatter.variable` | String | Variable to scatter over (e.g., `"chr"`) |
| `scatter.values` | Array | Values to scatter across |
| `scatter.values_from` | String | Config variable reference for values |
| `scatter.gather` | String | Name of the gather rule |

```toml
[[rules]]
name = "per_chr"
scatter = { variable = "chr", values = ["chr1", "chr2", "chr3"] }
```

A rule whose scatter fans out over **zero values** — declared `values = []`,
no `values_from`, or `values_from` referencing a config key that resolves to an
empty list — produces zero instances and can never run. Since this is a hard **E023** validation error naming the rule and the
variable; `run` and `dry-run` fail at expansion time with the same text. An
empty `scatter.variable` is likewise an E023 error: there is no binding name,
so the instances could only ever carry literal placeholders. Validate still
skips the input-existence check (E010/W020) and the W033 output-collision lint
for an empty-scatter rule, because a rule that cannot run must not add noise
about inputs it will never read — but the degenerate declaration itself is
never silently accepted.

An **unresolvable** `values_from` (missing config key, non-string/array value)
is deliberately NOT treated as statically empty by `validate`: a CLI `--arg`
override or a parent `[[include]]` may still supply the key, so validate keeps
the input-existence check to surface the typo while `run`/`dry-run` reject the
plan when the key is still missing. The stricter `[[values]]` tables reject an
empty or unresolvable reference at parse time.

Degenerate scatter/transform domains fail closed —
they never yield a plan that reports success while executing nothing:

| Degenerate input | `validate` | `run` / `dry-run` |
|---|---|---|
| `[rules.scatter]` `values = []` (no `values_from`) | E023 | non-zero, names rule + variable |
| `[rules.scatter]` `values_from` resolving to an empty list | E023 | non-zero, names rule + variable |
| `[rules.scatter]` `values_from` unresolvable (missing key) | input-existence check only | non-zero, names rule + variable |
| `[rules.scatter]` `variable = ""` | E023 | non-zero, names rule |
| `[[sample_groups]]` entry with `samples = []` | W042 warning (the cohort may be supplied with `--samples`) | non-zero for rules using `{sample}`/`{group}` without run-time samples |
| `[[values]]` with `values = []` / empty `values_from` | parse-time error | parse-time error |
| `sample_pattern` / `pairs_pattern` matching zero files | passes (data may be unmounted) | non-zero when a rule uses `{sample}`/`{group}` or a pair placeholder (`{pair_id}`, `{experiment}`, `{control}`, …) |
| `transform.split.n` = `0` | E023 | non-zero |
| `transform.split.n` negative | E023 | non-zero |
| `transform.split.n` non-integer | E023 | non-zero |
| `transform.split.n` above the 100,000-instance cap | E023 | non-zero (never materializes the instances) |
| `transform.split.by` empty or missing | E023 | non-zero, names rule |
| `transform.split` with no `values`/`values_from`/`n`/`glob` | E023 | non-zero |
| `transform.split.glob` matching zero files | passes (data may be unmounted) | non-zero |

The split-count cap reuses the engine-wide `MAX_COMBINATIONS` ceiling
(`100_000`) that wildcard and `[[values]]` fan-out already enforce: a naive
`0..n` expansion of an absurd count would exhaust memory instead of
producing a usable plan.

### Expand Inputs

The `expand_inputs` field generates additional input combinations via Cartesian
product expansion.

| Field | Type | Description |
|-------|------|-------------|
| `expand_inputs[].pattern` | String | Input pattern with variables |
| `expand_inputs[].variables` | Table | Variable name → config reference (TOML array or comma-separated string) |

```toml
[[rules]]
name = "multi_ref_align"
expand_inputs = [
  { pattern = "refs/{ref_genome}.fa", variables = { ref_genome = "config.ref_genomes" } }
]
```

Variables may also reference the `[config]` section — either a TOML array
or a string:

```toml
[[sample_groups]]
name = "cohort"
samples = ["NA12878", "NA12879", "NA12880"]

[[rules]]
name = "combine_gvcfs"
input = []
expand_inputs = [
  { pattern = "variants/{sample}.g.vcf.gz", variables = { sample = "config.samples_list" } }
]
```

**Config reference semantics:**

| Config value | Expands to |
|---|---|
| `["a", "b"]` (array) | `a`, `b` |
| `"a"` (string, no comma) | `a` |
| `"a,b,c"` (comma-joined string) | `a`, `b`, `c` (split on commas, trimmed) |
| `["a,b"]` (single-element array) | `a,b` as one value — escape hatch for comma-containing strings |

Inline literals (a plain string written directly in `variables`, e.g.
`sample = "S1,S2"`) are always treated as one value and are never split —
the comma-splitting applies only to `config.*` references.

Comma-joined strings are how the engine injects merged sample lists
(`config.samples_list`, `config.samples_<group_name>` — see
[Merging Multiple Sample Sources](#merging-multiple-sample-sources)), so
they can be referenced directly here.

**The aggregation idiom** — multi-sample merge/collapse steps consume the
expanded inputs through `{input}`, which renders space-joined:

```toml
[[rules]]
name = "merge_bams"
expand_inputs = [
  { pattern = "aln/{sample}.bam", variables = { sample = "config.samples_list" } }
]
output = ["merged.bam"]
shell = "samtools merge {output[0]} {input}"   # aln/S1.bam aln/S2.bam ...
```

Shell loops over the same list work identically
(`for f in {input}; do ...; done` — the pattern used by the multiqc
aggregation rules across the community catalog). Note the deliberate
split: `config.samples_list` is **comma-joined** for expansion-time
fan-out, while `{input}` is **space-joined** for shell consumption. Do
not shell-loop over `{config.samples_list}` directly — a comma-joined
value iterates as a single word; use `tr ',' ' '` only if the expansion
form is genuinely unavailable. Chunk-level aggregation is the transform
operator's `combine` stage instead (see
[Transform Operator](../gallery/transform-operator.md)).

**Namespace collision with `[[values]]` tables** — a bare `{name}` in an
expand_inputs pattern that matches a `[[values]]` table name is treated as
that table: the rule fans out once per table entry, and the pattern is
expanded entry-by-entry (`{chr}` with `values = ["chr1", …, "chrM"]` means
24 separate instances, not "all chromosomes at once"). Writing an
aggregation rule that reuses a table name for its *literal* meaning
("collect every chr's calls") therefore silently produces a per-entry
scatter whose instances usually share one output path and race — the
repair is a distinct variable name for the aggregation reading, or keying
the outputs by the table's wildcard for a genuine per-entry rule:

```toml
# Full example — namespace-collision with [[values]] tables (copy-paste runnable)
[workflow]
name = "chr-collision-demo"
version = "1.0.0"

[config]
chrom_list = ["chr1", "chr2", "chr3"]   # the aggregation binding's source

[[values]]
name = "chr"
values = ["chr1", "chr2", "chr3"]

# WRONG: 'chr' is the [[values]] table — the rule fans into 3 instances
# per pair, every one writing the SAME vcf.raw/{pair_id}.vcf.gz and racing
[[rules]]
name = "merge_chr_vcfs_bad"
expand_inputs = [{ pattern = "vcf.call/{chr}/{pair_id}.vcf.gz" }]
output = ["vcf.raw/{pair_id}.vcf.gz"]
shell = "bcftools concat {input} > {output[0]}"

# RIGHT (aggregation): bind the dimension through `variables` instead —
# the pattern expands to ALL entries inside ONE instance ({input} is the
# space-joined list), so the merge happens once
[[rules]]
name = "merge_chr_vcfs"
expand_inputs = [
  { pattern = "vcf.call/{chrom}/{pair_id}.vcf.gz",
    variables = { chrom = "config.chrom_list" } }
]
output = ["vcf.raw/{pair_id}.vcf.gz"]
shell = "bcftools concat {input} > {output[0]}"

# RIGHT (scatter): keep the bare table wildcard, but key the outputs by it
[[rules]]
name = "call_chr"
output = ["vcf.call/{chr}/{pair_id}.vcf.gz"]
shell = "bcftools call -v -o {output[0]}"

[[pairs]]
pair_id = "P1"
experiment = "P1_T"
control = "P1_N"

[[pairs]]
pair_id = "P2"
experiment = "P2_T"
control = "P2_N"
```

The two "RIGHT" forms differ in cardinality: the `variables`-bound
aggregation yields one instance whose `{input}` lists every chromosome;
the bare-wildcard scatter yields one instance per chromosome (and
typically a downstream aggregation rule over the keyed outputs).
The preflight reports the racing shape as `SCI-AGG-RACE`, naming the
unkeyed fan-out dimension (see
[`oxo-flow dry-run` → Scientific Preflight](../commands/dry-run.md#scientific-preflight)).
The check is static, so [`oxo-flow validate`](../commands/validate.md#aggregation-race-sci-agg-race-surfaced-in-validate)
reports the same code as a warning too — the racing shape is known before
any expansion or execution.

---

## Wildcards

Wildcards enable dynamic, pattern-based pipeline definitions. For a detailed guide on how they are discovered, expanded, and constrained, see the [Wildcards Reference](./wildcards.md).

### Basic Syntax

Use `{name}` in file paths for dynamic expansion:

```toml
input = ["raw/{sample}.fastq.gz"]
output = ["aligned/{sample}.bam"]
```

### Built-in Placeholders

Built-in placeholders use the same syntax but have reserved meanings:

| Placeholder | Expands to |
|---|---|
| `{input}` | Space-separated list of all input files |
| `{input[N]}` | The Nth input file (0-indexed) |
| `{input.name}` | The value of the `name` entry in the rule's `input` map (`input = { name = "..." }` → `{input.name}`); any key works: `input = { reads = "..." }` → `{input.reads}` |
| `{output}` | Space-separated list of all output files |
| `{output[N]}` | The Nth output file (0-indexed) |
| `{output.name}` | The value of the `name` entry in the rule's `output` map (`output = { name = "..." }` → `{output.name}`); any key works: `output = { bam = "..." }` → `{output.bam}` |
| `{threads}` | Thread count assigned to this rule |
| `{memory}` | Memory allocation assigned to this rule |
| `{effective_threads}` | Declared threads clamped to the machine's CPUs — the tool-facing concurrency. Use it for flags like `--threads`/`-t` when the declared value is an HPC-scale label (e.g. a rule declaring `threads = 12` renders `4` on a 4-core box). Unset threads render as `1` |
| `{effective_memory_mb}` | Declared memory clamped to the machine's total memory, as an integer number of MB — the tool-facing heap budget. Use it for JVM flags (`-Xmx{effective_memory_mb}m`, `-Xms…`) so tools size themselves to the box instead of OOM-ing on hardcoded HPC values (`-Xmx29491M` class). Unset memory renders as the machine's full total |
| `{log}` | Path of the rule's `log` field (every instance wildcard — `{sample}`, `{pair_id}`, `{assembler}` … — and `{config.x}` are expanded per instance; the parent directory is created automatically on local and cluster backends) |
| `{config.*}` | Value from the `[config]` section (plain value, declared default, or CLI override) |
| `{meta.<column>}` | Per-sample metadata column bound when an instance set is grouped by `metadata_file` / `[metadata]` columns (see [Sample Metadata](#sample-metadata-metadata_file) and [Grouping by metadata column](#grouping-by-metadata-column)) — addressed in any rule's `input`, `output`, `shell`, or `when` |
| `{wildcard.*}` | Per-instance binding under the same grammar as `when` conditions — sample-group `metadata` keys (e.g. `{wildcard.umi1_pattern}`) and expansion keys. Unbound keys render as their literal brace token |

**Why the effective pair exists** — `{threads}`/`{memory}` render the
*declared* values, which keep the pool semantics (an over-capacity rule
reserves the whole pool and runs alone). The `{effective_*}` pair renders
what the tool can *actually* get on this machine. Rules that embed
resource-sized flags should use the effective pair; rules that only pass
the pool declaration through can keep the plain pair.

**Shell `${...}` is not placeholder syntax**. Bash
parameter expansion — `${#parts[@]}`, `${ch##*.clones_}`, `${config[x]}` —
is never treated as an engine placeholder: validation skips the group and
both per-instance fan-out expansion and the executor renderer leave it
untouched. A shell variable named like a fan-out token therefore stays
intact (`echo ${threads}` executes `${threads}`, not `${4}`), and a shell
default keeps its braces (`${q:-{sample}}` reaches the shell as written,
even when `{sample}` is a bound fan-out value). Only single-brace
`{token}` forms from the table above
(and the fan-out vocabulary `{sample}`, `{group}`, `{pair_id}`,
`{experiment}`, `{control}`, `{tumor}`, `{normal}`, `{chunks}`) are placeholders.
Brace groups (`{ echo hi; }`), brace expansion (`{1..10}`, `{a,b}`), and
awk bodies (`{print $1}`) stay shell text. Every executing rule's rendered
command is scanned for survivors; see
[Placeholder validation](../commands/run.md#placeholder-validation-strict-by-default).

**Container memory follows the same policy** — docker/singularity rules
get the declared memory as their `--memory` cgroup limit, clamped to the
machine's total the same way (a rule declaring `memory = "72G"` on a 4G
box runs with `--memory 4G`, not a limit the kernel can never back).
cgroup-aware tools (picard, STAR, Cell Ranger) therefore see an honest
limit on every machine size.

**The ceiling counts swap** — the machine total above is RAM + swap
(swap is backable memory the kernel uses under pressure; ignoring it
left real capacity unused on small boxes). Pass `--max-memory` to pin
the ceiling to RAM only when latency matters more than headroom.

**Existing environments are verified before setup** — when the
environment cache is cold (e.g. after `--rerun` wipes the checkpoint)
but the conda environment already exists, oxo-flow verifies it in place
and marks it ready instead of re-running the setup, whose `conda env
update` fallback re-resolves every dependency over the network.

**Environment creation is serialized per environment, not per machine**
— concurrent processes creating the *same* env would corrupt each
other's transaction, so setup holds an exclusive lock keyed by the env
cache key (`~/.oxo-flow/locks/env-<sha256>.lock`); *different* envs are
independent by conda/pixi semantics and never contend. The wait is
bounded (2h by default, `OXO_ENV_LOCK_TIMEOUT_SECS` to tune): the
waiter logs every 60s and a timeout fails the rule with the lock path
in the diagnostic instead of hanging the run. The holder's pid is
written into the lock file for diagnosis. On shared accounts, one
user's slow solve only blocks creators of that same environment.

**Spawn watchdog** — a rule can in principle sit in the *Running* state
without ever spawning a child process (a lost scheduler wakeup, an
environment still being set up, or waiting on the resource pool).
Every 30s the engine compares rules it considers running against the
processes it can actually see; a rule that has been Running for over
`OXO_FLOW_SPAWN_WATCHDOG_SECS` (default 600) with no child process at
all is reported by name, and the report distinguishes two cases.
If the rule is queued in the resource pool — it has not
acquired its threads/memory yet — the report is a WARN pointing at
the scheduler's own 60-second blockage lines, because a queued wait
is benign and self-resolving. A rule that is *not* queued (has
acquired resources, or is parked in environment setup) and still has
no child process gets the `tracing::error!` report — the genuine
lost-wakeup signature — with the explicit dispatch state
`dispatched-not-forked` on fires below the requeue threshold, and
`state = "requeued"` on the escalation fire. Both reports land in the
run log as well as stderr. The watchdog re-arms: once a rule is past
the threshold it is re-reported on every 30s tick, and each report
carries the per-rule fire count (reset when a live child is seen or
the rule is requeued). Only time in which the rule neither waits in
the pool nor has a child counts towards a requeue: queued WARN ticks
have a counter of their own, and a pool wait restarts the idle clock
and clears the ERROR fires. A rule that leaves a long pool wait thus
gets the full threshold to spawn its child. When the ERROR fires reach
`OXO_FLOW_SPAWN_WATCHDOG_REQUEUE_FIRES` (default 6 — about 13 minutes
at the defaults: the first fire lands at the 600s threshold,
subsequent fires land on every 30s tick), the stuck rule is requeued
to *Pending* instead of wedging its lane forever: the engine kills any
stuck process tree, aborts the never-forked spawn task, releases any
pool reservation it holds, clears the checkpoint running-set entry,
and re-dispatches the rule when it next becomes ready. If the wedge
repeats, the engine keeps requeueing — the fire count resets on each
requeue, so a permanently wedged rule cycles between Running and
Pending rather than failing the run; there is currently no cumulative
requeue cap. If the requeue itself cannot find the rule's spawn task
the run fails loudly with an internal error rather than silently
shrinking the submit cap. Both watchdog knobs tune local execution, and
the local web spawn allowlist forwards both, so a web-spawned CLI run
uses the same threshold and requeue fire count as a direct CLI run.

**Array-valued `{config.*}`** — a `[config]` key holding an array renders
as a space-joined list in the shell (`["a", "b"]` → `a b`), matching the
`{input}` convention; iterate with `for x in {config.tools}`.

**`{input}` vs `{input[N]}`** — both forms are equivalent when the array has a single entry (`{input}` joins all inputs with spaces; `{input[0]}` takes the first). Practical guidance:

- **Single input/output**: either form works — `{input}` and `{output}` are the simplest
- **Multiple inputs/outputs**: use `{input[0]}`, `{input[1]}` … to select specific files, or `{input}` to pass all of them at once
- The indexed form communicates *intent* ("this rule expects exactly this file"), so it remains useful even for single-element arrays in multi-step pipelines

An index at or beyond the declared count is never substituted: rendering leaves the literal `{input[N]}` text in the command and the tool fails with an unrelated "No such file" error. `oxo-flow lint` catches this statically as **W034** (which also flags map-form rules whose sorted-key indexing has shifted under a declaration edit — the index positions are the sorted keys, not the text order).

### Named Input & Output

For complex rules with many files, give the `input`/`output` fields an
inline map (`FilePatterns::Map`) and reference the entries with
`{input.<name>}` / `{output.<name>}`:

```toml
[[rules]]
name = "align"
input = { reads1 = "raw/{sample}_R1.fastq.gz", reads2 = "raw/{sample}_R2.fastq.gz" }
output = { bam = "aligned/{sample}.bam" }
shell = "bwa mem {input.reads1} {input.reads2} > {output.bam}"
```

There is no `[rules.named_input]` / `[rules.named_output]` TOML table —
the map is the value of `input`/`output` itself (a sub-table named
`named_input` fails validation with [E017](./glossary.md#diagnostic-codes)).

A named reference to a key the rule does not declare is likewise never
substituted (literal brace text at render time) and is flagged by **W034**
along with the rule's actual keys, so a typo like `{input.tumer}` is
reported at lint time instead of surfacing as a tool failure.

### Directory Input

When a rule consumes every file under a directory, declare it explicitly
with the `{ path = ..., pattern = ... }` form instead of a bare string:

```toml
[[rules]]
name = "analyze"
input = { path = "results", pattern = "*.bam" }
shell = "multiqc {input.path}"
```

`pattern` is optional (omit it to track the whole directory). The explicit
form always creates dependency edges to every producer writing under that
directory — optionally filtered by the glob — while a bare-string input
goes through a directory-vs-file heuristic (a trailing `/`, a trailing `/.`,
or a last component without a known file extension — unknown extensions are
conservative directory candidates — reads as a directory). The
heuristic cannot know that `results.txt` means a *directory* named
`results.txt`; when a directory legitimately carries a file-like name,
use the explicit form above or `depends_on`. Directory inputs follow snapshot
branch semantics: a real directory must be listable, a stat-able symlink to a
directory is accepted as a single entry, and a declared `FilePatterns::Dir` on
a regular file is missing/skipped consistently across validate/W020, dry-run,
readiness, SourceView, and run. A listable but non-traversable directory (for
example mode `400`) remains present, skips stat-inaccessible children with
warnings, and may record an empty or partial manifest.

A declared `pattern` restricts what counts as a present directory input: it
is satisfied only when the directory exists and contains at least one entry
matching the filter (or an upstream planned output matches the filter). A
filter matching a directory entry (including an empty subdirectory) counts as
present; a directory with no matching entry is missing for required and
optional rules alike across readiness, dry-run, validate/W020, and the run
preflight/executor. The filter is `{config.*}`-expanded, supports glob
character classes/ranges (`[ab]`, `[0-9]`, `[!a]`), and `**` is recursive in
both the filesystem walk and the producer/overlap matcher: a `**` path
component matches any depth including zero, so a trailing `/**` matches direct
files as well as nested ones while requiring at least one component, and bare
`**` matches files/directories at any depth; a pattern ending in `/` matches
directory entries (`**/`, `sub/**/`, `**/sub/`, `**/*.secret/`). Recursive
patterns normalize `./`, repeated `/`, and `/./` like `glob::glob`, and
literal prefixes (including bracket-escaped literal components such as
`qc[[]1]`) prune the walk to their own subtree; bracket-escaped spellings that
would resolve to `..` (`[.][.]`, `[.].`, `.[.]`) do not traverse parents (only
a raw `..` component does). Directory-input path spellings normalize `.`/`./`,
repeated `/`, and `/./` for declared paths and literal producer outputs; a
relative-root directory input matches only relative outputs strictly below
it, and an empty expanded input (for example `{config.extra}` defaulting to
`""`) contributes no edge or missing-source requirement (a literal empty
declared `FilePatterns::Dir` path is rejected by validation). The recursive walk
follows symlinked directories with ancestor-chain canonical-path cycle
detection — distinct aliases are each enumerated while loops terminate;
patterns whose literal root resolves through a loop alias to a lexical
ancestor (for example `b/loop/**/*.txt` with `b/loop -> ..`) are excluded
entirely rather than traversed. It skips unreadable child subtrees with a
warning so readable matches survive; an unreadable literal root yields no
matches (snapshot/collection reports the root read error), and non-recursive
patterns keep `glob::glob` stat semantics, so `*/` can match an unreadable
child directory that recursive `**/` skips. It also excludes entries whose
target cannot be stat'ed (dangling symlinks) and non-UTF-8 names, including in
unfiltered directory scans, so they never count as present; malformed filters
such as `[abc`, `a**b`, or classes containing `/` (`ref/[/]`, `ref/[a/b]`)
match nothing.
The fixed directory path itself is matched literally (a directory named
`qc[1]` is not a class).

### Custom Wildcards

Any `{name}` pattern not matching a built-in placeholder is treated as a wildcard. oxo-flow expands these based on:

1. **File discovery**: Scanning for matching files in the `input` path.
2. **Explicit lists**: Defined in [`[[pairs]]`](#pairs-experiment-control-pairing) or [`[[sample_groups]]`](#sample_groups-multi-sample-cohorts).
3. **Parameter lists**: Defined in [`[[values]]`](#values-parameter-fan-out).

## `[[values]]` — Parameter Fan-out

`[[values]]` declares parameter lists that fan rules out the same way
sample groups do — the oxo-flow equivalent of an upstream
"for each assembler × binner" construct, without hardcoding one rule
per combination:

```toml
[[values]]
name = "assembler"
values = ["spades", "megahit"]

[[rules]]
name = "assemble"
input = ["reads/{sample}.fq"]
output = ["assemblies/{assembler}/{sample}/contigs.fa"]
shell = "{assembler} -o {output} {input}"
```

- Every rule referencing `{assembler}` (bare form) or `{values.assembler}`
  (namespaced form) expands into one instance per value. The reference may
  live in any trigger field — inputs, outputs, shell, `when`,
  `expand_inputs` patterns, **or the rule's `output_pattern`**: a
  pattern-only reference fans the producer out per value with the
  pattern baked per instance, exactly as it already does for
  `{sample}`/pair wildcards.

  ```toml
  [[rules]]
  name = "assemble"
  output_pattern = "results/{assembler}/chunks.txt"   # fans out per value
  shell = "scripts/build_all.sh"
  ```
- `values_from = "config.x"` resolves the value list from a config key at
  expansion time — a comma string (`"u1,u2"`) or array, the same semantics
  as `expand_inputs` config references. CLI `--arg x=u1,u2` or a profile
  then drives the fan-out without editing the workflow; takes precedence
  over a static `values` when both are set.

!!! note "The config key must exist at validation time"
    Validation runs before CLI overrides are applied, so the referenced
    key must be declared in the workflow's `[config]` (an array or a
    comma string) — possibly with an empty default you replace on the
    command line. If the key is absent, validation fails with
    `[[values]] table 'x' has no values: values_from 'config.x' resolved
    to no values` before any `--arg` is considered.

- Multiple `[[values]]` tables form a cartesian product with each other
  and with sample groups / pairs (deterministic order: the first table
  varies slowest).
- Instance names follow the existing convention:
  `assemble_assembler_spades_batch_S1`.
- Value groups must have unique names and must not collide with the
  reserved wildcards (`sample`, `pair_id`, `experiment`, `control`,
  `group`, `tumor`, `normal`, `experiment_type`, `tumor_type`) or the
  executor placeholders (`input`, `output`, `log`, `threads`, `memory`) —
  a table named `input` would replace the placeholder in every rule's
  shell.

---

## `[[pairs]]` — Experiment-Control Pairing

`[[pairs]]` defines experiment-control sample pairs for somatic variant calling and other comparative analyses.

```toml
[[pairs]]
pair_id = "CASE_001"
experiment = "EXP_01"
control    = "CTRL_01"

[[pairs]]
pair_id = "CASE_002"
experiment = "EXP_02"
control    = "CTRL_02"
```

| Field | Type | Required | Description |
|---|---|---|---|
| `pair_id` | String | **Yes** | Unique identifier for this pair |
| `experiment` | String | **Yes** | Experiment sample name (alias: `tumor`) |
| `control` | String | No | Matched control sample name (alias: `normal`) |
| `experiment_type` | String | No | Optional cohort label (alias: `tumor_type`) |
| `metadata` | Table | No | Arbitrary key-value pairs (each key becomes a wildcard) |
| `when` | String | No | Pair-level gate evaluated at plan time: while it evaluates `false`, the pair declares **no** rule instances. Uses the same condition vocabulary as rule `when` (`config.<key>` truthiness/comparisons, `&&`/`\|\|`/`!`, parentheses, `file_exists(...)`). A `config.<key>` reference with no matching `[config]` key evaluates `false` (the unbound→false stance) — a plan-time warning flags the referenced key so a typo does not silently drop the pair's whole rule set |

Any rule that references `{experiment}`, `{control}`, or `{pair_id}` in its `input`, `output`, or `shell` fields is **automatically expanded** into one concrete rule instance per pair.  Rules that do not reference any pair wildcard are kept as-is.

**Expanded rule naming:** `{rule_name}_{pair_id}` (e.g., `mutect2_CASE_001`).

### Pair-level gating with `when`

One static `[[pairs]]` table can carry profile-switched sample sets — a
toggle in `[config]` decides which pairs fan out:

```toml
[config]
extended = false   # flip via --profile or CLI override

[[pairs]]
pair_id = "EXTRA_001"
experiment = "EXP_02"
control = "CTRL_02"
when = "config.extended"
```

While `extended` is `false`, `EXTRA_001` fans out no rules; flipping it and
re-running restores the pair's instances (re-expansion from the preserved
templates, the checkpoint re-entry pattern). Unknown keys evaluate `false`,
so a misspelled key (`when = "config.extened"`) gates the pair out with a
plan-time warning naming the offending key.

### Loading pairs from external file

For large cohort studies with hundreds or thousands of pairs, use `pairs_file` in `[workflow]`:

```toml
[workflow]
name = "somatic-calling"
pairs_file = "metadata/pairs.tsv"  # or .csv, .json
```

**TSV format** (tab-separated, header required):

```text
pair_id    experiment    control    experiment_type
CASE_001   EXP_01        CTRL_01    lung_adenocarcinoma
CASE_002   EXP_02        CTRL_02    colorectal
CASE_003   EXP_03        CTRL_03    breast_cancer
```

**CSV format** (comma-separated):

```text
pair_id,experiment,control,experiment_type
CASE_001,EXP_01,CTRL_01,lung_adenocarcinoma
CASE_002,EXP_02,CTRL_02,colorectal
```

**JSON format**:

```json
[
  {"pair_id": "CASE_001", "experiment": "EXP_01", "control": "CTRL_01"},
  {"pair_id": "CASE_002", "experiment": "EXP_02", "control": "CTRL_02"}
]
```

Inline `[[pairs]]` and `pairs_file` can be used together; entries from both sources are merged. Each `pair_id` must still come from exactly one source: a `pair_id` declared in both with identical content is deduplicated with a warning, while the same `pair_id` with different experiment/control content is a config error naming both declarations (both copies would fan out rules under the same `{rule}_{pair_id}` name). The same rule applies to duplicate sample-group names across `[[sample_groups]]` and `sample_groups_file`.

### Auto-discovery from file pattern

For workflows with existing paired files, use `pairs_pattern` in `[workflow]` to auto-discover pairs by scanning the filesystem:

```toml
[workflow]
name = "somatic-calling"
pairs_pattern = "aligned/{pair_id}/{experiment}_vs_{control}.bam"
```

oxo-flow scans files matching this pattern and extracts wildcards from paths. For a file:

```text
aligned/CASE_001/EXP_01_vs_CTRL_01.bam
```

Creates pair:

- `pair_id = CASE_001`
- `experiment = EXP_01`
- `control = CTRL_01`

**Pattern requirements:**

- Must contain `{pair_id}`, `{experiment}`, and `{control}` wildcards
- Optional `{experiment_type}` wildcard also extracted
- Pattern is converted to glob (`*`) for filesystem scan

This eliminates the need for manual pair lists or external files when working with pre-organized directory structures.

### Example

```toml
[[pairs]]
pair_id = "CASE_001"
experiment = "EXP_01"
control    = "CTRL_01"

[[rules]]
name   = "mutect2"
input  = ["aligned/{experiment}.bam", "aligned/{control}.bam"]
output = ["variants/{pair_id}.vcf.gz"]
shell  = "gatk Mutect2 -I {input[0]} -I {input[1]} -normal {control} -O {output[0]}"
```

Produces rule `mutect2_CASE_001` with concrete file paths.

See [`examples/gallery/15_paired_experiment_control_pairs.oxoflow`](https://github.com/Traitome/oxo-flow/blob/main/examples/gallery/15_paired_experiment_control_pairs.oxoflow) for a full clinical somatic calling pipeline.

---

## `[[sample_groups]]` — Multi-Sample Cohorts

`[[sample_groups]]` organises samples into named groups (e.g., case vs. control) for cohort studies.

```toml
[[sample_groups]]
name    = "control"
samples = ["CTRL_001", "CTRL_002", "CTRL_003"]

[[sample_groups]]
name    = "case"
samples = ["CASE_001", "CASE_002"]
```

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | String | **Yes** | Group name. The name `auto-discovered` is **reserved** — see below |
| `samples` | Array of strings | **Yes** | Sample identifiers in this group |
| `metadata` | Table | No | Arbitrary group-level metadata; each key is available as a wildcard in paths, shells, and `when` conditions (`wildcard.<key>`) |

**Reserved group name:** `auto-discovered` cannot be used in any user
declaration (inline `[[sample_groups]]`, `sample_groups_file` sheets, or the
CLI `@`/`+@` sample sheets) — the engine uses it internally for
[`sample_pattern`](#auto-discovery-with-sample_pattern) discovery results,
and a user group with the same name would be indistinguishable from it in
duplicate-ownership analysis and instance naming
(`{rule}_{group}_{sample}`). Declaring it is a config error; rename your
group.

Any rule that references `{sample}` or `{group}` is expanded once per `(group, sample)` pair across all groups.

**Expanded rule naming:** `{rule_name}_{group}_{sample}` (e.g., `align_control_CTRL_001`).

When groups are loaded from a TSV/CSV sheet, extra columns become metadata
keys automatically — see [Sheet columns as group metadata](#sheet-columns-as-group-metadata).

### Loading groups from external file

For large cohorts, use `sample_groups_file` in `[workflow]`:

```toml
[workflow]
name = "cohort-analysis"
sample_groups_file = "metadata/groups.tsv"  # or .csv, .json
```

**TSV format** (samples can be comma-separated within the field):

```text
name	samples	reads_layout	long_reads
short	CTRL_001,CTRL_002	pe
long	LR_001	ont	reads/flowcell1.fq.gz;reads/flowcell2.fq.gz
```

Every row must supply a value for every column (tab-separated, one row per
line) — a row missing a trailing cell fails the sheet parse with an
unequal-lengths error. Leave a cell's value empty only if no `when` gate
or placeholder references that metadata key for the group's samples (an
empty cell behaves as an unbound key, which closes gates in *both*
directions — including `!=`).

**JSON format**:

```json
[
  {"name": "control", "samples": ["CTRL_001", "CTRL_002"]},
  {"name": "case", "samples": ["CASE_001", "CASE_002"]}
]
```

Like pairs, a group name declared in both `[[sample_groups]]` and
`sample_groups_file` is deduplicated when identical (with a warning) and
rejected as a config error when the samples differ — see the merge rule in
[Loading pairs from external file](#loading-pairs-from-external-file).

### Sheet columns as group metadata

In TSV/CSV sheets, **every column other than `name` and `samples` becomes
group metadata**: it fans out per `(group, sample)` pair as a bare
`{key}` wildcard in paths/shell/log and as `wildcard.<key>` in `when`
conditions — the same vocabulary as the inline
`metadata` table. This is how a cohort declares a second read
dimension:

```toml
[[rules]]
name   = "assemble"
input  = ["{long_reads}"]
output = ["asm/{group}_{sample}/assembly.fa"]
when   = "wildcard.reads_layout == 'ont' || wildcard.reads_layout == 'pacbio'"
shell  = "flye --nano-raw {input} --out-dir {output[0]}"

[[rules]]
name   = "qc"
input  = ["raw/{sample}_R1.fastq.gz"]
output = ["qc/{sample}.txt"]
when   = "wildcard.reads_layout != 'ont' && wildcard.reads_layout != 'pacbio'"
shell  = "fastqc {input} -o {output[0]}"
```

Short-read rows gate `assemble` closed and `qc` open; long-read rows the
reverse — one rule template per branch, expanded per sample.

**`reads_layout` vocabulary** — the column is validated at plan time;
accepted values are `pe`, `single`, `interleaved` (short reads) and `ont`,
`pacbio` (long reads). Any other value fails the workflow with the accepted
set named, because a typo would silently close every `when` gate built on
it. Other metadata columns stay free-form — use the
[`metadata_file`](#sample-metadata-metadata_file) table for per-sample
free-form values.

**Multi-file cells** — a metadata cell may carry several paths (e.g. one
FASTQ per flowcell) separated by `;` (or tab-separated list cells in JSON
sheets). They are normalized to a single space-joined value that splices
**verbatim** into the input list
as one element; shell rendering joins input-list elements, so
`flye --nano-raw {input}` receives all paths as separate shell tokens
(the `oxo-flow-varlo` `target_regions` multi-file pattern). Spaces alone
do **not** split cells — separate multiple paths with `;`.

**Reserved column names** — `group` and `sample` cannot be used as sheet
columns: the fan-out binds `{group}`/`{sample}` first and metadata keys
last, so such a column would shadow the engine's binding for every row in
the group. A sheet carrying them is rejected at parse time — rename the
column (e.g. `sample_id`).

### Example

```toml
[[sample_groups]]
name    = "treatment"
samples = ["S001", "S002"]

[[rules]]
name   = "align"
input  = ["raw/{sample}_R1.fq.gz"]
output = ["aligned/{sample}.bam"]
shell  = "bwa mem ref.fa {input[0]} > {output[0]}"
```

Produces `align_treatment_S001` and `align_treatment_S002`.

See [`examples/gallery/12_cohort_analysis.oxoflow`](https://github.com/Traitome/oxo-flow/blob/main/examples/gallery/12_cohort_analysis.oxoflow) for a complete cohort study pipeline.

### Combining Groups and Pairs — duplicate sample ownership

A sample may appear in both a user-declared `[[sample_groups]]` entry and an
`[[pairs]]` entry (e.g. every group sample is also paired against a
control). This is **legal** — group-wildcard rules and pair-wildcard rules
expand independently — and usually silent: each rule belongs to exactly one
domain (pair wildcards win if a rule mentions `{experiment}`/`{control}`/
`{tumor}`/`{normal}`/`{pair_id}`/…, otherwise group wildcards), so a group
instance never instantiates the same rule as a pair instance. The engine
emits the warning once per command when the workflow is loaded (issue #1678)
and only when ownership overlap is **real**: after expansion, two
differently-owned instances of the duplicated sample id resolve some rule
to the **same concrete output path** — then one is skipped as up-to-date
while consuming the other's data. Runtime-reader `when` paths are evaluated
against the effective run workdir (`--workdir` when given, else the workflow
directory), so a `-d` run sees collisions gated on files under that workdir.
The warning names the duplicated sample, both owners, the colliding rules,
and the exact path:

```text
WARN oxo_flow_core::config::parse: 1 colliding output path from samples declared by more than one owner (cross-owner instance overlap):
  sample 'S1' (declared by group 'case' and pair 'P1'): rule 'report' writes 'report/S1.html' for both instances — one is skipped as up-to-date while consuming the other's data
```

A cross-domain collision (a group rule such as `report/{sample}.html` and a
pair rule such as `report/{experiment}.html` both writing `report/S1.html`)
names both rules: `rules 'a' and 'b' write …`. The standard cohort shape —
groups feed `[[pairs]]`, every rule path carries the full `{sample}` name —
stays silent even though ownership overlaps, because every instance resolves
to a distinct path. If the collision analysis itself cannot run (a bad
wildcard constraint regex, an unresolvable `values_from`), the engine falls
back to the ownership census naming all duplicates so validate/plan surface
the underlying error right after. Auto-discovered samples (`sample_pattern`)
feeding `[[pairs]]` are the documented pairing workflow, not a competing
owner — only user-declared groups are compared against pair membership
(the `auto-discovered` group name itself is
[reserved](#sample_groups-multi-sample-cohorts), so an ownership
comparison can never be defeated by reusing the engine's group name). Fix
a real collision by adding a `{group}`/`{pair_id}` component to the
affected rules' output paths, or by keeping the domains disjoint.

### Auto-Discovery with `sample_pattern`

The `[workflow]` `sample_pattern` auto-discovers samples from the filesystem:

```toml
[workflow]
# Exactly one pattern — uncomment the one that matches your data:
# Paired-end reads (Illumina standard)
sample_pattern = "raw/{sample}_R1.fastq.gz"

# # Paired-end reads (common variant)
# sample_pattern = "raw/{sample}_1.fq.gz"

# # Single-end reads
# sample_pattern = "raw/{sample}.fastq.gz"
```

`sample_pattern` binds **`{sample}` only** — `{config.*}` placeholders are
expanded, but any other wildcard name (`{read}`, `{replicate}`, `{lane}`, …)
is captured by the glob and never bound: every matching file collapses to the
same `{sample}` value and expansion fails with `duplicate rule name`. Point
the pattern at one file per sample (R1 for paired-end data) and list the mate
in each rule's `input`. Discovered samples are emitted in **sorted order**
(alphabetical, regardless of filesystem directory order — `S10` sorts
before `S2`, so zero-pad sample names like `S02` when numeric order
matters), so fan-out and the injected `{config.samples_list}` are
reproducible across machines:

```toml
sample_pattern = "raw/{sample}_R1.fastq.gz"

[[rules]]
name  = "align"
input = ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"]
output = ["aligned/{sample}.bam"]
shell = "bwa mem ref.fa {input[0]} {input[1]} > {output[0]}"
```

Supported wildcards in `sample_pattern`:

| Wildcard | Description | Example match |
|---|---|---|
| `{sample}` | Sample identifier | `SAMPLE_01` from `SAMPLE_01_R1.fastq.gz` |

For genuine per-read/per-replicate fan-out, declare the domain explicitly with
[`[[sample_groups]]`](#sample_groups-multi-sample-cohorts),
[`[[pairs]]`](#pairs-experiment-control-pairing), or `[[values]]`, and
reference the extra paths in each rule;
[`input_groups`](#input-groups-input_groups) binds additional wildcards
discovered from files.

The discovered domain is persisted in the checkpoint (`sample_pattern_domains`,
unioned per declared pattern), so a later `run`/`dry-run`/`status` can tell
when a sample file has disappeared: the instance leaves the plan while the
checkpoint keeps claiming it completed and its output stays on disk. Those
orphaned completions are reported, never deleted automatically — see
[Orphaned completions](../commands/status.md#orphaned-completions). Restoring
the file re-admits the sample; a changed input re-executes the rule through
the input manifest.

### Merging Multiple Sample Sources

All sample sources are merged into a single `{config.samples_list}`:

```bash
# Filesystem auto-discovery
sample_pattern = "raw/{sample}_R1.fastq.gz"

# CSV/TSV file
sample_groups_file = "metadata/samples.csv"

# Ad-hoc via CLI — filters the declared set (unknown names fail);
# declares samples only when the workflow ships none
oxo-flow run pipeline.oxoflow --samples EXTRA_01,EXTRA_02
```

All sources deduplicate — the same sample from multiple sources appears once.
Per-group sample lists are available as `{config.samples_<group_name>}`.

These injected values are **comma-joined strings** (e.g. `"S001,S002"`):

- In `expand_inputs`, `scatter.values_from`, and `split.values_from` they
  resolve per value (comma-split) — see
  [Expand Inputs](#expand-inputs).
- In shell templates, `{config.samples_list}` renders as the comma-joined
  text, e.g. `for s in $(echo {config.samples_list} | tr ',' ' ')`.

### Sample Metadata (`metadata_file`)

Per-sample metadata is loaded at plan time from an external TSV/CSV/JSON
table and addressed as `{meta.<column>}` in any rule's `input`, `output`,
`shell`, `log`, `script`, hooks, and `when`. This is the
[`metadata`](#sample_groups-multi-sample-cohorts) group/pair-key
mechanism generalized to an arbitrary per-sample column vocabulary — the
methylseq `when = "config.single_end_mode || {meta.endedness} == 'SE'"`
pattern, chipseq antibody fan-out (see
[Input Groups](#input-groups-input_groups)), and rnaseq-style per-sample
parameter lookups:

```toml
[workflow]
name = "methylseq"
metadata_file = "metadata/samples.tsv"  # or .csv, .json
```

**TSV/CSV format** — the first column is the sample id (must match the
values your `{sample}` wildcards resolve to); every other header becomes a
column:

```text
sample    endedness    adapters
SE1       SE           AGATCGGAAGAGCACACGTCTGAACTCCAGTCA
PE1       PE           AGATCGGAAGAGCGTCGTGTAGGGAAAGAGTGT
```

**JSON format** — a list of objects; the `sample` key identifies the row
(all other keys become columns):

```json
[
  {"sample": "SE1", "endedness": "SE", "adapters": "AGATCGGAAGAGCACACGTCTGAACTCCAGTCA"},
  {"sample": "PE1", "endedness": "PE", "adapters": "AGATCGGAAGAGCGTCGTGTAGGGAAAGAGTGT"}
]
```

**Semantics:**

- The table is a **lookup only** — it does not define the sample set. Use
  `sample_groups` / `sample_groups_file` / `sample_pattern` for that.
- At expansion, each rule instance resolves its metadata row from its
  `{sample}` binding, falling back to `{pair_id}`, then `{experiment}`,
  then `{control}` (first binding that has a row wins).
- A missing row or column renders **empty** in shells/inputs/outputs, with
  a plan-time **warning** for a column that no row defines (the same
  stance as `{values.name}`).
- In `when`, metadata values are baked as quoted literals in comparisons
  (`{meta.endedness} == 'SE'` → `'SE' == 'SE'`) and `true`/`false` in
  truthiness positions; a missing row or column renders `''` / `false` —
  the gate is closed, so samples without the data evaluate false instead
  of running.
- A `{meta.<column>}` reference in `output` counts as a **sample-domain
  binding** when a metadata table and a
  `[[sample_groups]]`/`[[pairs]]` domain exist **and** the referenced
  column(s) uniquely key every instance — fanning out a constant column
  (`batch_{meta.batch}.tsv`) would make N instances write one file, so
  that shape stays a single instance and is reported by `lint`. A
  one-row metadata table is an unambiguous **constant read** and resolves
  even without a domain. With no sample-like binding and more than one
  row, the token stays **literal** and the execution-time
  [placeholder gate](../commands/run.md#placeholder-validation-strict-by-default)
  rejects the rule (even when it declares `singleton = true`); use
  `{config.<key>}` for a workflow-level constant. `lint` reports the
  unbound-domain case as [W041](../reference/glossary.md#diagnostic-codes)
  unless the rule declares `singleton = true` (which suppresses
  `{meta.*}` only — a `{sample}`/`{group}` survivor is always a defect).

```toml
[[rules]]
name   = "trim"
input  = ["raw/{sample}_R1.fastq.gz"]
output = ["trimmed/{sample}.fq"]
when   = "config.single_end_mode || {meta.endedness} == 'SE'"
shell  = "cutadapt -a {meta.adapters} {input[0]} -o {output[0]}"
```

Metadata paths can also feed inputs directly (DAG edges still infer by
exact path match, since the paths are plan-time literals):

```toml
[[rules]]
name  = "mapping_qc"
input = ["{meta.bam_path}"]
shell = "samtools stats {input[0]} > {output[0]}"
```

### Metadata Contract (`workflow.metadata_schema`)

The metadata table is a lookup by default; `[workflow.metadata_schema]`
turns it into a **checked contract**. The contract is
optional, and an omitted contract keeps the table **free-form**: the
built-in data findings that do not need a declared column — duplicate ids
(`META-003`) and pair conflicts (`META-008`) — are then reported as
**warnings**, never errors, so a pre-existing table cannot start failing.
Declaring `[workflow.metadata_schema]` (even an empty table) opts into
strict validation: every non-coverage finding becomes an error, `validate`
fails, and `run` refuses to start. `validate --json`, `lint --json` and
`dry-run --json` expose every finding in a stable `metadata` array (an
error finding also fails `lint`, exit 1, counted in `error_count`/`passed`),
and the canonical digest of the contract plus rows is recorded in the run
checkpoint's provenance.

```toml
[workflow]
name = "cohort"
metadata_file = "metadata/samples.tsv"

[workflow.metadata_schema]
id_column = "sample"                 # default: "sample"
required_columns = ["batch"]
allow_extra_columns = false          # default: true
coverage = "warn"                    # "off" | "warn" (default) | "error"

[[workflow.metadata_schema.columns]]
name = "batch"
regex = "^b\\d+$"

[[workflow.metadata_schema.columns]]
name = "age"
type = "integer"                     # "string" (default) | "integer" | "float" | "boolean"

[[workflow.metadata_schema.columns]]
name = "library_id"
unique = true

[[workflow.metadata_schema.columns]]
name = "qc"
required = true
enum = ["pass", "fail"]
```

**Contract fields:**

| Key | Type | Default | Meaning |
|---|---|---|---|
| `id_column` | string | `"sample"` | TSV/CSV header name and JSON object key holding the row id. The id is always required and non-empty; duplicates are `META-003`. **With a schema the column is strict** — the header/key must exist, or the load fails naming the column and the declared headers. Without a schema, the default `sample` keeps the historical first-column-is-the-id compatibility path. |
| `required_columns` | array of strings | `[]` | Columns every row must carry a non-empty value for. |
| `allow_extra_columns` | boolean | `true` | When `false`, a column outside `columns[].name` + `required_columns` is `META-012`. |
| `coverage` | `"off"` / `"warn"` / `"error"` | `"warn"` | How gaps between the table and the declared sample/pair domain are reported (`META-009`, `META-010`, `META-011`). |
| `columns` | array of tables | `[]` | Per-column constraints: `name` (required), `required` (bool), `unique` (bool), `type`, `regex`, `enum`. |

**Value semantics:**

- `type = "integer"` accepts a signed 64-bit integer (`12`, `-3`);
  `"float"` a finite floating-point number (`3.5`, `-1e-4`); `"boolean"`
  `true` or `false` (case-insensitive). Empty cells are **absent values**,
  never type errors — use `required` / `required_columns` for presence.
- `regex` uses Rust regex semantics and is **unanchored** — write `^…$`
  for a whole-value match.
- `enum` values are compared exactly (case-sensitive).
- `unique` checks non-empty values across all rows; declaring it on the id
  column is redundant (`META-003` always covers duplicate ids).
- The declaration itself is validated at load: an empty `id_column`,
  duplicate column names, an uncompilable regex, or an empty `enum` list
  fail with a config error naming the offending key.

**Findings** are stable and row-level (`row` is the 1-based data row in
the metadata table, `null` for table-level findings and for inline
`[metadata]` rows), carry the offending `column` / `id`, and are sorted by
`(code, row, column, id)`:

| Code | Severity | Meaning |
|---|---|---|
| `META-001` | error¹ | A required column is missing from the table header/rows. |
| `META-002` | error¹ | A required column has no value in a row. |
| `META-003` | error¹ | Duplicate metadata id (the later row is reported; the first occurrence's row is named). |
| `META-004` | error¹ | Duplicate value in a `unique` column. |
| `META-005` | error¹ | Value outside the declared `enum`. |
| `META-006` | error¹ | Value does not match the declared `regex` (or the regex itself is invalid). |
| `META-007` | error¹ | Value is not a valid declared `type`. |
| `META-008` | error¹ | Pair conflict: `experiment == control`, or a duplicate `pair_id`. |
| `META-009` | `coverage` | A pair's experiment/control sample has no metadata row (a row keyed by the pair's `pair_id` satisfies both — that is the engine's lookup fallback). |
| `META-010` | `coverage` | A sample-group member has no metadata row. |
| `META-011` | `coverage` | A metadata row id is outside every sample group and pair domain (pair ids, experiments, and controls all count as domain ids because `{meta.*}` lookup falls back to them). |
| `META-012` | error¹ | A column is not declared and `allow_extra_columns = false`. |

¹ Reported as a **warning** when the workflow declares no
`[workflow.metadata_schema]` (free-form tables never fail). `META-001`,
`META-002`, `META-004`–`META-007`, and `META-012` can only be emitted with a
schema, because they depend on a declared required/typed column or on the
extra-column policy.

`coverage = "off"` emits nothing for `META-009`–`META-011`; `"warn"` (the
default) reports warnings and continues; `"error"` fails validation and
refuses `run`. Coverage is only evaluated when a metadata contract exists
(a declared `metadata_file` — even header-only — table rows, or a schema)
**and** a sample/pair domain is declared. `[[sample_groups]]`, `[[pairs]]`,
and `sample_pattern` / `pairs_pattern` discovery all create such a domain,
so a table carrying extra rows beyond the declared/discovered members is
reported as `META-011`; set `coverage = "off"` (or add the ids to a domain)
when extra rows are intentional. Without any domain the table is a pure
lookup and coverage is silent. Empty ids are a parse error naming the data
row, never silently skipped.

**Canonical metadata digest.** Every workflow that declares a
`metadata_file` (even header-only), a `[workflow.metadata_schema]`, or
inline `[metadata]` rows gets a content digest — `sha256:<hex>` over
`{format, schema, rows}` — materialized with the schema defaults applied
(`required_columns` sorted/deduped, `columns` sorted by name, enum values
sorted). Values are canonicalized **per declared column type** before
hashing: `integer` values are parsed and re-formatted (`007` → `7`),
`float` values are parsed as finite `f64` and re-formatted (`1.50` →
`1.5`, `1.0` → `1`), `boolean` values are lowercased (`TRUE` → `true`),
and `string` (or undeclared) values are trimmed with case preserved.
Values that violate their declared type are hashed as trimmed text —
validation reports them as `META-007`, and the digest stays computable.
Empty values are omitted, so an empty cell and an absent key are the same
logical value. Rows are sorted by `(id, canonical values)` and columns by
name; row numbers are not part of the digest. The digest is therefore
byte-stable across TSV, CSV, and JSON sources carrying the same logical
rows — under the declared types — and across input row order, including
tables with duplicate ids. It is recorded in the run checkpoint next to
the workflow content hash and is folded into the override-aware
`workflow_resolved_hash`, so two runs whose metadata contract or rows
differ can never share a resolved fingerprint. It is surfaced by
`validate --json` / `dry-run --json` as `metadata_digest`, and
`provenance verify` / `provenance attest` report and bind it. It proves
*which* typed table a run consumed — not that the values are biologically
correct, and `provenance verify` does not re-derive it (the table bytes as
loaded are not stored in the checkpoint; see
[`provenance`](../commands/provenance.md)).

### Partial Pair Tolerance & Tumor-Only Mode

Pairs with missing controls are supported — `control` is now optional:

```toml
# Tumor-only CNV calling (no matched normals)
[[pairs]]
pair_id = "T1"
experiment = "T1"
# control omitted → {control} = ""

# Pooled normal via config values
[[pairs]]
pair_id = "T2"
experiment = "T2"
# control = ""  # empty string also works
```

Rules using `{control}` receive an empty string when no control is specified.
Use shell conditionals or declarative `[config]` entries to handle this:

```toml
[[rules]]
name = "cnv_detect"
input = ["aligned/{experiment}.bam"]
shell = """
if [ -n "{control}" ]; then
    cnvkit.py batch {input} --normal aligned/{control}.bam
else
    cnvkit.py batch {input} --method cbs  # tumor-only mode
fi
"""
```

For pooled-normal scenarios, use declarative `[config]` entries:

```toml
[config]
normal_mode = { default = "pooled", help = "matched, pooled, or none" }
pooled_normal = { default = "results/pooled_normal.bam" }
```

Supported multi-omics pair patterns:

| Scenario | Pair Configuration | Control |
|---|---|---|
| Matched tumor-normal | `experiment = "T1", control = "N1"` | Required |
| Unmatched tumor vs pooled | `experiment = "T1"` | None |
| Tumor-only (CNV, somatic) | `experiment = "T1"` | None |
| Paired-end case-control | `experiment = "CASE", control = "CTRL"` | Required |
| Time-series (no control) | two entries: `experiment = "T0"` and `experiment = "T6"` | None |

---

## `when` — Conditional Rule Execution

The optional `when` field on a rule contains an expression evaluated against `[config]` values. When the expression evaluates to **false** the rule is skipped at execution time (`JobStatus::Skipped`, "condition evaluated to false") — it remains in the DAG but does not run. Predicates over per-instance bindings (`wildcard.<key>`, `{meta.<column>}`) are decided earlier, at plan time: non-matching instances never enter the DAG, so dry-run and `validate` counts reflect exactly what a real run would execute.

```toml
[[rules]]
name  = "fastqc"
when  = "config.run_qc"
input = ["raw/sample_R1.fq.gz"]
output = ["qc/sample_fastqc.html"]
shell = "fastqc {input[0]} -o qc/"
```

### Expression syntax

| Form | Example | Description |
|---|---|---|
| `config.<key>` | `config.run_qc` | Truthy check (true, non-zero, non-empty string) |
| `config.<key> == "value"` | `config.mode == "WGS"` | String equality |
| `config.<key> != "value"` | `config.mode != "WES"` | String inequality |
| `config.<key> == true\|false` | `config.skip == false` | Boolean equality |
| `config.<key> > N` | `config.min_cov >= 20` | Numeric comparison (`>`, `>=`, `<`, `<=`) |
| `len(config.<key>)` | `len(config.gene_sets) > 0` | Element count comparison: array items, string characters, or table keys, compared against a numeric threshold (`==`, `!=`, `>=`, `<=`, `>`, `<`) — a number (whole or decimal, bare or quoted such as `'3'`), a numeric `config.<key>` value, or a per-instance `wildcard.<key>` / `{meta.<column>}` value (baked as a quoted number). A missing key counts as 0. Bare `len(config.<key>)` is truthy when non-empty. Note a bare `config.<key>` array is truthy even when empty — `len(...) > 0` is the "list is non-empty" gate. A non-numeric threshold (for example `'few'`) is a lint warning (W029) and always evaluates false — the rule is pruned like any false gate, never a plan-time abort |
| `file_exists("path")` | `file_exists("panel.bed")` | File existence test. Relative paths resolve against the **workflow root** (the workflow file's directory), not the process working directory, and every evaluation site (plan time, execution re-check, config-change analysis) resolves the same way. In per-instance predicates (`wildcard.<key>` / `{meta.<column>}`) it is evaluated at **plan time** — the instance set is fixed when the DAG is built, so files produced mid-run cannot gate instances. Dropping a per-instance rule because its `file_exists` target is missing (or a runtime reader sees only a stale pending output) emits warning `W047` naming the rule, `wildcard.*`/`{meta.*}` context, condition, expanded concrete missing path(s), and producer attribution — only positive, non-pending missing targets are offered for pre-creation (a missing target under `!` is already satisfied and omitted); pending outputs match concrete instantiated instance paths (not raw templates), and stale pending reads — including under `!` — warn with pending-output (non-pre-create) wording; runtime `output_pattern` consumers warn with runtime-phase wording, and `dry-run --json`/`run --json` expose `plan_warnings`. A non-wildcard rule-level `when` is not filtered at plan time and does not emit W047. Workarounds: pre-create only positive missing paths before planning, arrange inputs so they exist when the gate is evaluated, or express the gate with plan-time values (`{meta.*}`/`config.*`) or an execution-time `config` gate instead |
| `reads_count("path")` / `wc_lines("path")` / `file_size("path")` | `reads_count('trimmed/{sample}.fq.gz') > config.min_reads` | Data-dependent gates — count FASTQ records (4-line records, plain or `.gz`), text lines of the decompressed content (plain or `.gz`), or file bytes in the **run workdir** at execution time. See [Data-Dependent `when` Gates](#data-dependent-when-gates) |
| `regex_extract("path", "pattern", group?)` | `regex_extract('alignment/{sample}.flagstat', '(\\d+) \\+ \\d+ mapped', 1) > config.min_mapped_reads` | Data-dependent gate — parse a number out of a text report's first regex match. `group` defaults to 0 (the whole match — the pattern must then match a bare number); use group 1+ to extract a number embedded in surrounding text (samtools flagstat's mapped count, bcftools-stats record counts). The captured text must parse as an integer or a finite decimal (`92.7`, `1.5e-3`); missing file / no match / non-numeric capture fail closed at execution time. The captured number compares against the same numeric thresholds as `len(...)` — a number literal (bare or quoted), a numeric `config.<key>`, or a per-instance `wildcard.<key>` / `{meta.<column>}` value. Malformed calls (wrong arity, non-numeric group, uncompilable pattern) are flagged as W030 by `lint` and fail `run`/`dry-run` at plan time |
| `json_value("path", "field")` | `json_value('qc/{sample}.json', 'summary/after_filtering/total_reads') > config.min_reads` | Data-dependent gate — one number of a JSON report. The field is a JSON Pointer without its leading slash: a slash between the levels, list items counted from 0. Missing file or field, broken JSON, and values that are no number fail closed at execution time. See [Data-Dependent `when` Gates](#data-dependent-when-gates). Malformed calls are flagged as W048 by `lint` and fail `run`/`dry-run` at plan time |
| `wildcard.<key> == "value"` | `wildcard.control != ""` | Per-instance wildcard comparison (`pair_id`, `experiment`, `control`, `tumor`, `normal`, `experiment_type`, `tumor_type`, `group`, `sample`, plus any `metadata` keys declared on `[[pairs]]` / `[[sample_groups]]`, `[[values]]` table names, and a rule's own `scatter.variable`) — pair/group/value instances are filtered per expansion combo at DAG build time (non-matching instances never enter the DAG, snakemake-style morphing); a rule's own `scatter.variable` is bound after that filtering, so non-matching scatter instances stay in the DAG and are reported `skip-when-condition` / skipped at plan and execution instead of being dropped at expansion (including rules that also fan out by pairs/groups/values). Runtime-reader paths resolve under the run workdir at plan and execution time, or defer when no workdir is known |
| `{meta.<column>} == "value"` | `{meta.endedness} == 'SE'` | Per-instance sample-metadata comparison (see [Sample Metadata](#sample-metadata-metadata_file)) — baked and evaluated per instance at plan time; instances whose gate evaluates false never enter the DAG. A missing row or column renders `''` in a comparison or `len(...)` operand (a closed gate) |
| `!<expr>` | `!config.skip` | Logical NOT |
| `<expr> && <expr>` | `config.run_qc && config.min_cov >= 20` | Logical AND |
| `<expr> \|\| <expr>` | `config.wgs \|\| config.wes` | Logical OR |
| `(<expr>)` | `(config.a && config.b) \|\| config.c` | Grouping |

Any other token — a bare identifier like `params_mode`, or an unknown function call — is a validation **error** (E018). E018 still flags bare identifiers, but the evaluator no longer treats an unrecognizable atom as true: an atom it cannot decode fails closed (the condition evaluates false, so the rule does not run), which is why a typo'd gate is caught at validate/lint time rather than silently running. Reference config keys as `config.<key>`, or use a quoted literal, a `{...}` placeholder, or one of the built-in functions. E018, W030, and W048 fail `run` and `dry-run` at plan time (and web run admission) under the `workflow has invalid when conditions — fix before running: …` header, so a typo'd gate is caught before any rule is planned.

The braced operand forms `{config.<key>}` and `{wildcard.<key>}` are accepted (issue #1717) as a comparison operand on either side (`{config.mode} == 'b'`, `'y' == {config.mode}`), inside `len(...)` (`len({config.samples}) > 0`), or as a whole truthiness term — alone, after `!`, in parentheses, or combined with `&&`/`||` (e.g. `{config.run_qc}`, `!{wildcard.feature}`); they are not flagged by E018. Comparison operands are decoded symmetrically on both sides: `{config.<key>}`, `config.<key>`, `{wildcard.<key>}`, `wildcard.<key>`, quoted literals, and bare numbers/`true`/`false` may appear on either side (`'y' == {config.mode}`, `true == {config.off}`, `2 == len(...)`), and a quoted `'{config.mode}'` is a string literal, as always. Config-vs-config and config/wildcard-vs-wildcard comparisons are supported (typed for config — booleans, numbers with int/float interop, and strings; numeric-first strings for wildcards), and a missing or unbound operand makes the comparison false for every operator, including `!=`. Numeric thresholds in `len(...)`, `regex_extract(...)`, and the runtime readers accept a number literal (whole or decimal, bare or quoted), a numeric `config.<key>` value, and a per-instance `wildcard.<key>` / `{meta.<column>}` value. An unrecognized atom, a malformed token, or a comparison against a non-numeric threshold (including `len(...)`, `regex_extract(...)`, and the runtime readers) fails closed (evaluates false — the rule does not run; a non-numeric `len(config.<key>)` threshold is also the lint warning W029); a condition that still contains an unexpanded `{...}` placeholder (e.g. a per-instance `{sample}` with no expansion context) is kept live (conservatively true). Whitespace inside the braces is tolerated. In a per-instance fan-out (`pairs`/`groups`/`values`), a braced or bare `wildcard.<key>` operand is baked per instance exactly like its bare form.

Parentheses and operator text inside single- or double-quoted string arguments are data, not expression syntax. For example, `(config.platform == 'nanopore') || (config.platform == 'illumina' && regex_extract('f.txt', '^(\d+) \+ \d+ mapped \(', 1) > config.min_mapped)` groups exactly as written: the capture group and escaped literal `\(` inside the quoted regex pattern do not affect grouping — write regex parens as `\(`/`\)` in the expression (in a TOML basic-string `when`, write `\\(`/`\\)` as for any regex backslash); a `\x28` workaround is not required. Escaped quotes (`\"`) and escaped backslashes (`\\`) inside quoted arguments are also respected when finding the end of the argument. An expression with an unterminated quoted string is malformed and evaluates false (fail closed), including inside grouped or compound conditions.

### Data-Dependent `when` Gates

The runtime functions `reads_count(path)`, `wc_lines(path)`,
`file_size(path)`, `regex_extract(path, pattern, group?)`, and
`json_value(path, field)` let a `when`
gate inspect files produced earlier in the same run —
e.g. skip a variant caller on samples whose trimmed FASTQ has too few
records:

```toml
[[rules]]
name  = "call_variants"
when  = "reads_count('trimmed/{sample}.fq.gz') > config.min_reads"
input = ["trimmed/{sample}.fq.gz"]
output = ["variants/{sample}.vcf.gz"]
shell = "caller --input {input[0]} --output {output[0]}"
```

- **Path resolution** — relative paths join against the run **workdir**;
  absolute paths pass through. `{sample}` and other wildcards expand from
  the instance context before the read. Plan-time preview/submission gates
  resolve these relative paths against the same run **workdir** (or defer
  when no workdir is known), never the engine process's current working
  directory; a missing file still defers at plan time. When `--workdir`
  differs from the workflow directory, workflow-shipped files are anchored
  automatically:
  relative env file specs (`conda`/`mamba`/`pixi`/`venv_requirements`),
  rule scripts, `input_groups` scan patterns, and `[[references]].source`
  resolve against the workflow directory. `{input}` / `{log}` in rule
  commands stay workdir-relative — data and logs are addressed from the
  run cwd (matching the freshness gates and the engine's log-dir
  creation), so point `--workdir` at the directory holding your data.
- **Phase semantics** — at *plan time* a runtime-function atom whose file
  is missing — or whose file is an output of this run but still holds a
  previous run's stale value — defers (`true`, the rule stays in the plan
  because its producer may not have run yet); at *execution time* a
  missing or unreadable file fails closed (`false`, the rule is skipped).
  The defer propagates through `!`, `&&`, `||` and parentheses
  (three-valued logic), so a negated or chained gate is never pruned at
  plan time just because its target file is not ready. Planning with
  `oxo-flow dry-run` therefore never prunes on a gate whose target file
  does not exist yet.
- **`file_exists` in per-instance predicates** — a `wildcard.<key>` /
  `{meta.<column>}` condition is decided at plan time (the instance set is
  fixed when the DAG is built), and `file_exists` is a decided plan-time
  atom rather than a deferred reader. When a positive missing target (or a
  stale pending output for a runtime reader, including a wildcarded producer
  output) is what closes such a per-instance gate, expansion emits **W047**
  naming the rule, `wildcard.*`/`{meta.*}` context and values, condition,
  expanded concrete missing path(s), and producer attribution. Pending
  paths and `produced_by` use concrete instantiated instance outputs
  expanded over the domain values (sample groups, pairs, `[[values]]`,
  scatter), never raw templates: `out/{sample}.txt` with only `S1`
  instantiates `out/S1.txt` and does not make `out/summary.txt` pending or
  attribute it to the producer. Missing targets under `!file_exists(...)`
  are not reported or offered for pre-creation because their absence
  satisfies the negation; by contrast a stale pending output read under a
  negated runtime reader (for example `!(wc_lines('counts.txt') > 100)`) is
  reported with non-pre-create pending-output wording. Rule-level pending
  detection also uses concrete instance outputs. Runtime `output_pattern`
  instantiation emits the same warning with runtime-phase wording, and
  `run --json` includes it. `dry-run --json` and `run --json` expose the
  records under `plan_warnings`; repeated expansions dedupe identical
  warnings and each expansion is capped at 100 distinct warnings. The
  `tracing::warn!` line may also appear once when another command that
  expands wildcards runs (`validate`, `lint`, `touch`). A non-wildcard
  rule-level `when` is not dropped from the plan and never emits W047 (see
  [Conditional rules](../how-to/conditional-rules.md)).
- **Formats** — `reads_count` counts 4-line FASTQ records in plain or
  gzip files (the record count is truncated — a trailing partial record
  does not round up); `wc_lines` streams lines of the **decompressed**
  content for plain or gzip files (same `.gz` detection as `reads_count`);
  `file_size` returns the byte length. BAM/CRAM input to these functions
  is out of scope for now (it needs a BGZF parser, not line arithmetic).
- **Regex extraction** — `regex_extract(path, pattern, group?)` reads the
  whole file (plain or `.gz`, up to 16 MiB) and takes the **first** regex
  match; the captured text (group `0` = whole match by default, or an
  explicit capture group) must parse as an integer or a finite decimal
  (`92.7`, `1.5e-3`). Matching is
  line-oriented (`(?m)` is applied automatically), so `^` and `$` anchor
  per line. Commas inside the pattern's `{}` quantifiers, `[]` character
  classes, or quoted arguments do not split arguments. Parentheses inside a
  quoted pattern — capture groups and escaped literals such as `\(` / `\)`
  — never affect `when` grouping or operator splitting. The extracted
  value compares against numeric thresholds — a number literal (bare or
  quoted), a numeric `config.*` value, or a per-instance `wildcard.*` /
  `{meta.<column>}` value — exactly like the counting functions; a decimal
  threshold is used as written, never rounded. A non-numeric threshold fails
  closed; for `len(config.<key>)` it is also flagged as W029.
- **JSON fields** — `json_value(path, field)` reads one number of a JSON
  report (plain or `.gz`, up to 16 MiB). The field names the way to the
  value with a slash between the levels: `auc`,
  `summary/after_filtering/total_reads`, `samples/0/depth` (list items count
  from 0). It is a JSON Pointer (RFC 6901) without the leading slash, so a
  slash in a name is written `~1` and a tilde `~0`; a dot needs no escape.
  Wildcards expand in the path, not in the field. The value must be a number,
  or a text that is one (`"92.7"`). Integers compare exactly; a number whose
  size reaches 2^63 does not fit and is not rounded. Such a number, a boolean,
  another text, `null`, a list, a table, a missing field, and broken JSON
  (`NaN` is not JSON) all make the comparison false for every operator,
  including `!=`. Prefer it over `regex_extract` for JSON: the first match of
  a pattern depends on the order of the fields. Malformed calls are flagged
  as W048.
- **Change tracking** — recorded verdicts participate in config-change
  replay: changing a threshold referenced by such a gate (e.g.
  `config.min_reads`) re-evaluates only the instances whose verdict
  actually flipped, keeping completed unchanged instances exempt.
- **Checkpoint accounting** — verdicts are stored in the checkpoint's
  `when_verdicts` map. A gate that evaluated to `false` is a skip, not a
  failure: the rule never enters `failed_rules` (a stale entry is pruned),
  `status` reports it under *Skipped (when condition false)*
  (`skipped_by_when` in `--json`), and `report --r-data` writes it to
  `metrics.tsv` as `skipped_by_when`.
- **Scope** — only `when` strings may call these functions; `shell`,
  `input`, and `output` cannot read the filesystem at plan time.

### Unbound wildcard keys evaluate false

A `wildcard.<key>` predicate whose key has **no binding** for an instance —
e.g. a group that declares no `input_type` metadata while another group
does — evaluates to **false** for *every* operator (`==`, `!=`, `>`, `<`,
…, and bare truthiness alike). The condition is not met, so that instance
never runs. This keeps a rule like
`when = "wildcard.input_type == 'srr'"` scoped to the SRA cohort even when
other cohorts omit the key entirely.

> **Note:** this is a behavioral contract, not an oversight. An unbound
> comparison historically evaluated `true`, which ran SRA-download rules
> against literal `{accession}` placeholders for FASTQ cohorts (live
> incident). `oxo-flow lint` flags `when` references to keys no pair/group,
> `[[values]]`, or scatter variable can ever bind as a **W027** warning —
> such rules never run.

Per-instance pair/group `wildcard.<key>` and `{meta.<column>}` bindings are
baked into a kept rule's `when` at expansion time, so the execution-time
re-check re-evaluates the exact same per-instance verdict; config-only
predicates continue to gate at execution as before. A rule's own
`scatter.variable` is not baked: each scatter instance resolves
`wildcard.<scatter_var>` against its own merged binding at plan time and
execution, so non-matching scatter instances stay in the DAG and are reported
`skip-when-condition` / skipped rather than dropped at expansion — including
when the rule also fans out by pairs, sample groups, or `[[values]]`.

### When-skipped instances and downstream consumers

A pair/group-level gate prunes the failing instance during expansion, but
a downstream **cohort consumer** that fans its input over
`config.pairs_list` via `expand_inputs` still bakes every pair's concrete
path into `rule.input` — including the path of the instance that never ran.
The engine closes that gap in two layers:

- **Baked inputs** — output paths of when-skipped instances are dropped
  from the consumer's baked input list, with a warning naming the dropped
  paths (`expand_inputs entries dropped: no live producer instance
  declares these paths`; suppressed when the consumer's own config-only
  `when` is decided-false at plan time — see below). The comparison expands `{config.*}` tokens on both
  sides (recorded producer outputs keep them raw), so patterns written as
  `ref_{config.genome}.fai` drop correctly too. The full list stays in
  `expand_inputs_baked` provenance (config-expanded, matching how the
  snapshot walks compare it), so snapshot invalidation still tracks every
  declared entry.
- **Full-run plan** — a consumer whose every producer of some **hard `input`**
  group was when-gated false (and whose inputs are not pre-built on disk and
  not `optional = "any"`) is pruned from the full-run execution plan with
  a note ("rule … is unreachable — its upstream is when-gated false"),
  instead of failing at runtime on the absent file. The same
  death-propagation already applied to `--target` runs
  applies when no targets are given. `expand_inputs` channels — including
  the concrete paths plan expansion bakes into `input` (`expand_inputs_baked`)
  — are **gathers**: a channel whose only producer is when-gated false
  expands to nothing at run time and never prunes the consumer
  (the oxo-flow-rnaseq `multiqc` regression). The when-gated rule
  itself stays in the plan: the executor evaluates its `when` and counts it
  as skipped exactly once.

The baked-input drop is **live-producer aware**: a recorded
when-skipped path is dropped from the baked input list only when no live
final-DAG instance declares the same path. Complementary when-gated
producer twins (e.g. paired-mode `mutect2` and tumor-only `mutect2_tumoronly`
declaring the identical `calls.vcf.gz`) are the norm for this shape — the
vetoed twin's record must not drop entries its live twin will fulfill. When
an entry IS dropped (the path has no live producer anywhere in the DAG), it
stays in `expand_inputs_baked` as provenance for snapshot invalidation.

If EVERY expanded entry is dropped, the consumer would execute with empty
`{input}` args — planning fails instead with a validation error naming the
rule. Fix the producer's `when`-condition/config so a live
instance covers the paths, or give the consumer a fallback input. One
exception: when the consumer's own `when` is a config-only condition (no
`wildcard.`/`{meta.` terms) that already evaluates to false at plan time,
the consumer can never execute — the zero-input error is skipped and the
drop warning suppressed for that rule.

Avoid `expand_inputs` over an output path that two rules both declare
unless the twins are complementary when-gates (the duplicate-owner shape
lint [W033](../commands/lint.md) warns about other shapes). On the `run`
side a missing input whose only remaining producer instance was vetoed by
its `when` at fan-out is exempt from the missing-source gate
— expansion records vetoed instances' declared outputs in
`when_skipped_outputs` (including deferred `output_pattern` consumer
combos vetoed at runtime instantiation) and the gate exempts any missing
pattern found there, config-expanded at compare time so `{config.*}`-bearing
recorded patterns match their expanded gate forms. The file belongs to a
rule that will never run in this cohort.

```toml
[[pairs]]
pair_id = "P1"
experiment = "Pt01_T"
control = "Pt01_N"

[[pairs]]
pair_id = "P2"
experiment = "Pt02_T"   # tumor-only: {control} expands empty

[[rules]]
name = "fit_purity"
input = ["raw/{pair_id}.txt"]
output = ["ascat/{pair_id}/purity_ploidy.tsv"]
when = "wildcard.control != ''"   # P2 instance never enters the DAG

[[rules]]
name = "ascat_cohort"
input = []
expand_inputs = [
  { pattern = "ascat/{pair_id}/purity_ploidy.tsv",
    variables = { pair_id = "config.pairs_list" } },
]
output = ["cohort/purity_ploidy_summary.tsv"]
shell = "cat {input} > {output}"   # receives only P1's path
```

To scope a cohort fan-out to genuinely paired ids in the first place, use
the injected `config.paired_pairs_list` / `config.paired_pairs_count`
variables (see [`[[pairs]]`](#pairs-experiment-control-pairing)).

**`wildcard.*` is a `when`-only vocabulary.** The dotted form is not a
shell placeholder — the engine's placeholder syntax is bare `{name}`, so
`{wildcard.input_type}` in a `shell` renders literally. Group/pair
metadata keys reach shells as bare placeholders (`{input_type}`), baked
per instance at plan time when the rule fans out on `{group}`/`{sample}`;
a rule that does NOT fan out per sample has no binding to bake, so such
keys stay literal there (use `input_groups` or `{meta.<column>}` for
those cases).

### `{meta.<column>}` truthiness and boolean columns

In a bare truthiness position (`when = "{meta.do_qc}"`) a metadata value
bakes to `true`/`false` with shell-style truthiness: **non-empty and not
`false` and not `0` is true** — so `"0"`, `""`, and `"false"` close the
gate and everything else (including `"foo"`) opens it. For a strict
boolean column, use the comparison form instead so any unexpected value
falls through to *no override* rather than opening both branches of a
markdup/nomarkdup pair:

```toml
# strict per-sample boolean (recommended for true/false columns)
when = "config.mark_duplicates || {meta.mark_duplicates} == 'true'"
```

A missing row or column renders `false` in a truthiness position and `''`
in a comparison — always a closed gate, never an unbound token. This makes
`{meta.x} == ''` the official **absence guard** idiom: it gates the
"column present" branch and closes cleanly for rows that lack the column.

### Example

```toml
[config]
run_annotation = true
min_coverage   = 30
mode           = "WGS"

[[rules]]
name = "vep_annotate"
when = 'config.run_annotation && config.min_coverage >= 20'
# ...

[[rules]]
name = "wgs_coverage"
when = 'config.mode == "WGS"'
# ...
```

See [`examples/gallery/11_conditional_workflow.oxoflow`](https://github.com/Traitome/oxo-flow/blob/main/examples/gallery/11_conditional_workflow.oxoflow) for a full example.

---

## Dependency Resolution

Dependencies are inferred automatically: if rule B lists a file in its `input` that appears in rule A's `output`, then B depends on A.

```toml
[[rules]]
name = "step1"
output = ["intermediate.txt"]
# ...

[[rules]]
name = "step2"
input = ["intermediate.txt"]   # depends on step1
# ...
```

No explicit dependency declaration is needed.

---

## Biological Type Contracts (`[types.*]`)

The optional type system attaches **biological data contracts** — format,
sort order, index accompaniment, reference build, compression, read groups,
and extensible attributes — to the files flowing across DAG edges. Contracts
are checked statically before any compute: a producer whose output violates
a consumer's declared type fails `oxo-flow validate` (error) and aborts
`oxo-flow run` in preflight with a `[TYPE-0xx]` diagnostic (see
[TYPE-001..010](diagnostics-engine.md#biological-subtyping-violations-type-) —
diagnostics carry remediation hints, and where the fix is mechanical they
synthesize the command (such as `samtools view -b` or `samtools sort`);
TYPE-004 and TYPE-007 carry suggestions only). Three further codes are
*advisory*: `TYPE-008` flags a typed consumer whose producer declares no
`[types]` at all, `TYPE-009` flags a consumer that names a
`reference_build` while the producer omits it, and `TYPE-010` flags an edge
where both rules declare types but no output channel name pairs with an input
channel name — all report an unverifiable edge (a missing or unpairable
contract, not a mismatch) as a warning and never fail a run.

### Named type declarations

Declare a reusable contract under a top-level `[types.<name>]` table:

```toml
[types.raw_sam]
format = "sam"
sort_order = "unsorted"

[types.sorted_bam]
format = "bam"
sort_order = "coordinate"
index = "bai"
```

The name is your choice (it is referenced by rules, not derived from files).
`format` is the only required field; the full field set:

| Field | Values | Meaning |
|---|---|---|
| `format` | `fastq` (`fq`), `sam`, `bam`, `cram`, `vcf`, `bcf`, `bed`, `gtf`, `gff`/`gff3`, `fasta` (`fa`, `fna`), `h5ad`, `rds`, `parquet`, `tsv` (`txt`), `generic` | Required. The biological file format category |
| `sort_order` | `unsorted`, `queryname`, `coordinate`, `unknown` | Record ordering within alignment/variant files |
| `index` | `bai`, `csi`, `crai`, `tbi`, `fai` | Companion index artifact the file must be accompanied by |
| `reference_build` | String (e.g. `"GRCh38"`) | Reference genome build the data was produced against |
| `compression` | `none`, `gzip`, `bgzip`, `zstd` | Block/stream compression of the file. BAM is BGZF by specification, so a producer declaring a plain `bam` already satisfies a consumer's `compression=bgzip` requirement. CRAM is *not* BGZF (its container is its own block-level gzip/bzip2/LZMA framing, with no BGZF `BC` extra field), so a CRAM producer must state its compression explicitly; other formats do too |
| `read_groups` | Table: `{ required = true, fields = ["ID", "SM", ...] }` | `@RG` header metadata the consumer requires |
| `attributes` | Map of string → string | Extensible contract attributes (e.g. `variant_type = "germline"`) |

### Annotating rules with `[rules.types]`

Attach contracts to a rule's channels with a `[rules.types]` table. `inputs`
and `outputs` map a **channel** to a *type expression*. The channel name is
either `default` (covering the rule's file list when no per-channel split is
needed) or a name shared between the producer's output map and the
consumer's input map (by convention the shared path fragment, e.g. the
output filename `out.bam`):

```toml
[[rules]]
name = "align"
output = ["out.sam"]
shell = "bwa mem ref.fa reads.fq > out.sam"
[rules.types]
outputs = { default = "raw_sam" }        # named-spec reference

[[rules]]
name = "call_variants"
input = ["out.sam"]
output = ["calls.vcf"]
shell = "gatk HaplotypeCaller -I out.sam -O calls.vcf"
[rules.types]
inputs = { default = "sorted_bam" }      # producer declared SAM; TYPE-001 + TYPE-002 fire
```

A multi-output rule annotates each file by channel — the channel keys here
are the shared paths both sides list:

```toml
[rules.types]
outputs = { "out.bam" = "my_bam", "out.tsv" = "my_tsv" }
```

### Inline type expressions

Instead of naming a `[types.*]` table, a type expression may be written
inline as `FORMAT[key=value, ...]`:

```toml
[rules.types]
outputs = { default = "GVCF[compression=bgzip]" }
inputs  = { default = "BAM[sort_order=coordinate,index=bai]" }
```

Inline attribute keys accept the same fields as the table form
(`sort_order`, `index`, `reference_build`, `compression`, `attributes`).
The special spelling `gvcf` is a built-in alias: it parses as `vcf` with
the attribute `variant_type = "germline"` pre-set, so a plain-`VCF`
producer feeding a `gvcf` consumer fails with `TYPE-007` until the producer
declares the same attribute.

### What is checked

The checker walks every producer → consumer edge in the DAG and accumulates
violations across format (`TYPE-001`), sort order (`TYPE-002`), index
accompaniment (`TYPE-003`), reference build (`TYPE-004`), read groups
(`TYPE-005`), compression (`TYPE-006`), and attributes (`TYPE-007`); a
channel reference that matches no `[types.*]` declaration (or an unparsable
inline spec) reports `TYPE-UNKNOWN`. Edges the checker cannot prove either
way are reported as advisory `TYPE-008` (typed consumer against an untyped
producer), `TYPE-009` (consumer names a build the producer omits), and
`TYPE-010` (both sides typed but no channel name pairs); these are warnings,
not failures, so a partially annotated workflow still runs. Channel semantics: identical channel
names always match; `default` matches when either side declares only one
channel; and with a single channel on each side, a shared output/input path
also matches. Beyond static checking, `oxo-flow test`'s deep check (`D005`)
introspects the headers of input files that exist on disk and compares them
against the declared contract — see
[Biological Subtyping Violations](diagnostics-engine.md#biological-subtyping-violations-type-)
for the full diagnostic table with coercion hints.

---

## `transform` — Unified Scatter-Gather Operator

The `transform` operator unifies split → map → combine patterns into a single rule declaration, similar to dplyr's `group_by() %>% summarize()` or pandas' `groupby().apply()`.

### Structure

```toml
[[rules]]
name = "variant_calling"
input = ["aligned/sample.bam"]
output = ["variants/sample.vcf.gz"]

[rules.transform.split]
by = "chr"
values_from = "config.chromosomes"

[rules.transform]
map = "gatk HaplotypeCaller -R {config.reference} -I {input} -L {chr} -O {output}"
cleanup = true

[rules.transform.combine]
shell = "gatk GatherVcfs $(for f in {chunks}; do echo \"-I $f \"; done) -O {output}"
```

### Split Configuration

| Field | Type | Description |
|---|---|---|
| `by` | String | **Required**. Variable name for splitting (e.g., `"chr"`, `"sample"`). Empty or missing is an E023 error |
| `values` | Array | Direct list of split values |
| `values_from` | String | Reference to config variable (e.g., `"config.chromosomes"`). A reference resolving to an empty list is an E023 error |
| `n` | String | Number of map instances — the split values are the labels `"0"`, `"1"`, ..., `"n-1"`. It does **not** partition the input data. Must be a positive integer no greater than the 100,000-instance expansion cap; zero, negative, non-integer, and oversized values are E023 errors |
| `glob` | String | Glob pattern to find split values from files. A pattern matching zero files is a plan-time error |

At least one of `values`, `values_from`, `n`, or `glob` is required — a split
with no source is an E023 error.

Priority: `values` → `values_from` → `n` → `glob`

!!! warning "Split values are labels, not data partitions"

    The engine never reads, slices, or chunks the declared input. It repeats
    the rule once per split value and substitutes that value wherever
    `{split_var}` appears. With `n = "3"` and `input = ["in.txt"]`, the map
    command runs three times with the **same** input:

    ```text
    process in.txt > .oxo-flow/chunks/chunk/0.txt
    process in.txt > .oxo-flow/chunks/chunk/1.txt
    process in.txt > .oxo-flow/chunks/chunk/2.txt
    ```

    Dividing the work is the map command's job: it must use the split value
    to select its own slice (e.g. `-L {chr}` for per-chromosome calling), or
    the rule's `input` must *be* the split value (`input = ["{chr}"]`), so
    each instance reads its own file. The engine never slices a file, and a
    split variable embedded in a longer path (`shard_{chr}.txt`) is left
    literal. `n = "3"` alone does neither.

### Combine Configuration

| Field | Type | Description |
|---|---|---|
| `shell` | String | Shell command to combine chunks |
| `aggregate` | Boolean | Enable automatic aggregation |
| `method` | String | Aggregation method: `"concat"` or `"json_merge"` |
| `header` | String | Header line for concat aggregation |

### Built-in Variables

| Variable | Expands to |
|---|---|
| `{split_var}` | Current split value (e.g., `{chr}` → `"chr1"`) |
| `{chunks}` | Space-separated list of all chunk outputs |
| `{input}` | Chunk outputs — same as `{chunks}` (in combine) |
| `{output}` | Original rule output (in combine) |

### Modes

**Mode A: Split → Map → Combine**

Classic scatter-gather with explicit combine command:

```toml
[rules.transform.split]
by = "chr"
values_from = "config.chromosomes"

[rules.transform]
map = "gatk HaplotypeCaller -R {config.reference} -I {input} -L {chr} -O {output}"

[rules.transform.combine]
shell = "gatk GatherVcfs $(for f in {chunks}; do echo \"-I $f \"; done) -O {output}"
```

**Mode B: Split → Map (No Combine)**

Parallel processing without merging — each split produces independent output:

```toml
[rules.transform.split]
by = "chr"
values_from = "config.chromosomes"

[rules.transform]
map = "samtools flagstat {input} > {output}"
# No combine section
```

**Mode C: Split → Map → Aggregate**

Automatic aggregation (concat or json_merge):

```toml
[rules.transform.split]
by = "chunk"
n = "5"

[rules.transform]
map = "process {input} > {output}"

[rules.transform.combine]
aggregate = true
method = "concat"
```

### Cleanup

When `cleanup = true`, chunk files are automatically deleted after the whole run finishes successfully (empty chunk directories are removed too):

```toml
[rules.transform]
cleanup = true
```

Failed runs keep their chunks for debugging. Cleanup records a **tombstone**
on each chunk-producing map rule (the same deleted-by-design marker
`temporary = true` uses): a later run skips the map rules while the combine
stays complete, and regenerates them via cascade-up when the combine has to
run again (its output was deleted, inputs changed, etc.), cleaning them up
afterwards. This keeps strict `resume` output verification from treating the
engine-deleted chunks as missing artifacts.

### Failure and Retry Logic

In a scatter-gather process, failures are handled at the chunk (map) level:

- If a single chunk fails, only that specific chunk is retried according to the rule's `retries` setting.
- Sibling chunks continue to process in parallel.
- The combine step will not execute until all chunks succeed. If any chunk fails exhaustively (after all retries), the combine step is cancelled.

### Expanded Rule Naming

Transform rules expand into:

- Map rules: `{rule_name}_{split_value}` (e.g., `variant_calling_chr1`)
- Combine rule: `{rule_name}_combine` (e.g., `variant_calling_combine`)

### Generated-Rule Semantics

The engine does not synthesize map/combine rules from a default rule: each
generated rule is a **clone of the authored rule**, with only the fields the
operator owns replaced. Every other field an
author set survives onto every generated rule unchanged — including
`environment` and `env_group`, the hooks `pre_exec` / `on_success` /
`on_failure`, `retries` / `retry_delay`, staging (`staging_mode`, `pipe`),
`tags`, `benchmark`, `log`, `report`, `group`, `priority`, `target`,
`optional`, `required`, `depends_on`, `extends`, `temporary`, `scratch`,
`singleton`, `temp_output`, `protected_output`, `input_function`, `envvars`,
`checkpoint` / `checkpoint_manifest`, `params`, the resource shorthand and
`resources`, `resource_hint`, `rule_metadata`, `cache_key`, `interpreter`,
`format_hint`, `checksum`, `script`, and `types`.

Only these fields are replaced on generated rules:

| Field | Map rule | Combine rule |
|---|---|---|
| `name` | `{rule}_{value}` | `{rule}_combine` |
| `input` | authored `input` with the split variable substituted (other placeholders stay literal) | every chunk output |
| `output` | the authored output with the split variable substituted when it references one; otherwise the per-chunk path `.oxo-flow/chunks/{by}/{value}.<ext>` | the authored output |
| `shell` | `transform.map` with the split variable substituted | `transform.combine.shell` (or the generated aggregate command) |
| `cleanup_chunks` | `false` | `transform.cleanup` |
| `transform` | cleared | cleared |
| `scatter`, `output_pattern` | cleared — neither can reach the transform branch (`scatter` wins the branch, `output_pattern` is a validated exclusion) | cleared |

`expand_inputs` is carried over and materialized independently on each
generated rule; the expanded literals are appended after the transformed
inputs.

### Placeholder binding in `transform.map` / `transform.combine.shell`

The transform stages take the same per-instance bindings as the rule's
own `shell`, with two placeholders the transform operator reserves:

- **Split variable.** In `transform.map`, bare `{split_var}` is the
  operator's per-chunk value and is substituted AFTER fan-out — a
  `[[values]]` table that happens to share the split variable's name is
  NOT activated by it (the table is still reachable as
  `{values.<split_var>}`). This keeps every chunk of an outer fan-out
  instance on its own split value.
- **Combine chunks.** In `transform.combine.shell`, bare `{chunks}` is
  the generated chunk-output list (never a values reference); the
  explicit `{values.chunks}` spelling binds a table or fan-out name of
  that name if one exists.

Everything else binds exactly like `shell`:

- A `[[values]]` table referenced from either stage — including one
  referenced *only* there — drives the values fan-out as a reference in
  `input`/`output`/`shell` would. Both the bare `{lane}` and the
  namespaced `{values.lane}` spellings render the value in the generated
  map and combine commands.
- When the transform rule itself fans out (`[[sample_groups]]`,
  `[[pairs]]`, or a `[[values]]` table), the fan-out pass bakes the
  per-instance combo into the authored stage texts before the transform
  operator generates the map/combine rules, and the generated rules also
  carry that combo, so bound names resolve on both the local and cluster
  paths.
- `{values.<name>}` is the namespaced spelling of a fan-out binding, not
  only `[[values]]` tables: a pair/group metadata column (e.g.
  `{values.lane}` for `metadata = { lane = "L1" }`), `sample`/`group`, an
  `input_groups` key, or a discovered `output_pattern` wildcard on a real
  consumer of that producer all resolve through it.
- A **scatter variable binds only the bare `{variable}` form.** The
  scatter pass expands wildcard placeholders only, so
  `{values.<scatter_variable>}` is E024 while the bare
  `{scatter_variable}` works.
- `envvars` values, string parameter values, and the `benchmark` path
  never receive the values-namespace expansion (the executor expands only
  bare wildcard keys there), so `{values.<name>}` on those surfaces is
  E024 even when a declared table or fan-out binding supplies the same
  name on the command surfaces.
- A bare `{name}` that matches neither a declared `[[values]]` table nor
  a fan-out binding stays literal: it is indistinguishable from a
  legitimate shell brace program (e.g. `awk '{print $1}'`), so there is
  no broad shell-brace scanner.
- A `{values.<name>}` reference is error
  [E024](../reference/glossary.md#diagnostic-codes) in `validate`/`lint`
  and at the `run`/`dry-run` plan-time gate only when NO source can
  supply it: no declared `[[values]]` table, no fan-out binding of the
  rule (metadata column, `sample`/`group`, `input_groups` key,
  discovered producer wildcard on a real consumer), and not already
  bound by the generated instance combo. `validate --as-include` skips
  this E024: a fragment may reference a table or binding declared by the
  host workflow.

The exhaustive contract is pinned by `config::transform_semantics_tests`
(`crates/oxo-flow-core/src/config/transform_semantics_tests.rs`): the test
factory fills every `Rule` field, and the assertion helper destructures the
struct without a rest pattern, so adding a field to `Rule` fails that suite
at compile time until the new field is covered.

---

## Multi-line Strings

Use triple quotes for multi-line shell commands:

```toml
shell = """
mkdir -p results
bwa mem -t {threads} ref.fa {input} | \
  samtools sort -@ {threads} -o {output}
"""
```

!!! warning "Backslashes inside `\"\"\"` blocks are TOML escape sequences"

    `"""…"""` is a TOML *basic* string: escape sequences like `\n`, `\t`, and
    `\\` are decoded **before** the shell ever sees the text. Two consequences:

    - The `\` line continuations above only work because TOML folds
      backslash-newline into nothing. But an embedded heredoc or regex that
      needs a *literal* `\n` breaks — the shell receives a real newline
      instead.
    - For scripts with literal backslashes (embedded `python3 <<'EOF'`
      heredocs, `sed 's/\t/,/g'`, …), use a **multi-line literal string** with
      triple *single* quotes — TOML passes its contents through byte-for-byte:

      ```toml
      shell = '''
      python3 - <<'PYEOF'
      print("a\nb")   # literal backslash-n reaches python intact
      PYEOF
      '''
      ```

---

## Complete Example

A minimal three-rule skeleton — the smallest full-pipeline shape to copy and adapt:

```toml
[workflow]
name = "ngs-pipeline"
version = "2.0.0"
description = "Complete NGS analysis pipeline"
author = "Shixiang Wang <w_shixiang@163.com>"

[config]
reference = "/data/ref/hg38.fa"
known_sites = "/data/ref/known_sites.vcf.gz"
results = "results"

[defaults]
threads = 4
memory = "8G"
environment = { conda = "envs/base.yaml" }

[report]
format = ["html"]

[[rules]]
name = "fastqc"
input = ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"]
output = ["{config.results}/qc/{sample}_R1_fastqc.html"]
shell = "fastqc {input} -o {config.results}/qc/ -t {threads}"

[[rules]]
name = "trim"
input = ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"]
output = [
    "{config.results}/trimmed/{sample}_R1.fastq.gz",
    "{config.results}/trimmed/{sample}_R2.fastq.gz"
]
environment = { docker = "biocontainers/fastp:0.23.4" }
shell = "fastp --in1 {input[0]} --in2 {input[1]} --out1 {output[0]} --out2 {output[1]} --thread {threads}"

[[rules]]
name = "align"
input = [
    "{config.results}/trimmed/{sample}_R1.fastq.gz",
    "{config.results}/trimmed/{sample}_R2.fastq.gz"
]
output = ["{config.results}/aligned/{sample}.bam"]
environment = { conda = "envs/alignment.yaml" }
shell = "bwa mem -t {threads} -R '@RG\\tID:{sample}\\tSM:{sample}' {config.reference} {input[0]} {input[1]} | samtools sort -o {output}"

[rules.resources]
threads = 16
memory = "32G"
```

---

## JSON Schema

oxo-flow ships a JSON Schema for the `.oxoflow` format. Use it for automated validation in your CI/CD pipelines or for real-time autocompletion and error checking in your IDE (like VS Code or IntelliJ).

### Getting the Schema

You can output the schema directly from the CLI:

```bash
oxo-flow schema > oxoflow.schema.json
```

### IDE Configuration (VS Code)

To enable validation in VS Code, add the following to your `settings.json`:

```json
"yaml.schemas": {
    "https://traitome.github.io/oxo-flow/schema/oxoflow-v1.schema.json": "*.oxoflow"
}
```

(Note: Although `.oxoflow` is TOML, many VS Code extensions can apply JSON schemas to multiple formats).

---

## Checkpoint Re-entry

A `checkpoint = true` rule discovers new values at runtime (Snakemake-style
checkpoint re-entry): after it completes, the engine reads its
`checkpoint_manifest` — a TOML file the rule itself wrote — and re-expands
the workflow with the new values. Every round is still a static plan, so
previews stay deterministic and resumes reconstruct the same plan.

```toml
[[rules]]
name = "discover"
output = ["discover.toml"]
shell = "python discover.py > discover.toml"
checkpoint = true
checkpoint_manifest = "discover.toml"
```

The manifest declares new wildcard values — new samples and/or new
experiment-control pairs in the same round:

```toml
[reentry]
group = "batch"            # optional; defaults to the workflow's first sample group
sample = ["S4", "S5"]      # appended (dedup) to that group
pairs = [                  # optional; appended (dedup by pair_id) to [[pairs]]
  { pair_id = "CASE_007", tumor = "T7", normal = "N7", tumor_type = "tumor" },
]
```

Pair entries mirror `[[pairs]]` fields: `pair_id` (required), `experiment`
(required, alias `tumor`), `control` (alias `normal`), `experiment_type`
(alias `tumor_type`), and an optional `metadata` table. `tumor_type` and
`metadata` are optional.

Semantics:

- On success, the engine merges the samples and pairs, then re-expands the
  **rule templates**; newly created instances (e.g. `analyze_batch_S4`,
  `call_CASE_007`) execute in the same run. Existing instances are untouched.
- The checkpoint records each re-entry (`reentries` array: round, rule,
  group, samples, pairs). A resume **replays** the records whose checkpoint
  rule is still up-to-date — the plan reconstructs identically. If the
  checkpoint rule is invalidated (input/config change), its contribution is
  **revoked** (samples and pairs) until it re-runs and re-records.
- Pair identity is the `pair_id`: an existing id with identical content is a
  no-op; an existing id with different content is an error (E015) — silently
  superseding it would corrupt already-run pair outputs. The same sample
  appearing in several pairs is not an ambiguity: pair instances are keyed
  by `pair_id`, so each pair is its own instance.
- A discovered `pair_id` whose instance name collides with an existing
  instance (e.g. a sample-group instance `analyze_CASE_007`) is an error
  (E016).
- An empty manifest (`sample = []`, no `pairs`) is a valid no-op. A missing
  or unparsable manifest **fails the checkpoint rule** with a clear error,
  and its dependents do not run.
- Bounds: checkpoint rules are never re-expanded themselves (no
  `{sample}`/`{group}`/`{pair_id}`/`{experiment}` — validation error E014)
  and re-entry is capped at 32 rounds — a rule that keeps discovering values
  past that is a workflow bug, not an engine feature. Diagnostic E013
  (emitted at warning severity — `checkpoint = true` predates the manifest
  field) flags a checkpoint rule that does not declare
  `checkpoint_manifest`.
- `dry-run` previews replay recorded re-entries (the preview shows the same
  static plan a run would execute) and mark checkpoint rules as possible
  re-entry points; `--json` includes a `reentry` section.
- Checkpoint re-entry is local-executor-only: the cluster-routed surfaces
  (`run --profile`, `cluster submit` real/`--dry-run`, and `dry-run
  --profile` when the profile routes to a cluster) refuse a plan whose
  runnable rules declare `checkpoint = true` with the shared actionable
  message (issue #1659).

## Runtime-Discovered Outputs (`output_pattern`)

An `output_pattern` rule declares its outputs by **filesystem pattern**
instead of a fixed `output` list: after the rule completes, the engine scans
the working directory for files matching the pattern, and any downstream
rule whose input references the pattern's wildcard is instantiated once per
discovered value. This is the "checkpoint-lite" variant of re-entry — the
discovered values come from the file system, not from a manifest the rule
wrote (which is what makes it work for rules whose file counts are unknown
ahead of time, e.g. interval scatters or contig-aware variant calling).

```toml
[[rules]]
name = "split"
output_pattern = "results/chunks/{i}.txt"
shell = "for i in 1 2 3; do echo $i > results/chunks/$i.txt; done"

[[rules]]
name = "collect"                       # deferred: no {i} instances at plan time
input = ["results/chunks/{i}.txt"]
output = ["results/merged/{i}.txt"]
shell = "cat {input} > {output}"
```

`split` produces `results/chunks/1.txt`, `results/chunks/2.txt`,
`results/chunks/3.txt`; the engine instantiates `collect_1`, `collect_2`,
`collect_3` at runtime and inserts them into the plan, so the run completes
with all three merged files. The fresh wildcard may combine with existing
sample wildcards — a producer fanned out over `{sample}` contributes its
domain per sample instance, and consumers instantiate over the union.

Semantics:

- `output_pattern` is mutually exclusive with `output` and with `transform`
  and `input_groups` (validation errors). The pattern needs
  at least one wildcard — a fixed pattern can never enumerate a domain.
- `{config.x}` in the pattern resolves from the workflow config before the
  scan; discovered files are literals, so exact-match edge inference works
  as usual.
- A `[[values]]` wildcard in the pattern is **not** fresh — it is a
  plan-time bound dimension. The producer fans out per value
  with the pattern baked per instance, the pattern is registered
  producer-side in the DAG (so a per-value consumer's materialized input
  exact-matches its own producer instance), and a pattern whose wildcards
  are all bound this way skips the runtime scan entirely — the static
  instances already are the domain. Mixed patterns
  (`results/{assembler}/{chunk}.txt`) compose: the values dimension bakes
  per instance while the fresh wildcard stays runtime-discovered, and the
  deferred consumers instantiate over the union with both bindings.
- Plan time: a consumer referencing a fresh wildcard has an empty domain and
  instantiates **nothing**; it is deferred whole. Wildcards shared with the
  producer's pattern ride the discovered bindings; `[[values]]` tables the
  consumer references on its own project as an extra Cartesian dimension at
  instantiation, under the same plan-time semantics as a static fan-out —
  `wildcard_constraints` filtered and per-instance `when` gates evaluated,
  so gated-off combos never become instances. A
  consumer declared **before** its producer is legal but warned
  (`output_pattern consumer declared BEFORE its producer; the fan-out still
  resolves, but declare the producer first for stable run attribution`).
  Referencing two producers' fresh wildcards in one rule is an error; a
  chain — a rule that is both consumer and producer of fresh wildcards —
  is supported.
- Runtime: when a producer **instance** completes, the engine scans its
  pattern and unions the discovered values into the producer template's
  domain. When **all** of the producer's instances have completed, the
  deferred consumers are instantiated (one instance per domain value × own
  values binding, deterministically named `consumer_<own values>_<values>`,
  with `expand_inputs` patterns materialized into concrete inputs), and the
  new instances are inserted forward into the remaining plan —
  forward-safety comes from completion ordering, not DAG topology, exactly
  like checkpoint re-entry.
- Interaction with `resume`: the discovered domains are persisted
  (persist-first, before fan-out). A resume replays the persisted domain
  and instantiates the deferred consumers only when **every** producer
  instance is already completed; when a failed instance still has to
  re-run, its consumers stay pending and the live runtime pass
  instantiates them from the final domain union — the final consumer set
  equals the union of all per-instance discoveries, never a partial
  slice.
- Zero discoveries after producer success is **loud**: a warning is emitted
  and the consumers stay uninstantiated (a later producer instance may
  still contribute). A producer **failure** leaves the consumers
  uninstantiated and the failure summary attributes them — structured
  failure entries reading `not instantiated — output_pattern producer 'X'
  failed`, listed under "Failed rules:" on both local and cluster runs —
  never a silent zero-match. A producer whose `output_pattern` discovery
  scan itself fails is a rule failure: required rules fail the discovery
  instance (synthetic failed record carrying the scan error) and, without
  `--keep-going`, cancel in-flight siblings; under `--keep-going` siblings
  and independent rules continue.
- Checkpoints persist the discovered domain (`output_pattern_domains`), so
  a `resume` re-instantiates the consumers **without re-running the
  producer**; re-instantiation is idempotent (same names, same plan).
- Cluster path parity (`oxo-flow run --profile`): the same runtime
  discovery runs through the backend driver. When a producer instance
  completes on the scheduler, the driver scans its pattern and merges the
  discovered consumer instances into the live plan, which are then
  submitted in the same cluster run after the producer completes. The
  zero-match warning, the required-failure cancel/`--keep-going`
  semantics, and failure/skip attribution match the local path. Because
  discovered consumer instances are instantiated at runtime, the plan-time
  cluster rejection gates (budget, checkpoint re-entry, `localrule`,
  `scratch`, unbound placeholders, Kubernetes image provenance) are
  re-applied to each newly merged instance before it is submitted; a
  violation fails the run before the instance is dispatched. Discovered
  instances are also registered for their settle-time `on_success` /
  `on_failure` hooks.

## `[cluster]` — Cluster Execution Profile

The optional `[cluster]` table declares scheduler deployment settings (also
written in `profiles/<NAME>.toml` and merged with `run --profile` /
`dry-run --profile`). Its keys are `account`, `backend`, `extra_args`,
`environment_prefer`, `max_array_size`, `max_submitted`, `partition`,
`placement`, `poll_interval`, `singularity_sifs`, `volume`, and `walltime`.
The workflow-level profile reference, driver-default fallbacks, and
precedence rules live in [Cluster submission](../commands/cluster.md#cluster-submission-run-profile);
this section is the authoritative reference for the opt-in placement table.

**Directive field validation (issue #1794).** `partition`, `account`, and
`extra_args` are interpolated into scheduler directive lines
(`#SBATCH`/`#PBS`/`#$`/`#BSUB`), so they are validated at workflow load,
after a profile merge, before `cluster submit`, and again in every
submit-script renderer — a newline or other control character cannot inject
an arbitrary line into the job script body:

- `partition` (and a rule's `resources.partition`): a plain partition/queue
  token — non-empty, no control/ANSI escape characters, no whitespace or
  comma, and not starting with `-`. The same validator checks
  `[cluster.placement] partitions` entries.
- `account`: a single token — non-empty, no control/ANSI escape characters,
  no whitespace or comma, and not starting with `-`.
- `extra_args` entries: non-empty, no control characters (including `\n`,
  `\r`, and `\x1b`), and each must start with `-`; internal spaces are
  allowed (`"-l ngpus=2:type=a100"`). Entries are still emitted verbatim —
  a typo reaches the scheduler as written, but cannot break out of the
  directive line.

### `[cluster.placement]` — Opt-in HPC placement (issue #1663)

Without `[cluster.placement]`, behavior is byte-identical to previous
releases: no probe runs, rendered scripts and submission argv are unchanged,
and `run --profile` submits to the rule/profile partition under the
scheduler's own node choice.

With a placement table, each submission probes the scheduler's normalized
node inventory and chooses one `(partition, node)` from an operator-declared
pool before submitting. It is supported only on the file-based HPC
schedulers (`slurm`, `pbs`, `sge`, `lsf`); declaring it on `kubernetes` or a
cloud batch backend is rejected at plan time (dry-run reports a
`CLUSTER_PLACEMENT` blocker; `run --profile` and `cluster submit` fail
before submitting any scheduler job — `run --profile` validates during
cluster setup after `[[references]]` auto-builds on the submit host, and
`cluster submit` validates before rendering scripts). Static `cluster submit` renders scripts without a
run loop, so it validates the table and then fails closed rather than
emitting scripts that ignore the policy — use `run --profile` for dynamic
placement.

```toml
[cluster]
backend   = "slurm"
partition = "cpu"          # used when placement is off or falls back
account   = "lab"

[cluster.placement]
partitions = ["cpu", "gpu"]        # required; ordered pool
strategy   = "most-free"           # default "first-fit"
match      = ["memory", "cpus", "gpu"]  # default: all three
probe      = "auto"                # or scontrol | pbsnodes | qhost | bhosts
probe_timeout = "5s"               # default 5s; positive, ≤ 300s
respect_rule_partition = true      # default true
fallback   = "profile-partition"   # default; or "fail" | "scheduler"
```

| Key | Type | Default | Meaning |
|---|---|---|---|
| `partitions` | Array of strings | required | Ordered partition/queue pool. Must be non-empty and unique; entries cannot be empty, contain whitespace, commas, control/ANSI escape characters, or start with `-` (scheduler option injection). Order is pool priority for `first-fit` and the final pool-order tie-break for load-aware strategies. |
| `strategy` | String | `"first-fit"` | `first-fit` walks pool order then deterministic node-name order. `most-free` ranks eligible nodes by free memory (MB) descending, then free CPUs, free GPUs, pool order, and node name. `least-allocated` ranks by allocated memory fraction ascending, then CPU fraction, GPU fraction, pool order, and node name (exact rational comparison; unknown fractions sort worst). |
| `match` | Array of strings | `["memory", "cpus", "gpu"]` | Request dimensions that must fit the candidate node. Non-empty subset of `memory`, `cpus`, `gpu`; duplicates/unknown values rejected. A checked dimension whose value is unknown for a node fails closed (that node does not match). A GPU-requesting rule only matches nodes known to have GPUs, even when `gpu` is not in `match`. |
| `probe` | String | `"auto"` | `"auto"` resolves to the backend's native probe: `scontrol` (SLURM), `pbsnodes` (PBS), `qhost` (SGE), `bhosts` (LSF). An explicit value must equal that native name; a mismatch is rejected with the expected name. |
| `probe_timeout` | String | `"5s"` | Per-attempt probe timeout as a duration (`5s`, `500ms`, `2m`); must be positive and at most 300s. Timeout (including fractional durations, reported accurately), non-zero exit, malformed output, and an incomplete snapshot each retry once (two attempts total) before the configured fallback. A terminal failure (after both attempts) is cached for 30s within the run so a wide ready wave does not repeat the timeout chain; after the backoff the probe is retried. Successful probes are not cached. |
| `respect_rule_partition` | Boolean | `true` | When `true`, a rule's explicit `resources.partition` narrows the candidate pool to that one partition (the partition must be in `partitions`, otherwise there is no candidate → fallback/fail). When `false`, placement supersedes the rule partition. |
| `fallback` | String | `"profile-partition"` | What happens after probe failure or when no node fits. See [Fallback modes](#fallback-modes) below. |

Unknown keys under `[cluster.placement]` are rejected by the schema/key
whitelist (`E017` in workflow files, a serde error naming the field in
profiles). Invalid values (empty/duplicate/bad-character partitions, unknown
strategy, empty/duplicate/unknown `match`, mismatched `probe`, bad
`probe_timeout`, unknown `fallback`, or placement on a non-HPC backend) are
plan-time errors shared by `run --profile`, `cluster submit` (real and
`--dry-run`), and cluster-routed `dry-run --profile` (reported in `blocked`
as `{"code": "CLUSTER_PLACEMENT", "kind": "cluster_plan_gate",
"directive": "[cluster.placement]", "rules": [], "message": "…"}`).

**Request and fit rules.** The per-element request is the rule's
`effective_threads()` CPUs, its declared memory parsed by the shared
memory grammar (decimal/byte-suffix scheduler forms included), and
`max(resources.gpu, resources.gpu_spec.count)` GPUs. For each dimension in
`match`: CPUs must have `free ≥ requested`; declared memory must have
`free memory ≥ requested`; a GPU request must have `free GPUs ≥ requested`.
`free = total − allocated`, with this run's still-unreflected in-flight
reservations subtracted from free capacity. A fresh probe that fully covers
a reservation above its baseline credits it as reflected; a smaller increase
leaves the reservation fully counted, preserving in-flight spread (see
In-flight accounting below). A dimension excluded by `match` is ignored; a
GPU rule still requires a node with GPUs. When a rule declares memory that
cannot be parsed, placement fails closed for that rule.

**Usable node states** (non-usable nodes are skipped before matching):

| Scheduler | Usable | Excluded |
|---|---|---|
| SLURM | base state `IDLE`, `MIXED`, or `ALLOCATED`, optionally with only the benign dynamic/cloud flags `DYNAMIC`, `DYNAMIC_NORM`, `CLOUD` (e.g. `IDLE+DYNAMIC`, `MIXED+CLOUD`) | any other base state and every other `+flag` — `DRAIN`, `DRAINING`, `DOWN`, `FAIL`, `FAILING`, `NOT_RESPONDING`, `RESERVED`, `MAINT`/`MAINTENANCE`, `POWERED_DOWN`/`POWER_DOWN`, `PLANNED`, `PERFCTRS`, `REBOOT*`, `INVALID*`, … (e.g. `IDLE+DRAIN`, `IDLE+RESERVED`, `IDLE+MAINTENANCE+RESERVED`, `DOWN+NOT_RESPONDING`) |
| PBS/Torque | tokens (comma/space separated) drawn only from `free`, `busy`, `mixed`, `job-exclusive`, `job-shared`, `job-sharing`, `time-shared` | `down`, `offline`, `stale`, `unknown`, `state-unknown`, `provisioning`, and any other token or combination containing one |
| SGE | host rows with numeric `NCPU`/`MEMTOT`/`MEMUSE`; queue lines with an empty or `-` state field. Queue state flags from qhost(1) — `u` unknown, `a`/`A` alarm, `C` calendar suspended, `s`/`S` suspended/subordinate, `d`/`D` disabled, `E` error, `c` ambiguous, `o` orphaned, `P` preempted, or combinations — exclude that queue from membership (its used slots still count for host CPU allocation); other queues on the host stay usable | host rows showing `-` (unreachable); queues carrying any state flag |
| LSF | `bhosts` status `ok` | `closed`, `unavail`, `unreachable`, and every other status |

**Snapshot completeness.** A probe is the whole scheduler view: every
configured pool partition must have at least one reported node (usable or
not). Malformed output, a non-zero exit, a timeout, or a snapshot with a
pool partition missing is a probe failure — never a partial selection. A
SLURM node reported with missing, empty, or `(null)` `Partitions` belongs to
no pool and is skipped rather than failing the probe; it does not count
toward any pool partition. An
LSF queue whose `HOSTS` membership is unresolved (host group or unknown host)
is recorded in `unresolved_partitions` on every node: it is never routed to,
but it does not make the other usable queues look like a truncated probe.
If a probe succeeds but every node in a partition is unusable, that
partition is skipped; if no partition yields a fitting node, the fallback
applies.

**In-flight accounting and arrays.** The driver tracks this run's own
submitted-not-yet-terminal placements (node, partition, per-element request
× remaining array elements) and subtracts the still-unreflected portion
from node capacity during selection, so a dispatch wave spreads across
nodes while fresh-snapshot allocations are not double-counted (per-node,
per-dimension allocation baselines are captured at reservation time). A
reservation is credited as reflected only when the fresh snapshot's
observed allocation covers the whole reservation above its baseline
(`observed >= baseline + reservation`); a smaller increase leaves the
entire reservation counted. This is conservative: it can over-subtract when
only part of a reservation is reflected (or when an external partial
allocation stays below the reservation size). Residual approximation:
without per-job scheduler queries, an external allocation *at least* as
large as a pending reservation cannot be distinguished from that
reservation's own reflected allocation and may credit it — a residual
under-subtraction. The driver also releases a reservation when its job
settles. A plain-job reservation is released when the job reaches a terminal
state (or fails before submission). A scheduler array chunk takes ONE
placement decision (all elements share the chosen partition/node);
resources are checked per element, the reservation covers every element,
and its remaining-element refcount releases only one element's share as each
element settles — the reservation is freed only after the last element
settles (or the chunk fails to submit). Array elements are not spread across
nodes.

### Fallback modes

- `profile-partition` (default) — the existing precedence: rule
  `resources.partition`, else profile `partition`, with no node pin. The
  rendered script's own partition directive is used (no CLI override).
  Emits a `PLACEMENT_FALLBACK` warning event and records
  `source = "fallback:profile-partition"`.
- `fail` — fail closed with an actionable error naming the rule and reason;
  no job is submitted.
- `scheduler` — let the scheduler choose among the rule's effective pool
  (the configured pool, narrowed to `resources.partition` when
  `respect_rule_partition = true` and that partition is in the pool) using
  its native multi-partition/queue request, with no node pin: SLURM
  `--partition=p1,p2`, SGE `-q p1,p2`, LSF `-q "p1 p2"`. PBS accepts only
  one queue destination per submission, so `fallback = "scheduler"` is
  rejected for PBS at plan time. This relies on scheduler support for
  multi-partition requests; sites with partition-scoped account associations
  may reject them (the Slurm 23.11 failure mode described in issue #1663),
  in which case choose `profile-partition` or `fail`.

**Precedence and submit overrides.** On a successful policy choice the
engine selects the partition/node and submits with scheduler-native CLI
overrides applied before the script path: SLURM `--partition=<p>
[--nodelist=<n>]`; PBS Pro/OpenPBS `-q <p> -l` with the complete script
resource list (`nodes=1:ppn=…`/mem/gpu/walltime/other `-l` tokens) plus
`host=<n>`; TORQUE `-q <p> -l` with the complete script resource list where
`nodes=<n>:ppn=<threads>` replaces the script `nodes=` token and the
script's other resources are preserved (the flavor is detected from the
probe snapshot); SGE `-q <p> [-l h=<n>]`; LSF `-q <p> [-m <n>]`. Because
`qsub -l` on the command line replaces the script's entire `#PBS -l` list,
the PBS/TORQUE override repeats the full resource list from the rendered
script (threads/ppn, memory, gpu, walltime, and any script-level
`extra_args` resources), so the node pin never drops those requests.
Placement's CLI override flags are passed on the submission command line,
which the schedulers apply after directives inside the script (including
`extra_args`), so the chosen partition/node pin wins over script-level
directives even when `extra_args` pins a partition or nodelist.
`extra_args` remain in the rendered script appended last (their historical
behavior when no CLI override applies). Rule/profile partition directives
remain in the script as authored; when placement is off (or in the
`profile-partition` fallback) no override flags are passed and scripts are
byte-identical to previous releases.

**Observability.** Each placed submission records `{partition, node,
source, strategy?, fallback_reason?}` (with `node = "scheduler"` when no
node pin applies) on `status.json`, on `events.jsonl` (`SUBMITTED`,
`WAITING`, terminal events, and `PLACEMENT_FALLBACK`), in
`cluster status` (JSON `placement` field and human table), and on the
checkpoint `rule_runs.<rule>.placement` record. Submission errors append
`chosen placement: partition '<p>', node '<n>'` (or `(node chosen by
scheduler)`). Only runs with a configured placement policy record decisions
and query pending reasons: placement-enabled `WAITING` events include the
scheduler pending reason where available (`squeue %r` on SLURM
`Resources`, `Priority`, `Dependency`, …; `qstat -f` `comment` on PBS) and
degrade to the elapsed wait where unsupported; with placement off, no
pending-reason scheduler query is issued and `WAITING` keeps the historical
`pending for Ns` text byte-for-byte.

**Dry-run.** Cluster-routed `dry-run --profile` prints the effective policy
and eligible pool (human and JSON `placement.policy` / `eligible_pool`)
without probing by default. `oxo-flow dry-run <workflow> --profile <NAME>
--resolve-placement` performs one explicit read-only probe (bounded by
`probe_timeout`) and prints an **approximate preview** of the
partition/node choice per planned rule (JSON `placement.resolved[]`). It
statically batches rules by array-grouping signature (template, directive
signature, dependency set) capped by `min(max_array_size, max_submitted)`
and accounts each static chunk's element reservation in throwaway state.
It does not simulate the driver's per-round quota, runtime `when` gates,
settle timing, or cross-rule in-flight competition, so an actual run may
split chunks differently or place later rules on different nodes. It never
submits or mutates scheduler state.

**Backend limitations (documented, fail-closed).** SLURM free memory is
`RealMemory − max(AllocMem, AllocTRES mem)` when memory accounting reports
a positive allocation; on `CR_CPU` clusters where `AllocMem=0` and
`AllocTRES` has no `mem`, the node's `FreeMem` is used instead (an
allocated node with neither stays unknown rather than claiming all memory
free). SLURM `Gres` GPU entries strip `(...)` suffixes such as
`gpu:quadro:4(S:0-1)`, and typed `gres/gpu:<model>` TRES keys are summed.
PBS/TORQUE parsing accepts both PBS Pro (`resources_available.*` /
`resources_assigned.*`) and TORQUE (`np`, `gpus`/`gres`, compound `status`
with `totmem`/`availmem` in kb, and `jobs` lists); any allocation a probe
does not expose stays unknown and its `match` dimension fails closed.
TORQUE `jobs` accepts `slot/jobid` (with ranges such as `0-2/job`),
`jobid/slot` (such as `110298.hpc-head01/0, 110298.hpc-head01/1`), and
standalone `jobid` (such as `113.torque-devtest-01`): slot-aware entries
count unique `(jobid, slot)` pairs after range expansion. Standalone job IDs
do not expose a CPU count (they may occupy a whole socket), so allocation
stays unknown and CPU matching fails closed — a `job-exclusive` node with
unknown allocation is never eligible for CPU rules — unless a documented
NUMA field `available_cores`/`available_threads` supplies free capacity
(then `allocated = np − available`, clamped to `np`). Malformed job tokens
also stay unknown rather than fabricating capacity. Busy nodes remain usable
while known capacity fits.
SGE requests `qhost -q -F -st` (Altair/Univa) for total/available resource
values and falls back to plain `qhost -q -F` on older SGE that rejects
`-st`; availability-only GPU values are recorded as observed free capacity
with unknown total/allocation (so `least-allocated` treats the GPU fraction
as unknown, not 0%), never fabricating allocation. GPU values are parsed as
floats and accepted only when integral (within 1e-6): `2.000000` works,
while fractional values such as `0.5` stay unknown and fail GPU matching
closed rather than being rounded. Other site-specific GPU complex names
(e.g. `cuda`) similarly stay unknown. LSF reads GPU capacity best-effort
from `bhosts -gpu` (otherwise `lshosts` RESOURCES `ngpus=` gives a total
with unknown allocation), and treats `NJOBS` (capped at `MAX`) as occupied
slots — it may exclude a node that still has free slots, never select an
overcommitted one. PBS and LSF queue membership is explicit: PBS/TORQUE
nodes without a `queue` attribute are eligible for every pool partition
(unassociated nodes accept any queue), while LSF reads `bqueues -l
<partition>` `HOSTS` lists and refuses to guess when `HOSTS` is absent.
LSF `HOSTS: all`, `allremote`, and `alllocal` expand to every host in the
probed cluster inventory (the adapter has no local/remote topology map);
`HOSTS: none`, host groups such as `monkey_ib+10`, or unknown host names
mark that queue unresolved/empty (never routed) while other queues remain
usable; `KEY : value` sections with spaces before the colon terminate
`HOSTS`. Probe timeouts kill the probe's whole process group with a bounded
reaping/output grace, and pending-reason queries use the same bounded
process-group runner.

## `[webhook]` — Workflow-Level Notifications

Post `workflow_started` / `workflow_completed` / `workflow_failed` events
to an HTTP endpoint when a run starts and finishes —
the transport counterpart of the `on_complete` / `on_error` shell hooks.

```toml
[webhook]
url = "https://hooks.example.com/oxo"
# method = "POST"                  # POST (default) | PUT | GET
# events = ["workflow_completed", "workflow_failed"]  # default: workflow_completed
# headers = { Authorization = "Bearer …" }
# secret = "…HMAC key…"            # X-OxoFlow-Signature header (HMAC-SHA256)
# signature_scheme = "hmac-sha256"
# timeout_secs = 30
# max_retries = 3
```

| Field | Type | Default | Description |
|---|---|---|---|
| `url` | String | — (required) | Webhook endpoint URL |
| `method` | String | `POST` | HTTP method (`POST`/`PUT`/`GET`) |
| `events` | Array of String | `["workflow_completed"]` | Which events fire: `workflow_started`, `workflow_completed`, `workflow_failed`, plus the rule-level `rule_completed`/`rule_failed` (one payload per scheduled rule terminal state) |
| `headers` | Table | `{}` | Custom request headers |
| `secret` | String | — | HMAC key for the `X-OxoFlow-Signature` header |
| `signature_scheme` | String | `hmac-sha256` | `hmac-sha256` (RFC 2104) or the legacy `sha256-keyed` |
| `timeout_secs` | Integer | `30` | Per-request timeout |
| `max_retries` | Integer | `3` | Retries with exponential backoff |

The payload is JSON: `{event, workflow_name, timestamp, data, version}`
where `data` carries the run counters (`succeeded`, `failed`, `skipped`)
and, on failure, an `error` summary. Notifications are **best-effort** —
an unreachable or erroring endpoint logs a warning and never changes the
run status or its exit code.

## `[engine]` — Runtime Disk-Pressure Guard

Optional run-time engine policies: disk monitoring, scratch routing,
hardware placement, protected-data drift detection, ready-rule dispatch
ordering, and workflow-lock enforcement. Without this section the engine
never measures free space mid-run and behavior is unchanged.

```toml
[engine]
min_free_disk = "50G"        # required to enable: abort/park floor
# reclaim_free_disk = "100G" # optional: reclaim trigger; defaults to min_free_disk
# tmp_dir = "/data/scratch"  # optional: global scratch dir injected as TMPDIR into every rule
# protected_data_trees = ["raw/"]  # optional: drift-detection baselines for vendor data
# numa_aware = true          # optional: discover NUMA topology at run start (also implied by rule-level numa_pin/numa_node)
# staging_mode = "stream"    # optional: global remote-input staging mode (rule-level / [defaults] override this)
# tier0_ram_scratch = "/dev/shm"        # optional: RAM/tmpfs scratch tier
# tier1_nvme_scratch = "/mnt/nvme/scratch"  # optional: local NVMe/SSD scratch tier
# tier2_shared_scratch = "/lustre/scratch"  # optional: shared cluster FS scratch tier
# dispatch_order = "sample"   # optional: per-sample ready-rule tie-break; default "rule"
# locked = true               # optional: verify oxo-flow.lock before every run (see commands/lock)
# content_aware_cutoff = true # optional: skip downstream rules whose inputs came out unchanged (see reference/dag-engine)
```

| Field | Type | Default | Description |
|---|---|---|---|
| `min_free_disk` | String | — | Floor for free disk space at the working directory. A bare number means MiB. Sizes accept `T`/`G`/`M`/`K` suffixes (binary units: `1G` = 1024 MiB). Note `"50GB"` is **not** valid — the unit is a single letter |
| `reclaim_free_disk` | String | `min_free_disk` | Reclaim trigger level; must be ≥ `min_free_disk` (validation error otherwise) |
| `tmp_dir` | String | — | Global scratch directory. Injected as `TMPDIR`/`TMP`/`TEMP` into every rule shell and into rule-level (`pre_exec`, `on_success`, `on_failure`) and workflow-level (`on_complete`, `on_error`) hooks, so tools that spill caches into the system temp directory (aligners, variant callers, assemblies) write to a volume with room instead. Relative paths resolve against the workflow file's directory; the directory is created on demand at run start. The environment variable `OXO_FLOW_TMPDIR` overrides this value per invocation (set it to redirect temp traffic without editing the workflow) |
| `strict_placeholders` | Boolean | `true` | Execution-time placeholder gate. A rendered command that still carries an engine placeholder (`{sample}`, `{meta.<column>}`, `{config.<key>}`, `{input…}`, `{output…}`) fails the rule **before the shell spawns**, because it would otherwise receive the literal brace token. Set `false` to restore the historical warning-only behavior while a workflow migrates; the environment variable `OXO_FLOW_STRICT_PLACEHOLDERS=0` overrides it per invocation. The gate applies to every class, including `{meta.*}` on a `singleton` rule (a one-row metadata table resolves before the gate). Shell `${...}` parameter expansion is never treated as a placeholder. An engine-reserved token that can never be substituted on its surface is additionally a static **E024** error in `validate`/`lint` and a plan-time gate in `run`/`dry-run`: `{log}`/`{log[0]}` without `log =`, `{log[N]}` with N > 0 (only `{log}`/`{log[0]}` are rendered), `{memory}` without memory, and `{chunks}` outside a transform combine shell. The scan mirrors what the execution-time gate actually inspects — shell, script path, hooks, `log`/`benchmark`, transform map/combine shells — plus `envvars` values, string parameters interpolated through `{params.<key>}`, input patterns interpolated through `{input}`/`{input[i]}`/`{input.<key>}`, and output paths; a fan-out wildcard (scatter variable, `[[sample_groups]]` metadata column, `[[pairs]]` key, `[[values]]` table, sample/pairs-pattern capture) named like a reserved token binds it and suppresses E024 — but only when EVERY combo the rule fans out over binds it: a metadata column declared on just some `[[sample_groups]]`/`[[pairs]]` entries is not exempt for the instances that lack it (the exemption follows the combos that actually materialize, including a per-rule `when` filter). This switch softens the plan-time gate for command/envvars/parameter/input findings; a **bare reserved token in an output path is unconditional** (the output-path gate rejects it regardless of the switch), so the plan gate fails closed on those |
| `protected_data_trees` | Array of String | — | Workdir-relative data trees whose content must not change behind the engine's back — e.g. `["raw/", "reference/"]`. Entries must be workdir-relative: an absolute path or a `..` component is rejected by validation (a config error naming the offending entry), and a tree that resolves outside the workdir through a symlink is skipped with a warning by the drift detectors. At first observation a baseline manifest (per-file size + mtime + sha256 for files ≤ 64 MiB) is recorded in the checkpoint; every later plan/dry-run/run diffs the tree and prints a loud `PROTECTED TREE DRIFT:` section when a file changed, was removed, or appeared. `run` **refuses to execute** on drift unless `--allow-protected-drift` is passed. Trees that do not exist yet are adopted only once populated (populating is not drift). This is a detection surface, not an access control: out-of-band writes are noticed, not prevented |
| `numa_aware` | Bool | `false` | Discover hardware NUMA topology at run start and enable per-rule `numactl` wrapping. Implied automatically when any rule sets `numa_pin` or `numa_node` — see [NUMA pinning](#numa-pinning) |
| `staging_mode` | String | `"eager"` | Global default for how remote storage inputs (S3/GCS) reach a rule's shell. `eager` downloads the full object to local scratch before the rule runs; `stream` (aliases `stream_fifo`/`fifo`) streams on demand through a FIFO without buffering to disk; `passthrough` (alias `pass_through`) leaves the raw URI untouched for tools with native cloud I/O. Also accepted per-rule and in `[defaults]`; resolution is rule ← `[defaults]` ← `[engine]`. See [Remote staging and upload](cloud-storage.md#remote-staging-and-upload) |
| `tier0_ram_scratch` | String | — | Tier 0 scratch root: RAM disk or tmpfs (e.g. `/dev/shm`) — lowest latency, capacity-constrained. Only used for small scratch requests (see [Scratch tier ladder](#scratch-tier-ladder)) |
| `tier1_nvme_scratch` | String | — | Tier 1 scratch root: local NVMe/SSD (e.g. `/mnt/nvme/scratch`) — high IOPS, moderate capacity |
| `tier2_shared_scratch` | String | — | Tier 2 scratch root: shared cluster filesystem (Lustre / GPFS / BeeGFS / NFS) — largest capacity, shared with other nodes |
| `dispatch_order` | String | `"rule"` | Tie-break for ready-rule dispatch when effective priorities are equal (the declared `priority` plus the aging counter). `"rule"`: sort by instance name — the historical behaviour. `"sample"`: sort by the instance's fan-out binding (sample / group / pair / `[[values]]` value), then by the rule's declaration order in the workflow file. See [Dispatch order](#dispatch-order) |
| `locked` | Boolean | `false` | Workflow-lock enforcement. `true` makes **every** run of this workflow verify `oxo-flow.lock` before any rule executes and fail closed on a missing, stale, or malformed lock (`LOCK-001`–`LOCK-008`). This is the persistent form; `run --locked` is the explicit per-invocation form and wins. Unset/`false` reads no lock and behavior is unchanged. Enforcement reads `oxo-flow.lock` beside the workflow, so web/queued/remote-cluster runs that execute a staged copy must stage the lock beside it (web: an `include_files` entry keyed `oxo-flow.lock`), else they fail closed `LOCK-001`. See [lock](../commands/lock.md) |
| `content_aware_cutoff` | Boolean | `false` | Content-aware early cutoff for local `run`. When an upstream rule re-runs and writes byte-identical outputs, a downstream rule that would run only because of that upstream is skipped as up-to-date (`inputs unchanged, outputs up-to-date`) instead of re-executing — but only when every input and output has a recorded content hash that still matches, the rule fingerprint is unchanged, and the skip is not caused by the rule's own definition, config, `when` result or `--from-rule`. `--rerun` bypasses the cutoff, interrupted and `--verify-outputs`-invalidated rules (and their completed downstream) always re-execute, and cluster-submitted runs (`run --profile`) ignore the key. `dry-run` only annotates the possible cut-off (`may be skipped if the output of X stays the same`; JSON `may_skip_if_unchanged`). See [Content-aware cutoff](./dag-engine.md#content-aware-cutoff) |

### Workflow lock

`locked = true` is the workflow-committed half of the reproducibility
lock: the run refuses to start when the workflow bytes, metadata contract,
`[config]` snapshot, include graph, or any rule's environment identity
differs from `oxo-flow.lock`. Generate the lock **after** adding the key —
the key itself is part of the workflow bytes the lock pins:

```bash
oxo-flow lock my_pipeline.oxoflow          # writes oxo-flow.lock beside it
git add my_pipeline.oxoflow oxo-flow.lock
```

The lock is evidence of declared inputs, not bitwise reproducibility: it
records what the local runtime could resolve **offline** (it never pulls
images or solves packages), and an unresolvable digest is recorded as the
explicit `unresolved` sentinel. `unresolved` never compares equal — not
even to itself — so a lock carrying one fails `lock --check` with
`LOCK-006` until it resolves. `system` environments record `unavailable`,
which compares equal only to `unavailable`. See [lock](../commands/lock.md)
for the document format, drift codes, and exit codes.

### Dispatch order

`dispatch_order` decides only the *tie-break* between ready rules whose
effective priority is equal — `priority` remains the primary key in both
modes, and the total work, dependency order and resource caps are
unchanged.

With the default `"rule"`, instances sort by name. Because expanded names
are `<rule>_<group>_<sample>`, this groups every instance of one rule
together, so a per-sample fan-out/fan-in workflow runs as a sequence of
global phases: all producers of every sample, then all consumers of every
sample, and so on.

With `"sample"`, instances sort by the fan-out binding they were expanded
from (the sample, group, pair or `[[values]]` value), then by the rule's
declaration order in the file. Among rules whose effective priorities are
equal, all ready stages of one sample are dispatched before the next
sample's, which keeps each sample's stages adjacent and avoids a full
global phase per rule. Priority aging still applies: a ready-but-unsubmitted
producer that has waited a round accrues +1 and can run before a
newly-ready consumer from another sample, so per-sample drain is
best-effort, not guaranteed.

```toml
[engine]
dispatch_order = "sample"
```

A worked diamond example (`align ∥ qc → merge`) is in
[Run on a cluster: Scheduling Fairness](../how-to/run-on-cluster.md#scheduling-fairness).
The default `"rule"` keeps existing runs byte-identical.

### Response ladder

Each measurement (run start, loop head, and every 60 s while the run is
parked or between dispatch batches) classifies the working directory's free
space and reacts:

| Level | Condition | Response |
|---|---|---|
| Normal | `free ≥ reclaim` | Run proceeds normally |
| Reclaim | `min ≤ free < reclaim` | Completed rules' **temporary** outputs are reclaimed (tombstoned in the checkpoint + unlinked) to make room; the run continues |
| Hold | `free < min` | New rule dispatches are withheld (in-flight rules continue); if nothing is in flight and nothing is reclaimable, the run parks and re-measures every 60 s |
| Abort | Hold persists for ~2 consecutive parked rounds (~2 min) | The run checkpoints its state and fails with the disk-pressure message |

Under Hold with rules in flight, in-flight rules run to completion (their
outputs may themselves trigger Reclaim), but no new rule starts until free
space recovers above the floor.

Every Hold is also emitted as a structured execution event
(`{"event":"dispatch_held","reason":"disk_pressure","free_mb":…,
"threshold_mb":…,"in_flight":…}`) when it engages, once per parked grace
round, and as a heartbeat on each measurement tick while it persists — so
a JSON monitor can distinguish a disk-stalled run from a wedged one.

The abort message explains recovery: free space manually (delete
intermediates or run `oxo-flow clean`), then `oxo-flow resume` from the
checkpoint — or lower `min_free_disk`.

### What gets reclaimed

Reclamation targets a completed rule's outputs only when **all** of the
following hold: the rule is marked `temporary = true`, it is not a leaf (it
has dependents), every dependent has completed **and each dependent's own
declared outputs still exist on disk** — a completed rule whose outputs went
missing will re-execute and needs its inputs in place, so reclaiming them
underneath it would break the re-run (the reclaim-vs-resume race), the paths are not `protected_output`, and the files
exist on disk. Reclaimed rules get a tombstone in `checkpoint.json` — the
same mechanism the success-path `temporary` cleanup uses — so a later run
that needs the outputs regenerates them first (lazy cascade-up). See
[Cleanup Behavior](#cleanup-behavior).

Notes:

- Measurements are fail-open: if the working directory cannot be stat'ed,
  the engine logs a warning and continues rather than aborting.
- On non-Unix platforms the monitor is inactive (a warning is printed at
  startup when `[engine]` thresholds are set).
- A run that starts already below `min_free_disk` prints a warning before
  executing (it does not refuse to start; the Hold/Abort ladder governs
  from there). A threshold above the volume's **total** capacity can never
  be satisfied and is called out explicitly — still as a warning, because
  the same configured thresholds are the documented way to simulate a full
  disk in tests. `dry-run` prints the same feasibility preflight at its
  base directory (named in the message) without changing its exit code.
- The park/abort window is tunable via environment:
  `OXO_FLOW_DISK_TICK_SECS` (seconds between measurements while parked,
  default 60) and `OXO_FLOW_DISK_HOLD_ROUNDS` (grace park rounds before
  the abort, default 2). Unset, invalid, or `0` values fall back to the
  defaults, so a typo can never disable the abort.
- Free space is measured at the working directory's filesystem (statvfs),
  which is volume-level: thresholds apply to the whole volume, not to a
  per-directory quota. Tools that spill large scratch outside the
  workdir are invisible to the monitor unless you point `tmp_dir` (below)
  at the same volume and the tool honors `TMPDIR`.
- `tmp_dir` routing is shell-environment-level: it covers every rule shell
  and any tool inside it that honors `TMPDIR`/`TMP`/`TEMP`. Tools with a
  hardcoded temp path ignore it — set the tool's own flag for those.
  Rule-level hooks (`pre_exec`, `on_success`, `on_failure`) and the
  workflow-level `on_complete`/`on_error` hooks get the same injection.
  Container backends (docker/singularity) do not see host environment
  variables by default; point the container image's temp setting at a
  mounted path, or wait for explicit `-e` pass-through support. Cluster
  submissions (`run --profile` with `[cluster]`) honor it too: each job
  script exports `TMPDIR`/`TMP`/`TEMP` to the resolved directory before
  the rule's command (the directory must exist on the nodes' shared
  filesystem — see [Cluster submission](../commands/run.md#cluster-submission)).
  The `OXO_FLOW_TMPDIR` override is used verbatim: it must already be
  absolute, `~` and `..` are not expanded, and a relative value anchors to
  the process working directory — unlike the config value, which anchors
  to the workflow file's directory.
- **Rule shells run under a cleared environment.**
  Every rule shell, `pre_exec` hook, rule-level `on_success`/`on_failure`
  hook, and workflow-level `on_complete`/`on_error` hook starts from an
  empty environment plus a fixed allowlist — it never inherits the
  engine's ambient environment. The allowlist is `PATH`, `HOME`, `LANG`,
  every `LC_*` variable, the rule's own declared `envvars` (applied last,
  so they win), and the `TMPDIR`/`TMP`/`TEMP` triple from `tmp_dir`. This
  closes the credential-leak channel where a rule with no declared
  environment could read the engine's API keys and cloud tokens straight
  out of its process environment. Workflows that legitimately need an
  ambient variable opt it back in per invocation with
  `OXO_FLOW_ENV_PASSTHROUGH` (comma-separated names, e.g.
  `OXO_FLOW_ENV_PASSTHROUGH=SLURM_JOB_ID,USER`); it is a host/invocation
  concern rather than a portable workflow property, so it is deliberately
  an environment variable and not a `[engine]` key. Names not listed
  stay hidden. Engine tooling commands (conda/pixi/venv env setup,
  teardown, and `env_verify`) spawn through a different path and keep the
  ambient environment.
- **HPC job scripts apply the same allowlist.**
  `oxo-flow cluster submit` wraps the rule command — and the array
  dispatch line — in an explicit `env -i` prefix admitting only the
  allowlisted names, the operator's `OXO_FLOW_ENV_PASSTHROUGH` list, and —
  for a rule running through a local container runtime, exactly as the
  local spawn path does — the exact container-daemon names
  in `CONTAINER_DAEMON_ENV_VARS`, so
  SLURM/PBS/SGE/LSF jobs do not inherit the submitting shell's environment
  through the schedulers' export-by-default behavior (`--export=ALL`,
  `-V`, `-env`). The command runs under `bash -c` (the script's own
  shebang), matching the local executor's bash-first shell choice. See
  [the run command reference](../commands/run.md#hpc-cluster-submissions).
  Local `docker`/`singularity` dispatch runs *inside* that same cleared
  rule shell (covered by the same allowlist, widened only by the narrow
  daemon-variable list above). Cloud dispatch (Kubernetes, AWS Batch, GCP
  Batch) never forwards the submit host's environment at all — see
  [Environment specification](#environment-specification).
- *Mid-run* reclaim of fan-out producers (`output_pattern` with
  per-instance values) fires only with full instance attribution:
  the recorded instance combos from
  `checkpoint.output_pattern_domains` are expanded to concrete paths, and
  every combo must resolve and every consumer (detected structurally —
  pattern producers register no DAG edges) must be completed before any
  deletion. If any instance combo cannot be attributed (missing domains,
  an unresolvable combo), the WHOLE rule is skipped with a once-per-rule
  warning — no partial tombstone is written. The post-run sweep covers
  them regardless (see below).
- Only paths declared by the rule (its `output` entries / matching
  `output_pattern` instances) are reclaimed; sidecar files a command
  writes without declaring are never touched. Declare index sidecars
  explicitly (e.g. a `genome.fa` rule also declaring `genome.fa.fai`) so
  reclaim + cleanup can track them.
- When `[engine]` thresholds are configured, the success-path `temporary`
  sweep is gated on the same reclaim floor as mid-run reclaim:
  if free space at the workdir is at/above `reclaim_free_disk`
  when the run finishes, temporary outputs are **kept** (a one-line ℹ
  note names both numbers) so the next run skips the completed producers
  instead of re-materializing them. The sweep only fires when the run
  ends below the floor (or on any run without an `[engine]` section,
  matching the historical unconditional behavior). If free space cannot
  be measured (non-Unix), outputs are kept as a precaution.

### Scratch tier ladder

Rules with `scratch = true` run inside a scratch directory that the engine
selects from the configured tier ladder — the highest-performance tier with
enough free space wins:

1. **Tier 0** (`tier0_ram_scratch`) — RAM disk/tmpfs. Considered only when
   the rule's `resources.disk` request is small (≤ 2 GiB), so big jobs
   never fill tmpfs.
2. **Tier 1** (`tier1_nvme_scratch`) — local NVMe/SSD.
3. **Tier 2** (`tier2_shared_scratch`) — shared cluster filesystem.

Each tier root is probed for free capacity before selection; a tier that
cannot be probed (directory missing, statfs error) is **skipped with a
warning** — a large job is never routed onto an unverified, nearly-full
disk. The required size comes from the rule's `resources.disk` value
(1 GiB when unset). If no tier qualifies, the scratch directory falls back
to `<workdir>/.oxo-flow/scratch/` as before; without any tier configured
the ladder is inert. Outputs are moved back to their declared paths after
the rule completes. The scratch machinery is local-executor-only: every
cluster-routed surface (`run --profile`, `cluster submit` including
`--dry-run`, and cluster-routed `dry-run --profile`) **rejects workflows
whose runnable rules declare `scratch = true`** at plan time with the shared
message, naming each offender in sorted order (expanded/defaulted instances
included; `cluster submit` and cluster-routed `dry-run --profile` also
inspect deferred `output_pattern` consumer templates reachable from a
planned producer by template name, and `run --profile` re-checks
runtime-discovered instances before submission),
instead of silently running the job in the shared workdir where
fixed-filename outputs collide across concurrent instances. Remove the
directive or run those rules on the local path (issue #1659).

---

## `[resource_groups]` — Shared Resource Pools

```toml
[resource_groups.db_conn]
max = 4
wait = "queue"

[resource_groups.api]
max = 2
```

Named capacity pools shared across rules. A rule consumes a pool via
`[rules.resources]` `groups` (see
[Resources (extended)](#resources-extended)): `groups = {db_conn = 1}`
reserves one slot of the `db_conn` pool while the rule runs. Slots are
released when the rule finishes, so pools cap concurrent access to
rate-limited external resources (APIs, database connections).

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `max` | Integer | Yes | — | Pool capacity — the maximum number of slots that can be held concurrently across all rules |
| `wait` | String | No | `"queue"` | Wait strategy when the pool is at capacity — `"queue"` or `"fail"`. `"queue"` blocks the rule in the FIFO wait loop until a slot frees (see below); `"fail"` errors the rule out immediately with `ResourceGroupBusy` instead of waiting. Any other value is a parse error |

Semantics at run time:

- A rule whose requirement exceeds the declared capacity (or names an
  undeclared group) **hard-fails immediately** with
  `ResourceGroupExhausted` — it can never be satisfied, so no wait is
  attempted.
- When the pool is at capacity but the requirement fits its declared maximum,
  the `wait` strategy decides: `"queue"` (the default) **waits** — the pool's
  waiter queue is strict FIFO (ready-list priority aging decides which rules
  are offered first, and nobody can leapfrog the queue head), so starvation
  is impossible — while `"fail"` **hard-fails immediately** with
  `ResourceGroupBusy`, naming the group, the request, and the currently-free
  slot count. See
  [DAG Engine → "Rules print Running but never spawn a process"](./dag-engine.md#rules-print-running-but-never-spawn-a-process)
  for the full fairness contract and the invisible-waiting diagnostic.

---

## `[[reference_db]]` — Tracked Reference Database Versions

```toml
[[reference_db]]
name = "GRCh38"
version = "p14"
source = "https://ftp.ncbi.nlm.nih.gov/genomes/all/GCA/000/001/405/GCA_000001405.15_GRCh38/GCA_000001405.15_GRCh38_genomic.fna.gz"
checksum = "sha256:abc123"
accessed_date = "2026-01-15"
```

Declares the exact versions of external reference databases a workflow
depends on. Entries are recorded in the run's software-versions report
(`name`, `version`, and `checksum`), so runs stay auditable against the
reference data they consumed.

When an entry declares a `checksum` and a local `source` path that exists
on disk, `oxo-flow test --deep` verifies the file actually hashes to that
value (deep-check code `D006`; a mismatch is a warning). The algorithm is
taken from an `algo:` prefix when present — `sha256` (the default for a
bare hex digest) and `md5` are supported — so a stale checksum surfaces as
a finding instead of a silent reproducibility failure. Entries without a
`checksum`, with a URL `source`, or whose file is not present locally are
reported as nothing (never a false failure); see the [test command
reference](../commands/test.md).

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | String | Yes | Database identifier (e.g. `"GRCh38"`, `"dbSNP"`) |
| `version` | String | No | Database release/version tag (e.g. `"p14"`, `"b156"`) |
| `source` | String | No | Download URL or origin of the database |
| `checksum` | String | No | Checksum of the downloaded artifact (e.g. `"sha256:abc123"`) |
| `accessed_date` | String | No | Date the database was downloaded/accessed |

Repeat the `[[reference_db]]` header for each database. `name` alone is
accepted — declare the other fields when the provenance matters.

---

## `[citation]` — Citation Metadata

```toml
[citation]
doi = "10.1234/test"
url = "https://github.com/example/test"
title = "My Workflow Paper"
authors = [
  { family_names = "Doe", given_names = "Jane", orcid = "https://orcid.org/0000-0002-1825-0097" },
  "Alice",
]
repository_code = "https://github.com/example/test"
version = "1.0.0"
date_released = "2026-01-15"
license = "MIT"
keywords = ["bioinformatics", "pipeline"]
abstract = "A short summary of the workflow."
type = "software"
```

Optional provenance metadata describing how the workflow itself should be
cited. All fields are optional; entries round-trip through formatting and
validation but are not consumed by run execution.

| Field | Type | Required | Description |
|---|---|---|---|
| `abstract` | String | No | Short summary of the workflow (CFF `abstract`) |
| `authors` | Array of String or author table | No | Author names as plain strings, or structured tables (`family_names`, `given_names`, `name`, `orcid`, `affiliation`, `email`) |
| `date_released` | String | No | Release date, ISO 8601 (CFF `date-released`) |
| `doi` | String | No | DOI of the associated publication |
| `keywords` | Array of String | No | Keywords describing the workflow (CFF `keywords`) |
| `license` | String | No | License identifier or expression (CFF `license`) |
| `repository_code` | String | No | Source-code repository URL (CFF `repository-code`) |
| `title` | String | No | Workflow or paper title |
| `type` | String | No | Work type (CFF `type`), e.g. `"software"` |
| `url` | String | No | Source repository or landing page URL |
| `version` | String | No | Version of the software (CFF `version`) |

Plain-string authors are preserved byte-identically by formatting. Structured
author tables mirror CFF author fields: `family_names`, `given_names`, `name`
(for organizations/entities), `orcid`, `affiliation`, and `email` — each
optional.

### Converting to and from `CITATION.cff`

The `[citation]` table converts to and from the Citation File Format
(CFF 1.2.0). This covers `[citation]` only — `[[references]]` entries are not
included.

- Export a workflow's citation as `CITATION.cff`:
  `oxo-flow export workflow.oxoflow -f cff -o CITATION.cff` (alias format
  `citation-cff`). Export requires `[citation]` with a `title` and at least
  one author; `cff-version` is always `1.2.0`, `message` defaults to
  `"If you use this workflow, please cite it as below."`, and `type` defaults
  to `"software"`. Plain-string authors are split heuristically
  (`"Family, Given"` or `"Given Family"`) into `family-names`/`given-names`;
  structured authors map field-for-field.
- Import a `CITATION.cff` into a new minimal workflow with
  `oxo-flow import CITATION.cff` (auto-detected from the filename, `.cff`
  extension, or `cff-version:` content; `--from cff` or `--from citation-cff`
  forces it), or merge it into an existing workflow with
  `--into workflow.oxoflow` (other tables are preserved). Missing or non-1.2.0
  `cff-version` is rejected with a clear error, as is a blank author entry.
  Imported author fields, optional strings, and keywords are trimmed; blank
  optional values become unset and blank keywords are dropped, so an imported
  workflow always re-exports cleanly. Unmapped CFF fields (unknown top-level or
  author fields) and a custom `message` are dropped with warnings (stderr, or
  `warnings` in `--json` with `accepted: false`); export always uses the
  default `message`. See [import](../commands/import.md) and
  [export](../commands/export.md).

## `[ai]` — AI Companion Settings

```toml
[ai]
enabled = true              # one-line activation: all AI commands auto-detect
auto_fix = "ask"            # recovery write mode: "ask" (default) | "always" | "never"
provider = "deepseek"       # applied to the CLI runtime (see the AI CLI reference)
model = "deepseek-v4-flash"
max_retries = 5             # agent-loop round budget: integer 0-100 (E027 otherwise)
temperature = 0.2           # sampling temperature: finite number 0.0-2.0 (E027 otherwise)
skills = ["my-skill"]       # activate user-defined skills (see Custom Skills)
team_profile = "compact"    # template --ai generation profile: "compact" | "full"
```

Optional AI companion configuration. With `enabled = true`, AI surfaces
activate without CLI flags — including the error-recovery loop that `run`
starts when a rule fails (see
[AI error recovery](../commands/run.md#ai-error-recovery-ai-recover)). The
workflow section outranks the environment and the global config file for
`provider` and `model` (project `.oxo-flow/ai.toml` sits between them, and
`OXO_FLOW_AI_PROVIDER=disabled` remains a hard pin). The full
provider/model/skills reference and the exact precedence table live in
[the AI CLI reference](ai-cli.md#provider-and-model-precedence).

`max_retries` is the agent-loop round budget for every AI surface
(default 10) and must be an integer between 0 and 100 — any other value is
rejected at parse time as [E027](../reference/glossary.md#diagnostic-codes).
A resolved budget of `0` is clamped to one round by the CLI so the agent
still makes at least one provider call. `temperature` is the sampling
temperature for the configured provider's requests and must be a finite
number between 0 and 2 — any other value is rejected at parse time as
[E027](../reference/glossary.md#diagnostic-codes). When set, the Claude and
OpenAI-compatible backends (including `openai-responses`) send it as
`temperature` and Ollama as `options.temperature`; when unset the provider
default applies. The Full
profile of `template --ai` overrides it to `0.2` for its two bounded
contract/review helper calls (generation itself still uses the configured
value). In the web server, `[ai] temperature` from the platform config file
is persisted with the saved AI config and preserved across settings saves
and DB restores (which have no temperature column); removing the key (or
the whole `[ai]` section) from the platform file resets the persisted
value to the provider default. Web-originated reconfiguration persists
only the sampling `temperature` field of the CLI config file
`~/.oxo-flow/ai_config.json` and never writes or clears its `provider`,
`api_url`, `model`, or `api_key` (issue #1785); a file created
temperature-only has an empty `provider` and reads back as "no saved
provider tier". `skills` activates the
named user-defined skills discovered from `~/.oxo-flow/skills` and
`<project>/.oxo-flow/skills` (see [Custom Skills](./custom-skills.md)).

`auto_fix` controls what the recovery path may do with an AI-proposed
workflow patch: `ask` (the documented default) prompts y/N on an interactive
terminal and is denied headless, `always` applies safe fixes automatically,
`never` only reports. In every mode the model's own safety verdict and
complete-workflow validation still gate the write — an unauthorized or
refused fix never touches the file.

When a fix IS applied (the verified-repair loop), the engine
performs one bounded verification rerun of the failed rules with the updated
workflow (`run <workflow> --resume-failed --no-ai-recover`; succeeded rules
stay skipped), narrates stable `REPAIR_APPLIED` / `REPAIR_RERUN_SUCCEEDED` /
`REPAIR_RERUN_FAILED` / `REPAIR_RERUN_SKIPPED` contract lines, and records
the outcome in the checkpoint's `repair_record`:

| Field | Type | Description |
|---|---|---|
| `applied` | Bool | The fix was written to the workflow file |
| `session_id` | String | AI diagnosis session that produced the fix (links the archived session and the before-fix snapshot) |
| `rerun_attempted` | Bool | The verification rerun was attempted (guards/launch failures leave it `false`) |
| `rerun_succeeded` | Bool | The rerun completed the workflow (exit 0) |
| `detail` | String | Skip reason or the rerun exit code |
| `timestamp` | String | RFC3339 time of the last record update |

A rerun that completes the workflow exits 0 (the run finishes successfully
with the `--json` `repair` object set); a failed rerun keeps the ordinary
failure path. The rerun carries `--no-ai-recover`, so it can never start
another repair cycle — at most one verification rerun happens per run
invocation.

## See Also

- [Create a Workflow](../how-to/create-workflow.md) — practical authoring guide
- [DAG Engine](./dag-engine.md) — how dependencies are resolved
- [Environment System](./environment-system.md) — environment specification details
