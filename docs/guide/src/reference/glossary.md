# Glossary

Key terms and concepts used in oxo-flow documentation.

---

## Core Concepts

### DAG (Directed Acyclic Graph)

A mathematical representation of a workflow where each node is a rule (task) and edges represent dependencies. "Acyclic" means there are no circular dependencies — a rule cannot depend on itself through a chain of other rules. oxo-flow automatically builds a DAG from input/output file relationships.

**Example**: If rule A produces `aligned.bam` and rule B needs `aligned.bam` as input, there's an edge A → B in the DAG.

---

### Rule

A single processing step in a workflow. Each rule defines:

- **Input**: Files needed to run the step
- **Output**: Files produced by the step
- **Shell/Script**: The command to execute
- **Environment**: The software environment to use

**Example**: A `bwa_align` rule takes FASTQ files as input and produces a BAM file as output.

---

### Workflow

The complete pipeline definition in a `.oxoflow` TOML file. A workflow contains:

- Metadata (name, version, author)
- Configuration variables
- Default settings
- One or more rules

---

### Wildcard

A placeholder pattern like `{sample}` that expands to concrete values based on input files or explicit configuration. Wildcards enable writing one rule template that processes many samples.

**Example**: `input = ["raw/{sample}.fastq.gz"]` expands to `raw/S001.fastq.gz`, `raw/S002.fastq.gz`, etc.

---

## Execution

### Topological Sort

An ordering of DAG nodes where every node appears before any nodes that depend on it. This determines the execution order — dependencies must run before the rules that need them.

**Example**: If A → B → C, execution order is A, B, C.

---

### Parallel Groups

Sets of rules that can run simultaneously because they have no dependencies on each other. oxo-flow's `-j` flag controls how many rules from a parallel group can run at once.

**Example**: `fastqc` and `fastp_trim` can run in parallel if neither depends on the other.

---

### Checkpoint

A persistent record of which rules have completed. Checkpoints enable resuming workflows after failures without re-running successful rules.

Besides rule status, a checkpoint stores config snapshots, rule fingerprints, and input file manifests — the engine compares them on every run to invalidate rules whose config, definition, or input file set changed. It also records **tombstones**: rules marked `temporary = true` whose outputs were deleted after a successful run (once their dependents completed, and — with `[engine]` disk thresholds configured — only when free space was below `reclaim_free_disk`), so later runs skip them unless a dependent needs the outputs again. For provenance it stores the workflow git repo's HEAD SHA (`workflow_git_sha`) and, per pinned git `[[include]]`, the checkout's resolved HEAD SHA (`include_resolutions`) — evidence that module content did not drift between a run and its resume.

**File location**: `.oxo-flow/checkpoint.json`

---

### Fingerprint

A hash of a rule's config snapshot, definition, and input manifest recorded
in the checkpoint. On every run the engine compares the stored fingerprint
against the current state to decide whether a completed rule can be skipped
or must re-execute. The checkpoint also stores per-field digests of the rule
definition, so a mismatch names the changed field (`rule definition changed:
<rule> (environment: a.sif → b.sif)`); a local singularity image is identified
by canonical path, size, and mtime rather than by the path text (issue #1719).

---

### Tombstone

A checkpoint record for a rule marked `temporary = true` whose outputs were
deleted after a successful run (once their dependents completed, and — with
`[engine]` disk thresholds configured — only when free space was below
`reclaim_free_disk`). Later runs skip tombstoned rules unless a dependent
needs the outputs again.

---

### Content-aware cutoff

An opt-in local-`run` policy (`[engine] content_aware_cutoff = true`, default
`false`) that skips a downstream rule as up to date when its upstream re-ran
but wrote byte-identical outputs. The skip reuses the existing up-to-date skip
reason (`outputs up-to-date`; the console line reads `inputs unchanged,
outputs up-to-date`) and is recorded like any other up-to-date skip: no hooks
run, the earlier benchmark is kept, and the skipped rule counts as unchanged
for its own dependents. It applies only when proven: the rule would run solely
because an upstream re-ran, every input and output has a recorded content hash
that still matches, the rule fingerprint is unchanged, and the skip is not
forced by the rule's own definition, config, `when` result, `--from-rule`,
an interruption, or an `--verify-outputs` failure. `--rerun` bypasses the
cutoff and cluster-submitted runs (`run --profile`) ignore the key. See
[Content-aware cutoff](./dag-engine.md#content-aware-cutoff).

---

### Orphaned completion

A rule instance the checkpoint still records as completed, but which the
current plan no longer contains because the sample file that produced it is
gone from the workflow's [`sample_pattern`](workflow-format.md) discovery
domain. The checkpoint persists the discovered domain
(`sample_pattern_domains`, unioned per declared pattern, so the record
survives reruns); `run`, `dry-run`, and `status` compare it with the current
disk scan and report each orphan under the additive `orphaned_completions`
JSON key (`rule`, `sample`, `pattern`, `outputs`). Reporting never deletes
anything — the stale output stays on disk. Restoring the sample file clears
the report; when its content changed, the existing input-manifest
invalidation re-executes the rule. See
[Orphaned completions](../commands/status.md#orphaned-completions).

---

### Optional rule

A rule whose declared inputs may be absent without failing the run. `optional
= true` skips the rule when **any** declared input is missing; `optional =
"any"` (the alternative-input pattern) runs when **at least one** declared
input exists and skips only when none do. A skipped optional rule produces no
outputs, so non-optional dependents that need those outputs are blocked
instead of executing on missing files. Plan-time classification (`dry-run`,
`validate --json`) credits declared outputs (exact path, glob-input match,
directory path, or protected shell-glob claim; `{config.*}` expanded) of
earlier rules that will run or preserve outputs that still exist on disk, so
a clean-tree plan matches `run` for concrete planned producers;
`protected_output` declarations are DAG producer claims ordered before their
consumers, matching directory filters and glob inputs by optimistic pattern
overlap (`ref/*.secret` overlaps `a*` and `ref/a*.secret`) — an overlapping
consumer can still be skipped at runtime if the producer writes only
non-matching concrete files, while disjoint patterns are rejected. Ordinary
`output` entries are literal file paths
(`data[1].txt` never claims `data1.txt`); plain inputs with glob metacharacters
are shell-glob patterns (`data[1].txt` matches `data1.txt`; escape as
`data[[]1].txt` to match the literal filename), validate/W020 do not flag the
pattern text of valid globs as literal missing paths (malformed globs are
reported missing consistently), and only `protected_output`
entries opt into shell-glob matching. Producers skipped by a false `when`, zero
scatter fan-out, tombstone deletion, an optional skip, or a non-optional rule
blocked by a skipped optional chain do not satisfy a consumer, and the
executor's optional-input gate runs before freshness (a fresh output with a
missing optional input is still `SkippedOptional`); preserved/tombstone
`Skipped` dominates optional missing unless manifest invalidation applies
(`ancient` inputs do not invalidate). Preserved shell-glob declarations
expand to concrete existing files (a deleted sibling is not credited). A
patterned `input = { path, pattern }` directory input (required or optional)
requires a matching entry (a matched directory entry, even an empty
subdirectory, counts as present); the filter is `{config.*}`-expanded, supports
glob character classes/ranges and recursive `**` (any depth including zero;
trailing `/**` matches direct and nested files while requiring at least one
component; patterns ending in `/` match directory entries) in both the
filesystem walk and producer/overlap matching. Recursive patterns normalize
`./`, repeated `/`, and `/./` like `glob::glob`, and literal prefixes
(including bracket-escaped literal components such as `qc[[]1]`) prune the
walk to their subtree; bracket-escaped spellings that would resolve to `..`
(`[.][.]`, `[.].`, `.[.]`) do not traverse parents (only a raw `..` component
does). Directory-input path spellings normalize `.`/`./`, repeated `/`, and
`/./` for declared paths and literal producer outputs; a relative-root
directory input matches only relative outputs strictly below it, and an empty
expanded input (for example `{config.extra}` defaulting to `""`) contributes
no edge or missing-source requirement. The walk follows symlinked directories
with ancestor-chain cycle detection (distinct aliases each enumerated, loops
terminated; a pattern whose literal root resolves through a loop alias to a
lexical ancestor is excluded entirely) and skips unreadable child subtrees
with a warning (deduplicated per path for the process lifetime; each CLI
command is a separate process) so readable matches — including unfiltered
`Dir` manifest files — survive; an unreadable literal root yields no matches
(snapshot/collection reports the root read error), and non-recursive patterns
keep `glob::glob` stat semantics, so `*/` can match an unreadable child
directory that recursive `**/` skips. Matched unreadable child directories in
non-recursive patterns are skipped during manifest collection while readable
matches remain recorded. Unfiltered directory inputs follow snapshot branch
semantics: a real directory must be listable, a stat-able symlink to a
directory is accepted as a single entry, and a declared `FilePatterns::Dir` on
a regular file is missing/skipped consistently; a listable but non-traversable
directory (for example mode `400`) remains present, skips stat-inaccessible
children with warnings, and may record an empty or partial manifest
(best-effort change tracking). Dangling symlinks and non-UTF-8 names are
excluded everywhere (including unfiltered directory scans and preserved
shell-glob expansion), and fixed directory paths are literal (including
`FilePatterns::Dir` without `pattern`); malformed filters such as `[abc`,
`a**b`, or classes containing `/` (`ref/[/]`, `ref/[a/b]`) match nothing and
are unresolvable; protected-output patterns normalize the same path spellings
on every destroy path.
`validate` reads the
default checkpoint read-only and silently for tombstone/preserved parity
(issues #1667/#1668). A
skipped optional rule is a successful skip when nothing required depends on
it; if a required (`required = true`)
non-optional dependent is blocked directly or transitively (including through
a `required = false` blocked intermediate) because an optional upstream was
skipped for missing inputs, the run fails (exit code 1, `--json` `status:
"failed"`, each blocked required rule persisted as failed) rather than
reporting `completed`. `dry-run` mirrors that verdict with a non-runnable
plan carrying `code: "OPTIONAL_DEPENDENCY"` / `kind: "optional_dependency"`
in `blocked`. A `required = false` dependent stays best-effort and
leaves the exit code at 0, but a required rule downstream of it still fails.
In the local executor, a dependent whose own `when` condition is decided false
at plan time skips by that gate before blocked-dependency classification — it
is a when-condition skip (`skipped` only, never `blocked` or failed), not an
`OPTIONAL_DEPENDENCY` blocker; a runtime-reader gate that defers at plan time
is not decided false and remains subject to blocked classification. This
skipped-optional verdict is **local-executor-only**: `run --profile` does not
evaluate `optional_inputs_missing`; its driver prunes plan-time gated-off
rules before submission (omitted from cluster result counts rather than
skipped) and propagates failed-upstream blocks before its dispatch-time
runtime `when` gate. See
[Optional and Required Rules](workflow-format.md#optional-and-required-rules).

---

### Blocked rule

A rule that did not execute because one of its upstream dependencies failed or
was skipped for missing optional inputs. Its checkpoint record is not marked
completed; a dependent of a failed or skipped rule is blocked transitively.
Blocked rules are listed in the run's `Blocked rules (did not run)` failure
summary and counted under `results.blocked` in `--json`. `dry-run` mirrors a
required non-optional rule blocked by a genuinely skipped optional chain as a
non-runnable plan with a `blocked` entry `code: "OPTIONAL_DEPENDENCY"` /
`kind: "optional_dependency"` (`rule`, `dependency`, `optional_upstream`,
`missing`, `message`, `suggestion`). The exit code depends
on which rule is required and why it was blocked: a `required = false` rule
failure leaves the run exit code at 0 (its dependents stay blocked), while a
required non-optional rule blocked by a skipped optional upstream fails the run
(exit code 1); a `required = false` dependent blocked by that skip also stays
best-effort (exit 0). In the local executor, a rule whose own `when` condition
is decided false at plan time is skipped by that gate before blocked
classification, so it is a when-condition skip rather than a blocked rule; a
runtime-reader gate that defers at plan time remains subject to blocked
classification. The skipped-optional verdict is local-executor-only —
`run --profile` does not evaluate `optional_inputs_missing` (issue #1624); its
driver prunes plan-time gated-off rules before submission and propagates
failed-upstream blocks before its dispatch-time runtime `when` gate.

---

## Environments

### Environment Backend

A system for managing software dependencies. oxo-flow supports:

| Backend | Use Case |
|---------|----------|
| **conda** | Bioinformatics tools with complex dependencies |
| **mamba** | Faster, C++ reimplementation of conda with parallel dependency solving |
| **pixi** | Fast, modern alternative to conda |
| **docker** | Full container isolation |
| **singularity** | HPC-friendly containers |
| **venv** | Python-only tools |
| **system** | Default system shell — no isolation (used when no backend is declared) |
| **modules** | HPC environment modules (Lmod/Environment Modules) |

---

### Environment Spec

A declaration in a rule that specifies which environment to use.

**Example**: `environment = { conda = "envs/bwa.yaml" }`

---

### Environment YAML

A conda environment definition file listing packages and versions.

**Example**:
```yaml
name: bwa_env
channels:
  - bioconda
  - conda-forge
dependencies:
  - bwa-mem2=2.2.1
  - samtools=1.20
```

---

## Workflow Format

### TOML (Tom's Obvious Minimal Language)

A configuration file format used for `.oxoflow` files. Key features:

- **Tables**: `[name]` defines a section
- **Arrays of Tables**: `[[name]]` defines multiple items (used for rules)
- **Key-Value**: `key = "value"`

See [TOML Specification](https://toml.io/) for full syntax.

---

### .oxoflow

The file extension for oxo-flow workflow definitions. These files are TOML format and define the complete pipeline.

---

### `[defaults]`

A section that sets default values (threads, memory, environment) for all rules unless overridden.

---

### `[[pairs]]`

A section defining experiment-control sample pairs for comparative analyses like tumor-normal variant calling.

**Fields**:

- `pair_id`: Unique identifier for the pair
- `experiment`: Sample name (e.g., tumor)
- `control`: Matched control sample (e.g., normal)

---

### `[[sample_groups]]`

A section organizing samples into named groups for cohort studies.

**Fields**:

- `name`: Group name (e.g., "treatment", "control")
- `samples`: Array of sample identifiers

---

### `transform`

An operator that unifies scatter (split) → map (process) → gather (combine) patterns in a single rule declaration.

**Example**: Split by chromosome, call variants per chromosome, then combine VCFs.

---

## Placeholders

### `{input}`

Expands to all input files, space-separated.

**Example**: `{input}` → `sample_R1.fastq.gz sample_R2.fastq.gz`

---

### `{input[N]}`

The Nth input file (0-indexed).

**Example**: `{input[0]}` → `sample_R1.fastq.gz`

---

### `{input.name}`

Named input file — `input` given as an inline map (`input = { reads = "..." }`).

**Example**: `{input.reads}` → the value of the `reads` entry in the rule's `input` map

---

### `{output}`

Expands to all output files, space-separated.

---

### `{output[N]}`

The Nth output file (0-indexed).

**Example**: `{output[0]}` → `aligned/S001.bam`

---

### `{output.name}`

Named output file — `output` given as an inline map (`output = { bam = "..." }`).

**Example**: `{output.bam}` → the value of the `bam` entry in the rule's `output` map

---

### `{threads}`

The thread count for the current rule.

---

### `{memory}`

The memory allocation for the current rule.

---

### `{effective_threads}`

Declared threads clamped to the machine's CPUs — the tool-facing concurrency. Use for flags like `--threads` when the declared value is an HPC-scale label; unset threads render as `1`.

---

### `{effective_memory_mb}`

Declared memory clamped to the machine's total memory, as an integer number of MB — the tool-facing heap budget (e.g. for JVM `-Xmx` flags). Unset memory renders as the machine's full total.

---

### GPU capacity (`--max-gpus`)

A **capacity-level** local concurrency limit for GPU-demanding rules, enabled
by `--max-gpus N` or `OXO_FLOW_MAX_GPUS=N` (the flag wins). A rule's demand is
`max(resources.gpu, resources.gpu_spec.count)`; its reservation is
`min(demand, N)`; a rule over capacity reserves the whole pool and runs alone,
and every terminal path (success, failure, cancel) returns the stored
reservation. Unset or `0` keeps GPU as metadata (the default, with the `W044`
advisory), and an explicit `--max-gpus 0` overrides a set env; a malformed env
value is a hard error on the local path. The cap is local-only
(`run --profile` ignores flag/env with a warning without parsing the env), per
run (independent processes do not coordinate), and it manages **capacity
plus best-effort device pinning** — each reservation exports the lowest free
logical indices as `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES` (explicit
`envvars` win); host-process backends and Singularity/Apptainer see the
pinning, while Docker does not forward the variables into the container. It
does not enumerate host GPUs, isolate device memory/compute, or hide devices
from tools that ignore the variables.
`environment.gpus` is a separate docker `--gpus` passthrough, not scheduling
demand.

---

### `{log}`

Path of the rule's `log` field; per-instance wildcards and `{config.x}` values are expanded, and the parent directory is created automatically.

---

### `{config.*}`

A configuration variable from the `[config]` section (plain value, declared default, or CLI override).

**Example**: `{config.reference}` → `/data/ref/hg38.fa`

---

### `{meta.<column>}`

Sample-group metadata column in `[[sample_groups]]` shell commands — same value as `{wildcard.<column>}` for group metadata. See the [canonical placeholder table](workflow-format.md#grouping-by-metadata-column).

---

### `{wildcard.*}`

Per-instance binding of a wildcard key — sample-group `metadata` entries and expansion keys, under the same grammar as `when` conditions. Unbound keys render as their literal brace token.

**Example**: `{wildcard.umi1_pattern}` → the `umi1_pattern` metadata entry of the sample group

---

## Output

### Report

A structured output document (HTML, JSON, PDF) summarizing workflow execution, QC metrics, and results. The report records auditable evidence (provenance, checksums, environment-lock identity, execution status); it does **not** generate variant classifications, biomarker interpretations, or clinical conclusions.

---

### Provenance

A record of how each output was produced: which inputs, which tool, which version, which parameters. Essential for reproducibility.

---

### Workflow lock

A canonical `oxo-flow.lock` document (format `oxo-flow.lock/v1`) written by
`oxo-flow lock` that pins the workflow content/resolved hashes, the
metadata-contract digest, the `[config]` snapshot, the include graph, and
each rule's environment identity plus declared software. `oxo-flow lock
--check` verifies it in CI; `run --locked` or `[engine] locked = true`
fails a run closed on drift before any rule executes. A lock is evidence of
declared inputs, not bitwise reproducibility — it never pulls images or
solves packages. See [`lock`](../commands/lock.md).

---

### Lock digest

`sha256:<hex>` over a workflow-lock document excluding its own
`lock_digest` field. It detects hand edits and corruption (a mismatch is
`LOCK-007`), and a lock-enforced run records it in the checkpoint, folds it
into `workflow_resolved_hash`, and reports it from `provenance verify` /
`provenance attest`. It is **not** a signature and not an external
notarization: it proves internal consistency, not authorship.

---

### Benchmark

Timing and resource usage data for each rule (wall time, memory, CPU).

---

## Cluster/HPC

### Backend

A cluster scheduler system. oxo-flow supports:

| Backend | Scheduler |
|---------|-----------|
| `slurm` | SLURM (SLURM Workload Manager) |
| `pbs` | PBS/Torque |
| `sge` | Sun Grid Engine / Oracle Grid Engine |
| `lsf` | IBM Spectrum LSF |
| `kubernetes` / `k8s` | Kubernetes |
| `aws-batch` | AWS Batch |
| `gcp-batch` | Google Cloud Batch |

---

### Partition/Queue

A group of cluster nodes with specific characteristics. Jobs are submitted to a partition/queue.

**Example**: `-q compute` submits to the "compute" partition.

---

### Placement policy

The opt-in `[cluster.placement]` table (issue #1663) that lets
`run --profile` choose a partition and node per submission from an ordered
pool on SLURM, PBS/TORQUE, SGE, or LSF. The engine probes the scheduler's
normalized node inventory, filters by the rule request dimensions in
`match` minus this run's still-unreflected in-flight reservations, and
selects a `(partition, node)` by `first-fit`, `most-free`, or
`least-allocated`.
Array chunks take one decision (elements share it, and the reservation is
refcounted across settling elements). Supported on the file-based HPC
schedulers only; cloud backends and static `cluster submit` reject it. See
[Workflow format](./workflow-format.md#cluster-cluster-execution-profile).

---

### Placement decision and source

The observable record of a placement choice:
`{partition, node, source, strategy?, fallback_reason?}`, written to
`status.json`, `events.jsonl` (including `PLACEMENT_FALLBACK`), `cluster
status`, and checkpoint `rule_runs.<rule>.placement`. Such records exist
only for runs with a configured `[cluster.placement]` policy; when placement
is off no placement object is emitted and no `rule-partition` /
`profile-partition` / `scheduler` source is recorded. `node` is
`"scheduler"` when no node pin applies (a real node named `scheduler` is
still pinned internally). `source` is `placement` for a policy-chosen
partition/node, or `fallback:profile-partition` / `fallback:scheduler` when
a probe failure/no-fit fallback applied. `CLUSTER_PLACEMENT` is
the plan-time gate code (dry-run `blocked` entry, kind
`cluster_plan_gate`, directive `[cluster.placement]`) for invalid placement
values and non-HPC backends.

---

### Placement fallback

What `[cluster.placement]` does when probing fails or no node fits:
`profile-partition` (default; existing precedence — rule partition else
profile partition, no node pin), `fail` (fail closed, nothing submitted), or
`scheduler` (scheduler-native multi-partition/queue list over the rule's
effective pool: SLURM/SGE comma list, LSF quoted space list; rejected on
PBS). A partial/malformed snapshot
retries once before the fallback applies and never produces a partial
selection.

---

### Wall-time

The maximum time a job can run before being terminated by the scheduler.

**Example**: `time_limit = "24h"` → 24-hour wall-time limit.

---

### Cancelled job

A job the driver stopped (`scancel`/`qdel`/`bkill`) because a `required`
rule failed with fail-fast (no `-k`). An in-flight sibling cancelled that
way records a terminal `CANCELLED` state in its
`jobs/<rule>/status.json` and a matching `CANCELLED` event — never the
submit-time `PENDING`. Such a fail-fast collateral cancellation is
**incomplete, not failed**: it is excluded from `failed_rules`, JSON failure
counts, and the `Failed rules:` listing on both local and cluster paths
(issues #498/#1655). A job stopped by a signal that interrupts the run
(see the exit-code table in `commands/run.md`) is recorded differently:
`FAILED` in `status.json`, a `FAILED` event, and `JobStatus::Failed`
with `skip_reason` `"interrupted by <signal>"` — an interrupt is never
reported as success or as a scheduler cancellation. When a required rule
fails and unrun rules remain, the run's terminal error names that failed
rule (with its scheduler exit code only when accounting reported one); if
every rule already reached a terminal state, the run ends by its settled
record counts and reports the generic `workflow execution failed` error.
The "driver stall" diagnostic is only a fallback for a genuine
plan/dependency mismatch (no recorded failure explains the stranded rules).

---

### Executor backend

A pluggable execution adapter ([`ExecutorBackend`](./execution-backends.md))
that maps the engine's static plan onto a scheduler API — submit, poll,
cancel, logs. The first implementation targets SLURM/PBS/SGE/LSF; the plan
itself stays executor-agnostic, so the dry-run preview is valid for every
backend.

### Static plan

The fully determined execution plan computed before any execution:
topological order, parallel groups, per-rule resource declarations, and the
invalidation set. Executors consume the plan without re-deriving it.

### Checkpoint re-entry

A bounded dynamic-DAG mechanism ([Workflow Format](./workflow-format.md#checkpoint-re-entry)):
a `checkpoint = true` rule writes a manifest at runtime declaring new samples;
the engine merges them, re-expands the rule templates, and executes the new
instances in the same run. Every round is still a static plan; the checkpoint
records the rounds so resumes replay (and revoke) them deterministically.

### Remote manifest entry

The content identity of an `s3://` / `gs://` / `az://` input recorded in a
rule's input manifest: `(scheme, key, size, etag)` — S3 ETag (raw hex,
possibly a composite multipart hash), GCS `md5Hash`, or Azure
`Content-MD5` (base64 for both GCS and Azure).
Same-size remote rewrites invalidate the rule exactly as local content
changes do ([Cloud Storage](./cloud-storage.md#content-addressed-invalidation)).

---

## Diagnostic Codes

Every static check in oxo-flow tags its findings with a stable code so
tools (and you) can branch on them programmatically:

- **`Exx`** — an **error**: the workflow is rejected (`validate` fails) or
  flagged as not runnable. Example: `E017` — an unknown key in a rule, the
  engine's way of saying "this TOML uses a dialect the schema does not
  have".
- **`Wxx`** — a **warning**: the workflow runs, but the check found a
  likely mistake worth fixing (see `oxo-flow lint`).

Codes are three characters: the letter, then a zero-padded number. The
authoritative, machine-readable source is the `--json` output of each
command (`validate --json`, `dry-run --json`, `lint --json`); the tables
below list every code the engine currently emits.

### Validation errors (`validate` / `dry-run`)

| Code | Meaning |
|---|---|
| `E001` | Workflow name is empty |
| `E002` | A rule definition failed engine validation — e.g. `gpus` declared without a `docker` image, or `output_pattern` combined with `output`/`transform` (mutually exclusive) |
| `E003` | A wildcard appears in a rule's output but not in its input — the engine cannot key instances |
| `E004` | Invalid `memory` / `resources.memory` specification. Parse rejects unparseable values before the diagnostic layer runs, so this code is defense-in-depth for programmatically constructed configs |
| `E005` | A `{config.key}` reference points at a key absent from `[config]` — in a command, script/path field, hook, `when` condition, inline `environment`, or an `[env_groups]` / `[defaults] environment` spec field (an undefined config key referenced from an environment spec is reported at `validate` and the `run`/`dry-run` plan-time gate) |
| `E006` | DAG construction error (e.g. a cycle) |
| `E007` | `depends_on` names a rule that does not exist |
| `E008` | `extends` names a rule that does not exist |
| `E009` | An input path contains `..` and may escape the working directory |
| `E010` | A rule references an undefined `env_group`. The same code also flags an **absolute** input file that does not exist (a missing *relative* input gets `W020` instead — see the lint table) |
| `E011` | A rule command matches a dangerous shell pattern (destructive command class). Recursive deletions (`rm -rf`/`rm -r`) are only blocked when the target resolves OUTSIDE the run workdir — pipelines may delete their own outputs. `$HOME`/`${HOME}` operand references are resolved (command-scoped binding first, then the execution environment) and blocked unless the substituted path lies inside the workdir; unresolvable variable targets fail closed or are warned loudly, and a deletion under the declared absolute `out_dir` outside the workdir is allowed with a warning (see Security model) |
| `E013` | A `checkpoint = true` rule lacks `checkpoint_manifest`. Emitted at warning severity — `checkpoint = true` predates the manifest field, so legacy workflows keep validating (it appears in `--json` warnings, not errors) |
| `E014` | A checkpoint rule is parameterized by `{sample}`/`{group}`/`{pair_id}` (not allowed) |
| `E015` | Re-entry declares a `pair_id` with conflicting content |
| `E016` | An environment field contains a shell-unsafe character — the spec would not render as safe argv; the same code also labels a re-entry `pair_id` colliding with an existing instance name (see Checkpoint re-entry) |
| `E017` | Unknown key in a rule — usually a foreign workflow dialect (e.g. `foreach`, `inputs = {...}`). A hard parse error; the message names the offending keys and points at the workflow format reference. The known `container` slip inside an environment table gets a contextual hint: a container image is declared as `environment = { docker = "image:tag" }` or `environment = { singularity = "docker://image:tag" }` |
| `E018` | A `when` condition uses an unrecognized bare identifier (e.g. `params_mode == 1`) — the evaluator fails closed on it (since issue #1717 the condition evaluates false and the rule does not run, instead of treating the atom as true). Reference config keys as `config.key` (or the braced `{config.key}` / `{wildcard.key}` form as a comparison operand on either side, inside `len(...)`, or as a whole truthiness term — accepted since issue #1717), or use a quoted literal, a `{...}` placeholder, or a built-in function. `run`/`dry-run` fail at plan time under the "workflow has invalid when conditions" header |
| `E019` | A rule's declared environment spec file (local `conda`/`mamba` YAML, or `pixi` manifest) does not exist, or a supported conda YAML declares no dependencies, for a candidate in contention for selection (issue #1649: the first host-usable candidate, or every eligible candidate when none is usable; an excluded or unused fallback is not reported). `validate` and `plan`/dry-run preflight it the same way they existence-check static inputs; `run` fails before executing anything |
| `E020` | A `[wildcard_constraints]` entry is not a valid regex (e.g. the impossible range `[z-a]+`). Parse rejects such entries for TOML-loaded configs, so this diagnostic is defense-in-depth for programmatically constructed configs — it runs the SAME shared compilation helper the plan-time fan-out and runtime projection use, making the validate-time error byte-identical to the run-time one |
| `E021` | A rule's input/output pattern uses Snakemake-style inline wildcard constraint syntax (e.g. `{sample:[A-Z]+}`). The engine's wildcard grammar is `{name}` only — a `:`-carrying brace group is never parsed as a wildcard, so it stays literal brace text and the tool fails on a path that looks valid. Constraints belong in `[wildcard_constraints]` |
| `E022` | A rule has no runnable command: `shell` is missing, empty, or whitespace-only and no non-empty `script` is declared. `E002` sees `shell = ""` as a present field, and the engine then skips the rule at run time ("no shell or script defined") — this code makes that state a hard validation error. Rules driven by `transform` are exempt (their command lives in `transform.map`/`transform.combine`). The classic trigger is an imported Nextflow process whose `script:` block was not captured |
| `E023` | A fan-out domain is statically degenerate, so the workflow would plan zero instances or plan literal placeholders while reporting success. Covers: a `[[rules.scatter]]` with an empty value domain (`values = []`, no `values_from`, or a `values_from` that resolves to an empty list) or an empty `variable`; a `transform` rule with an empty/missing `split.by`, no split source at all, a `split.values_from` that resolves to an empty list, or a `split.n` that is zero, negative, non-integer, or above the 100,000-instance expansion cap. An unresolvable `config.<key>` reference is left to expansion (a CLI `--arg` override or parent include may supply it); a `sample_pattern`/`split.glob` that matches zero files is a data-dependent plan-time error, not E023. The same inputs also hard-fail `run`/`dry-run` at expansion time |
| `E024` | A rule references an engine-reserved placeholder that can never be substituted on the surface where it appears. Covered: `{log}`/`{log[0]}` without `log =`; `{log[N]}` with N > 0 (the renderer substitutes only `{log}`/`{log[0]}`, even when `log =` is declared); `{memory}` without `memory`/`[rules.resources] memory`/`[defaults] memory`; `{chunks}` outside a transform combine shell; and a `{values.<name>}` reference no source can supply — no declared `[[values]]` table, pair/group metadata column or `sample`/`group`, `input_groups` key, or discovered `output_pattern` wildcard on a real consumer (the namespaced form resolves those from the rule's fan-out combo). A scatter variable binds only the bare `{variable}` form (the scatter pass is wildcard-only), so `{values.<scatter_variable>}` is E024; `envvars` values, string parameter values, and the `benchmark` path likewise never receive the values-namespace expansion, so `{values.<name>}` there is E024 even for a declared table or bound combo name. A bare `{name}` with no declared table may instead be a legitimate shell brace program (e.g. `awk '{print $1}'`) and stays literal; `validate --as-include` skips only the parent-dependent values-namespace sub-class (a fragment may reference a binding declared by the host workflow); the non-expanded-surface variant still fails in a fragment, since no host declaration can bind it. The scan mirrors the surfaces the execution-time gate actually inspects — shell, script path, lifecycle hooks, `log`/`benchmark`, transform map and combine shells — plus `envvars` values, string parameters interpolated through `{params.<key>}`, input patterns interpolated by `{input}`/`{input[i]}`/`{input.<key>}`, and output paths, where a reserved token is never rendered (a declaration cannot fix those). `when` conditions are never flagged, and an input pattern is flagged only when a rendered command interpolates it. A fan-out wildcard named like a reserved token (scatter variable, `[[sample_groups]]` metadata column, `[[pairs]]` key, `[[values]]` table, sample/pairs-pattern capture) binds it during expansion and suppresses E024 — but only when EVERY combo the rule fans out over binds it: a metadata column declared on just some `[[sample_groups]]` or `[[pairs]]` entries is not exempt for the instances that lack it (the exemption follows the combos that actually materialize, including a per-rule `when` filter). `validate`/`lint` report E024 as an error; `run`/`dry-run` apply the same detector as a plan-time gate before building the DAG (their merged config includes profile defaults, which `validate` — like E005 for profile-supplied config keys — cannot see). The documented `strict_placeholders` escape hatch still wins at execution: with `[engine] strict_placeholders = false` (or `OXO_FLOW_STRICT_PLACEHOLDERS=0`) the plan-time gate downgrades to a warning and the executor's gate is warn-only — except for a bare engine-reserved token in an output path (`{log}`, `{memory}`, `{chunks}`, `{threads}`, `{effective_threads}`, `{effective_memory_mb}`, `{input}`, `{output}`), which the unconditional output-path gate rejects, so the plan-time gate fails closed on it regardless of the switch |
| `E025` | A rule's declared `script` file does not exist (resolved relative to the workflow directory; `{config.*}` is expanded first). The candidate is the file the executor runs — the bare first token, or the script argument of an interpreter-led declaration (`python scripts/x.py`, `bash scripts/x.sh`, `/usr/bin/env python scripts/x.py`, including path-qualified and version-suffixed interpreter names such as `/usr/bin/python3` and `python3.11`); separate-value flags (including Julia and Ruby options) are consumed with their values, plain `R`'s `--file=FILE`/`-f FILE` names the script itself (`Rscript` supports neither form; `Rscript --file FILE` treats `FILE` as the positional script), inline-code/module forms (`bash -c`/`-lc`, `python -c`/`-Bc`/`-m`, `perl -e`/`-ne`) have no script file, and a path-qualified first token sharing an interpreter basename (`scripts/R`, `scripts/env`) is a bare script path unless its path looks like an interpreter location (a `bin`/`shims` component or an `/opt` path). At run time that same script argument is anchored to the workflow directory while the interpreter prefix and arguments stay intact. A shell-expanded token (`$PWD/…`, `~/…`, `$VAR`, backticks, an unquoted wildcard), a form with no identifiable script file (`python -m module`), and a `scratch = true` rule's relative script (anchored to the run workdir, unknown at plan time) are skipped, never hard-failed; a shell-quoted or escaped literal path (including spaces and parentheses) is resolved as one word and checked like any static path (`$`, backticks, and `{...}` placeholders stay dynamic even inside quotes); a `when` gate mentioning a wildcard is not treated as statically skipped (per-instance verdict), matching lint W045. A missing static script fails the rule deterministically at execution, so `validate` reports a hard error (the severity E019 uses for a missing pixi manifest); `lint` mirrors it as warning `W045`, and `--as-include` skips the check like E019/W020. `test --deep` leaves script existence to D001 (which also scans `shell` interpreter invocations and resolves `script =` against the workflow directory, like the executor), so its composed validation step skips E025 |
| `E026` | An environment backend specification is ambiguous or invalid (issue #1605). Raised when a rule's effective environment (or an `env_groups` / `[defaults]` / `[[references]]` environment), declares more than one runnable backend without a non-empty `prefer = [...]` priority order (the engine must not silently pick one by source order), when `prefer` contains an unknown or duplicate backend name, when `prefer` names no backend the spec declares (and not `system`), when `modules` is combined with another backend, or when the operator preference (`OXO_FLOW_ENV_PREFER` / `[cluster] environment_prefer`) excludes every backend a rule/reference declares. Fix by declaring a single backend or an explicit order such as `prefer = ["pixi", "conda"]` (the first candidate usable on the host wins; fallback is opt-in). `run`/`dry-run`/`cluster submit` and lock generation/`run --locked` apply the same checks as a plan-time gate before building the DAG or scripts; `env list <workflow>` applies the same static/operator E026 gate and fails closed in both text and `--json` modes instead of reporting a selected backend, and the resolver fails closed with the same diagnostic at every entry point for these configuration errors |
| `E027` | An `[ai]` numeric setting is outside the allowed range (issues #1702, #1703). `[ai] max_retries` must be an integer between 0 and 100 — a negative value used to wrap to an enormous unsigned round budget and a larger value is rejected rather than silently clamped; `[ai] temperature` must be a finite number between 0 and 2, so `nan`, `inf`, and out-of-range values are rejected at the configuration boundary instead of reaching a provider request. The check runs when the workflow is parsed (before the command's own checks), so `run`, `dry-run`, `validate`, `lint`, and every other command that loads the workflow fail with the same message; the CLI `--ai-max-retries` flags are likewise rejected outside 0-100 by argument parsing. The agent loop clamps a resolved budget of `0` to one round so the first provider call still happens |

### Metadata contract findings (`META-*`)

Emitted by `validate`, `lint` and `dry-run` (and enforced by `run`) when a workflow
has a per-sample metadata table or declares a
`[workflow.metadata_schema]` contract. They are stable,
row-level, sorted by `(code, row, column, id)`, and exposed in the
`metadata` array of the `--json` documents. Errors fail validation (and
`lint`, exit 1, counted in `error_count`/`passed`); warnings do not. `META-001`–`META-008` and `META-012` are errors only when the
workflow declares `[workflow.metadata_schema]` — without it the table stays
free-form and they are warnings (the schema-dependent `META-001`,
`META-002`, `META-004`–`META-007`, and `META-012` cannot fire at all
without a schema). See the
[metadata contract reference](./workflow-format.md#metadata-contract-workflowmetadata_schema)
for the field semantics.

| Code | Meaning |
|---|---|
| `META-001` | A required column is missing from the metadata table header/rows |
| `META-002` | A required column has no value in a row (`row` is the 1-based data row) |
| `META-003` | Duplicate metadata id — the later row is reported and the first occurrence's row is named |
| `META-004` | Duplicate value in a column declared `unique` |
| `META-005` | Value outside the column's declared `enum` |
| `META-006` | Value does not match the column's declared `regex` (or the regex declaration itself is invalid) |
| `META-007` | Value is not a valid declared `type` (`integer` / `float` / `boolean`) |
| `META-008` | Pair conflict: `experiment == control`, or a duplicate `pair_id` |
| `META-009` | A pair's experiment/control sample has no metadata row — severity follows `coverage` (`off` / `warn` / `error`) |
| `META-010` | A `[[sample_groups]]` member has no metadata row — severity follows `coverage` |
| `META-011` | A metadata row id is outside every sample group and pair domain (pair ids/experiments/controls count as domain ids) — severity follows `coverage` |
| `META-012` | A column is not declared and `allow_extra_columns = false` |

### Lint warnings (`lint`)

| Code | Meaning |
|---|---|
| `W001`/`W002` | Workflow missing `description` / `author` |
| `W003` | Rule missing a description |
| `W004` | *(info)* Rule has a shell command but no `log` file specified — stdout/stderr are still captured into job records |
| `W005` | Rule uses >8 threads with no `memory` |
| `W006` | *(info)* Rule name uses hyphens — suggests snake_case (underscores) |
| `W007` | *(info)* Leaf rule (no dependents) that could be marked `target = true` |
| `W008` | *(info)* Rule declares no environment — runs in the bare system shell |
| `W009` | Rule uses >32 threads but has no `memory` — high-thread jobs typically need significant memory |
| `W010` | Rule has `checkpoint = true` but no output files |
| `W012` | Rule has `retries` but no `retry_delay` (retries execute immediately) |
| `W013` | *(info)* Rule has an `on_failure` hook but no `retries` — the hook runs on first failure |
| `W014` | `depends_on` references an unknown rule |
| `W015` | Rule `extends` an unknown base rule — `validate` reports the same condition as `E008` |
| `W016` | Conda/pixi spec is not a lockfile — builds may not be reproducible |
| `W017` | Input path is absolute |
| `W018` | Input path references a home directory |
| `W019` | Rule executes a command but declares no outputs |
| `W020`/`W021`/`W022` | A missing relative input file (`W020`), or a `pre_exec`/`on_success`/`on_failure` hook containing a dangerous pattern. A directory input (trailing `/`, trailing `/.`, extensionless path, a path whose last component has an unknown file extension, or declared `{ path, pattern }`) is not missing when any upstream rule declares an output under it; the consuming rule's own write-back outputs do not count unless an upstream rule also declares that shared path. A patterned directory with no matching entry reports `input directory '<path>' (pattern '<filter>') is missing or has no matching entry` rather than claiming a file is absent; a missing plain directory-shaped input (trailing `/`, trailing `/.`, extensionless, or unknown extension) likewise uses `input directory '<path>' does not exist` wording, and `run`/`dry-run` missing-source refusals use the same directory wording for unfiltered `Dir`, `Dir`-on-file, and plain directory shapes. `W021` also labels a `script` that references another rule's output without an ordering edge (`depends_on`) |
| `W023` | Shell command uses flagged idioms (`$()`, backticks, `rm -rf`, `chmod 777`, `eval`, curl-pipe-shell) — aggregated one diagnostic per command; common in bioinformatics scripts, verify intentional |
| `W024` | A wildcard has no declared source — it will stay literal at run time. Shell `${VAR}` parameter expansion is not a wildcard (the shell surface uses the execution-time gate's shell-aware scan; path surfaces keep the plain scan). Also surfaced by `validate` (as a warning, exit 0), so the first gate in the validate → dry-run → run path is not silent about it |
| `W025` | Legacy `threads =`/`memory =` keys under the rule body (use `resources.`) |
| `W027` | A `when` condition references a wildcard nothing can bind — evaluates false |
| `W028` | Docker image is not fully qualified (resolves against docker.io) |
| `W029` | `len(config.x)` compared against a non-numeric value (lint-only: the comparison evaluates false and the rule is pruned — it does not abort the run) |
| `W030` | Malformed `regex_extract` in a `when` condition — `run`/`dry-run` fail at plan time under the "workflow has invalid when conditions" header |
| `W031` | Producer is when-gated but its consumer expands the output unconditionally |
| `W032` | A config key looks like a secret but is not declared `sensitive` |
| `W033` | Two rules write the same output path (differently-named wildcards over one template count too) — second writer silently overwrites the first |
| `W034` | An `{input[N]}`/`{output[N]}` index is out of range, or a named `{input.key}`/`{output.key}` is not declared — renders as literal brace text and the tool fails on a path that looks valid |
| `W035` | A command reads a shell glob (e.g. `cat stats/*.count.txt`) while the rule declares no inputs — globs are expanded by the shell at run time and create no DAG dependency, so the rule may run before the files it reads exist |
| `W036` | A rule declares `input_function`, but the engine performs no dynamic input resolution — the field is parsed and round-tripped yet never called, so the input list stays exactly as declared (the declared function name does not fill it at run time) |
| `W037` | A `resource_hint` sets `runtime` or `io_bound` — both are parsed but consumed by nothing; the scheduler only uses `input_size` and `memory_scale` today |
| `W038` | A rule sets `format_hint` — parsed but consumed by nothing; the engine performs no format-specific I/O today. `pipe` is NOT flagged (since #997 it selects `staging_mode = "stream_fifo"`) |
| `W039` | A dotted `{namespace.key}` placeholder uses an unrecognized namespace (e.g. `{metadata.batch}` instead of `{meta.batch}`) — the token is never substituted and the tool receives literal brace text |
| `W040` | A rule has no runnable command — `shell` is missing or empty/whitespace-only and no non-empty `script` is declared; the engine skips the rule at run time. The lint mirror of `E022`; `transform` rules are exempt |
| `W041` | A rule references the sample domain (`{sample}`, `{group}`, `{meta.<column>}`, `{wildcard.sample}`, `{wildcard.group}`) with no binding source — the rule runs once and the token stays unbound (the execution-time gate rejects it). Bind the domain in `input`/`output` (a uniquely-keying `{meta.*}` OUTPUT reference or a one-row constant table also binds), declare the source (`sample_pattern`/`pairs_pattern` declarations count without data), or use `singleton = true` to silence the lint diagnosis for an intentional one-instance `{meta.*}` read (the runtime gate still requires a resolvable value). `{sample}`/`{group}` stay flagged even for a singleton |
| `W042` | *(emitted by `validate`; `lint` does not raise it)* An empty `[[sample_groups]]` `samples` list. Downgraded from E023 (issue #1153 review): the cohort may be supplied at run time with `--samples @sheet.tsv`, so `validate` warns while `run`/`dry-run` still fail closed when no domain binds. Fix by listing samples, removing the group, or supplying the cohort at run time |
| `W043` | *(emitted by `lint`)* A rule selects an `[env_groups.<g>]` that is empty — `resolve_environment` returns the empty group (it still wins over the rule's inline `environment` and `[defaults] environment` per issue #1210), so the rule silently runs in `system` while the group name reads as if it isolated an environment. Fix by populating the group with a backend (conda/mamba/pixi/docker/singularity/venv/modules) or removing `env_group` from the rule |
| `W044` | *(info; emitted by `lint`)* A rule declares `resources.gpu` or `resources.gpu_spec.count > 0`. GPU is not a local scheduling constraint by default — the local executor treats the declaration as metadata, does not gate dispatch on it, and does not serialize GPU rules (the local executor also warns at rule start). Advisory only, so `lint --strict` does not fail cluster-targeted workflows. Local enforcement is opt-in: `--max-gpus N` / `OXO_FLOW_MAX_GPUS=N` enables a capacity-level pool (demand `max(gpu, gpu_spec.count)`, reservation `min(demand, N)`; an explicit `--max-gpus 0` overrides the env), or declare a `[resource_groups.<pool>]` pool and consume it through `resources.groups`. Cluster mapping is per backend: SLURM/PBS/SGE prefer `gpu_spec` when present (falling back to `resources.gpu`); LSF reads `resources.gpu` only (a `gpu_spec`-only rule warns and renders no directive); Kubernetes/AWS Batch prefer `resources.gpu` (falling back to `gpu_spec.count`); GCP Batch and Tencent Batch do not map GPU |
| `W045` | *(emitted by `lint`)* A rule's declared `script` file does not exist — the rule fails deterministically at execution. The lint mirror of `E025` (same shared resolver, same `{config.*}` expansion, same dynamic/`scratch` skips); `validate` reports the same condition as the hard error |
| `W046` | *(emitted by `validate` and Web `POST /api/pipelines/validate` in `warnings[]`, by `lint` when given the workflow directory, by `dry-run` as stderr `Output symlink warnings:` + JSON `output_symlink_warnings[]`, and as a runtime warning at local rule completion/reuse and cluster plan reuse/settle/adoption)* A concrete declared output path that already exists under the workflow/workdir base is a symlink whose target is absolute or contains `..` (and whose path is lexically contained — absolute/`..` output paths are never inspected for W046 and are left to the format diagnostics: `lint` reports W017 for absolute outputs and E009 for `..` outputs; `validate` reports E009 for `..` but does not surface W017; `dry-run` emits neither; intermediate symlinks are not traversed). Local CLI/Slurm verification follows the link only when the target exists — a dangling target fails as a missing declared output — but transferred result trees (bundle extraction, `oxo-flow pull`, Web remote cluster pulls) reject absolute/`..` symlink targets and fail the whole extraction, and Web file serving / directory zip downloads never follow symlinks. Relative in-tree targets without `..` pass archive extraction verbatim but are still not served or downloaded by the Web API. Preflight surfaces skip wildcard/`output_pattern` templates (for example `results/{sample}.bam`) and `scratch = true` rules; a fresh run's runtime-created symlink cannot be known before the rule executes, so the extraction/serving boundary reports it with the offending member, target, policy, and remediation (`415 NOT_REGULAR_FILE` on the Web files API). Repair by writing the declared output as a regular file (copy or reflink the target), or — if only archive transfer matters — a relative in-tree symlink with no `..` component. See [Symlink outputs policy](../how-to/run-on-cluster.md#symlink-outputs-policy) |
| `W047` | *(warning from wildcard / runtime `output_pattern` expansion; surfaced as structured `plan_warnings` by `dry-run`/`run`, not a `lint`/`validate` diagnostic. The core tracing line may also be printed once by any command that expands wildcards — `validate`, `lint`, `touch`, `dry-run --samples`, etc. — with repeated expansions deduplicated and each expansion capped at 100 distinct warnings)* A per-instance `when` condition (`wildcard.<key>` or `{meta.<column>}`) was dropped because it references a runtime file atom that cannot be decided yet — typically `file_exists('results/reference/.long_contig.flag')` whose flag a producer rule writes during the run, or a runtime reader (`wc_lines`/`reads_count`/`file_size`/`regex_extract`/`json_value`) over a stale pending output (including a wildcarded producer output). The warning names the rule, `wildcard.*` context and `meta.*` context (both kept distinct for deduplication), authored condition, expanded concrete path(s), and any rule declaring a matching output (`produced_by`). Pending outputs and `produced_by` match CONCRETE instantiated instance outputs expanded over the domain values (sample groups, pairs, `[[values]]`, scatter), never raw templates: `out/{sample}.txt` with only `S1` produces `out/S1.txt`, so `out/summary.txt` is neither pending nor attributed to the producer. A missing target under `!file_exists(...)` is already satisfied by its absence and is never offered for pre-creation; by contrast a stale pending output read under `!` (for example `!(wc_lines('counts.txt') > 100)`) is reported with pending-output wording explaining that a producer regenerates it during the run — no pre-create/`touch` remediation is offered for pending outputs. Workaround for ordinary missing targets: pre-create the positive file before planning, arrange inputs so it exists, or replace the runtime file term with plan-time values (`config.*`, `wildcard.*`, `{meta.*}`). A runtime `output_pattern` consumer dropped during mid-run instantiation emits the same warning with runtime-phase wording (`during runtime output_pattern instantiation`), and `run --json` carries it. A flag produced during the run cannot re-admit a dropped instance; without the warning the complementary twin may skip at runtime and leave no output. Rule-level pending detection uses concrete instance outputs too. A non-wildcard rule-level `when` is not filtered from the plan and never emits W047. Present on stderr and in the additive `plan_warnings` JSON key (`dry-run --json`, `run --json`) |
| `W048` | Malformed `json_value` in a `when` condition (not two arguments, an empty field, a field with a leading `/`, or a `~` that is not `~0` or `~1`) — `run`/`dry-run` fail at plan time under the "workflow has invalid when conditions" header |

Schema-check codes (`S001`–`S007`) come from the raw-file schema pass,
reachable through `oxo-flow lint` (not `validate`, which reports only
parse-level errors): `S001` invalid TOML syntax, `S002` missing
`[workflow]`, `S003` missing workflow name, `S004` malformed `[[rules]]`,
`S005` a rule entry that is not a table, and `S006` an unknown top-level
section (checked against the parser's own E017 whitelist — the documented
sections are never flagged; since the parsed config cannot retain unknown
keys, `S006` is the one schema code users can actually trigger). `S007` warns when `[workflow].format_version` is present but
unrecognized, and `S008` is the secret-scanning warning: a token-shaped
pattern in the raw file ([security](security.md)); like the whole S-series,
it reaches users only through the lint pass.

The full, current list with suggestions is best read from the commands:
`oxo-flow lint --json` prints every code with its message and suggestion
(see [lint](../commands/lint.md)). AI-generated drafts that fail a gate
have their errors fed back to the model for correction
([AI CLI](../commands/ai.md)); deterministic repairs for purely mechanical
classes run first, before any model round is spent.

### Deep check findings (`D001`–`D006`)

Emitted by `oxo-flow test --deep` (not by `validate` or `lint`). Each code's
check and rationale are documented in the
[test command reference](../commands/test.md#check-categories); `D001` is
the only error-severity deep check, the rest are warnings.

| Code | Severity | Check |
|---|---|---|
| [`D001`](../commands/test.md#check-categories) | error | Script file exists (`script =` first token, plain interpreter invocations like `Rscript scripts/x.R`, explicit-path commands) |
| [`D002`](../commands/test.md#check-categories) | warning | Environment definition exists (conda/mamba YAML, venv directory, `venv_requirements`, `pixi.toml`) |
| [`D003`](../commands/test.md#check-categories) | warning | System-backend binaries are in `PATH` |
| [`D004`](../commands/test.md#check-categories) | warning | Reference data exists (path-like `[config]` values used in commands, `reference_dir`-derived tool indexes, `[[references]]` outputs) |
| [`D005`](../commands/test.md#check-categories) | warning | Biological header contract matches `[rules.types]` annotations |
| [`D006`](../commands/test.md#check-categories) | warning | A `[[reference_db]]` entry's declared `checksum` matches the reference file on disk |

### Scientific preflight advisories (`SCI-*`)

The `SCI-*` scientific-preflight catalog is enumerated by
`oxo-flow diagnostics list scientific`. Its advisory subset
(`ADVISORY_SCI_CODES`) is never blocking and never fed to the AI
correction loop: the operational concurrency/hardware advisories plus the
data-inspecting checks below, which read bounded local evidence and report
"unknown" (no finding) when it is absent or malformed.

- **`SCI-REF-NAMING`** — a reference FASTA `.fai` and a BAM `@SQ` / VCF
  `##contig` name used by the same rule disagree on canonical chromosome
  spelling (`chr1` vs `1`, `chrM` vs `MT`), compared per canonical
  chromosome (a shared spelling aligns that contig; alt/decoy names are
  ignored).
- **`SCI-BAM-M5`** — a BAM header `@SQ M5` checksum disagrees with the MD5
  of the declared reference FASTA contig (uppercase bases after removing
  every byte outside printable ASCII, `0x21`–`0x7E` — the SAM/htslib
  `samtools dict` convention), compared case-insensitively. Only contigs
  with a well-formed `M5` tag and a readable reference `.fa` + `.fai` are
  compared, and the index offset passes a cheap ownership heuristic (non-zero
  and preceded by a newline — this rejects a mid-line stale offset but is not
  proof the offset starts a record);
  reference scanning is capped at 256 MiB of bytes (bases plus line
  wrapping) and 8 million lines per contig, 512 MiB per analysis, 64 contigs
  per pair, and 1 MiB per buffered line — everything past those caps is
  unknown.
- **`SCI-COUNTS-INT`** — a single-cell `.mtx`/`.mtx.gz` matrix declares
  real values and a bounded sample (the first 512 values within 1 MiB)
  contains a non-integral entry (likely a log-normalized matrix fed to a
  count-expecting tool). `.h5ad`/HDF5 is deferred (no pure-Rust reader).
- **`SCI-DB-LOAD`** — a STAR genome index or Kraken2 database directory is
  larger on disk than the rule's declared memory; the tool may load or
  memory-map it, so the finding is advisory.

Cohort size and replication are **not** automated (`SCI-REPLICATES` is
documentation-only by the issue #1471 scoping decision): one sample per
group is often a deliberate exploratory or pilot design, and replication
adequacy depends on the assay and the question — check it as the author.
`SCI-DESEQ2-MIN-REPLICATES` covers only the narrow differential-expression
configuration where fewer than three replicates makes dispersion estimation
unreliable.

### Benchmark terms

- **pass@1 / pass@k** — the probability that a single generation (or at
  least one of k attempts) passes the judge. Used in
  [AI evaluation](./ai-eval.md) and `eval/frontier/`.
- **fidelity** — a deterministic check that the tools an intent names
  actually appear in the generated pipeline. Gates alone cannot see a
  "wrong but valid" pipeline.
- **method guard** — the frontier benchmark's optional per-intent
  `forbids` check (intent v2): a declared tool/method that is known wrong
  for the assay (for example `bwa` for bisulfite alignment) fails the
  cell. It is a narrow, text-presence guard for audit-identified wrong
  methods, not a scientific judge.
- **judge layers** — the frontier benchmark reports success cumulatively:
  (a) gates only, (b) gates + fidelity, (c) gates + fidelity + method
  guard. Layer (c) is the primary outcome for intent set v2 and none of
  the layers certifies scientific or execution correctness.
- **seed** — one repeat of the same intent under identical settings;
  multiple seeds measure sampling variance instead of quoting a single
  lucky/unlucky run.

## See Also

- [Workflow Format Reference](./workflow-format.md) — complete TOML specification
- [DAG Engine](./dag-engine.md) — how dependencies are resolved
- [Wildcards Reference](./wildcards.md) — pattern expansion details

---
