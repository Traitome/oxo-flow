# `oxo-flow cluster`

Manage cluster job submission and monitoring.

> **Everyday path:** `run --profile <NAME>` submits to a scheduler and
> tracks jobs to completion when the profile carries a `[cluster]` block —
> see [Cluster submission](#cluster-submission-run-profile). The commands
> below remain the manual escape hatch: inspect scripts before submitting,
> or cancel/collect jobs after an interrupted run.

---

## Usage

```
oxo-flow cluster <COMMAND>
```

---

## Actions

| Action | Description |
|---|---|
| `submit` | Generate scheduler job scripts for a workflow — it **never submits**; hand the scripts (or the `submit.sh` wrapper) to the scheduler yourself |
| `status` | Show submitted cluster jobs — per rule instance when a `run --profile` directory exists, raw scheduler view with `--all` |
| `cancel` | Cancel submitted cluster jobs |
| `logs` | Fetch a job's logs — engine-captured output first, then the accounting store, then the scheduler's controller record |

---

## Arguments

| Argument | Description |
|---|---|
| `<WORKFLOW>` | Path to the `.oxoflow` workflow file (for `submit`) |
| `[JOB_IDS]...` | Cluster job IDs from a submit/run output — for `status`: omitted, the command lists your queued jobs; given, it answers exactly those ids. Required for `cancel` |
| `<JOB_ID>` | Job ID (for `logs`) |

---

## Options

Every action accepts `--backend` / `-b`:

| Option | Short | Default | Description |
|---|---|---|---|
| `--backend` | `-b` | `$OXO_FLOW_CLUSTER_BACKEND`, then `slurm` | Cluster backend (`slurm`, `pbs`, `sge`, `lsf`, `kubernetes`/`k8s`, `aws-batch`, `gcp-batch`, `tencent-batch`) — on a SLURM site you never need to type it |

An **explicit** value is always validated — `-b slrm` fails with
`unknown cluster backend 'slrm' — expected slurm, pbs, sge, lsf, kubernetes (k8s), aws-batch, gcp-batch, or tencent-batch (Tencent Cloud BatchCompute)` rather
than silently querying SLURM. The default applies only when the flag is
omitted entirely. On a non-SLURM site set the default once in your shell
profile:

```bash
export OXO_FLOW_CLUSTER_BACKEND=pbs   # or sge / lsf / kubernetes / aws-batch / gcp-batch / tencent-batch
```

---

## Options (Submit)

| Option | Short | Default | Description |
|---|---|---|---|
| `--queue` | `-q` | — | Partition / queue name |
| `--account` | `-a` | — | Account / project name |
| `--walltime` | — | — | Wall-time limit for every job (`24h`, `2d`, or `24:00:00`) |
| `--extra-arg` | — | — | Extra scheduler argument, passed through verbatim (repeatable) |
| `--singularity-sif` | — | — | Map a workflow singularity pull URI to an absolute pre-staged SIF path shared with compute nodes: `URI=PATH` (repeatable; overrides `[cluster.singularity_sifs]` for the same URI) |
| `--output` | `-o` | `cluster_scripts` | Directory for generated scripts |
| `--target` | `-t` | — | Target rule(s) to execute |
| `--module` | — | — | Run one include module plus the producers of its declared inputs (repeatable; unions with `--target`). Module names are the include's `name` field or its file stem |
| `--with-dependencies` | — | — | Also write a `submit.sh` wrapper that chains job IDs on SLURM/PBS/SGE/LSF; on cloud backends the generated wrapper does not wire job dependencies and submits all jobs immediately (in plan order) without dependency links. The wrapper is generated, never run |
| `--dry-run` | — | — | Same script generation without `submit.sh` (even with `--with-dependencies`); dependency plans lead with how to generate `submit.sh` or use `run --profile` |

Neither mode of `cluster submit` submits anything: the default writes the
per-rule scripts plus (with `--with-dependencies`) a `submit.sh` wrapper that
you run yourself; `--dry-run` writes only the per-rule scripts and omits the
wrapper. Use `run --profile <NAME>` with a `[cluster]` profile for a run
that actually submits and tracks jobs.

When the plan has rule dependency edges and `submit.sh` is omitted (no
`--with-dependencies`, or any `--dry-run`), the summary does not present the
flat scheduler glob as an unqualified next step: it warns that the manual
command ignores dependency ordering and points at `--with-dependencies`
(SLURM/PBS/SGE/LSF) or `run --profile` (cloud backends, whose generated
`submit.sh` does not wire job dependencies). Flat/single-rule plans keep the
plain `Submit with:` hint.

One script is written per **rule instance**: wildcards expand first, so a
scatter rule over three samples yields three scripts whose names match the
instances `dry-run` plans.

A rule's own `time_limit` beats `--walltime`. `--extra-arg` values are
emitted as scheduler directives verbatim — a typo reaches the scheduler as
written. They are validated first: each entry must be non-empty, contain no
control characters or newlines, and start with `-` (internal spaces are
allowed). `--queue` and `--account` must be single tokens without control
characters, whitespace, or commas, and must not start with `-`.

---

## Examples

### Submit to SLURM

```bash
oxo-flow cluster submit pipeline.oxoflow -b slurm -q work
```

### Submit to PBS/Torque

```bash
oxo-flow cluster submit pipeline.oxoflow -b pbs -q batch
```

### Submit to SGE (Sun Grid Engine)

```bash
oxo-flow cluster submit pipeline.oxoflow -b sge -q all.q
```

### Submit to LSF

```bash
oxo-flow cluster submit pipeline.oxoflow -b lsf -q normal
```

### Submit with queue and account

```bash
oxo-flow cluster submit pipeline.oxoflow -b slurm -q work -a lab-account
```

### Submit with environment support

```bash
# If your workflow uses conda environments, the generated scripts
# will automatically include conda activation commands
oxo-flow cluster submit pipeline.oxoflow -b slurm -q compute
```

### Submit with a wall-time limit and site-specific flags

```bash
oxo-flow cluster submit pipeline.oxoflow -b slurm -q compute \
  --walltime 24h --extra-arg --exclusive --extra-arg --constraint=haswell
```

### Submit with job dependencies

```bash
# Generate scripts with automatic dependency chain setup
# Creates a submit.sh wrapper script that handles job submission order
oxo-flow cluster submit pipeline.oxoflow -b slurm -q compute --with-dependencies

# Submit the generated wrapper script
bash cluster_scripts/submit.sh
```

The wrapper submits through an `oxo_submit` helper that captures the bare
scheduler job id — `sbatch --parsable` on SLURM, sentence parsing on SGE and
LSF — before chaining it into the next job's dependency flag. Dependencies
are wired per instance, so sample 2's `stats` waits on sample 2's `align`
rather than on every sample's.

### Submit specific target rules

```bash
# Only generate scripts for specific rules and their dependencies
oxo-flow cluster submit pipeline.oxoflow -b slurm -q compute -t align -t call_variants
```

### Dry run mode

```bash
# Write the scripts without submitting anything
oxo-flow cluster submit pipeline.oxoflow -b slurm -q compute --dry-run
```

`--dry-run` still writes every script/manifest to the output directory — it prints
`(dry-run) generating … job scripts … nothing is submitted` and ends with the
submission line to review, e.g. `sbatch --parsable cluster_scripts/*.sh` for HPC
schedulers (`.sh` scripts for SLURM/PBS/SGE/LSF; `.json` job manifests for
Kubernetes, AWS Batch, GCP Batch, and Tencent Batch). For a plan with rule
dependency edges, `--dry-run` still omits `submit.sh` (even when
`--with-dependencies` is passed), leads with how to generate it — re-run
without `--dry-run` and with `--with-dependencies`, then
`bash cluster_scripts/submit.sh` (or, when the flag was already passed, keep
it on the real run) — and only offers the flat command as
`Manual submit (ignores dependencies):`. On cloud backends it instead
recommends `run --profile` for dependency-ordered execution and notes that
the generated `submit.sh` does not wire job dependencies. Flat plans print
the plain submission line unchanged. Both a real submit and `--dry-run`
refuse the cluster-only directives (`checkpoint = true`, `localrule = true`,
`scratch = true`) at plan time with the shared gate message, before creating
the output directory (or `logs/`) or writing any script (issue #1659); see
[Cluster submission](#cluster-submission-run-profile). Static `when`-false
rules are pruned from the rendered set (like `run --profile` and `dry-run
--profile` skip them), and deferred `output_pattern` consumer templates
whose producer is in the submission set are checked conservatively by
template name.

### Check job status

In a workflow directory that has run through `run --profile <cluster>`,
`status` reads the newest run directory (`.oxo-flow/runs/latest`, or
`--run-dir <DIR>`), maps every scheduler id back to its rule instance
through `jobs/<instance>/job.id`, overlays the live scheduler state when the
scheduler answers, and prints one row per instance plus per-state counts:

```bash
$ oxo-flow cluster status
Cluster: run .oxo-flow/runs/latest
  completed 12   running 3    pending 47      failed 1
  instance            job      state    elapsed    exit
  align_all_9c4e12  1400_1   running  2:24:11    -
  count_all_6a7d30  1400_2   running  0:12:02    -
  merge_1218          1401_1   pending  -          -
```

`--json` emits the same document (`run_dir`, `counts`, `instances[]`). The
human table is capped at 50 rows; TSV on a pipe and `--json` always carry
every instance. Pass ids or instance names to answer exactly those — they
are resolved through the run directory when one exists. Ids that belong to
another run are not answered in this mode; use `--all` for the raw
scheduler view.

`--all`, or a checkout with no run directory, keeps the raw scheduler view.
With no ids that lists **your** queued jobs — the natural first question
after a plain `cluster submit`. For AWS Batch the view asks `list-jobs`
once per non-terminal status (the API returns only RUNNING jobs without
`--job-status`) on the queue named by `--queue` or the engine's submit
default; for GCP Batch pass `--queue <LOCATION>` because a bare job id is
not resolvable without `--location`. Tencent Batch has no per-user/per-queue
listing: with no ids the command says so instead of printing an empty table,
and `cluster status --queue <ZONE> <JOB_ID>...` answers by id through
`DescribeJobs`. Engine-owned array element handles are not vendor job ids:
a GCP `{job}:{task}` handle is left unanswered by this per-id view (the
driver settles tasks through `gcloud batch tasks list`), and a Tencent
`{job}:{instance}` handle resolves to its base job's verdict.

```bash
$ oxo-flow cluster status --all
Cluster: Executing 'squeue -u alice --noheader -o %i|%T'...
Cluster: 2 queued jobs
  12345: running
  12346: pending
```

Finished jobs are settled from the scheduler's accounting store:

```bash
oxo-flow cluster status --all 12345 12346
```

### Cancel specific jobs

```bash
oxo-flow cluster cancel -b slurm 12345 12346
```

Cloud backends resolve bare ids with `--queue`: the GCP location
(`--queue us-central1`) and the Tencent placement zone (`--queue
ap-shanghai-5`, whose region is derived for `tccli`). AWS Batch needs no
selector. GCP cancellation uses `gcloud batch jobs cancel` (the job record
and its `CANCELLED` state stay queryable; `delete` would erase the record).

`cancel --json` reports the command, the job ids, a success flag, and the
scheduler's output.

### Fetch a job's logs

```bash
oxo-flow cluster logs -b slurm 12345
```

With a run directory present, the argument may be a scheduler id or a
rule-instance name (without one it is a scheduler id). Sources are tried in
order:

1. the engine's captured `<workdir>/logs/<instance>.out/.err` — the path
   every rendered job script declares, including array elements whose
   directive carries `%A_%a` (SLURM) / `%I` (LSF);
2. the scheduler's accounting store (`sacct` / `qstat -x` / `qacct` /
   `bacct`);
3. `scontrol show job <id>` on SLURM, which reads the controller's
   in-memory record after the job leaves the queue.

Because the captured output is tried first, `cluster logs` works on
clusters with accounting storage disabled — a failed `sacct` falls through
instead of ending the command. `--tail N` prints only the last N lines and
`--json` emits `{job_id, instance, source, logs}`.

On a cloud backend that resolves a bare job id by region or location, pass
`--queue` (the GCP location or the Tencent availability zone); AWS reads its
region from the AWS config.

On SLURM clusters **without slurmdbd**, settlement in `oxo-flow run` falls
back to `scontrol show job <id>`, which reads the controller's in-memory
record (state + exit code; no Elapsed/RSS/CPU). SLURM's live queue reports a
pending array in grouped form (`131095_[1-2]`); that row's index range is
matched against the requested element ids (`131095_1`, `131095_2`, …) at
any configured array size, so a still-queued array instance keeps
waiting and is never mistaken for a job that left the queue. A job that has
left both the live queue and every probe for longer than the
blind-settlement window settles as **failed with an unknown exit code** and
a warning naming the rule — the run ends instead of polling forever, and the
operator verifies via the rule's output files.

---

## Output

### Basic Output

```
oxo-flow v0.39.0 — Rust-native bioinformatics pipeline engine
Cluster: Generating slurm job scripts for 5 rule instances
  ✓ cluster_scripts/fastqc.sh
  ✓ cluster_scripts/trim_reads.sh
  ✓ cluster_scripts/bwa_align_S1.sh
  ✓ cluster_scripts/bwa_align_S2.sh
  ✓ cluster_scripts/bwa_align_S3.sh

Done: 5 scripts written to cluster_scripts
  Warning: this plan has rule dependencies; the manual command below ignores dependency ordering.
  Recommended: re-run with --with-dependencies to generate a dependency-aware submit.sh, then submit with:
    bash cluster_scripts/submit.sh
  Manual submit (ignores dependencies):
    sbatch --parsable cluster_scripts/*.sh
```

### With Dependencies Output

```
oxo-flow v0.39.0 — Rust-native bioinformatics pipeline engine
Cluster: Generating slurm job scripts for 5 rule instances
  ✓ cluster_scripts/fastqc.sh
  ✓ cluster_scripts/trim_reads.sh
  ✓ cluster_scripts/bwa_align_S1.sh
  ✓ cluster_scripts/bwa_align_S2.sh
  ✓ cluster_scripts/bwa_align_S3.sh
  ✓ cluster_scripts/submit.sh (dependency-aware submit script)

Done: 6 scripts written to cluster_scripts
  Submit with: bash cluster_scripts/submit.sh
  Or manually (ignores dependency ordering): sbatch --parsable cluster_scripts/*.sh
```

---

## Generated Script Example

For a workflow rule with conda environment, different backends produce different scripts
(threads/memory come from the rule's resources; the `-q`/`-a` flags add queue/account
directives; `--walltime` — or a rule's `time_limit`, which wins — adds a time directive,
`#SBATCH --time=` on SLURM and `walltime=` on PBS; every script is also pinned to the
run directory so relative output paths stay inside it — `#SBATCH --chdir` on SLURM,
a body `cd` on PBS, `#$ -wd` on SGE, `#BSUB -cwd` on LSF):

### SLURM Script

```bash
#!/bin/bash
#SBATCH --chdir='/abs/path/to/workdir'
#SBATCH --job-name=bwa_align
#SBATCH --cpus-per-task=16
#SBATCH --mem=32G
#SBATCH --partition=compute
#SBATCH --output=logs/bwa_align.out
#SBATCH --error=logs/bwa_align.err

set -e

mkdir -p logs
conda run --no-capture-output -n bwa_env bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; bwa mem -t 16 ref.fa reads.fq > aligned.sam'
```

### PBS/Torque Script

```bash
#!/bin/bash
#PBS -N bwa_align
#PBS -l nodes=1:ppn=16,mem=32G
#PBS -o logs/bwa_align.out
#PBS -e logs/bwa_align.err
cd '/abs/path/to/workdir' || exit 1

set -e

mkdir -p logs
conda run --no-capture-output -n bwa_env bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; bwa mem -t 16 ref.fa reads.fq > aligned.sam'
```

### SGE Script

```bash
#!/bin/bash
#$ -wd '/abs/path/to/workdir'
#$ -N bwa_align
#$ -pe smp 16
#$ -l h_vmem=32G
#$ -o logs/bwa_align.out
#$ -e logs/bwa_align.err

set -e

mkdir -p logs
conda run --no-capture-output -n bwa_env bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; bwa mem -t 16 ref.fa reads.fq > aligned.sam'
```

### LSF Script

```bash
#!/bin/bash
#BSUB -cwd '/abs/path/to/workdir'
#BSUB -J bwa_align
#BSUB -n 16
#BSUB -R 'rusage[mem=33554432] span[hosts=1]'
#BSUB -M 33554432
#BSUB -o logs/bwa_align.out
#BSUB -e logs/bwa_align.err

set -e

mkdir -p logs
conda run --no-capture-output -n bwa_env bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; bwa mem -t 16 ref.fa reads.fq > aligned.sam'
```

Memory is emitted as an explicit KB figure (`32G` → `33554432`) in both
`-R 'rusage[mem=…]'` and `-M`: LSF's documented mem_spec unit set is
KB/MB/GB with KB as the default, and the bare `32G` form oxo-flow stores
internally is not a valid mem_spec. The `rusage` is what actually places
the job on a host with room; multi-threaded rules also carry
`span[hosts=1]` inside the same `-R` string.

Environment wrapping is applied automatically — conda, docker, and
singularity/apptainer rules (plus pixi, venv, and module environments) each
get their resolver's wrapper, and rules without an environment run the
command directly. The exact per-backend wrapping forms, the bash shim, and
the read-only mount rules are specified once in
[Environment Wrapping](../how-to/run-on-cluster.md#environment-wrapping).

### Dependency-Aware Submit Script

When using `--with-dependencies`, oxo-flow generates a `submit.sh` wrapper that handles job submission order:

```bash
#!/bin/bash
# Auto-generated dependency-aware submit script
# Generated by oxo-flow

set -e

# Track job IDs
declare -A JOB_IDS

# Submit one script and echo its scheduler job id.
oxo_submit() {
  local out id
  out=$(sbatch --parsable "$@") || return $?
  id=${out%%;*}
  if [ -z "$id" ]; then
    echo "oxo-flow: cannot parse job id from: $out" >&2
    return 1
  fi
  printf '%s' "$id"
}

echo 'Submitting fastqc...'
JOB_IDS[fastqc]=$(oxo_submit cluster_scripts/fastqc.sh)
echo "  Submitted fastqc as job ID: ${JOB_IDS[fastqc]}"

echo 'Submitting trim_reads...'
JOB_IDS[trim_reads]=$(oxo_submit --dependency=afterok:${JOB_IDS[fastqc]} cluster_scripts/trim_reads.sh)
echo "  Submitted trim_reads as job ID: ${JOB_IDS[trim_reads]}"

echo 'Submitting bwa_align...'
JOB_IDS[bwa_align]=$(oxo_submit --dependency=afterok:${JOB_IDS[trim_reads]} cluster_scripts/bwa_align.sh)
echo "  Submitted bwa_align as job ID: ${JOB_IDS[bwa_align]}"

echo 'All jobs submitted successfully!'
echo 'Job ID mapping:'
for name in "${!JOB_IDS[@]}"; do
  echo "  $name: ${JOB_IDS[$name]}"
done
```

Different backends use different dependency syntax:

| Backend | Dependency Flag |
|---------|-----------------|
| SLURM | `--dependency=afterok:jobid` |
| PBS | `-W depend=afterok:jobid` |
| SGE | `-hold_jid jobid` |
| LSF | `-w "ended(jobid)"` |

These dependency links are emitted for the four HPC schedulers. The generated
`submit.sh` for the cloud backends (`kubernetes`, `aws-batch`, `gcp-batch`,
`tencent-batch`) does not wire job dependencies — it submits all jobs
immediately (in plan order) without dependency links — and its header says
so, so use `run --profile` when execution order must be enforced.

### Element-wise array chaining (SLURM)

When a downstream rule has exactly one upstream dependency and BOTH scripts
declare the same straight `#SBATCH --array=START-END` range (typically via
`--extra-arg "--array=1-N"`), the wrapper chains them element-wise:

```bash
JOB_IDS[trim_reads]=$(oxo_submit --dependency=aftercorr:${JOB_IDS[fastqc]} cluster_scripts/trim_reads.sh)
```

`aftercorr` pairs array elements by index, so element 1 of the downstream
starts as soon as element 1 of the upstream finishes instead of waiting for
the whole array — a pipelining win on straight scatter chains. The size of
the win is workload-dependent (it grows with upstream duration spread,
downstream task length, and downstream slot contention). A single field
trial on one SLURM cluster indicated a makespan reduction on a 20-element
chain, but no raw benchmark artifact is committed, so that observation is
unverified and must not be read as a general speedup claim. Any other shape
keeps the ready-batch `afterok` dependency: fan-in (multiple dependencies),
mismatched index ranges, scalar↔array mixes, or a non-array upstream. A
`%throttle` suffix does not block the match — it bounds concurrency, not the
index set.

---

## Cluster submission (`run --profile`)

A profile that also carries a `[cluster]` block makes `run --profile` submit
to a scheduler instead of executing locally:

```toml
# profiles/slurm.toml
[cluster]
backend       = "slurm"      # required: slurm | pbs | sge | lsf | kubernetes (k8s) | aws-batch | gcp-batch | tencent-batch
partition     = "compute"
account       = "lab01"
walltime      = "24h"        # a rule's own time_limit wins
max_submitted = 50           # jobs in flight at once
poll_interval = "30s"
extra_args    = ["--exclusive", "--constraint=haswell"]  # verbatim directives
# Operator backend preference (issue #1605): replaces each rule's `prefer`
# and restricts eligibility to these declared backends, in this order.
environment_prefer = ["pixi", "conda"]

[config]
reference = "/data/ref/hg38.fa"
```

`environment_prefer` is the operator's backend preference list (issue
#1605; same backend names as a rule's `prefer`, and the comma-separated
`OXO_FLOW_ENV_PREFER` wins over it): a non-empty list replaces each rule's
authored `prefer` and restricts eligibility to declared backends in that
order (`system` stays eligible when listed). A list that excludes every
backend a rule declares fails closed instead of falling back silently.

### Placement policy (`[cluster.placement]`)

`run --profile` can choose a partition and node per submission from an
operator-declared pool (issue #1663) instead of pinning every job to one
static partition:

```toml
# profiles/slurm.toml
[cluster]
backend   = "slurm"
partition = "cpu"          # used when placement is off or falls back
account   = "lab"

[cluster.placement]
partitions = ["cpu", "gpu"]            # ordered pool; required
strategy   = "most-free"               # first-fit | most-free | least-allocated
match      = ["memory", "cpus", "gpu"] # request dims that must fit a node
probe      = "auto"                    # or scontrol | pbsnodes | qhost | bhosts
probe_timeout = "5s"                   # per attempt; retries once then falls back
respect_rule_partition = true          # rule resources.partition narrows the pool
fallback   = "profile-partition"       # profile-partition | fail | scheduler
```

Before each submission the engine probes the scheduler's normalized node
inventory (read-only, bounded by `probe_timeout`, process-group killed on
timeout, retried once on failure or an incomplete snapshot), filters nodes
by state and by the request dimensions in `match` (subtracting only this
run's still-unreflected in-flight reservations, so fresh-snapshot
allocations are credited only when they fully cover a reservation), and
selects one `(partition, node)` with `first-fit`, `most-free`, or
`least-allocated`. It submits with scheduler-native override flags (SLURM
`--partition=<p> [--nodelist=<n>]`; PBS Pro/OpenPBS `-q <p> -l` with the
script resources plus `host=<n>`; TORQUE `-q <p> -l` with
`nodes=<n>:ppn=<threads>` plus the script resources; SGE `-q <p>
[-l h=<n>]`; LSF `-q <p> [-m <n>]`). The complete
PBS/TORQUE `-l` list preserves mem/gpu/walltime because a command-line
`qsub -l` replaces the script's `#PBS -l` list. Placement's CLI overrides
win over script directives, including `extra_args`; without
`[cluster.placement]` no probe runs and rendered scripts and submission argv
are byte-identical to previous releases. A terminal probe failure is cached
for 30s within the run so a wide ready wave does not repeat the timeout
chain.

The full contract — validation, state rules per scheduler, strategies and
tie-breaks, array behavior (one decision per chunk, resources checked per
element, reservation refcounted across settling elements), CR_CPU memory,
TORQUE/SGE/LSF parsing, fallback modes, observability (`status.json`,
`events.jsonl`, `cluster status`, checkpoint `rule_runs.<rule>.placement`),
and scheduler limitations — is in the
[workflow format reference](../reference/workflow-format.md).
Placement is supported on `slurm`, `pbs`, `sge`, and `lsf` only; a
`CLUSTER_PLACEMENT` plan-time error/blocker rejects it on cloud backends,
and invalid values fail closed on `run --profile`, `cluster submit` (real
and `--dry-run`), and cluster-routed `dry-run --profile`. Static `cluster
submit` cannot apply per-submission placement, so it validates the table and
then refuses to render scripts with it — use `run --profile`. Preview the
policy and eligible pool with cluster-routed `dry-run --profile` (no probe);
`dry-run --profile <NAME> --resolve-placement` performs one read-only probe
and prints an approximate preview (static signature batching capped by
`min(max_array_size, max_submitted)`, no per-round quota/runtime `when`/
settle simulation) with a `placement.resolved` array in JSON.

Keys the profile omits fall back to the driver defaults: `max_submitted`
50, `max_array_size` 1001, `poll_interval` 5s (`poll_interval` accepts
whole-second durations such as `30s`/`2m` and millisecond durations such as
`200ms`) — the authoritative
[`DriverConfig` table](../reference/execution-backends.md#backenddriver)
carries the complete knob list. `extra_args` entries are
emitted as scheduler directives verbatim — a typo reaches the scheduler as
written; they are validated first (non-empty, no control characters or
newlines, each starting with `-`), and the profile `partition`/`account`
must be single tokens (no control characters, whitespace, or commas, not
starting with `-`). Placement's command-line override flags
take precedence over any partition/node directive those entries put in the
script.

```bash
oxo-flow run pipeline.oxoflow --profile slurm

# one-off override of the profile's queue cap
oxo-flow run pipeline.oxoflow --profile slurm --max-submitted 100
```

Profiles are looked up in the **workflow's own** `profiles/` directory —
there is no user- or system-level profile location, so a site profile shared
across a lab is copied into each workflow (or kept in the workflow
repository) rather than installed once per machine.

Both conditions are required: a `[cluster]` block must be in effect **and**
a profile must be named. A profile with only `[config]` keeps the local
path, and a workflow carrying its own `[cluster]` block still runs locally
until you pass `--profile`, so adding one never changes an existing run.

Rules become jobs after wildcard expansion, so a 100-sample scatter is 100
jobs, and dependencies are chained per instance. The run submits at most
`max_submitted` jobs at a time, tracks them to completion, and writes the
checkpoint exactly as a local run does — `status`, `resume`, and re-run
invalidation behave identically, and a second `run --profile slurm` with
nothing changed submits nothing. Terminal verdicts are folded into the
checkpoint as each job settles; the accepted job id (and its array base) is
recorded at submit time and removed on settle, so a checkpoint's
`cluster_jobs` map holds exactly the submissions a crashed driver never saw
finish. A rule still recorded as `running`/`pending` after a driver crash is
reconciled by `resume` — never trusted merely because its output file exists
(a killed job can leave a partial file).

`when` gates follow the local executor's ordering: plan-time-false rules are
pruned from the submission set (and dominate config-drift invalidation), while
runtime data-dependent gates are re-evaluated at dispatch once a rule's
declared dependencies have settled (issues #1576, #1627). A gate that is false
at dispatch is recorded `Skipped` without submitting a scheduler job, and its
dependents still run. An evaluator fault (a panicked condition task) is recorded
`Failed` with exit code `-1` and no `when` verdict, and its dependents stay
blocked; an interrupted evaluation is recorded `Cancelled` — neither is ever
treated as a false-condition skip. A required gate failure or cancellation
follows the normal required-failure fail-fast contract (`--keep-going` opts
out): dispatch halts, in-flight jobs are cancelled, and the run ends through
the same required-failure halt/reporting path a settled required failure uses
(when rules remain unrun, the terminal error names the failed rule). A
cancelled rule counts as failed rather than skipped. The re-check
reads the run workdir on the submit host, so produced files consulted by a gate
must be visible there (the shared filesystem the compute nodes write to).

The run's scratch directory (`[engine] tmp_dir` / `OXO_FLOW_TMPDIR`) travels onto the cluster too: every submitted job script exports
`TMPDIR`/`TMP`/`TEMP` to the resolved directory before the rule's command
runs. Each job script isolates itself behind the same
environment allowlist as the local path, so a job
never inherits the submit host's environment; the exports are baked into
each job's rendered command —
after the workdir `cd` guard and outside the environment wrapper, so
wrapped child processes (`conda run`, `pixi run`, venv activation) and
tools honoring `TMPDIR` all land in the scratch volume. The directory must
exist on the shared filesystem the nodes see; it is created on the submit
host at run start (the same fail-fast mkdir the local path performs) and
the `OXO_FLOW_TMPDIR` override stays verbatim-absolute there. The
standalone `cluster submit` path honors the same two sources and exports
them into its generated scripts too — the two submission paths cannot
drift.

Like `localrule = true` and `checkpoint = true`, the `scratch = true`
directive is local-executor-only: workflows whose runnable rules declare it
are **rejected at plan time** on the cluster path (naming every offender)
instead of silently running those jobs in the shared workdir, where tools
writing fixed filenames collide across concurrent instances. The SAME shared
plan gates (issue #1659) refuse all three directives on every cluster-routed
surface with the same actionable message: `run --profile`, `cluster submit`
(both a real submit and `--dry-run` — refused before the output directory or
any script/wrapper is written), and `dry-run --profile` when the profile
routes to a cluster (marked non-runnable/non-zero, `kind: "cluster_plan_gate"`
entries in JSON `blocked`, no `To execute:` hint).
Offenders are listed in sorted order and include expanded/defaulted
`sample_pattern` instances and re-entry-replayed instances; deferred
`output_pattern` consumer templates are inspected conservatively by
`cluster submit` and cluster-routed `dry-run --profile` (reported by
template name, since their instances are instantiated only after the
producer runs), while `run --profile` re-checks each runtime-discovered
instance before submission. Cluster-routed dry-run also replays persisted
`checkpoint.output_pattern_domains` read-only from the post-invalidation
checkpoint (config/input invalidation applied — the same snapshot
`run --profile` replays), so replayed consumer instances appear in its plan
and non-skip ones are gated identically even when their producer is a
completed skip, while a stale domain of an invalidated producer is not
replayed. Static `when`-false rules are treated as
non-runnable everywhere (`cluster submit` prunes them and their unreachable
dependents from the rendered set before the gates judge it, matching
`run --profile`/`dry-run --profile`). Cloud backends (`kubernetes`,
`aws-batch`, `gcp-batch`, `tencent-batch`) apply the same gates. Local plans
and non-cluster profiles keep honoring the directives. See
[Scratch tier ladder](../reference/workflow-format.md#scratch-tier-ladder).

**Lifecycle hooks: supported by `run --profile`, partly by `cluster submit`.**
On `run --profile <name>`, rule-level `pre_exec` is rendered into the job
script (compute-node, fail-fast before the rule body), rule-level
`on_success` / `on_failure` run on the submit host when a job settles
(`Success` → `on_success`; `Failed`/`TimedOut` → `on_failure`;
`Cancelled`/`Skipped` → neither), and workflow-level `on_complete` /
`on_error` fire once at the terminal outcome (an interrupt selects
`on_error`). Standalone `cluster submit` renders scripts only: it accepts
`pre_exec` (embedded in the generated script) but **rejects** the
settle-time hooks (`on_success` / `on_failure`) and the workflow-level
terminal hooks (`on_complete` / `on_error`) at plan time, naming the
offending rule and field, instead of silently dropping them on the
scheduler. See
[Lifecycle hooks](../reference/workflow-format.md#lifecycle-hooks).

### Shared volume (`[cluster.volume]`, Kubernetes and cloud batch backends)

The shared volume declaration is rendered by Kubernetes and the three cloud
batch backends (`aws-batch`, `gcp-batch`, `tencent-batch`); the HPC
schedulers (`slurm`, `pbs`, `sge`, `lsf`) see the submit host's filesystem
directly and reject it at admission. The default Kubernetes renderer mounts
the run workdir (and array command directories) as `hostPath` volumes at
their submit-host absolute paths — correct only on a **single-node /
shared-filesystem** cluster. On a multi-node cluster the workdir must live on
a filesystem every node sees; declare it once in the profile:

```toml
# profiles/k8s.toml
[cluster]
backend = "kubernetes"

[cluster.volume]
kind = "nfs"              # nfs | pvc | hostpath
server = "10.0.0.9"       # nfs only: NFS server address
path = "/exports/oxoflow" # nfs only: the export — this IS the volume root
mount_root = "/oxoflow"   # optional, default /oxoflow — the in-pod mount
                          # point of the volume root

# pvc shape: kind = "pvc", claim_name = "oxoflow-work",
#            volume_root = "/mnt/oxoflow"   # required: the submit-host
#                                           # directory the claim is mounted
#                                           # at (a PVC has no inherent path)
# hostpath shape: kind = "hostpath", host_path = "/srv/oxoflow"
#                 (volume_root defaults to host_path)
```

The **volume root** is the submit-host directory the volume's contents
correspond to: the NFS export for `kind = "nfs"` (`path`), the claim's
mount point for `kind = "pvc"` (the required `volume_root`), or `host_path`
for `kind = "hostpath"`. `mount_root` is where the volume ROOT is mounted
inside the pod, so a workdir nested inside the volume keeps its relative
position: with `path = "/exports/oxoflow"`, `mount_root = "/oxoflow"` and a
run workdir `/exports/oxoflow/lab/rna`, the pod sees the workdir at
`/oxoflow/lab/rna`.

What the renderer does with it:

- Pods mount the volume at `mount_root` (default `/oxoflow`) — one
  `oxoflow-shared` volume mount replaces every per-run `hostPath`.
- The rendered command's folded `cd '<submit-host-workdir>'` guard and every
  workdir-anchored absolute path (docker `-v` binds, redirections through
  expanded paths) are rewritten onto the workdir's in-pod path
  (`mount_root/<workdir relative to the volume root>`) at manifest-render
  time. The checkpoint keeps the submit-host path — only the rendered
  command is mapped.
- Array dispatch paths map the same way: a command directory under the run
  workdir renders as `mount_root/<relative-to-volume-root>/cmd.$N.sh`.
- Cloud compute nodes do not share the submit host's filesystem. A cloud
  rule without `[cluster.volume]` runs in the vendor agent's default
  directory (the folded `cd` guard is dropped instead of failing on a
  missing path); file inputs and outputs still need a shared mount. Cloud
  **array** jobs require the declaration: their per-index `cmd.N.sh` files
  are read from the command directory on every node and are not uploaded to
  the vendor, so an array without a shared volume is rejected before
  submission. The cloud renderer maps the command directory the same way
  and rewrites each per-index command file's `cd` guard onto the mount.
- `run --profile` and `cluster submit` fail at admission when the
  kind/field combination is incomplete (`nfs` without `server`/`path`, `pvc`
  without `claim_name` or `volume_root`, `hostpath` without `host_path`),
  when the volume is declared for a backend that would silently ignore it
  (an HPC scheduler — only Kubernetes and the cloud batch backends render
  it), or — at render time — when the run workdir is not under the volume
  root (that failure names both paths instead of mounting something wrong).

Live evidence: a two-node k3s cluster (separate kernels) with a network
NFSv4.2 export, the run workdir inside the export, an Indexed array
settling per element across both nodes, and a dependent rule forced onto
the second node by resource fit — see
[`kubernetes-multinode-2026-11-26.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/kubernetes-multinode-2026-11-26.md).
`kind = "nfs"` is live-qualified in that drill; `kind = "pvc"` remains
render-tested only, and `kind = "hostpath"` keeps its single-node
semantics.

### Singularity SIF mapping (`[cluster.singularity_sifs]`)

On the file-based HPC schedulers (SLURM, PBS, SGE, LSF), singularity pull
URIs (`docker://`, `https://`, ...) are resolved on the submit host before
any job script is rendered: the engine pulls mirror-aware
(`OXO_REGISTRY_MIRRORS`, the same rewriting local pulls use) into
`<env-cache>/<derived>.sif` (default `<workdir>/.oxo-flow/env-cache`,
`run --cache-dir`), accepts a pre-staged SIF already there, and renders
`singularity exec '<resolved-sif>'` into the job script so compute nodes
need no registry access. The env cache directory and mapped SIF paths must
live on a filesystem shared with the compute nodes (the job executes the
rendered path there). Pulled SIFs carry a `.source.json` sidecar recording
the declared URI, size, and SHA-256: cache hits verify it once per submission
for each unique SIF/spec, pre-staged SIFs without a sidecar are accepted, and
a digest/source mismatch fails closed. Distinct declared URIs resolving to
the same SIF path during one submission — including mapped paths alongside
cache-derived ones — fail closed: mapped targets are operator-explicit and
not source-record verified, and changing a mapping does not invalidate
completed rules. Remove the stale cache entry or use distinct paths/mappings.
When tag mutability matters, prefer digest-pinned URIs
(`docker://repo/image@sha256:...`). For
air-gapped sites, map a workflow-declared pull URI to an absolute pre-staged
SIF on a filesystem shared with compute nodes:

```toml
# profiles/slurm.toml
[cluster]
backend = "slurm"

[cluster.singularity_sifs]
"docker://broadinstitute/gatk:4.4.0.0" = "/shared/sifs/gatk_4.4.0.0.sif"
```

The map is keyed by the exact `singularity` spec declared in the workflow;
keys must be pull URIs and values absolute paths. A mapping is only
accepted on the HPC schedulers — a non-HPC backend declaring one fails
before submission rather than silently ignoring it. File existence is
checked when a planned rule actually uses the entry, local SIF paths are
checked at submit, and any resolution failure aborts before submission
(fail closed). `cluster submit` reads `[cluster.singularity_sifs]` from the
workflow's own `[cluster]` table, and `--singularity-sif URI=PATH`
(repeatable) supplies or overrides entries from the command line.
`--skip-env-setup` (on `run --profile`) disables submit-host SIF pulls: a
missing cache SIF must be pre-staged or mapped or submission fails before any
job is submitted. Kubernetes renders container environments as pod images
(#1388); cloud batch backends are unchanged. See
[Run on a cluster — Environment Wrapping](../how-to/run-on-cluster.md#environment-wrapping).

### Job arrays

Same-template instances that are ready together and agree on every
scheduler-visible directive (threads, memory, time limit, partition,
account, GPU spec, environment, workdir) are grouped into **one scheduler
array** automatically:

```toml
[cluster]
backend        = "slurm"
max_array_size = 1001   # optional — the scheduler's MaxArraySize; larger
                        # scatter groups are chunked into several arrays
```

- One submission instead of N `sbatch`/`qsub` calls — one queue entry that
  expands internally (SLURM `--array=1-N`, PBS `-J`, SGE `-t`,
  LSF `-J "name[1-N]"`).
- Array elements are tracked individually: per-instance job directories
  stay greppable (`jobs/<instance>/job.sh` + `job.id` + `status.json`),
  and `index.json` in the run directory maps each array index back to its
  instance, so the array never leaks into the human-facing layout.
- Instances that differ on any directive fall out of the group and submit
  as single jobs — heterogeneity degrades gracefully.
- Arrays are transport-level: the JobRecord set, checkpoint, and resume
  semantics are identical to per-job submission.
- Each element settles on its own scheduler record where the backend
  exposes one — SLURM element ids, Kubernetes Indexed Job completion
  indexes, AWS Batch child job ids, GCP Batch task indexes — so one
  element's failure never marks its successful siblings failed. SLURM's
  grouped queued row (`131095_[1-2]`) is matched against the requested
  element ids by its index range, so a pending element is never mistaken
  for a job that left the queue. PBS/LSF/SGE
  and Tencent Batch report only the array base id through this adapter;
  those element records name that aggregate provenance in `skip_reason`
  and carry no base-level exit code, and a Successful job with no
  accounting record records an unknown (`null`) exit code rather than `0`. See
  [Run on a Cluster](../how-to/run-on-cluster.md#supported-schedulers) for
  the per-backend maturity labels.

Element-wise `aftercorr` chaining is not part of the run-path slice:
downstream instances submit in ready batches as array elements finish,
which is correct but not as queue-efficient as true element-wise chaining.
The `--with-dependencies` wrapper above *does* chain straight scatter
arrays element-wise (see
[Element-wise array chaining (SLURM)](#element-wise-array-chaining-slurm)).

### Run directory layout

Each run leaves a directory you can navigate with ordinary tools:

```console
.oxo-flow/runs/2026-08-17T14-30-05/   # `latest` symlinks to the newest
  events.jsonl                        # append-only submit/complete/fail log
  index.json                          # array index → instance name
  jobs/<rule>/job.sh                  # the exact script submitted
  jobs/<rule>/job.id                  # scheduler job id
  jobs/<rule>/status.json
```

Every `events.jsonl` line carries an RFC 3339 `ts`, so the log reconstructs
a timeline rather than just an ordering:

```json
{"ts":"2026-08-17T14:30:05.114Z","t":"SUBMITTED","rule":"align_S1","job":"4812345"}
{"ts":"2026-08-17T15:02:44.907Z","t":"COMPLETED","rule":"align_S1","job":"4812345"}
```

### What a finished job records

When a job leaves the queue, oxo-flow reads the scheduler's accounting store
(`sacct`, `qstat -x -f`, `qacct`, `bacct`) and writes what it found into
`status.json`:

```json
{
  "state": "COMPLETED",
  "job_id": "4812345",
  "command": "bwa mem ref.fa data/S1.fq > aln/S1.bam",
  "submitted_at": "2026-08-17T14:30:05.114Z",
  "finished_at": "2026-08-17T15:02:44.907Z",
  "queue_wait_secs": 65,
  "exit_code": 0,
  "elapsed_secs": 1894,
  "max_rss_mb": 24680,
  "cpu_seconds": 14203
}
```

`queue_wait_secs` is submit-to-finish minus the scheduler's own elapsed
time — the driver never observes the moment a job starts, so the split
between waiting and working is only available by subtraction. The same
`elapsed_secs` is what `benchmarks.wall_time_secs` records in the
checkpoint, which therefore measures runtime rather than runtime plus queue
wait, and `max_rss_mb` / `cpu_seconds` populate the same benchmark fields a
local run fills from its own sampler.

How much of this appears depends on the site. Accounting is a deployment
choice: a SLURM cluster without `slurmdbd` answers `sacct` with nothing, and
LSF's `bacct` columns vary too much between versions to parse blind, so LSF
records state only. Fields the store did not report are omitted rather than
guessed — including `exit_code`, which stays absent for a failed job whose
real code could not be read, instead of defaulting to `1`.

Outputs, the working directory, and logs are assumed to live on storage
shared between the submitting host and the compute nodes.

A few `run` flags are parsed but have no effect on this path — the command
warns for each and proceeds (per-job walltime comes from the `[cluster]`
`walltime` key or a rule's `time_limit`, cluster concurrency is governed by
`max_submitted`, and failed rules are re-queued by `resume` /
`--resume-failed` rather than retried in place). The complete table lives in
[Cluster flag surface](../how-to/run-on-cluster.md#cluster-flag-surface).

Interrupting a cluster run cancels its in-flight scheduler jobs: on
Ctrl-C (or SIGTERM/SIGHUP) the driver calls the scheduler's cancel for
every job still in the queue or running, records each interrupted rule as
failed with an `interrupted by <SIG...>` skip reason, persists those
records in the checkpoint, emits the `--json` summary (status `failed`)
and the failure webhook, and exits with `128 + <signal number>` —
SIGINT → 130, SIGTERM → 143, SIGHUP → 129 — the same shape the local
executor reports. An interrupt is always a failed run, even when every
interrupted rule is `required = false`: it is never reported as completed.
(A `required = false` failure *without* an interrupt still exits 0.)
Signals are watched on the cluster path only; the local executor has its
own (pre-existing) signal handling.

Re-attaching is a `resume` feature: the checkpoint records the run's
profile/backend/queue and every accepted job id, all removed as jobs settle.
`oxo-flow resume <checkpoint>` re-attaches through the recorded profile (or an
explicit `--profile`), polls the recorded jobs to a terminal state, adopts a
success only after verifying the rule's declared outputs, records failures for
a normal re-run, and fails closed when the scheduler cannot confirm a job.
Each job is polled/cancelled through the backend recorded on that job, so a
checkpoint whose jobs span two schedulers is reconciled group by group rather
than sending an id to the wrong scheduler. `--abandon-jobs` cancels the
recorded live jobs through the backend that owns them, then reruns their
rules. See
[resume → Cluster runs](../commands/resume.md#cluster-runs-re-attach-or-abandon).

A plain `run` is NOT a re-attach path: `run --profile` re-plans from the
checkpoint's completion set and submits whatever is not complete, so after a
crashed driver use `resume` rather than a fresh `run`. `oxo-flow cluster
status` (run-aware; `--all` for the raw scheduler view) and `oxo-flow cluster
cancel <JOB_ID>...` remain the raw inspection/cleanup surfaces.

### Crash-safe checkpoint folding

The driver folds every job verdict into the checkpoint **as soon as it
becomes available**, not when the run loop finishes: a submission records a
`running` execution record plus the in-flight marker, every
terminal record the driver observes settling rewrites it as success /
failed / cancelled and saves immediately, and the post-run accounting
re-folds the same records idempotently. A driver that crashes mid-run
therefore leaves a truthful checkpoint — jobs that settle are recorded as
completed or failed, so the freshness gate on restart skips them instead of
re-running rules whose outputs already exist. Two record kinds do not ride
the settle hook: a signal interruption's records are folded by the run
command after the driver returns, and short-circuit Skipped records (rules
blocked by a failed upstream) are not folded at all — resume re-queues them
instead, which is the safe direction. A hard crash inside those windows can
still lose a verdict, but only in the same safe direction: the rule is
re-run, never falsely skipped.

A restart must also refuse to trust outputs written by jobs that were still
in flight at crash time: a non-terminal `running`/`pending` execution
record poisons the freshness gate for that rule — on restart the engine
re-runs it instead of treating the partially-written outputs as completion
(see [run's checkpointing section](run.md#checkpointing-and-resuming)). Rules with no
checkpoint entry at all keep their historical freshness semantics.

---

## Notes

- `submit` generates shell scripts tailored for the specified cluster backend
- Script generation goes through the `ExecutorBackend` trait
  ([Execution Backends](../reference/execution-backends.md)) — the same
  render layer the live submission path uses, so generated scripts and
  submitted scripts can never drift apart
- The `logs/` directory referenced by the scripts' `--output` directives is
  created at submit time (both by `oxo-flow run --profile` and by the
  engine's live submission path): schedulers open the script's `--output`
  file at job launch, before the script body runs, so a missing directory
  fails the job instantly. When you submit generated scripts yourself
  (`cluster submit --dry-run` output), create the directory first.
- Resource requirements (threads, memory, gpu) from the workflow are automatically translated to cluster directives
- **Environment wrapping is applied automatically** — conda, docker, singularity, pixi, venv, and module environments are properly wrapped in the generated scripts
- `status`, `cancel`, and `logs` actively execute native cluster commands
  (`squeue`, `scancel`, …). `status` captures the scheduler's output and
  parses it into one normalized state per job (pending / running /
  completed / failed / cancelled / unknown); for ids you request explicitly,
  jobs no longer in the queue fall back to the scheduler's accounting store
  (`sacct`, `qstat -x`, `qacct`, `bacct`) so finished jobs report their real
  final state instead of "not in the queue". The no-ids listing shows only
  live (queued or running) jobs — that is what the scheduler itself reports.
- Ensure the required environments (conda envs, docker images, etc.) are available on cluster nodes before submitting
- Use `--with-dependencies` for workflows where rules depend on each other on SLURM/PBS/SGE/LSF — it writes a `submit.sh` that chains job IDs; without it (or in `--dry-run`) the summary warns that the flat command ignores dependency ordering. The generated `submit.sh` for cloud backends does not wire job dependencies (it submits all jobs immediately in plan order); use `run --profile` for dependency-ordered execution
