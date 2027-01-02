# `oxo-flow run`

Execute a workflow.

---

## Usage

```
oxo-flow run [OPTIONS] [WORKFLOW] [KEY=VALUE]...
```

---

## Arguments

| Argument | Description |
|---|---|
| `[WORKFLOW]` | Path to the `.oxoflow` workflow file. **Optional** — if not specified, auto-discovery searches for: (1) `main.oxoflow` in current directory, (2) alphabetically first `*.oxoflow` file in current directory. |
| `[KEY=VALUE]...` | Direct config overrides (see [Config overrides](#config-overrides)) |

### Config overrides

`KEY=VALUE` and `--KEY=VALUE` work for any key; the `--KEY VALUE` space form
also works for any key present in `[config]` (plain `key = "value"` entries
included) — a key absent from `[config]` is a hard error (an unknown flag
would otherwise be indistinguishable from a mistyped option; a typo'd
`--key=val` after the workflow still sets a config var, so prefer the `=`
forms for undeclared keys).

An override key that differs from a declared key only by hyphens vs
underscores is canonicalized onto the declared spelling — `--api-token=x`
sets the declared key `api_token` (and inherits its `sensitive` masking);
keys matching nothing declared keep the literal spelling.

---

## Options

| Option | Short | Default | Description |
|---|---|---|---|
| `--jobs` | `-j` | `1` | Maximum number of concurrent jobs. `0` means **auto**: derive a width from the DAG's parallel waves and the effective CPU ceiling (the same number `dry-run` suggests) |
| `--keep-going` | `-k` | — | Continue execution when a job fails |
| `--json` | — | — | Emit a machine-readable JSON summary on stdout after the run (see [JSON output](#json-output)) |
| `--workdir` | `-d` | Workflow file's directory | Working directory for execution |
| `--checkpoint` | — | `<workdir>/.oxo-flow/checkpoint.json` | Checkpoint file for this run. Use one path per workflow variant (`smoke`/`test`/`full`) that shares a workdir so each variant resumes independently (see [Variant checkpoints](#variant-checkpoints-checkpoint)) |
| `--run-id` | — | recorded or new UUID | Id for this run, kept by all its attempts (see [Run Lineage](../reference/run-lineage.md)). Refused when the checkpoint already belongs to another run |
| `--attempt-id` | — | new UUID | Id for this start. Refused when already used in this run |
| `--log-file` | — | `.oxo-flow/logs/oxo-flow.log` in the workdir | Write the run log to a custom path instead (relative paths resolve against the workdir; previous logs rotate to `PATH.1` … `PATH.9`) |
| `--target` | `-t` | All rules | Run only specific target rules or declared output artifacts (exact rule name, exact output, or rule-name prefix) |
| `--from-rule` | — | — | Re-run from RULE downstream: invalidates the transitive-dependent closure of RULE in the checkpoint, then runs RULE and everything downstream of it. Unlike `--target` (upstream closure), `--from-rule` propagates downstream — stale downstream outputs are invalidated before the freshness gate so they re-execute with the new upstream results |
| `--module` | — | — | Run one include module and the producers of its declared inputs (repeatable; unions with `--target`). Module names are the include's `name` field or its file stem (see [Partial module runs](#partial-module-runs-module)) |
| `--retry` | `-r` | `0` | Number of times to retry failed jobs |
| `--timeout` | — | `0` (disabled) | Timeout per job in seconds, or a duration like `1h`/`30m` |
| `--max-threads` | — | `0` (auto-detect) | Maximum CPU threads available for execution. A workflow `[resource_budget] max_threads` caps the effective value (see [Resource budgets](../how-to/resource-tuning.md#resource-budgets)) |
| `--max-memory` | — | `0` (auto-detect) | Maximum memory in MB available for execution. Auto-detect is cgroup-aware on Linux (clamped to the tightest `memory.max` — see [Notes](#notes)); a workflow `[resource_budget] max_memory` also caps the effective value. Set it explicitly (e.g. `--max-memory 430000 --retry 2`) when the clamp misreads a deliberately generous slice |
| `--max-gpus` | — | absent (unset) | Maximum GPU units concurrently held by running rules on the **local** scheduler. Absent: `OXO_FLOW_MAX_GPUS` applies (unset/`0` = GPU stays metadata — the historical behavior, with the local-executor warning). `0` forces enforcement off even when the env is set. N enables a capacity-level pool: a rule's demand is `max(resources.gpu, resources.gpu_spec.count)`, its reservation is `min(demand, N)`, and a rule over capacity reserves the whole pool and runs alone. A malformed env value is a hard error on the local path. Local-only — `run --profile` ignores flag/env with a warning (without parsing the env) and leaves the cluster GPU directives unchanged. With the pool enabled, each running GPU rule is pinned to distinct logical device indices via `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES` (a rule's explicit `envvars` for those keys win); this reaches host-process backends and Singularity/Apptainer, while Docker does not forward the variables and relies on its own `environment.gpus` flag. This is device pinning, not memory/compute isolation (see [Local GPU capacity](#local-gpu-capacity)) |
| `--skip-env-setup` | — | — | Skip environment setup (assume environments are ready). On the cluster path (`run --profile`) this also disables submit-host singularity SIF pulls: a singularity pull URI missing from the env cache must be pre-staged or mapped via `[cluster.singularity_sifs]`, or submission fails before any job is submitted |
| `--skip-ref-build` | — | — | Skip automatic reference/index building (assume pre-built); applies to both local and cluster (`--profile`) runs |
| `--cache-dir` | — | — | Directory for caching environment setup state (a small readiness manifest that rebuilds itself on demand). The retired post-run `cache_max_age_days` aging sweep warns and points at `oxo-flow env gc`, which reclaims the shared env store (`OXO_FLOW_ENV_STORE`) — not this directory. On the HPC cluster path (`run --profile`) this directory also caches pulled singularity SIFs (large files; it and mapped SIF paths must be on a filesystem shared with compute nodes), and `env gc` does not remove them — delete them manually to reclaim space. `cluster submit` has no `--cache-dir` flag and uses `<workflow-dir>/.oxo-flow/env-cache` |
| `--resume-failed` | — | — | Resume only failed rules from a previous run. Also clears stale checkpoint entries for rules whose `when` gate recorded `false` (they are skips, not failures); `status` reports them as skipped, not failed |
| `--profile` | — | — | Execution profile name, loaded from `profiles/<NAME>.toml` or `profiles/<NAME>.oxoflow` (see [Execution profiles](#execution-profiles)) |
| `--max-submitted` | — | profile default (`50`) | Cluster jobs in flight at once (overrides the profile's `max_submitted`) |
| `--provenance` | — | — | Track output file checksums for later verification |
| `--verify-outputs` | — | — | Verify recorded output manifests for checkpoint-completed rules and re-run a rule whose recorded output is missing, resized, content-changed, or unhashed — together with its completed downstream. `resume` applies this by default; the flag opts a plain `run` (e.g. a retry wrapper) into the same check |
| `--arg` | — | — | Legacy form: set a workflow config value (`KEY=VALUE`). Repeatable. See `[config]` in workflow-format |
| `--bundle` | — | — | Execute from a published bundle (`.tar.zst` or `.tar.gz`). Extracts, verifies checksums, shows resource requirements, and prompts for confirmation |
| `--yes` | — | — | Skip the confirmation prompt when running a bundle (required in non-interactive sessions: CI, scripts, redirected input, or `--json`) |
| `--ai-recover` | — | — | Enable AI error recovery on rule failure (see [AI error recovery](#ai-error-recovery-ai-recover)) |
| `--no-ai-recover` | — | — | Disable AI error recovery for this invocation, including the workflow's `[ai] enabled` auto-detect. The verified-repair loop passes this flag to its verification rerun so a fixed run can never start another repair cycle (see [AI error recovery](#ai-error-recovery-ai-recover)) |
| `--ai-max-retries` | — | `1` | Maximum AI recovery attempts when a `--ai-recover` call fails (only a failed call is retried; integer 0-100, values outside that range are rejected at argument parsing). This bounds **recovery** attempts; the generation-side `--ai-max-retries` on [`template`](template.md) (default 10, bounding orchestrator rounds) is a separate knob |
| `--apply-patch` | `FILE` | — | Apply a **reviewed** repaired workflow from `FILE` when a required rule fails, instead of letting the AI decide the fix. `FILE` is a complete `.oxoflow` document (not a diff); it is written through the same apply/validate/archive path as the AI-decided repair and gets the same one-shot verification rerun and `REPAIR_*` contract. Mutually exclusive with `--ai-recover` (fail-closed) and suppressed by `--no-ai-recover` (see [Reviewed-patch repair](#reviewed-patch-repair-apply-patch)) |
| `--samples` | — | all discovered samples | Sample selection: `@path` **replaces** the workflow's samples from a samplesheet, `+@path` **appends** (same-name groups merge, new groups added), applied in the order given — a later `@path` resets earlier appends. Names **filter** (or **declare** when the workflow ships no samples), `first:N` (pilot) and `ready` (samples whose entry inputs are complete) **filter**; filters apply after every sheet operation and combine as a **union** (a sample is kept when any filter selects it). Repeatable, comma-separated |
| `--rerun` | — | — | Force re-execution of this run's rules (ignore up-to-date checks). Checkpoint records for rules outside this run are kept |
| `--no-report-snapshot` | — | — | Skip the automatic report snapshot written after the run (see [Report snapshots](#report-snapshots)); `resume` has the same flag |
| `--background` / `--detach` | — | — | Detach the run into a background process and exit 0 immediately (see [Background runs (--background)](#background-runs-background)); `--detach` is an alias |
| `--allow-protected-drift` | — | — | Proceed despite protected-tree drift: when `[engine]` `protected_data_trees` baselines no longer match the tree on disk, `run` refuses to execute; this flag is the explicit operator override to run anyway (see [Protected data trees](#protected-data-trees-protected_data_trees)) |
| `--strict-envs` | — | — | Hard-fail on environment setup errors instead of using the graceful pixi stale-lock fallback (see [Stale pixi.lock fallback](#stale-pixilock-fallback)) — for GxP-style deployments that must never run on a re-solved environment |
| `--locked` | — | — | Enforce the workflow lock: verify `oxo-flow.lock` before any rule executes and fail closed on a missing, stale, or malformed lock. The workflow's `[engine] locked = true` key is the persistent form (it also covers web-spawned/queued runs); this flag wins. Without either, no lock is read (see [Workflow lock](#workflow-lock-locked)) |
| `--verbose` | `-v` | — | Enable debug-level logging |
| `--quiet` | — | — | Suppress informational output — progress rendering, DAG listings, per-rule completion lines, the workflow-info preamble, execution-event JSON lines, and the report-snapshot confirmation are omitted from the console; errors, warnings, and machine-readable output (`--json`) are unaffected, and the archived run log keeps the full narration and events |
| `--no-color` | — | — | Disable colored output (also honors the `NO_COLOR` environment variable) |

!!! note "Flags the cluster driver does not honor"
    On `run --profile`, several `run` flags are parsed but not applied — the
    engine warns once per flag you actually passed (full table:
    [Cluster flag surface](../how-to/run-on-cluster.md#cluster-flag-surface)).
    `--max-gpus`/`OXO_FLOW_MAX_GPUS` is one of them: GPU allocation is the
    cluster scheduler's job, so the local capacity is ignored (with a warning)
    and the rendered GPU directives are unchanged. The env value is not even
    parsed on this path, so a malformed `OXO_FLOW_MAX_GPUS` cannot fail a
    `--profile` run.
    `--provenance` and `--keep-going` are honored there: checksums are
    recorded as each job settles, exactly like a local run; by default a
    required rule's failure cancels every in-flight job and dispatches no
    further wave (queued independent rules stay unsubmitted), while `-k`
    lets already-submitted independent jobs finish (dependents of the
    failed rule stay blocked) and the run still exits non-zero — use
    `required = false` for best-effort rules. A cancelled job records a
    terminal `CANCELLED` state in its `status.json`. When the fail-fast
    halt leaves rules unrun, the terminal error names the original failed
    rule (with its scheduler exit code only when the accounting store
    reported one); when every rule already reached a terminal state, the
    run ends from its settled records and exits with the generic `workflow
    execution failed` error. The `--json` summary and `workflow_failed`
    webhook still report the settled counts in both cases. Interrupts
    always cancel every in-flight job. Set a per-job walltime with the rule's
    `time_limit` (or the profile's `walltime`), and leave resource limits
    to the per-rule `[resources]` block and the `[cluster]` profile.

### JSON output

The document carries `command`, `status`, `results` counts, and `resources`.
It is emitted on **every** exit path after argument parsing — completed,
failed, and aborted (preflight failures, budget breaches, cluster runs,
plain-failure aborts, contradictory flag combinations) — so `--json`
consumers never get zero bytes once the command has started. **Exception:**
a clap-level parse error (unknown option/subcommand, missing required
argument) exits `2` with clap's stderr diagnostics and **no** JSON document;
there is no parsed command to report. A `--json` placed after trailing
`KEY=VALUE` override tokens is still recognized as the global flag for this
document; the misplaced flag itself is rejected with actionable guidance
(command flags belong before the overrides). `status` is `"completed"` only
when the run finished with zero required failures and no required non-optional
rule was blocked (directly or transitively) by a skipped optional upstream,
and was not interrupted; every other exit is `"failed"`. A run stopped by a `[resource_budget]
max_cost` cap reports the structured status `cost_budget_exceeded` in this
summary; a run whose last settle breaches the cap with nothing left
undispatched keeps its own `completed`/`failed` status and instead carries
the `cost_budget` detail object with the final accrual. A run that completed
under `on_unknown = "report"` with an unknown accrual also carries the
`cost_budget` detail — `accrued: null`, the offending `unknown_rules`,
`on_unknown: "report"`, and `pending_ready: []` — so the unbounded residual
is visible in the summary, not only in the ledger (see
[Limit resource usage](#limit-resource-usage)).

`run_id` and `attempt_id` are the recorded ids of the run and of this start
(see [Run Lineage](../reference/run-lineage.md)). They are absent when the
command stopped before the start was recorded.

`results` follows one counting contract on the local and `run --profile`
cluster paths, including interrupts and terminal-hook counters:

- Every settled terminal rule outcome contributes to exactly one primary
  bucket: `succeeded`, `skipped`, `failed`, or `non_required_failed`.
  `blocked` additionally counts every rule blocked by an upstream
  dependency.
- A rule blocked by a failed upstream dependency — required or best-effort —
  counts in `skipped` and `blocked`.
- A required non-optional rule blocked by a skipped-optional chain counts in
  `failed` and `blocked`; a `required = false` dependent of that chain stays
  best-effort and counts in `skipped` and `blocked` (see
  [Optional rules with blocked dependents](#notes)).
- A `when`-gated false skip, an up-to-date skip, or any other legitimate skip
  counts in `skipped` only and does not block dependents.
- A rule merely cancelled by a fail-fast abort after a required failure is
  **incomplete**, not failed (issues #498/#1655): it is recorded as cancelled
  in the checkpoint, excluded from every primary bucket and from the
  `Failed rules:` / blocked listings, and never added to `failed_rules`. A
  rule cancelled by a scheduler-side preemption or a `when`-gate cancellation
  is a failure under the shared contract.
- A run stopped by SIGINT/SIGTERM/SIGHUP exits `128 + signum` and its `--json`
  summary (and `workflow_failed` webhook) carries the actual counters of the
  rules that settled before the signal plus the interrupted in-flight rules,
  never all zeros. Settled records include blocked dependents and no-shell
  skips; both the local and cluster human summaries list failed and blocked
  rules consistently (`Failed rules:` and `Blocked rules (did not run):`).
  Cost-budget halts and driver-internal cluster errors likewise print the
  terminal summary and emit a `--json` document with the settled counts.

Human progress and result output on stderr is **not** suppressed — this flag
appends the summary, it does not switch the run to machine-only mode.

`resources` lists every benchmarked rule (`rule`, `status`,
`wall_time_secs`, `recorded_as`, `peak_rss_mb`, `cpu_seconds`, `retries`) —
the same data as the report's Benchmarks table; it is empty on aborted paths
and on cluster runs (use the report's sacct-based Resource Accounting section
there). `peak_rss_mb` and `cpu_seconds` are nullable: `null` means the metric
was not reported or sampled for that rule — unknown is never zero, so a
`null` is not `0` (a very short local rule the 200 ms sampler never observed
is the common local case). `recorded_as` is `null` for a measured execution
and `"outputs up-to-date"` for a synthetic completion whose rule did not run
in this invocation (its `wall_time_secs` is a `0.0` placeholder and both
sampled metrics are `null`). This is the same unknown-is-never-zero rule the
resource ledger applies — see
[`report` → Unknown is never zero](report.md#unknown-is-never-zero) and
[`report` → Resource ledger](report.md#resource-ledger-resource-ledger).

When the verified-repair loop applied an AI fix and ran its verification
rerun (see [AI error recovery](#ai-error-recovery-ai-recover)), the document
also carries a `repair` object (`applied`, `session_id`, `rerun_attempted`,
`rerun_succeeded`). On a verified repair (`rerun_succeeded: true`) the status
is the normal `"completed"` — the rerun finished the workflow with zero
failures — with the counters describing the final state (failed `0`, blocked
`0`); `repair` is what distinguishes a verified-repair run from a clean pass.

Per-instance `when` warnings (currently **W047**: a `wildcard.<key>` /
`{meta.<column>}` gated instance dropped because a runtime file atom is not
available when the gate is evaluated) are additive under the `plan_warnings`
array — present only when non-empty, so an unaffected run keeps byte-identical
JSON. The same warning is printed on stderr with the rule, `wildcard.*` and
`{meta.*}` context/values, condition, expanded concrete missing path(s),
producer attribution, and the workaround. Only positively-polarity,
non-pending missing targets are offered for pre-creation (a missing target
under `!file_exists(...)` is already satisfied and omitted). Pending outputs
and `produced_by` use concrete instantiated instance outputs, not raw
templates; stale pending outputs — including under a negated runtime reader
such as `!(wc_lines('counts.txt') > 100)` — emit pending-output wording and
no pre-create/`touch` remediation. A runtime `output_pattern` consumer
dropped during mid-run instantiation records the same warning with
runtime-phase wording (`during runtime output_pattern instantiation`) and is
included in the terminal `run --json` document; repeated expansions dedupe
identical warnings and each expansion keeps at most 100 distinct warnings.
Other commands that expand wildcards (`validate`, `lint`, `touch`,
`dry-run --samples`) may print the tracing W047 line once per process. A
non-wildcard rule-level `when` is evaluated at execution time, not filtered
from the plan, and never emits W047. See
[Conditional rules](../how-to/conditional-rules.md).

### Quick reference

Common flags at a glance — every flag is documented in the
[Options](#options) table above and the sections below.

| Goal | Flags |
|---|---|
| Dry-run first / inspect the plan | [`dry-run`](dry-run.md) before `run` |
| Parallelism and failure handling | `--jobs`, `--keep-going`, `--retry`, `--timeout` |
| Run part of the workflow | `--target` / `-t`, `--from-rule`, `--module` |
| Resume after failure | `--resume-failed`, or the [`resume`](resume.md) command |
| Select samples | `--samples` (see [Incremental data arrival](#incremental-data-arrival-samples-ready)) |
| Force re-execution | `--rerun` |
| Config values from the command line | `[KEY=VALUE]...` positionals, `--arg KEY=VALUE` (see [Config overrides](#config-overrides)) |
| Execution profile / cluster | `--profile`, `--max-submitted` (see [Cluster submission](#cluster-submission)) |
| Resource budgets | `--max-threads`, `--max-memory`, `--max-gpus` (local GPU capacity), `[resource_budget]` (see [Resource budgets](../how-to/resource-tuning.md#resource-budgets)) |
| Machine-readable output | `--json` (see [JSON output](#json-output)) |
| Output checksums | `--provenance` |
| Run detached / wait for it | `--background` / `--detach`, then [`oxo-flow wait`](wait.md) |
| Quieter output | `--quiet`, `--verbose`, `--no-color` |

---

## Output

```
oxo-flow v0.39.0 — Rust-native bioinformatics pipeline engine
DAG: 5 rules in dependency order
  1. fastqc
  2. trim_reads
  3. bwa_align
  4. sort_bam
  5. call_variants
⠋ [00:15] [████████████░░░░░░░░] 3/5 ETA:0:00:42 (executing sort_bam)
  ✓ fastqc (2.1s)
  ✓ trim_reads (15.0s)
  ✓ bwa_align (42.3s)
  ✓ sort_bam (10.2s)
  ✓ call_variants (8.4s)

Done: 5 succeeded, 0 skipped, 0 failed
✓ 5 output files verified (118.3MB total)
```

A progress bar shows execution progress with:

- Elapsed time
- Current position / total rules
- Estimated time remaining (ETA), plus the rule currently executing
- The final summary line reports succeeded / skipped / failed counts

### Module-grouped output

Workflows composed from `[[include]]` modules group the plan listing and the
failure summary (both the `--keep-going` completion summary and the
fail-fast abort summary) under module headers, so a composed pipeline reads
as module → rule instead of one long flat list:

```
DAG: 6 rules in dependency order
  Preprocessing — 2 rules
    1. fastqc
    2. trim_reads
  Alignment — 3 rules
    3. bwa_align
    4. sort_bam
    5. markdup
  Main workflow — 1 rule
    6. report_summary
```

- Rules from a module file (`[[include]]`) collect under their module's
  display title; rules declared in the main file land under `Main workflow`
- Attribution is the same logic the metro graph export uses: a
  `module::rule` namespace prefix wins, then member matching; host rules
  that merely extend a member's name may land in that module's group (a
  display-only quirk — edges and execution are unaffected)
- Group order follows first appearance in the execution order, and the
  per-rule numbers stay a single global sequence so plan position remains
  greppable
- Workflows without modules keep the flat listing above byte-for-byte —
  grouping is opt-in by structure, not a flag

The failure summary groups the same way:

```
Failed rules:
  Germline (1):
    ✗ haplotype_caller — exit code 1

Blocked rules (did not run):
  Germline (1):
    ⊘ joint_genotyper — depends on 'haplotype_caller'
  Main workflow (1):
    ⊘ qc_report — depends on 'joint_genotyper'
```

Per-line shapes (`✗ name — reason`, `⊘ name — depends on 'dep'`) are
unchanged, so tooling that parses run logs keeps working.

---

## Examples

### Run with auto-discovery (when only one .oxoflow file exists)

```bash
# No need to specify the workflow file
oxo-flow run
```

### Run with main.oxoflow (priority discovery)

```bash
# If main.oxoflow exists, it's automatically used
oxo-flow run
```

### Run with explicit workflow

```bash
oxo-flow run pipeline.oxoflow
```

### Run a workflow from a repository (nextflow-style)

A public git repository can be executed directly — no clone, no bundle:

```bash
# Default branch — the gh: prefix is optional for github.com repositories
oxo-flow run owner/pipeline

# Pinned to a git tag or branch (@ref selects a git ref — unlike `pull`,
# where @tag means a GitHub Release bundle)
oxo-flow run owner/pipeline@v0.39.0

# The explicit forms work the same way (gh: can always be kept)
oxo-flow run gh:owner/pipeline
oxo-flow run gh:owner/pipeline@v0.39.0

# Any git URL or local repository directory
oxo-flow run https://example.com/team/pipeline.git

# A local checkout via file:// (must be an existing directory)
oxo-flow run file:///path/to/pipeline
```

A bare `owner/pipeline` argument is interpreted as a GitHub repository
unless it names something real on the filesystem: a path that exists, one
starting with `.`, or one ending in `.oxoflow` is always treated as a
local workflow path. Only a single-slash `owner/name` — optionally with
`@ref` and a trailing `.git` — maps to `https://github.com/owner/name.git`.
(So a missing `data/pipeline.oxoflow` keeps its normal "workflow file not
found" error instead of attempting a clone.) An `https://…/*.git` URL runs
that repository directly; `file://<dir>` runs an existing local checkout.

The repository is checked out into `.oxo-flow/repos/<host>-<owner>-<name>`
under the current directory (e.g. `.oxo-flow/repos/github.com-owner-pipeline`;
reused on later runs — delete the directory to force a fresh clone; the host
and owner prefixes keep same-named repos of different owners or hosts from
sharing a checkout), and the workflow file is auto-discovered
(`main.oxoflow` first). Because the clone is a read-only cache, the working directory
defaults to the **current directory** for repository runs — outputs, the
checkpoint, and the workdir lock all land next to your data, not inside the
clone. All other run semantics apply unchanged: `--samples`, `--rerun`,
config overrides, `--workdir`, checkpoint-aware dry-run previews, etc.

For `github.com` clones the official URL is tried first, then the
`ghfast.top` / `gh-proxy.com` mirrors automatically (see
[China Mirrors](../how-to/china-mirrors.md)).

### Custom working directory

Relative paths in the workflow resolve against the workflow file's
directory — the single resolution base. When `--workdir`
differs from the workflow directory, the engine anchors workflow-shipped
files so they stay valid from the execution cwd:

- **Environments**: relative `conda` / `mamba` / `pixi` /
  `venv_requirements` file specs resolve against the workflow directory.
- **Rule scripts**: workflow-relative script files render absolute
  (workflow-rooted) so rule shells — which run with cwd = the workdir —
  can execute them. This covers both a bare path and the script argument of
  an interpreter-led declaration (`python scripts/x.py`, `bash scripts/x.sh`,
  `/usr/bin/env python scripts/x.py`): only the script-path token is
  anchored; the interpreter prefix and arguments stay untouched. A
  shell-expanded token (`$PWD/…`, `~/…`, `$VAR`) is left to the shell.
- **Workflow source files** (zero duplication): declared rule inputs that
  no rule produces, plus interpreter script paths (`python scripts/x.py`),
  are materialized in the workdir as **symlinks** into the workflow
  directory at run start — the repo keeps the single copy of every source
  file. A pre-existing byte-identical workdir copy is replaced by a symlink
  (with a notice); a copy that *differs* is kept for the run and warned
  about (it may be a deliberate override). Repo paths a shell command
  mentions but no rule declares are reported as a note — declaring such a
  path as a rule input links it automatically. Sample readiness
  (`--samples ready` and dry-run's readiness report) judges external inputs
  against this same source view — the workdir plus repo files the linking
  pass will actually materialize. Inputs the linker skips (ancient,
  `expand_inputs_baked`, remote, `.oxo-flow/chunks`, `cleanup_chunks`, and
  `[[references]]` outputs), directory targets, repo-relative targets
  containing `..` (not linked — use the normalized path; for example
  `sub/../data/S1.fq` stays unlinked), unusable workdir parent paths (a
  non-directory or dangling symlink in the target parent chain), and workdirs
  that are single-directory or inside the workflow repo are not counted as
  linked, so readiness matches what the run will link. Repo-child symlinks
  (including links resolving outside the repository) stay supported and are
  linked by their resolved target.
- **Tool index sidecars** (zero duplication): companion index files that
  tools auto-derive from a linked file's path by convention —
  `samtools faidx`/picard/GATK (`ref.fa.fai`, `ref.fa.dict`), bwa
  (`ref.fa.amb/.ann/.bwt/.pac/.sa`), minimap2 (`.mmi`), and the
  bgzip/tabix/htsfile index forms (`.gzi`, `.tbi`, `.csi`, `.crai`,
  `.bai`) — are linked alongside the file itself. Those paths never appear
  in a shell command, so static analysis alone cannot see them; the engine
  links every such sidecar that exists next to a linked workflow file,
  unless a rule produces the sidecar itself (a dedicated indexing rule
  keeps ownership). Tools driven through a bare index prefix (bowtie2
  `-x index`) should declare their index files as rule inputs directly.
- **`{input}` and `{log}`**: stay workdir-relative. Inputs are addressed
  from the run cwd (freshness/optional-input gates probe workdir-relative
  paths), and the engine creates log parent dirs under the workdir. Place
  workflow-consumed data under the workdir (or pass absolute paths).
- **input_groups disk scans**: relative patterns scan the workflow
  directory and emit workflow-absolute paths into `{input}`.
- **Reference sources**: `[references].source` resolves against the
  workflow directory; reference outputs still land in the workdir.
- **Outputs**: stay workdir-relative — they are run artifacts and land
  under the workdir, matching the checkpoint and `.oxo-flow` state.

This keeps a workflow self-contained: for a shared, read-only workflow (a
fixed reference resource), point `--workdir` at the analysis directory
instead:

```bash
# Workflow lives in a central, read-only location; data and results
# belong to the current analysis directory
oxo-flow run /opt/pipelines/wgs.oxoflow --workdir .

# Outputs, .oxo-flow checkpoint, and lock all land in the workdir;
# dry-run/clean/report/resume accept --workdir too, and resume re-uses
# the workdir recorded in the checkpoint
```

### Parallel execution

```bash
oxo-flow run pipeline.oxoflow -j 8
```

### Keep going on failure

```bash
oxo-flow run pipeline.oxoflow -j 4 -k
```

### Retry failed jobs

```bash
oxo-flow run pipeline.oxoflow -j 8 -r 2
```

### Run specific targets

```bash
oxo-flow run pipeline.oxoflow -t align -t sort
```

Target names may be prefixes: `-t align` matches every rule whose name
starts with `align` (including expanded instance names like
`align_cohort_S1`). The closure walks the **instantiated DAG** — it
includes each target plus every upstream rule that survives the plan-time
`when` gating, and skips when-gated variants entirely: a variant whose
`when` is false under the effective config never enters the execution set,
its upstream is not pulled in, and consumers of its (never-produced)
outputs are pruned too. Naming a when-gated-false target explicitly
reports it and aborts with "nothing to run" instead of planning a run
that cannot produce output.

A target may also be a **declared output artifact**: `-t results/x.txt`
resolves to the rule that declares that exact output, then runs it and
its upstream closure (the inverse-design form of principle 4). Matching
is exact against the instantiated plan's declared `output` strings: a
concrete expanded path (`-t out/S1.txt` for a rule declaring
`out/{sample}.txt` with `sample = "S1"`) resolves to its producer, while
the unexpanded template itself (`-t 'out/{sample}.txt'`) does not. Name the
rule when several instances share a template, or pass one concrete instance
path. If two different rules declare the same output string, the artifact
target is ambiguous and the run refuses before executing anything, naming
both producers — pick one rule name explicitly instead.

The same when-aware closure applies to **full runs** (no `--target`) and
`--module` runs: a consumer left without any surviving producer of an
input group (all of its producers when-gated false, the files not
pre-built on disk, and the group not `optional = "any"`) is dropped from
the plan with a note — `rule '...' is unreachable — its upstream is
when-gated false; removed from the full-run execution set` — instead of
failing mid-run on a file that was never produced.
The when-gated rule itself stays in the plan and is counted as skipped
exactly once by the executor. See
[when-skipped instances](../reference/workflow-format.md#when-skipped-instances-and-downstream-consumers)
for how the consumer's baked `expand_inputs` list is cleaned in the same
sweep.

### Set a per-job timeout

```bash
# 3600 seconds, or equivalently:
oxo-flow run pipeline.oxoflow --timeout 1h
```

### Limit resource usage

```bash
# Use only 16 threads and 32GB memory
oxo-flow run pipeline.oxoflow --max-threads 16 --max-memory 32768
```

A workflow can carry the same caps in `[resource_budget]` so every run of the
file is bounded without an external wrapper:

```toml
[resource_budget]
max_threads = 16
max_memory = "32G"
```

The same section can cap **spend** with an optional `max_cost` table:
it accrues cost from the resource ledger using user-declared
rates and stops scheduling new ready rules once the cap is reached.

```toml
[resource_budget]
max_cost = { amount = 10.0, currency = "USD", cpu_second_rate = 0.0001, gb_second_rate = 0.00002 }
```

`amount` and `currency` are required; at least one of `cpu_second_rate` /
`gb_second_rate` must be present. When accrued cost reaches `amount`, the run
dispatches no new rules, lets in-flight rules settle honestly (they are not
killed or rolled back), and — once nothing is in flight and rules remain
pending — aborts with the structured run status `cost_budget_exceeded`,
naming the method, the accrued amount (or "unknown"), the cap, and any
unknown residual. A latched stop outranks the deadlock diagnosis (rules
blocked on a failed upstream are budget-stranded, not a malformed DAG). If
the breach lands on the run's last settle — nothing left undispatched — the
run ends by its own counts and the summary carries the `cost_budget` detail
instead of aborting. Because the ledger
never reports a metric a rule did not produce, an accrual that depends on a
missing metric is `null`, never `0`; the default `on_unknown = "refuse"` then
fails closed, while `on_unknown = "report"` keeps running and surfaces the
unbounded residual in the run summary (`cost_budget` with `accrued: null`,
`unknown_rules`, `on_unknown: "report"`, `pending_ready: []`), the console
(a `Cost budget:` line naming the rules), and `report --resource-ledger`.
A known accrual under the cap, and a workflow with no `max_cost`, attach no
`cost_budget` detail and behave exactly as before.
See [Resource budgets](../how-to/resource-tuning.md#resource-budgets).

### Local GPU capacity

By default `resources.gpu` and `resources.gpu_spec` are **metadata** on the
local executor: a declaration never gates dispatch, so two GPU rules can run
concurrently and contend for the same device (the local executor warns when
such a rule starts, and `lint` reports the advisory `W044`). Pass
`--max-gpus N` — or set `OXO_FLOW_MAX_GPUS=N`; the flag wins — to turn GPU
demand into a **capacity-level** local scheduling constraint:

```bash
# At most one GPU-demanding rule runs at a time on this host
oxo-flow run pipeline.oxoflow --max-gpus 1

# Same cap from the environment (e.g. a wrapper or CI job)
OXO_FLOW_MAX_GPUS=2 oxo-flow run pipeline.oxoflow
```

- **Capacity, then device pinning.** `N` is the number of GPU units that may
  be held by concurrently running rules; the pool does not enumerate the host.
  Once a reservation is made, the engine assigns the lowest free device
  indices (`0..N-1`) and exports them as `CUDA_VISIBLE_DEVICES` and
  `HIP_VISIBLE_DEVICES` in the rule shell (and its `pre_exec` hook), so two
  concurrent GPU rules do not both land on device 0. A rule's explicit
  `envvars` entries for those keys win. This is pinning, not isolation: the
  engine does not partition device memory or compute, and a tool that ignores
  the visibility variables still sees every exposed device.
  Pinning applies to host-process backends (`system`, `conda`, `mamba`,
  `pixi`, `venv`, `modules`) and reaches Singularity/Apptainer containers,
  which inherit the host environment. Docker does not forward the variables
  into the container; its own `environment.gpus` flag controls device
  exposure and is not counted as scheduling demand.
- **Demand and reservation.** A rule's demand is
  `max(resources.gpu, resources.gpu_spec.count)` — the two fields are
  alternative spellings of the same requirement, never summed. Its
  reservation is `min(demand, N)`. A rule demanding more than `N` reserves the
  whole pool and therefore runs alone.
- **Release on every terminal path.** Success, failure, and cancellation all
  return the **stored** reservation (never the raw demand), so an
  over-capacity rule cannot leave phantom capacity behind.
- **Unset or `0` disables enforcement.** Unset/`OXO_FLOW_MAX_GPUS=0` keep the
  historical metadata-only behavior, matching the
  `--max-threads`/`--max-memory` convention, and an explicit `--max-gpus 0`
  **overrides** a set `OXO_FLOW_MAX_GPUS` — the documented opt-out for a
  wrapper or CI job that exports a cap. A non-numeric or negative
  `OXO_FLOW_MAX_GPUS` is a **hard error** on the local path — a typo never
  silently disables the cap.
- **Local-only.** With a cluster profile (`run --profile`), GPU allocation is
  the scheduler's job: the flag/env is ignored with a warning and the
  rendered GPU directives are unchanged. The value is not parsed there, so a
  malformed env never fails a cluster run.
- **`resume` and `test --run`.** Neither has a `--max-gpus` flag, but both
  honor `OXO_FLOW_MAX_GPUS` through the same local run path.
- **Per run, not host-wide.** The pool is process-local: two independent
  `oxo-flow run` invocations on the same host do not coordinate. Coordinating
  them would require a host daemon.
- **Not `environment.gpus`.** The environment's `gpus` value is a separate
  docker passthrough (`docker run --gpus`) and is not counted as scheduling
  demand.

### Cache environment setup

```bash
# Cache environment setup state for faster subsequent runs
oxo-flow run pipeline.oxoflow --cache-dir .oxo-flow/cache
```

The cache is **not** aged automatically — `--cache-dir` only selects where
environment setup state lives, and that state is a small readiness manifest
that rebuilds itself on the next run if entries go missing. On the HPC
cluster path (`run --profile`), `--cache-dir` also caches pulled singularity
SIFs (`<cache-dir>/<derived>.sif` plus their `.source.json` sidecars): those
are large files, the directory must be on a filesystem shared with compute
nodes, and `oxo-flow env gc` does **not** remove them — delete them manually
to reclaim space. `cluster submit` has no `--cache-dir` flag; it uses
`<workflow-dir>/.oxo-flow/env-cache` (where it also caches pulled SIFs). To
reclaim the bulk of environment disk usage, target the shared env store
instead: run `oxo-flow env gc` (see [env](env.md)), which collects
`OXO_FLOW_ENV_STORE` directories under its `--min-age-days` gate (default 90)
so entries that recent runs may still reference survive.

!!! note "Removed: `cache_max_age_days`"

    Older versions swept this cache after every run, keyed off the workflow
    config key `cache_max_age_days`. That mechanism was retired in favor of
    the explicit, store-aware `oxo-flow env gc` command. A
    workflow that still declares the key now triggers a one-time warning
    pointing at `env gc`; the key has no effect.

### Skip environment setup (when environments are pre-built)

```bash
oxo-flow run pipeline.oxoflow --skip-env-setup
```

On the cluster path (`run --profile`), `--skip-env-setup` also disables
submit-host singularity SIF pulls: a singularity pull URI missing from the
env cache must be pre-staged there or mapped via `[cluster.singularity_sifs]`
(pre-staged SIFs and mappings still resolve), or the run fails before any job
is submitted.

### Shared environment store (pixi/venv, opt-in)

Pixi and venv environments can be materialized **once per content key** in a
shared store (opt-in: set `$OXO_FLOW_ENV_STORE` to a non-empty path —
location IS activation; unset keeps envs self-contained inside each workflow
tree, exactly like before the store existed). When enabled, the workflow tree only holds a
symlink into the store: ten checkouts of the same pipeline share one
environment instead of re-downloading it ten times, and a deleted store dir
heals itself — the next run detects the broken link and rebuilds. Clean up
unreferenced environments with [`oxo-flow env gc`](env.md#env-gc). Conda,
Docker, and Singularity environments keep their native cache layouts and are
unaffected — the store is pixi/venv-only by design (see the [`env`
command](env.md#notes) for the rationale: conda name envs already share a
central prefix, conda prefixes are not relocatable, containers use their own
registries, modules come from the cluster).

### Backend preflight: fail fast on a missing environment backend

After DAG construction and before any rule executes, `run` validates every
unique environment spec among the pending rules — once per spec (rule
templates fan out one spec across N samples, so the spec set is tiny even
for large cohorts). When a required backend binary is missing
(`conda`/`mamba`/`pixi`/`docker`/`singularity`/`modules`) or a declared HPC
module cannot be resolved on this host, the run aborts before anything
executes:

```
2 environment backends required by pending rules are unavailable; no rules were run:
  - conda: conda is not installed or not in PATH — required by 3 pending rules, e.g. `bwa_align` (environment: envs/alignment.yaml); install conda and ensure it is on PATH
  - pixi: pixi is not installed or not in PATH — required by 1 pending rule, e.g. `report` (environment: pixi.toml); install pixi (https://pixi.sh) and ensure it is on PATH
```

Rules sharing one broken spec, and distinct specs failing with the
identical backend-missing message, collapse into a single entry — one root
cause per line, with the pending-rule count, an example rule, the primary
spec, and a mode-aware remediation hint. Nothing ran, so the `--json`
summary still reports the run as `failed` with zero counts.
See [Troubleshooting — Environment Issues](../how-to/troubleshooting.md#environment-issues)
for per-backend checks.

The remediation depends on **why** the spec failed:

- **Spec file not found** (pixi manifest or conda/mamba YAML): the spec is
  resolved against the workflow directory (the same base the executor uses),
  and the hint says to create the file at the resolved path or correct the
  rule's path — installing the backend would not help when the file itself
  is absent.
  Static spec-file checks apply only to the candidate(s) actually in
  contention for selection (issue #1649): the first host-usable candidate, or
  every eligible candidate when none is usable. An excluded or unused
  fallback backend cannot fail the run through its unselected files; a
  selected candidate with a missing manifest fails closed.
- **Backend binary missing** (the manifest exists, or the backend cannot be
  located for another reason): the hint is the per-backend install advice
  (`install pixi (https://pixi.sh) and ensure it is on PATH`, and so on).
- **HPC module unresolved** (issue #1656): for a `modules` environment the
  preflight loads every declared module sequentially in declared order through
  the host module system under the rule shell's environment policy
  (`PATH`/`HOME`/`LANG`/`LC_*`, `OXO_FLOW_ENV_PASSTHROUGH`, declared
  `envvars`) and names every unresolvable module with its reason in the failure
  entry; the hint says to correct the declared module name(s), `MODULEPATH`,
  or rule `envvars`. Both exit status and captured failure diagnostics are
  checked (catching legacy zero-exit errors such as `ERROR:150` conflicts,
  prerequisite failures, and canonical wrapper diagnostics like
  `command not found`, `not found`, `no such`, `bad shell`, `bad option`,
  `not loaded`, `missing`, or `unavailable`); on exit 0 only explicit/error-
  shaped diagnostics fail, so benign banners such as `requires glibc/2.28`, a
  success-marked `depends on glibc/2.28` with no failure context, `no error`,
  `conflict resolved`/`conflicts have been resolved`, `fail-safe`, or zero
  counts on either side pass, while bare `conflicts with`/`depends on`
  diagnostics fail. Probes are cached per rule
  environment + module list and bound by
  `OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` (default 30 s, capped at 86400 s); the
  version probe requires a version-shaped response (`Modules Release`,
  `VERSION=`, Lmod/Lua, or a version keyword paired with digits such as
  `Modules 5.0`; bare numbers are rejected), rejects bare error words, and
  detects direct-only `modulecmd` wrappers from the shell-first probe's exit
  status. Bootstrap re-verifies on the blocking pool before it can log the
  environment ready. A found-but-broken module wrapper is reported distinctly
  from a missing module system (with a fix-the-wrapper hint naming the module
  command and `OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` for timeouts); hosts
  without a module system keep the existing diagnosis, and legacy Environment
  Modules 3.x version responses (exit 1 with a valid `VERSION=...` body) are
  accepted.

With `environment.prefer = [...]` (issue #1605) the preflight walks the
rule's candidates in priority order and fails when the selected candidate
has a static spec-file defect (missing/invalid conda or mamba YAML, missing
pixi manifest) or when **no** allowed backend is usable, listing every
candidate tried and why; the failure entry names `candidates = [...]`.
`OXO_FLOW_ENV_PREFER` > `[cluster]
environment_prefer` replaces the author's order and restricts eligibility
(the run fails closed when it excludes every declared backend). Static spec
file checks apply only to the candidate(s) in contention for selection — the
first host-usable candidate, or every eligible candidate when none is usable
— so an excluded or unused fallback cannot fail the run through its
unselected files. A
multi-backend spec without an explicit `prefer` order is rejected at plan
time as [E026](../reference/glossary.md#diagnostic-codes) before any backend
probe. The backend that actually wrapped the rule is recorded on its
checkpoint row (`rule_runs.<rule>.selected_backend`), named by `report`
(`Selected backend <rule>`), and switching it (author `prefer` change or
operator override) invalidates completed rules through the rule
fingerprint, like any other environment change.

This is the run-time safety net. `validate` and `plan`/dry-run preflight
environment spec files up front (error
[E019](../reference/glossary.md#diagnostic-codes)) using the same candidate
selection logic, so a manifest that is not in contention (an excluded or
unused fallback) is not reported; `run` keeps the check because spec files
can also be created between validate and run.

### Stale pixi.lock fallback

A committed `pixi.lock` pins exact package builds. When an upstream channel
later removes one of those builds (bioconda does this occasionally — old
builds disappear), a lock-based `pixi install` fails with a fetch error
(`failed to fetch … 404 Not Found`) and every run using that environment
fails until the lock is refreshed by hand.

`run` recovers from this automatically. When a pixi setup
fails with that fetch signature and a committed `pixi.lock` sits beside the
manifest, the executor:

1. Deletes the committed lock and re-runs the setup command, so pixi
   re-solves from the manifest.
2. Parks the fresh solution as `pixi.lock.new` beside the committed lock
   (never silently overwriting it).
3. Restores the committed `pixi.lock` byte-identical.
4. Warns loudly with the package-level diff (old lock vs new solve) and
   marks the run's environment reproducibility as **degraded** — the report
   environment section carries an
   `Environment Reproducibility: degraded …` disclosure (see
   [Report](#report-snapshots)).

The run proceeds on the re-solved environment: rule commands wrap with
`pixi run --as-is`, which skips re-validating the committed lock against the
upstream channels — the restored lock still pins the vanished build, so the
default wrap would fail the rule with the same 404. The degraded marker
persists in the environment cache (a `pixi_degraded.json` sidecar beside
`environment_cache.json`), so later runs keep wrapping with `--as-is`: they
skip setup entirely (the re-solved environment is already materialized and
cache-ready) but still disclose **degraded** reproducibility in the report.

To adopt the fresh lock, replace `pixi.lock` with `pixi.lock.new` and commit
it. The environment's cache key folds the lock content, so the stale degraded
marker stops matching and the next run returns to the normal lock-validated
wrap — nothing to clean up by hand.

`--strict-envs` disables the fallback entirely: a stale-lock failure keeps
today's hard error with a hint explaining how to refresh the lock by hand.
Use it for GxP-style deployments that must never run on a re-solved
environment.

!!! note "What the fallback does not do"

    A deterministic solver conflict (`failed to solve requirements`) is
    **not** recoverable — re-solving would land on the same conflict — so
    it still fails immediately. The fallback fires only for fetch failures
    (HTTP 404/410 or equivalent) with a committed lock present.

### Pass config values

Every key in the `[config]` section of the workflow (including declarative
`key = { default = …, required = …, … }` entries) can be overridden from the
CLI — no extra flags to declare:

```bash
# Direct flag form
oxo-flow run pipeline.oxoflow --database refs/nt

# Attached form
oxo-flow run pipeline.oxoflow --database=refs/nt

# Key=value form directly after the workflow file
oxo-flow run pipeline.oxoflow database=refs/nt threshold=1e-3

# Legacy --arg form (still supported)
oxo-flow run pipeline.oxoflow --arg database=refs/nt --arg threshold=1e-3

# Empty string = explicit derive-if-empty override
oxo-flow run pipeline.oxoflow gene_bed=
oxo-flow run pipeline.oxoflow --gene_bed ""
```

Because `{config.*}` can be interpolated into the workflow's shell command, an
override containing shell metacharacters (`$`, backticks, `;`, `|`, `&`, `<`,
`>`, `\`, `#`, or control characters such as newlines and tabs) is rejected
before any rule is planned; spaces, apostrophes, ordinary quotes, and other
punctuation are accepted. Workflow-authored `[config]` defaults are not subject
to this override check. Accepted values are still interpolated as authored, so
quotes and spaces can change argument boundaries or be consumed as shell
syntax; the residual risk is argument-boundary/globbing changes, not arbitrary
command execution.

`sensitive = true` keys are subject to the same check: the value is
interpolated into the command before it is routed into the child environment,
so the denylist is applied first. Secrets containing shell metacharacters
must therefore be supplied through the environment or the configured
master-key-sealed store rather than as `--arg` overrides.

!!! note "Did-you-mean hints on mistyped overrides and rules"

    Typos in `--KEY VALUE` overrides and `--rule` targets are diagnosed,
    not just rejected. An override key that is not declared in `[config]`
    and never referenced as `{config.KEY}` suggests the closest declared
    key by edit distance:

    ```console
    oxo-flow run pipeline.oxoflow --samplename S1
    Warning: override 'samplename' is not a declared [config] key and the
      workflow never references {config.samplename} — did you mean
      'sample_name'? No rule expands it, but the value is still recorded in
      the run's config snapshot (and any lockfile), so changing or dropping
      it later shows as config drift.
    ```

    The warning is truthful about the bookkeeping: an undeclared override
    enters the effective config, the checkpoint's `config_snapshot`, and a
    `lock` config snapshot, so a later run without it reports `Config drift`
    for that key (and a `run --locked` without it fails `LOCK-002`/`LOCK-003`).
    Only keys the workflow never references get this warning — a key a rule
    references as `{config.KEY}` is the documented escape hatch and stays
    silent.

    The same heuristic powers `--rule` suggestions (`oxo-flow debug
    workflow.oxoflow --rule <typo>` lists the nearest rule names) and the
    engine's rule-not-found errors, which list the available rules
    (sorted, capped at ten) when a `when`/`input` reference misses. The
    hint logic lives once in the core (`edit_distance`) — the CLI and the
    engine always agree on what "closest" means.

!!! note "Empty values select the derive-if-empty branch"

    An **empty** value is accepted and overrides the config key with the
    empty string. Pipelines that auto-derive a value branch on
    `[ -n "{config.gene_bed}" ]` — passing `gene_bed=` forces that branch
    off (e.g. to re-derive from a new reference instead of reusing a
    declared default path). Only the *key* must be non-empty; `=value`
    alone is a syntax error.

!!! note "Ordering: run flags before overrides"

    `run` flags (`--json`, `--rerun`, `--samples`, `-j`, …) must come
    **before** positional `KEY=VALUE` overrides — the override list is
    trailing, so a flag typed after it is reported with actionable guidance:

    ```console
    oxo-flow run pipeline.oxoflow min_quality=30 --json
    '--json' is a command flag, not a config override.
      Command flags must come before KEY=VALUE overrides, e.g.:
      oxo-flow run <workflow.oxoflow> --json min_quality=30
      For a config key that itself starts with dashes, use --arg KEY=VALUE
      (also placed before positional overrides).
    ```

### Execution profiles

`--profile <NAME>` applies a reusable config supplement to a run. Profiles
are plain TOML (or `.oxoflow`) files placed in the workflow's own
`profiles/` directory; `.toml` is tried before `.oxoflow`:

```console
<workflow-dir>/profiles/<NAME>.toml     # preferred
<workflow-dir>/profiles/<NAME>.oxoflow
```

The name is just a filename — it carries no built-in meaning. What the
profile *contains* decides its effect: a `[config]`/`[defaults]` block
supplements config, a `[cluster]` block additionally routes execution to
a scheduler (see [Cluster submission](#cluster-submission)). Naming a
profile `conda` or `slurm` is a convention, not a mechanism — compute
environments are declared per rule via `[rules.environment]` and are
independent of profiles.

```toml
# profiles/cluster.toml
[config]
threads = "32"
memory_mb = "128000"
```

```bash
oxo-flow run pipeline.oxoflow --profile cluster
```

The profile's `[config]` table **fills in keys the workflow does not set
itself** by default — values already present in the workflow are never
overwritten. This lets one workflow carry per-environment fallback
defaults (laptop, cluster, cloud). Declare `profile_mode = "override"`
in the workflow's `[workflow]` section when a profile should instead
*replace* workflow values (deep-merged: nested tables merge recursively,
scalars and arrays are replaced) — the classic "cluster profile switches
threads/memory" case:

```toml
[workflow]
name = "rnaseq"
profile_mode = "override"   # fill | override (default: fill)
```

If the named profile file does not exist, `run` (and `dry-run`) **fail
loudly** with a nonzero exit and an error listing every available profile
in the `profiles/` directory — a typo'd `--profile` must never silently
run with the workflow's own config. The same hard error applies when the
profile file exists but its TOML fails to parse or merge.

#### Cluster submission

A profile that also carries a `[cluster]` block makes `run --profile` submit
to a scheduler instead of executing locally. Both conditions are required — a
`[cluster]` block in effect **and** a profile named; adding either one alone
never changes an existing local run.

Rules become jobs after wildcard expansion, so a 100-sample scatter is 100
jobs, and dependencies are chained per instance. The run submits at most
`max_submitted` at a time (grouped into scheduler arrays where possible),
tracks them to completion, and writes the checkpoint exactly as a local run
does. The checkpoint also records the run's profile/backend/queue and each
accepted job's scheduler id, removed as the job settles — the evidence
[`resume`](resume.md#cluster-runs-re-attach-or-abandon) uses to re-attach to a
crashed run's live jobs (or to abandon them) instead of executing them again.

On the file-based HPC schedulers (SLURM, PBS, SGE, LSF), singularity pull
URIs (`docker://`, `https://`, ...) are resolved to local SIF paths on the
submit host before any job script is submitted — pulled mirror-aware into
`<env-cache>/<derived>.sif`, taken from a pre-staged SIF there, or mapped
through the `[cluster.singularity_sifs]` profile key for air-gapped sites —
and the job script renders the local SIF path so compute nodes need no
registry access. Failures abort before submission (fail closed). See
[Run on a cluster — Environment Wrapping](../how-to/run-on-cluster.md#environment-wrapping).

The full story — the `[cluster]` TOML reference and driver-default fallbacks,
profile lookup rules, `[cluster.singularity_sifs]` for submit-host SIF
resolution, `TMPDIR` exports on job scripts, the shared `checkpoint = true` /
`localrule = true` / `scratch = true` plan-time rejection (also enforced by
`cluster submit` and cluster-routed `dry-run --profile`, issue #1659, with
`when`-false rules pruned consistently and deferred `output_pattern`
consumer templates inspected by template on the preview/submit surfaces and
as discovered instances on `run --profile`), job arrays, the run directory
layout, what `status.json`
records, and interrupt/re-attach semantics — lives in
[Cluster submission](cluster.md#cluster-submission-run-profile) on the
[`cluster`](cluster.md) page. `run` flags that are parsed but dropped on that
path (`--retry`, `--timeout`, `--max-threads`/`--max-memory`, `--max-gpus` /
`OXO_FLOW_MAX_GPUS`) are tabulated in
[Cluster flag surface](../how-to/run-on-cluster.md#cluster-flag-surface)
(`--provenance` and `--keep-going` are honored there — checksums are
recorded as jobs settle, and `-k` keeps in-flight independents running
past a required failure). `[[references]]` auto-builds are materialized on
the submit host before any job is submitted (the same shared helper as the
local path; failed builds abort before submission, and `--skip-ref-build`
skips them there too — issue #1580).

Cluster scheduler submission (SLURM, PBS, SGE, LSF, Kubernetes, AWS Batch,
GCP Batch, Tencent Batch) is configured
separately — see the [`cluster`](cluster.md) command.

### Partial module runs (`--module`)

A composed workflow (clinical pipelines like clindet: several
`[[include]]` modules chained together) can run just ONE module and the
producers of its declared inputs:

```bash
# run only the germline module (rules/20_germline.oxoflow) of a composed
# clinical pipeline — the module name defaults to the include's file stem
oxo-flow run main.oxoflow --module 20_germline

# multiple modules + rule targets union together
oxo-flow run main.oxoflow --module 20_germline --module 30_vcf_norm -t report
```

The closure is: the module's rules + every host rule producing one of its
declared concrete contract inputs; upstream DAG dependents come through
the regular target machinery. The closure is **when-aware**:
two rules sharing one output path behind complementary `when` gates
resolve to the satisfiable one — a rule whose template `when` evaluates
false under the effective config never claims a producer slot, and a
member whose wildcard-gated instances were all pruned at fan-out is
dropped from the closure (its name has no node in the instantiated DAG).
Unknown module names fail with the known module list. `dry-run --module`
previews the same set.

The same when-awareness covers the preflight source gate on `-t`/`--module`
runs: a missing input whose only remaining producer instance was vetoed by
its `when` at fan-out does not gate the run. Expansion records those vetoed
instances' declared outputs in `when_skipped_outputs`, and the gate
exempts any missing pattern found there — config-expanded at compare time,
so `{config.*}`-bearing recorded patterns match their expanded gate forms.
The file belongs to a rule that will never run in this cohort, not to a
dead source of the selected closure.

### Run directory layout

Cluster runs leave their job scripts, scheduler ids, and per-job status
under `.oxo-flow/runs/<timestamp>/` — see
[Run directory layout](cluster.md#run-directory-layout) on the
[`cluster`](cluster.md) page.

### What a finished job records

Cluster jobs record the scheduler's accounting data (queue wait, exit code,
wall time, peak RSS, CPU seconds) into per-job `status.json` files; fields
the site's accounting store does not report are omitted rather than guessed.
See [What a finished job records](cluster.md#what-a-finished-job-records)
for the record format, the accounting-variance caveats, and the
interrupt/re-attach semantics.

Every executed rule — local or cluster — also persists a normalized
`resource_usage` record into the checkpoint: exact peak-RSS
bytes, I/O bytes when the source reports them (Linux `/proc/<pid>/io`,
`sacct` disk averages), scheduler wait, node/core allocation, and the
backend/tool/raw fields behind each number. It is reused by
`oxo-flow report --resource-ledger` (see
[`report`](report.md#resource-ledger-resource-ledger)); values no source
reported stay absent, never `0`. The same records feed `[resource_budget]
max_cost` enforcement: a declared budget accrues cost from
this ledger's CPU-seconds and GB-seconds and stops dispatching new rules at
the cap — see [Limit resource usage](#limit-resource-usage).

### Failed-rule output rollback

A failed rule's declared outputs are rolled back: files created by the
attempt are deleted, and pre-existing files are moved aside as
`*.oxo-failed` (protected outputs declared with `protected_output` are
never touched). The failure message names the rolled-back files, so a rule
that created one of two declared outputs and then failed shows both the
missing file and the one that was removed:

```text
[oxo-flow] output validation failed: 1 declared output(s) not found: …/merge.vcf
[oxo-flow] declared outputs of the failed rule are rolled back
  (deleted or moved aside as *.oxo-failed): …/merge.vcf.idx
```

### Output symlinks (`W046`)

Declared outputs that are symlinks are accepted by local CLI and Slurm
output verification when the target exists (a dangling target fails as a
missing declared output), but an absolute target or a target containing `..`
cannot cross a transferred result boundary: bundle extraction, `oxo-flow
pull`, and Web remote result pulls reject it and fail the whole extraction,
and Web file serving never follows symlinks. Output verification therefore
logs a `W046` warning (and adds it to the rule's captured stderr) when a rule
produces — or reuses as up to date — a declared output symlink with an
absolute/`..` target; cluster plan reuse and settle/adoption log the same
warning. `validate`, `lint`, `dry-run`, and Web `POST /api/pipelines/validate`
surface `W046` for concrete declared outputs that already exist (see each
command's docs for the exact output field); wildcard/`output_pattern`
templates, `scratch = true` rules, and fresh run's runtime-created symlinks are
not preflight-inspected. Write a regular file (copy or reflink the target) to
make the workflow portable; a relative in-tree symlink without `..` is
extracted verbatim by archive transfer but is still not served by the Web API.
Full policy and remediation:
[Symlink outputs policy](../how-to/run-on-cluster.md#symlink-outputs-policy).

### Placeholder validation (strict by default)

Every executing rule's rendered command is scanned for engine placeholders
that survived rendering — `{sample}`, `{group}`, `{pair_id}`,
`{experiment}`, `{control}`, `{tumor}`, `{normal}`, `{chunks}`, `{log}`,
`{log[0]}`, `{threads}`, `{memory}`, `{effective_threads}`,
`{effective_memory_mb}`,
`{meta.<column>}`, `{config.<key>}`, `{params.<key>}`, `{input…}`,
`{output…}`, `{wildcard.*}`, and `{values.*}`. Such a token has
no value bound to it, so the shell would receive the literal brace text and
the tool would fail on a path that looks valid. The rule fails **before the
shell spawns**:

```text
✗ rule 'align_reads' failed: unresolved placeholder(s) {meta.bam} reached
  the rendered command — … Fix: give the rule a sample-domain binding, or
  add `singleton = true` for an intentional constant-metadata read. …
```

The fix hints are class-specific (declare the `[config]` key, check an
`{input[N]}` index, add the sample-domain source, …). Two escape hatches
exist while downstream workflows migrate:

- `[engine] strict_placeholders = false` in the workflow, or
- `OXO_FLOW_STRICT_PLACEHOLDERS=0` in the environment (wins per invocation).

Both restore the historical warning-only behavior. `singleton = true`
silences the static W041 diagnosis for an intentional one-instance
`{meta.*}` read but does **not** soften this runtime gate: a `{meta.*}`
token that survives rendering (more than one metadata row and no
sample-like binding) is still fatal. A one-row metadata table is the
supported constant read; use `{config.<key>}` for a workflow constant.
`{sample}`/`{group}` survivors are fatal in every case. Declared **output
paths** are checked too: an unresolved placeholder there is fatal even for
a `singleton` — a literal file named after the token is never a valid
artifact. The `strict_placeholders` switches above also restore the
warning-only behavior for that namespaced output-path check (the
bare-wildcard output gate is a separate, always-on correctness check).

Shell `${...}` parameter expansion (`${#parts[@]}`, `${ch##*.clones_}`) is
**not** engine syntax and the gate never treats it as a placeholder.
Template rendering is textual, however: a **bound** name written inside
`${...}` is substituted like any other token (`${sample}` renders as
`$<sample value>`), so give shell variables names that do not collide with
fan-out variables. Brace groups (`{ echo hi; }`) and brace
expansion (`{1..10}`, `{a,b}`) are likewise shell text. Two realistic
false-positive shapes need an escape: a Python f-string that prints an
engine token (`python3 -c 'print(f"{sample}")'` — write `f"{{sample}}"`
instead) and a shell literal (`\{sample\}`). Escape the opening brace in
the host language (`\{` in bash, `{{` in Python f-strings) or build the
literal from parts; `$`-prefixed and backslash-escaped braces are never
flagged. `lint` reports the static
diagnosis as
[W041](../reference/glossary.md#diagnostic-codes) — a rule that references
the sample domain without a binding source.

### Undefined config variables fail at plan time

Independent of the runtime gate above, `run` and `dry-run` hard-fail
**before any rule is planned** when a rule references a `{config.<key>}`
that is defined nowhere — not in `[config]`, not supplied on the CLI, and
not one of the engine-injected keys (`samples_list`, `paired_pairs_count`,
…). The scan covers shell commands, script paths, input/output paths,
`log`, `benchmark`, `output_pattern`, lifecycle hooks, and `when`
conditions:

```text
Error: workflow references undefined config variables — fix before running:
  rule 'align_reads': shell command references undefined config variable
  'refence' (define 'refence' in the [config] section)
```

This plan-time gate is **not** controlled by `[engine] strict_placeholders`
or `OXO_FLOW_STRICT_PLACEHOLDERS=0` — those switches only soften the
execution-time rendered-command scan above. An undefined key has no value
to warn about, so the run aborts before the DAG is built. `validate` and
`lint` surface the same problem as the static [E005](../reference/glossary.md#diagnostic-codes) diagnostic, so the
documented validate → dry-run → run path catches it first.

The same plan-time gate also rejects invalid `when` conditions — an
unrecognized bare identifier (E018) or a malformed `regex_extract(...)`
(W030) or `json_value(...)` (W048) call — under the header `workflow has invalid when conditions — fix before
running: …`, while a non-numeric `len(config.<key>)` comparison (W029) is
lint-only: the gate evaluates false and the rule is skipped normally.

### Unbound reserved placeholders fail at plan time

`run` and `dry-run` also reject, **before the DAG is built**, a rule that
references an engine-reserved placeholder it declares nothing for:
`{log}`/`{log[0]}` without `log =`, `{memory}` without
memory, `{chunks}` outside a transform combine shell, or a
`{values.<name>}` reference no `[[values]]` table or fan-out binding of
the rule supplies (`envvars` values, string parameter values, and the
`benchmark` path never receive the namespaced expansion, so the token is
rejected there even when a table or binding supplies the name). The scan
covers
the surfaces the execution-time gate really inspects (shell, script path,
hooks, `log`/`benchmark`, transform map/combine shells), plus `envvars`
values, referenced string parameters, input patterns interpolated by
`{input}`/`{input[i]}`/`{input.<key>}`, and output paths — surfaces where
a reserved token can never be substituted. `{log[N]}` with N > 0 is always
rejected because only `{log}`/`{log[0]}` are rendered. A fan-out wildcard
named like a reserved token (scatter variable, `[[sample_groups]]`
metadata column, `[[pairs]]` key, `[[values]]` table, pattern capture)
binds it during expansion and suppresses the finding — but only when
EVERY combo the rule fans out over binds it, so a metadata column
declared on just some `[[sample_groups]]`/`[[pairs]]` entries is not
exempt for the instances that lack it (the model follows the combos that
actually materialize, including a per-rule `when` filter). `validate`/`lint`
report the same predicate as the static E024 error, and web admission
rejects it with the same `400 RUN_ERROR`.

Unlike the [E005](../reference/glossary.md#diagnostic-codes) gate above, this one **honors the migration escape
hatch**: with `[engine] strict_placeholders = false` (or
`OXO_FLOW_STRICT_PLACEHOLDERS=0`) the plan-time gate prints warnings and
command/envvars/parameter/input tokens execute with the literal text,
matching the execution-time gate's warn-only mode. The exception is a bare
engine-reserved token in an **output path** (`{log}`, `{memory}`,
`{chunks}`, `{threads}`, `{effective_threads}`, `{effective_memory_mb}`,
`{input}`, `{output}`): the output-path gate rejects those
unconditionally, so the plan-time gate fails closed on them regardless of
the switch (no setting can make that run succeed).

### Execute a published bundle

```bash
# Run from a bundle (extracts, verifies checksums, shows resource requirements,
# then prompts for confirmation — requires an interactive terminal on both
# stdin and stderr)
oxo-flow run --bundle pipeline-bundle.tar.zst -j 16

# Skip confirmation for CI/scripts (also required when stdin is redirected
# or with --json, which is always non-interactive)
oxo-flow run --bundle pipeline-bundle.tar.zst -j 16 --yes

# .tar.gz format also supported
oxo-flow run --bundle pipeline-bundle.tar.gz -j 16 --yes

# Pull from remote and execute in one step
oxo-flow pull gh:user/repo@v1 && oxo-flow run --bundle repo-bundle.tar.zst -j 16 --yes
```

Bundles published with `publish --sign-key` carry an ed25519 manifest
signature. `run --bundle` verifies it after the checksums and aborts before
execution if the manifest or signature was altered; unsigned bundles keep
the checksums-only behavior (see `publish` → Bundle Signing).

### Pilot runs and scale-up

For a large cohort, run a fast pilot on a subset first; the checkpoint
then skips the pilot samples when you scale up. `--samples` needs a
workflow that *has* a sample dimension (`sample_pattern`,
`[[sample_groups]]`, `sample_groups_file`, or `[[pairs]]`): a
workflow with none rejects the flag with
`--samples matched no samples in this workflow`.

```bash
# Pilot: run the full pipeline on the first 2 samples only
oxo-flow run pipeline.oxoflow --samples first:2

# Or name the pilot samples explicitly (combines with first:N)
oxo-flow run pipeline.oxoflow --samples first:2,NA12899

# Scale up: no flag needed — completed samples are skipped automatically
oxo-flow run pipeline.oxoflow

# Preview the pilot plan without executing — with a checkpoint present,
# dry-run also predicts what will actually re-run (and what stays
# protected); see dry-run's "Checkpoint-Aware Rerun Preview"
oxo-flow dry-run pipeline.oxoflow --samples first:2

# Fix a config bug found by the pilot — only affected rules re-run
# automatically (see "Config changes" below); use --rerun to force everything
oxo-flow run pipeline.oxoflow --rerun
```

`--samples` filters every sample source (sample groups, `sample_pattern`
discovery, and experiment/control pairs). `--rerun` re-executes the rules
selected for *this* run even when outputs are up to date — combine it with
`--samples` to re-run just the pilot subset while keeping the other
samples' completed records.

After a `--samples` run, a **pilot summary** is printed: samples run,
wall time, per-sample time, and a linear projection for the full cohort.
Scientific-preflight findings are reported as **distinct findings with
their instance counts** — one template rule appearing once per sample shows
as `1 distinct finding (3 instance(s))`, not `3 finding(s)`. When the
workflow enables `[ai]`, a plain-language pilot report (health assessment
and scale-up advice) is appended automatically.

### Incremental data arrival: `--samples ready`

Sequencing centers deliver data in batches, so a cohort's fastq files
trickle in over days. Instead of waiting for every sample, run the analysis
as data arrives:

```bash
# Which samples can be processed right now, and what is still missing?
oxo-flow dry-run pipeline.oxoflow
#   Sample readiness: 87/100 complete, 13 waiting
#     ⏳ NA12891 (missing: data/NA12891_R2.fastq.gz), …

# Run only the samples whose entry inputs are complete
oxo-flow run pipeline.oxoflow --samples ready

# … more data arrives …
oxo-flow run pipeline.oxoflow --samples ready
#   Done: 5 succeeded, 87 skipped — the checkpoint skips completed samples
```

A sample is **ready** when every external input belonging to it exists —
that is, every rule input (after wildcard and `{config.x}` expansion) that
the workflow itself does not produce. Files declared in a rule's
`protected_output` count as workflow-produced (a rule may declare expensive
secondary artifacts only there, and downstream `expand_inputs` consumers
read them during the run). Intermediate products are never
checked (producing them is the DAG's job), and `optional = true` rules do
not block readiness (the executor skips them when their inputs are absent).
Relative paths resolve against the workflow file's directory (or
`--workdir`) — the same place rules actually run from. When `--workdir`
differs from the workflow directory, an input the run's
[workdir source linking](#custom-working-directory) will actually
materialize from the workflow repository counts as present, so source-view
availability agrees with what a plain `run` in that workdir links (issue
#1644). Skipped input classes (ancient, `expand_inputs_baked`, remote,
chunks, cleanup, `[[references]]` outputs), directory targets, repo-relative
targets containing `..` (not linked — use the normalized path), unusable
workdir parent paths, and workdirs inside the workflow repo are never counted
as materialized. Inputs that belong to no specific sample are reported
separately as `missing_global` and do not mark individual samples waiting.

Semantics:

- `ready` is a special `--samples` value, not a new syntax: it resolves to
  the names of ready samples and combines with `first:N` and explicit names
  as a union. Because it is reserved, a sample literally named `ready`
  cannot be selected by name.
- With zero ready samples `run` aborts and lists the waiting samples;
  `dry-run --samples ready` instead reports the full cohort state and exits
  0 as a no-op preview (nothing is runnable yet, which is a fact, not an
  error). Its JSON document carries an empty `plan`, the full `samples`
  block, and the additive `nothing_runnable: true` marker — never a
  wildcard-expansion failure.
- For `[[pairs]]` workflows, a pair is kept only when **both** experiment
  and control inputs are complete; otherwise it is skipped with a note.
  Missing files that belong to no specific sample (shared references) are
  reported as workflow-level inputs.
- The report is also available as JSON via `dry-run --json` (the `samples`
  block), and `--samples ready` works in `test --run` as well.

---

## Background runs (`--background`)

`run --background` (and `resume --background`; `--detach` is an alias)
detaches execution into a background process and returns to the shell
immediately:

```bash
# Foreground prints one line and exits 0; the run continues in the background
oxo-flow run pipeline.oxoflow --background
#   started in background (pid 48291) · log: .oxo-flow/logs/oxo-flow.log ·
#   monitor: oxo-flow status .oxo-flow/checkpoint.json ·
#   wait: oxo-flow wait --workdir /data/run --checkpoint …/checkpoint.json ·
#   stop: kill 48291

# Detach a resumed run the same way
oxo-flow resume .oxo-flow/checkpoint.json --background

# Block from a script until the detached run finishes:
oxo-flow wait --workdir /data/run            # exit 0 ok, 1 failed, 3 timeout
```

Mechanics:

- The foreground process spawns a **detached child** that re-runs the same
  command with the detach flag (`--background` / `--detach`) removed — every
  other flag (`-j`, `--profile`, `--samples`, `--rerun`, `--log-file`,
  `--checkpoint`, …) passes through verbatim, so a background run behaves
  exactly like a foreground one: checkpoint, workdir lock, report
  snapshots, and resume semantics are unchanged.
- The child's stdout and stderr are redirected to the run log
  (`--log-file` if given, otherwise `.oxo-flow/logs/oxo-flow.log` in the
  workdir). In this mode the tracing tee is skipped on purpose — the
  redirect already captures everything, and a second writer would
  duplicate every line.
- The run log archives BOTH the structured tracing stream AND the
  user-facing progress narrative (`Running:` / `✓` / `Done:`) plus one
  JSON line per execution event (`workflow_started`, `rule_started`,
  `rule_completed`, `rule_failed`, `workflow_completed`) — the whole run is
  replayable from the single file. Failed rules emit
  `"event":"rule_failed"` (compact serde_json, no space after `:`) carrying
  `rule`, `exit_code`, `signal`, `retries`, and `duration_ms`, so
  `grep -c 'rule_failed' run.launch.log` counts failures without parsing
  the human-facing `✗` narration; `"signal":9` after an
  OOM-kill is the smoking gun distinguishing a memory-capped environment
  from a tool bug. `duration_ms` spans all attempts including retry
  delays, not just the final one. Staging failures (environment setup,
  security checks) never start a process, so they surface as
  `"event":"rule_completed"` with `"status":"failed"` and no exit
  code/signal instead.
- The child's pid is written to `.oxo-flow/background.pid` in the workdir
  (also shown in the summary) while the run is in flight; the file is removed
  when the child exits — including the signal-termination path, so a stale
  pid never survives a finished run.
- The run's own terminal outcome is written to `<checkpoint>.status`
  (beside the checkpoint; `running` once the workdir lock is held, then
  `succeeded`/`failed` with the error text). Per-checkpoint placement keeps
  variant runs in one workdir from aliasing each other.
  [`oxo-flow wait`](wait.md) uses it to distinguish a preflight refusal
  from a previous clean checkpoint.
- The child gets its own process group, so it survives terminal close and
  Ctrl-C at the shell — it keeps running until it finishes or is killed.
- The foreground exits **0** once the child is spawned; it does not wait.
  If the spawn fails (for example because another run already holds the
  workdir lock), the foreground exits nonzero with the reason.

Which commands accept `--background`:

- `run` and `resume` — the only long-lived terminal-bound commands.
  Cluster runs go through `run --profile <name>` and therefore detach the
  same way: `run --profile slurm --background` submits and polls the
  cluster jobs entirely inside the background process.
- `dry-run` intentionally does not: a preview is fast and read-only —
  keep it in the foreground.
- Other commands (`pull`, `test`, `export`, `ai`, …) are either quick or
  one-shot; run them before the background run and keep them foreground.

Monitoring a background run works exactly like a foreground one: poll
`oxo-flow status .oxo-flow/checkpoint.json` (or `status --timing`), read
the run log, and check the report snapshots in `.oxo-flow/reports/`. For
scripted supervision, [`oxo-flow wait`](wait.md) blocks until the run
finishes and returns a structured exit status (0 success, 1 failed or
incomplete, 3 timeout, 4 no run found) — the native replacement for a
poll-for-output-files shell loop. Stop a background run with `kill <pid>`
(Unix) or `taskkill /PID <pid>` — the pid is in the summary line and
(while the run is in flight) in `.oxo-flow/background.pid`.

Notes:

- The global `--json` is **rejected** with `--background`: the foreground
  only launches the detached child, so there is no run summary to emit.
  Drop `--json` or run in the foreground to get the machine-readable
  summary.
- Bundle runs need an explicit `--workdir` (the bundle's extracted
  directory is created per-process, so it cannot be predicted from the
  foreground invocation) and `--yes` — a detached child cannot prompt.
  `--workdir` is also what bundle discovery consults as a fallback: a
  `sample_pattern`/`pairs_pattern` that matches nothing inside the
  extraction is retried against the workdir.
- The detach flag is a launcher flag, not a workflow setting: the child
  re-parses the remaining argv, so flag ordering rules (command flags
  before `KEY=VALUE` overrides) apply to the whole command line as usual.

---

## Checkpointing and Resuming

oxo-flow automatically persists execution state to a **checkpoint file** after every rule completion. This enables:

1.  **Resuming failed runs**: If a job fails or is interrupted, simply run `oxo-flow run` again. The engine will skip all rules already marked as `completed` and resume from the first pending task.
2.  **State Inspection**: Use the [`oxo-flow status`](./status.md) command to view the progress of a run from its checkpoint file.

A rule whose latest execution state is non-terminal — a `rule_runs` record
reading **`running`**/`pending`, or the persisted spawn-time **`running`**
set a local `SIGKILL` leaves behind (no execution record at all) — never
passes the freshness gate: on restart the engine re-runs it instead of
trusting the partially-written outputs, so a killed job's half-finished
outputs are not mistaken for finished work. Loading clears the stale
`running` mark into a durable interrupted marker; the interrupted rule and
its completed downstream closure are invalidated and forced to re-execute,
and the marker is cleared when the rule reaches a terminal execution verdict.
A stale marker for a rule removed from the workflow, or for a rule skipped by
a `when` gate (and the dependents the source-aware plan actually prunes — a
dependent whose hard input file already exists is not pruned and stays an
interrupted seed that re-executes with its completed downstream), has its
transient running state cleared (so `status` does not show a phantom running
rule) while a durable
`rerun_required` veto is retained — when the rule becomes eligible again
(gate re-enabled, rule re-added), its partial outputs are still re-executed,
never trusted as up-to-date. Its non-terminal `rule_runs` record is rewritten
to terminal `skipped` with the reason while preserving history. During a
`--samples` pilot/subset run removed-rule pruning is skipped entirely
(including rules genuinely removed from the workflow), so no configured
instance loses its interrupted marker; a later full run prunes genuinely
removed rules and re-executes unselected instances. Rules with no checkpoint
entry at all keep their historical freshness semantics — output existence
alone decides, as before. `status` reports the running or interrupted rules
(see [status](status.md#running-and-interrupted-rules)).

Every successful rule also records a declared-output manifest, and `resume`
verifies it by default — a completed rule whose artifact was truncated or
rewritten after the run re-executes together with its completed downstream
instead of being reported up to date (`run --verify-outputs` applies the same
check to a plain run).
See [Output manifests and strict resume verification](#output-manifests-and-strict-resume-verification).

### Checkpoint write protocol (debounced saves)

The engine serializes the whole checkpoint state as compact JSON and
persists it through a single ordered writer: a save stages its snapshot
under the checkpoint mutex, then writes + fsyncs + renames it OUTSIDE the
mutex, so rule bookkeeping never queues behind another save's disk I/O
(issue #1520 OPT-03). Two properties are pinned by that design:

- The durable file never regresses. Saves carry a sequence number issued in
  mutation order; a save whose state a strictly newer durable snapshot
  already contains is skipped, and every `Ok` from a save means the
  caller's mutations are on disk. Legacy pretty-printed checkpoints load
  unchanged — the compact form is a write-format change only.
- Saves batch instead of writing whole-state twice per rule. Rule
  completion records (success, failure, and every skip flavor) land in
  memory first; ONE durable write covers them together with the next
  dispatch batch's in-flight marks, immediately before any child of that
  batch starts. When nothing dispatches, a debounced flush fires once
  16 unrecorded completions have accrued or 250 ms have passed — whichever
  comes first — and the run's final settlement (including the fail-fast
  abort path) always flushes what is left before it reports. The bound is
  on flush *eligibility*, not wall-clock delivery: the flush condition is
  evaluated per scheduler loop round, so an idle loop's earliest wakeup is
  the ~30 s watchdog tick — a buffered terminal waits at most until the
  next round (or the settlement), never silently past the run's end.

The crash contract that follows (this is the documented kill-window
behavior): a `kill` between a rule's terminal transition and the write that
persists it leaves the checkpoint showing the rule `running`, so the next
run re-executes it — and never trusts its outputs (the load phase turns the
stale `running` mark into a durable interrupted marker, and the interrupted
rule plus its completed downstream are invalidated and re-run). The same write covers
the producer's terminal record and the dependent's in-flight mark *before*
the dependent's child starts, so a dependent can never be dispatched on a
checkpoint that does not already prove its producer finished; if that write
fails, dispatch aborts fail-closed instead of starting children under a
checkpoint that cannot record them (a warning would hide exactly the
crash-honesty hole #685/#1083 closed). A `SIGKILL` therefore costs at most
re-execution of the rules whose records were still in flight — never
silent reuse of unverified outputs.

One diagnosability trade is deliberate: because the `-j` running-count slot
is freed at child exit (before post-run bookkeeping), a rule whose child
succeeded but whose bookkeeping then hangs (a blocked stat on a dead NFS
mount, a stuck manifest hash) is no longer in the watchdog's running set —
the pre-OPT-03 watchdog would have narrated it every 30 s and eventually
re-queued the rule, which after a successful child meant killing a finished
rule and re-running it wholesale. The hang now parks the run until the
outer watchdog/deadlock boundaries instead; a stuck bookkeeping rule is
visible in `status`/the run log, and the requeue regression is the price.

Reading the checkpoint back is stat-first and size-capped
(`OXO_FLOW_CHECKPOINT_MAX_BYTES`, default 64 MiB): a path that exists but is
not a regular file — a FIFO, socket, or device, where opening a writer-less
FIFO would block forever — is refused without being opened, and a regular
file over the cap is rejected with its size and the cap named instead of
being buffered whole only to fail parsing. A missing checkpoint keeps its
historical behavior. Every checkpoint reader shares the gate: `run`/`resume`
replay, `status`, `wait`, `report`, `repair`, and the web run-monitor
endpoints. The default was 256 MiB before the tails moved into per-run
sidecars (issue #1520 OPT-02) — a **legacy** checkpoint that still carries
full inline tails can exceed 64 MiB, and reading one needs
`OXO_FLOW_CHECKPOINT_MAX_BYTES` raised.

On a **cluster** run the checkpoint also carries each accepted scheduler job
id plus the run's profile/backend, so `oxo-flow resume` does not blindly
re-run a rule whose job may still be live: it re-attaches through the
recorded profile, waits for the recorded jobs to settle, adopts verified
terminal successes, and re-runs only proven failures — or, with
`--abandon-jobs`, cancels the recorded jobs first. Without a usable profile it
fails closed, naming the jobs. A plain `oxo-flow run` does not reconcile; use
[`resume`](resume.md#cluster-runs-re-attach-or-abandon) after a crashed or
interrupted cluster run.

### Variant checkpoints (`--checkpoint`)

The default checkpoint is **per workdir** (`<workdir>/.oxo-flow/checkpoint.json`),
so running a `pipeline.smoke.oxoflow` variant next to `pipeline.oxoflow` in
the same directory shares one file. The engine detects the workflow
identity mismatch and ignores the other workflow's completed/failed records
— correct, but the variant runs are then silently non-reusable. Pass one
checkpoint per variant to make each first-class:

```bash
oxo-flow run pipeline.smoke.oxoflow --checkpoint .oxo-flow/smoke.checkpoint.json
oxo-flow resume .oxo-flow/smoke.checkpoint.json   # resume the smoke variant
oxo-flow status .oxo-flow/smoke.checkpoint.json   # inspect it
```

An explicit path wins over the workdir-derived default for load **and**
save. Relative paths resolve against the process working directory, like
every other `--checkpoint`-style argument.

### Metadata Directory

By default, checkpoints are saved in a hidden `.oxo-flow/` directory located in the same folder as the workflow file.

- **Filename**: `checkpoint.json` (the name is always the same regardless of workflow name)

### Rule run records in the checkpoint

Each executed rule carries a `rule_runs` entry in `checkpoint.json` with the
expanded command, the process exit code, a bounded stdout/stderr tail, the
resolved
report caption, and (since the cancellation-semantics change) the terminal
**`status`** (`"failed"`, `"cancelled"`, `"timed_out"`, …), the
**`skip_reason`** when the rule did not run to completion, and the
terminating **`signal`** when the process died to one. The three newer
fields (`status`, `skip_reason`, `signal`) are optional and absent in
checkpoints written by older engines — consumers must infer legacy records
as before (failure when the rule is in `failed_rules`). Each entry also
persists the execution **`started_at`** and **`finished_at`**
timestamps, so status consumers can report a node's start alongside its
duration for both completed and failed rules
(see the web API's [Run Status](../reference/web-api.md#run-status));
both are absent in legacy checkpoints and for rules whose execution never
started.

Timestamp semantics: the engine stamps
**`enqueued_at`** when an execution attempt is submitted and stamps
**`started_at`** only after the rule has acquired its resources — the
moment actual execution begins. Their difference is the time the rule
spends waiting in the resource pool (same split as the cluster driver's
`queue_wait_secs`), and all wall-time reporting (`duration_ms`, the
report's Benchmarks `Wall Time` column, `benchmarks.wall_time_secs`) is
measured from `started_at`, so a rule parked behind busy resources never
inflates its reported runtime. The checkpoint persists these timestamps in
the `rule_runs` entry itself (alongside the resulting wall time via
`benchmarks.wall_time_secs`), and cluster runs additionally persist the
split per job as `queue_wait_secs` in `jobs/<rule>/status.json` (see
[What a finished job records](#what-a-finished-job-records)). `enqueued_at`
remains in-memory only.

The tails live in two places (issue #1520 OPT-02):

- **Checkpoint inline excerpt** — at most **2 KiB per stream** (the first
  1 KiB + the last 1 KiB, joined by the same `…` marker), stored in
  `rule_runs[*].stdout_tail`/`stderr_tail`. This is what `status`, the web
  monitor, and the AI diagnostics see: enough to classify a failure without
  a noisy tool bloating every later checkpoint rewrite (a 64 KiB-per-rule
  tail used to inflate a 100-rule noisy checkpoint 54×). Set
  `OXO_FLOW_TAIL_EXCERPT_BYTES` to change it (bytes; `0` records no inline
  excerpt at all — sidecar-only; an invalid value falls back to the default
  with a warning).
- **Per-run sidecar tail** — the full capped tail (at most **64 KiB per
  stream by default**, exactly the old inline contract) is written once per
  terminal attempt to `.oxo-flow/rule-logs/<instance>.{stdout,stderr}.tail`
  beside the checkpoint, and referenced from the `rule_runs` record
  (`*_tail_sidecar` path + exact byte length). Instance names are
  percent-encoded for the filesystem (`:` → `%3A`), so `trim:fastq` and
  `trim_fastq` can never share a file. A quiet rule whose output fits the
  excerpt writes no sidecar at all. Sidecar writes are staged but **not
  fsynced** and best-effort: a write failure simply leaves no sidecar and
  the excerpt stands — a diagnostic never fails the rule. Sidecar bytes are
  bounded by 2 × rules × `OXO_FLOW_OUTPUT_TAIL_BYTES` and die with the run
  workdir.

`OXO_FLOW_OUTPUT_TAIL_BYTES` remains the full-tail (sidecar) cap (bytes; an
invalid or zero value falls back to the default with a warning), e.g.
`OXO_FLOW_OUTPUT_TAIL_BYTES=10485760` (10 MiB) for error-heavy tools whose
message scrolls past the tail. The in-RAM capture window widens to match
when the setting exceeds its 1 MiB floor — budget roughly 2 × (1 MiB +
tail) of RAM per running job. Tails are bytes-bounded, so a multi-byte
UTF-8 cut lands on the nearest character boundary (rounding down).

Readers resolve the full tail through a stat-first gate: a missing,
non-regular (FIFO/socket/device), truncated, or oversized sidecar is
reported as **unknown** — the excerpt still renders plus an explicit
"unavailable" note — never as an empty success. Checkpoints written before
OPT-02 carry the full tail inline with no sidecar reference and stay
readable as-is.

#### Declared `log` files vs captured tails

A rule's declared `log` path is separate from this capture: the engine
creates the log's parent directory, but the file only gains content when
the rule's shell redirects into it (`2> {log}`) and the tool writes to
stderr. Many bioinformatics tools self-log to their own location instead
(e.g. a `logs/<date>.txt` file they manage themselves), leaving the
declared log empty — **an empty declared log never means no diagnostics
were captured**; the tails above are persisted in `rule_runs` regardless.
When a rule succeeds, its declared log is empty (0-byte file or empty
directory), *and* both captured tails are empty too, the run emits one
Info-level hint that the tool likely self-logs elsewhere — quiet tools
with output in any of the three stay silent.

### Workflow version in the checkpoint

When the workflow file lives inside a git repository, oxo-flow records the
repository's **HEAD commit SHA** in the checkpoint (`workflow_git_sha`) at
run start. Every result set is therefore auditable to the exact workflow
version that produced it: `oxo-flow provenance verify` prints the SHA, and
report snapshots carry it through the checkpoint they embed.

The engine also records a **content digest of the top-level workflow file as
read at run start** (`workflow_content_hash`, a `sha256:<hex>` of the file)
and whether the workflow file had **uncommitted changes**
(`workflow_git_dirty`). For a `[[include]]` workflow the digest covers the
top-level file only — the complete identity is that file plus the
separately recorded include resolutions (`include_resolutions`, the
per-include checkout SHAs). The HEAD
SHA alone cannot tell two runs of the same uncommitted file apart — when
the tree is dirty, the content hash is the authoritative record of which
bytes executed, and it changes with every edit. The run log header
(`.oxo-flow/logs/oxo-flow.log`) carries all three values.

Two runs of the same file invoked with **different `--arg KEY=VALUE`
overrides** share that raw digest (it hashes bytes, not the resolved
workflow), so the checkpoint additionally records an **override-aware
fingerprint** (`workflow_resolved_hash`): a `sha256:<hex>`
over the raw digest combined with the engine's resolved config snapshot
(the same order-independent map that drives config-change invalidation —
post-override, post-profile, post-expansion; engine-injected keys
excluded; sensitive values stored as digests). Override-driven runs of one
file never collide on it. It is a run-to-run identity label, not a
re-derived claim: `provenance verify` re-checks the raw content digest
(an edited workflow is a verification failure), while reproducing the
fingerprint would need the full invocation context. See
[Workflow Versioning](../reference/versioning.md) for the full model.

The lookup is best-effort — running outside a git repository simply omits
the SHA and dirty fields and never fails the run. Commit your workflow
before running to get fully version-audited results. See
[Workflow Versioning](../reference/versioning.md) for the full model.

### Include resolutions in the checkpoint

Every `[[include]]` that pins a git repository (`repo` + `ref`) records
**the exact commit SHA its checkout resolved to** at parse time, in the
checkpoint (`include_resolutions`, keyed `repo@ref path` → SHA). Branch
and tag pins re-fetch on every activation — the workflow file alone cannot
prove which module content a past run actually used — so this per-include
SHA is the evidence a run/resume pair needs that the modules did not drift
between the two. The field is absent for workflows without repo includes,
and recording it is best-effort (an unreadable checkout logs a warning and
records nothing, never failing the run). The run report's Provenance
section lists one row per include. See
[Workflow Versioning](../reference/versioning.md) for the full model.

### Environment-lock identity in the checkpoint

Every run records a per-rule **environment-lock identity** in the checkpoint
(`env_lock_identity`, keyed by rule name). It is a self-describing
`"<kind>|<value>"` string a caller can compare across hosts:

- container backends (`docker`/`singularity`) record the resolved image
  **digest** (`repo@sha256:…`), never just the tag;
- env backends (`pixi`/`conda`/`mamba`/`venv`) record a deterministic,
  key-ordered SHA-256 **lock hash** over the resolved spec files (including the
  sibling `pixi.lock`) — stable across hosts;
- the `system` backend (or a rule with no lockable environment) records the
  explicit sentinel `system|unavailable`.

When a value cannot be resolved offline (e.g. a container digest the runtime
cannot report without a pull) it records the explicit sentinel `…|unresolved`
rather than a fabricated digest. Use
`oxo_flow_core::env_lock::env_lock_is_resolved(value)` — or read the
`env_lock_identity` object from `provenance verify --json` — to tell a resolved
lock from either sentinel. The field is absent when no rule needs it
(legacy-skip convention). It exists so a cross-architecture comparison can
**prove or deny** environment-lock equality instead of assuming it; the
measurement protocol lives in
`docs/superpowers/audits/cross-arch-provenance-2026-11-19.md` (§7a).

A Kubernetes cluster run additionally records **which container image each
planned rule was to run as** (`cluster_images`, keyed by rule instance),
written at submit time: the rendered `image:` reference, the
workflow-declared spec, and a digest only when the submit host's local docker
daemon could report one offline. A rule whose environment could not be rendered
as an image is recorded as `wrapper-fallback`, and a rule with no environment at
all as `system`. `provenance verify` prints the map; see
[Provenance → Cluster image identity](provenance.md#cluster-image-identity)
for what is and is not bound.

### Run logs

Every run — and `resume`, which re-enters the same path — archives its own
log under the workdir:

- **`.oxo-flow/logs/oxo-flow.log`** is always the *latest* run; on each new
  run the previous log rotates to `.oxo-flow/logs/oxo-flow.log.1`, then
  `.2`, … up to `.9` (the oldest backup is deleted). `--log-file PATH`
  overrides the location; the same rotation applies to `PATH`.
- The log header names the exact workflow version that produced the record:
  timestamp, oxo-flow version, full command line, workflow path,
  `workflow_name`, `workflow_version`, `git_sha` (the repository HEAD
  recorded by the run — see [Workflow Versioning](../reference/versioning.md)),
  and workdir.
- The engine's tracing stream (rule start/finish verdicts, warnings, errors)
  is written into the log alongside stderr. Logging is best-effort: if the
  file cannot be opened or written, the run continues with stderr-only
  logging and a warning. Dry-run remains stderr-only.

### Report snapshots

After every run (and resume) — unless `--no-report-snapshot` is given —
oxo-flow writes a JSON report snapshot of the final checkpoint:

- `.oxo-flow/reports/report-<UTC timestamp>.json` — the full report data
  model, so a run leaves a machine-readable report behind with no
  reporting step needed (a `-N` suffix is used when two snapshots land in
  the same second)
- `.oxo-flow/reports/index.json` — a JSON array of
  `{generated_at, workflow, checkpoint, report}` entries, kept sorted by
  `generated_at`; the last entry is the newest snapshot

Snapshot failures are warnings — a reporting hiccup never fails a run.
`oxo-flow report` with no `-o` writes auto-discovered reports into the
same `.oxo-flow/reports/` directory.

### Config changes and precise invalidation

The checkpoint records a snapshot of the effective config values and a
structural fingerprint of every completed rule. On each run, oxo-flow
compares them against the current workflow:

- **Changed config keys** invalidate exactly the rules that reference them
  **plus their DAG downstream**; unrelated completed rules keep their
  checkpoint records. How a rule references a key decides the verdict:
  - A key **interpolated** into `shell`, `script`, `input`/`output` paths,
    `envvars`, or `params` (`{config.<key>}`) always invalidates — the new
    value bakes straight into the command or paths.
  - A key referenced only inside a **`when` condition** invalidates only
    when the condition's truth value actually flips under the new config.
    A toggle that leaves the gate true (or false) — e.g.
    `(config.refine_bins || config.run_checkm)` switching which term is
    true — reuses the completed rules instead of re-running hours-long
    chains whose inputs and commands are identical. Flipping a
    gate in either direction still invalidates: the engine pre-marks
    completed rules without re-evaluating `when`, so only plan-time
    detection can retire a now-skipped producer or cascade a newly-activated
    one to its consumers.
- **Edited rule definitions** (shell, scripts, inputs, outputs, environment, …) are
  caught by the per-rule fingerprint and invalidate the same way. The summary
  names what changed — `rule definition changed: <rule> (<fields>)`, e.g.
  `rule definition changed: one (shell)` or
  `rule definition changed: call (environment: images/a.sif → images/b.sif)`
  (issue #1719); the detail comes from per-field digests stored in the
  checkpoint, so checkpoints written before the upgrade print the bare rule
  name. A local singularity image (`singularity = "images/tools.sif"`) is
  identified by its resolved canonical path, size, and mtime rather than by
  the text of the path, so pointing the rule at a different link to the same
  untouched image does not re-run it, while an in-place rebuild or a symlink
  retarget does — a changed image path reports the old → new environment
  summary, and an in-place rebuild of the same path reports `environment`
  alone.
  A file-backed environment spec (pixi manifest, conda/mamba YAML, venv
  requirements) is fingerprinted by **content**, not just by the path the
  rule names — pixi specs also cover the sibling `pixi.lock`, since a lock
  re-pin changes exactly which packages the environment materializes.
  Editing any of these files in place invalidates the rules that reference
  them. A rule's `script =` file is fingerprinted by content too: the
  declared path **and** the file's SHA-256 are part of the rule identity.
  Editing a script file in place re-executes the rules that use it (the
  probe behind the `fingerprint.script_content` docs claim edits the script
  between two runs and requires the rule to run again); the same edit fails
  `lock --check` / `run --locked` as `LOCK-008`. The declaration may be
  interpreter-led (`script = "python scripts/gen.py"`,
  `bash scripts/x.sh`, `/usr/bin/env python scripts/x.py`), including
  path-qualified or version-suffixed interpreter names (`/usr/bin/python3`,
  `python3.11`): the fingerprint and lock follow the script argument, not
  the interpreter token; separate-value flags (including Julia and Ruby
  options) are consumed, plain `R`'s `--file=FILE`/`-f FILE` names the
  script (not `Rscript`, whose `--file FILE` form leaves `FILE` as the
  positional script), and inline-code and module forms have no script file,
  and a path-qualified first token sharing an interpreter basename
  (`scripts/R`, `scripts/env`) is
  a bare script path unless its path looks like an interpreter location (a
  `bin`/`shims` component or an `/opt` path). A shell-expanded token (`$PWD/…`, `~/…`,
  `$VAR`, backticks) or a form with no identifiable script file
  (`python -m module`) is left to the shell — no content tag and no lock pin
  (never a permanently `unresolved` lock); a shell-quoted or escaped literal
  path is resolved as one word and content-checked like any static path
  (`$`, backticks, and `{...}` placeholders stay dynamic even inside
  quotes). Wildcard/`{config.*}` expansion happens before the fingerprint in
  a run (`expand_wildcards` → change detection), so each expanded
  per-instance
  script path **is** content-checked; only the as-authored declaration seen
  by `validate`/`lint` and the workflow lock cannot resolve a wildcard
  statically.
  Checkpoints written before the content tagging lack these digests,
  so the first run after that upgrade re-runs rules with file-backed
  environments and rules with readable scripts once (the same
  safe-but-costly bootstrap as the config-tracking baseline below).
- `samples_list` / `samples_<group>` are engine-injected and never trigger
  invalidation, so toggling `--samples` between runs stays cheap. This
  covers rules whose input list is baked from an injected key
  (`expand_inputs` over `config.samples_list`, a gather-rule pattern):
  their rule fingerprint and input manifest change with the selection, and
  oxo-flow treats that change as non-invalidating. When such a rule is
  skipped because of a selection change, `run` prints a warning naming the
  rule — **its outputs still reflect the previous run's full sample set**,
  and `--rerun` is the documented way to regenerate them under the new
  selection. The exclusion is narrow and verified: the rule's other
  definition fields must be byte-identical, and the current input file set
  must be exactly reproducible from the injected value with unchanged
  content — any genuine edit still invalidates. Checkpoints written by
  older binaries lack the input-excluded fingerprint, so the first subset
  run after an upgrade may re-run such a rule once (safe default).

```bash
# min_quality is interpolated by fastp_trim; only it and its downstream re-run.
# A flag toggled in a when-only rule whose gate stays true re-runs nothing —
# the run reports those rules as reused instead.
oxo-flow run pipeline.oxoflow min_quality=30
```

```console
Config change:
  min_quality: 20 → 30
  when-condition unchanged, reused: bin_classify
  → invalidated 3 (1 directly affected), re-running 3/10 this run, skipping 7
  ⊝ index_reference (already completed)
  Running: fastp_trim
  …
```

When a `when` gate closes at execution time, the rule is reported under
**Skipped (when condition false)** with a `⊘` marker (or `⊝` in the
config-change reuse view) — a gated-off rule is a skip, never a failure
(see [status](status.md#when-gated-off-rules) for the checkpoint-side
display, including legacy checkpoints that carry stale `failed_rules`
entries). In the local executor, the `when` gate dominates
blocked-dependency classification for plan-time-decided false conditions: a
`when`-false rule downstream of a skipped optional producer or a failed
upstream skips by its own condition and is never counted in `failed` or
`blocked`, matching the `dry-run` `skip-when-condition` verdict. Runtime-reader
conditions that defer at plan time (`reads_count`/`wc_lines`/`file_size`/
`regex_extract`/`json_value` over missing or pending files) are not decided false and
cannot bypass blocked classification. On `run --profile`, plan-time
gated-off rules are pruned from submission (omitted from cluster result counts
rather than skipped), and blocked propagation runs before the dispatch-time
runtime `when` gate, so a runtime-false rule downstream of a failed upstream
can be recorded blocked.

Rules changed by a transformed split set (`transform.split.values_from`)
are detected through their baked input lists, so chunked rules re-combine
correctly when the split values change.

**Limitations** (correctness-first, documented deliberately):

- Changing `threads`/`memory` (performance knobs) does **not** invalidate
  results; changing anything else in a rule — including shell comments —
  does.
- A checkpoint written before config tracking was introduced is adopted as
  a one-time baseline: the first post-upgrade run reuses everything and
  records the snapshot; changes made before that baseline cannot be
  detected. The same applies to the per-rule `when` verdicts behind
  gate-aware reuse: a pre-verdict checkpoint invalidates when-referencing
  rules once on the first changed-key run, records their verdicts, and
  reuses stably from then on.
- Config values declared `sensitive` are stored in the snapshot as SHA-256
  digests, never as plaintext.
- Concurrent `oxo-flow run` invocations on the same workdir are prevented
  by an exclusive lock on `.oxo-flow/lock` (held for the whole run). The
  second invocation fails with a clear error instead of silently racing on
  `checkpoint.json`; the lock releases automatically when the first process
  exits (even on a crash). `clean` refuses to delete while a run is active
  unless `--force` is given.

### Input changes and manifest invalidation

The checkpoint also records an **input manifest** for every completed rule:
the file set its inputs resolved to at completion time, with each file's
path, size, and modification time — plus a content hash for files up to
64 MiB. Entries also record whether the file is a **symlink** and, if so,
its recorded target. On every run, oxo-flow re-resolves the inputs and
compares:

- **Literal glob inputs** (`data/*.txt`) detect added and removed files —
  a new file matching the glob rebuilds the rule (and its DAG downstream).
- **Directory inputs** (e.g. `input = ["results"]` — a path that resolves
  to a directory) are listed recursively, so files added or changed anywhere
  inside invalidate the rule. `Dir` inputs with a `pattern` filter track
  only matching files.
- **Plain file inputs** are content-addressed up to 64 MiB: a same-size
  rewrite is detected even when the mtime is preserved, and a mere `touch`
  no longer invalidates. Larger files compare size and mtime, closing the
  same stale-reuse hole for ordinary files.
- **`expand_inputs`-baked inputs** whose producer is `when`-gated off under
  the active config are tolerated as absent: the manifest records the
  existing subset instead of erroring, so a no-op rerun does not
  invalidate the rule and cascade its producers. If a later
  config change produces the missing files, the manifest then mismatches
  and the rule invalidates — the flip is still caught.

When an invalidation is detected, the run output spells out WHAT changed,
one line per affected file. Each line reads
`path: <old size> @<old mtime> → <new size> @<new mtime>` followed by
these labels:

- `(content <h1> → <h2>)` — the content hash moved (files up to 64 MiB
  are hashed); shown alone when a same-size/same-mtime rewrite is
  caught by hash comparison.
- `(TRUNCATED)` — the file collapsed to 0 B: the vendor-data incident
  shape a write through a symlinked input path produces (the shell
  truncates the target before the command's bytes land).
- `(removed)` / `(added)` — the file disappeared from, or appeared in,
  the tracked set.
- `[symlink]` — the path resolves through a symlink on the recorded or
  the current side (recorded symlink facts are display-only and never
  invalidate by themselves).

For example (from the verification of this feature):

```
  · raw/S1.fq: 22 B @2026-10-27T03:08:41Z → 0 B @2026-10-27T03:08:42Z (content sha256:b29f0d4b37f… → sha256:e3b0c44298f…) (TRUNCATED) [symlink]
```

A pure symlink-target flip with unchanged size/mtime/hash produces no
diff line at all (target facts are display-only); the target surfaces
only in the first-seen notice below.

A run also prints one first-seen notice per symlinked input —
`ℹ input <path> is a symlink → <target>` — collected across all completed
rules, deduplicated and sorted, whether or not anything invalidates. A
rewrite of identical size/mtime through a symlink leaves the manifests
matching (so nothing re-runs) but still names the path, because writing
to a symlinked input path writes THROUGH to its target — the exact
hazard behind irreversible data loss in real pipelines. The notice fires
once per run; it is not gated on the file changing.

- **Missing external source inputs fail fast before any work starts**:
  a required input that no rule in the DAG produces and whose concrete
  files are absent aborts the run before scheduling with
  `workflow is missing required source input(s) — no rule produces them`,
  naming each affected rule and pattern (exit non-zero). Previously a
  fully-completed checkpoint plus a deleted raw data file could exit 0
  from stale checkpoint credit ("re-running 0 producer rules"); that
  silent-success hole is closed. The gate never fires for generated
  intermediates (they have producers and are governed by the manifest
  cascade below), directory inputs produced by an upstream rule (any
  upstream producer writing under the directory satisfies it, matching
  the DAG's directory-edge inference; the consuming rule's own write-back
  outputs do not satisfy it unless an upstream rule also declares that
  shared path, so a fresh workdir needs no hand-made
  directory), `[[references]]` outputs (built later in the same run),
  inputs discoverable through the workflow's `sample_pattern` directory,
  when-gated-off rules, zero-fan-out scatter rules, or `optional` rules.
  `dry-run` applies the same gate read-only and refuses the same plan with
  the same wording (exit non-zero, `runnable: false`, a `MISSING_SOURCE`
  entry in `blocked`, and no suggested run command; issue #1646). Its
  suggested `To execute:` command mirrors the active invocation — including
  `--profile <name>`, `-d <workdir>`, selection flags, and non-sensitive
  config overrides (`--arg` before trailing positionals to keep the
  `--arg`-wins precedence; sensitive overrides omitted) — and a
  cluster-routed profile suggests `oxo-flow run --profile <name>` without
  the local `-j` counter (issue #1659). Deferred `output_pattern` consumer
  templates are inspected by cluster-routed `dry-run --profile` and
  `cluster submit` by template name; `run --profile` re-checks each
  runtime-discovered instance before submission.

```console
# a new file appears in data/ after the last run
oxo-flow run pipeline.oxoflow
```

```console
  ↻ input changes invalidated 2 rules: gather, report
  Running: gather
  Running: report
  …
```

Invalidated rules bypass the executor's freshness gate and re-execute even
when their outputs exist and look recent; downstream rules that consumed
their outputs rebuild in the same run.

**Limitations** (correctness-first, documented deliberately):

- Detection is a **hybrid policy**: files up to 64 MiB are content-hashed
  (`sha256`), so a same-size rewrite is detected even when the mtime is
  preserved — and a mere `touch` no longer invalidates. Larger files
  (multi-gigabyte intermediates) keep the size+mtime policy, like `make`
  and Snakemake's default mode: hashing every input on every run would cost
  O(total input bytes), prohibitive for bioinformatics-scale files. A large
  file rewritten with identical size and a deliberately preserved mtime is
  not detected; use `--rerun` to force. Legacy checkpoints (entries written
  before hashing) keep comparing size+mtime instead of invalidating
  everything once.
- **Within one run, an artifact is content-read at most once** (issue
  #1520): a per-run memo keyed by the file's stat identity
  (device + inode + size + nanosecond mtime) carries the producer's
  manifest hash to every consumer's input snapshot, the post-run re-check,
  and `--provenance` — without re-reading the file. This is a **weaker
  mid-run guarantee than earlier releases**: a rule's post-run input
  re-snapshot (the check that warns
  `an input changed while this rule was running`) no longer re-hashes an
  input whose size AND nanosecond mtime are unchanged since the pre-run
  snapshot, so a rewrite of a file ≤ 64 MiB that preserves both is **not
  detected within that run** — earlier releases caught it by re-reading
  every input after every rule. This is deliberately NOT an extension of
  the pre-existing > 64 MiB size+mtime policy (that policy concerns
  cross-run detection); it narrows only the mid-run warning. A rewrite that
  changes the size or the mtime still creates a new memo identity, hashes
  fresh, and is detected immediately. Detection across runs is unchanged:
  the next run computes fresh hashes and re-executes the rule, so stale
  reuse is never silently trusted. The memo lives for exactly one run —
  hashes are never carried across runs.
- Only one glob level is tracked per input pattern; brace-expansion
  patterns (`*.{txt,log}`) are not expanded by the manifest scanner, so
  their matched set is not tracked (the shell still expands them at
  runtime).
- Symlinked directories are recorded as single entries, never traversed
  (cycle-safe), so changes inside a symlinked directory are tracked at the
  symlink's own metadata level. Symlinked *files* are recorded with their
  symlink-ness and lexical target (see the first-seen notice above); the
  comparison follows the link's resolved content — a retarget to an
  identical-content file keeps the rule valid, while a write through the
  link invalidates like any content change.
- Rules that clean up their inputs at the end of a successful run
  (`transform.cleanup = true` chunk consumers) are not manifest-tracked:
  their inputs are engine-managed intermediates governed by the
  upstream-cascade invalidation instead.
- **Optional rules with permanently-absent inputs** (`optional = true` or
  `optional = "any"`): when a declared input cannot be resolved
  because its producer was never instantiated (an `input_groups` pattern
  that matched no files, or an endedness-filtered branch that never ran),
  the snapshot skips that entry and records a manifest for the inputs that
  do exist — the rule stays skipped/completed across runs instead of
  cascading a full re-run every invocation. The same grace applies during
  invalidation detection: a missing input with no producer in the DAG is
  absent by design for an optional rule, while a required rule with a
  missing input still invalidates (a deleted raw data file must re-run).
  A failed manifest snapshot is reported on stderr and in the run log
  (`⚠ could not snapshot inputs of rule …`) instead of being silently
  dropped.
- A checkpoint written before input tracking was introduced adopts the
  current file set as a one-time baseline (the first post-upgrade run
  reuses everything); changes made before that baseline cannot be
  detected.

### Vanished sample files (orphaned completions)

A [`sample_pattern`](../reference/workflow-format.md) discovery domain is
re-derived from disk on every run. Deleting a sample file therefore drops
its rule instances from the plan, but the checkpoint would otherwise keep
claiming them completed with their outputs still on disk. `run` persists
the discovered domain in the checkpoint (`sample_pattern_domains`, unioned
per declared pattern) and, on every invocation, compares it with the
current scan: completions whose sample vanished are reported instead of
silently disappearing from the plan:

```
Warning: 1 instance completed with sample_pattern 'data/{sample}.txt' whose sample file is no longer discovered — the checkpoint still claims it as complete, but it is not in the current plan; recorded outputs are left on disk (never deleted automatically):
  ⚠ count_auto-discovered_b — sample 'b' is gone from the discovery domain (recorded output: res/b.count)
  hint: restore the sample file to re-admit it (a changed input re-executes the rule); if the sample is retired, remove the stale output and completion record
```

Outputs are never deleted automatically. Restoring the sample file clears
the report; when its content changed, the normal input-manifest
invalidation above re-executes the rule. A `--target`/`--from-rule` subset
or a `--samples` filter is not an orphan — only instances absent from the
full plan and whose sample is gone from the disk scan are reported. The
same report appears in [`status`](status.md#orphaned-completions) and
[`dry-run`](dry-run.md#orphaned-sample_pattern-completions), including
their JSON forms.

### Output manifests and strict `resume` verification

Every successful rule also records an **output manifest** in the checkpoint:
each expanded declared output path with its size and, for
regular files up to `OXO_FLOW_MANIFEST_HASH_MAX_BYTES` (default 64 MiB), a
`sha256` content hash. It is written by both the local executor and the
cluster settle hook and does **not** require `--provenance` — the previous
default recorded output digests only when the run was explicitly opted in,
and never for files above 64 MiB, so a plain run → interrupt → resume
sequence could reuse a truncated artifact.

That manifest hash is also the one content read an artifact gets per run:
the producing rule's manifest populates a per-run memo (keyed by size +
nanosecond mtime identity), so the consumers' input snapshots, the post-run
re-check, and a same-run `--provenance` pass reuse the digest instead of
re-reading the file (issue #1520; see the guarantee and its one documented
exception under
[Input changes and manifest invalidation](#input-changes-and-manifest-invalidation)).
Hashes never cross a run boundary, and `--provenance` hashing no longer
runs under the checkpoint write lock — rule completions record
pre-computed digests instead of pausing behind one rule's output hashing.

`oxo-flow run` itself keeps the historical size+mtime freshness gate.
`run --verify-outputs` opts a plain run (for example a retry wrapper) into
the same strict check, and
[`resume`](resume.md#output-verification-strict-by-default) applies it by
default: a completed rule is reused only when its manifest verifies (every
declared output present, size match, content-hash match). A failure
re-executes the rule **and its completed downstream** with a warning naming
the rule, path, and reason — a dependent whose own output is intact but was
built from the damaged artifact must not stay skipped. `dry-run
--verify-outputs` previews this read-only, reporting the same failure
evidence and the completed-rerun closure scoped to the previewed execution
set under `output_verification` (see
[`dry-run`](dry-run.md#strict-output-verification-preview)). Consequences
worth knowing before a resume:

- **Legacy checkpoints** (no output manifest) re-run their completed rules
  once on the next `resume`; the fresh completions record manifests.
- **Outputs above the hash cap** record size only and count as unverified,
  so they re-run. `--provenance` does not relax this: its `checksums` map is
  a separate audit record and the manifest entry still carries no `sha256`.
  Raise `OXO_FLOW_MANIFEST_HASH_MAX_BYTES` for large BAM/CRAM/VCF artifacts
  (proportional hashing cost), or pass `resume --trust-mtime`.
- **Non-regular outputs** (directories) cannot be content-hashed and are
  treated as unverified under the strict default.
- `--trust-mtime` restores the historical size+mtime verdict for the whole
  resume (and cluster adoption).

Same-size corruption of an output above the cap is only detectable once the
cap is raised. The manifest is a reuse/verification record, not a
reproducibility guarantee: it proves the file on disk matches what this
engine recorded, not that the computation was scientifically correct. It is
also separate from `provenance verify`/`attest`, which audit the
`--provenance` `checksums` map — the manifest exists to gate reuse.

### Content-aware cutoff (`[engine] content_aware_cutoff`) {#content-aware-cutoff}

With `[engine] content_aware_cutoff = true` (default `false`, local `run` only), a downstream rule that would run only because an upstream rule ran again is skipped as up to date (`inputs unchanged, outputs up-to-date`) when the engine can prove nothing changed: every input and output has a recorded content hash that still matches, the input file set is unchanged, and the rule's fingerprint is unchanged. Hooks do not run, the recorded benchmark is kept, and the skip is recorded like any other up-to-date skip (so the resource ledger never counts it as executed). Anything unproven runs as usual — inputs or outputs above the hash limits, unhashed or legacy manifests, interrupted or `--verify-outputs`-invalidated rules and their completed downstream, rules whose own definition, config, `when` result or `--from-rule` forces them, and `temporary`/`checkpoint`/`output_pattern`/chunk rules. `--rerun` bypasses the cutoff, and cluster-submitted runs (`run --profile`) ignore the key. `dry-run` only annotates possible skips (`may be skipped if the output of X stays the same`; JSON `may_skip_if_unchanged`). See [Content-aware cutoff](../reference/dag-engine.md#content-aware-cutoff).

### Temporary rules (`temporary = true`)

Pipeline intermediates are usually the largest files in a run (per-sample
BAMs, unsorted alignments) and often useless once every downstream rule has
consumed them. Marking a rule `temporary = true` deletes its outputs after
a **fully successful** run — once every dependent has completed — and
records a **tombstone** in the checkpoint:

```toml
[[rules]]
name = "align"
output = ["aligned/{sample}.bam"]
temporary = true
```

This is checkpoint-aware, not a blind delete:

- A plain re-run **skips** the rule like any completed rule — the output is
  not regenerated just because it is missing.
- When a dependent actually needs the outputs again (its own outputs were
  deleted, its inputs changed, or the config changed), the producer is
  **regenerated first** (lazy cascade-up), then the dependent runs — the
  same order as the original run.
- Failed runs keep the outputs (the deletion only happens when nothing
  failed), so debugging a broken run never has to re-fetch intermediates.
- Leaf rules (no dependents) keep their outputs — there is no downstream
  work for them to enable.
- With an `[engine]` section present, the deletion is **disk-gated**:
  it only fires when free space at the workdir is below
  `reclaim_free_disk` at run end. With disk comfortable, the outputs are
  kept — so the next run skips the completed producer instead of
  re-materializing it — and one line explains the choice:

```console
  ℹ free space 39876544MB ≥ reclaim_free_disk 5120000MB — temporary outputs kept (disk pressure alone triggers re-materialization; remove the [engine] thresholds to always prune)
```

  If free space cannot be measured (non-Unix platforms), the outputs are
  kept as a precaution. Workflows without `[engine]` thresholds keep the
  historical unconditional deletion.

```console
  ↻ temporary outputs needed again — re-running 1 producer rule: trim_S1
  …
  ⊘ temporary outputs deleted for 'trim_S1' (1 file, regenerated on demand)
```

Dry-run predicts exactly when a tombstoned rule will regenerate
(`[rerun: upstream of X]`) — see
[Checkpoint-aware rerun preview](./dry-run.md#checkpoint-aware-rerun-preview).

### Disk-pressure monitoring (`[engine]`)

Large pipelines can fill a disk mid-run. Declaring an `[engine]` section in
the workflow makes the engine measure the working directory's free space at
startup, at every scheduling round, and every 60 s while work is parked:

```toml
[engine]
min_free_disk = "50G"        # floor — entering Hold below it
reclaim_free_disk = "100G"   # optional reclaim trigger; defaults to min_free_disk
```

The response ladder:

On every fully successful run, the end-of-run sweep that deletes
`temporary = true` outputs also emits one structured
`{"event":"end_of_run_sweep","duration_ms":…,"discovery_ms":…,
"candidates":…,"tombstones":…}` log record (issue #1520 OPT-10) —
`duration_ms` is the whole phase including the consumer-index build,
`discovery_ms` the per-candidate discovery share (the index-build pass is
inside `duration_ms` only), and `candidates`/`tombstones` the sweep's
work counts. A monitor can read sweep cost directly instead of inferring
it from the run wall.

- **Reclaim** (`min ≤ free < reclaim`): completed rules' temporary outputs
  are tombstoned and unlinked mid-run — the same checkpoint-aware reclaim
  as `temporary = true` cleanup, but *while the run is still going*. Only
  when every dependent is completed *and* its own outputs still exist (a
  dependent whose outputs are missing will re-run and needs its inputs).
  The narration line is `⊘ reclaimed temporary outputs of '<rule>' …`.
  The same floor gates the success-path deletion of `temporary = true`
  outputs (see [Temporary rules](#temporary-rules-temporary-true)) —
  with disk comfortable at run end they are kept, not pruned.
- **Hold** (`free < min`): new rule dispatches are withheld; in-flight
  rules continue. If nothing is in flight and nothing is reclaimable, the
  run parks and re-measures every 60 s. Each parked round is also emitted
  as a structured `{"event":"dispatch_held","reason":"disk_pressure",
  "free_mb":…,"threshold_mb":…,"in_flight":…}` log record (and again when
  the hold engages with rules in flight, plus one heartbeat per
  measurement tick) — a `--json`-oriented monitor can tell "waiting on
  disk" apart from a wedged run.
- **Abort** (Hold persists ~2 parked rounds ≈ 2 min): the run checkpoints
  and fails. Free space manually (delete intermediates or
  [`oxo-flow clean`](./clean.md)), then
  [`oxo-flow resume`](#checkpointing-and-resuming) — or lower
  `min_free_disk`.

`dry-run` prints the same feasibility preflight
(`workdir starts below …` / `min_free_disk exceeds the volume's total
capacity …`) before you commit compute; it warns without changing the exit
code. See
[`dry-run`](dry-run.md#disk-feasibility-preflight).

Protected outputs (`protected_output`) are never reclaimed, and the final
(leaf) rule's outputs always survive. See
[`[engine]` in the workflow format reference](../reference/workflow-format.md#engine-runtime-disk-pressure-guard)
for the full field table and edge cases.

Tuning knobs (both fall back to their defaults when unset, invalid, or
`0`, so a typo can never disable the abort):

- `OXO_FLOW_DISK_TICK_SECS` — seconds between measurements while parked
  (default 60).
- `OXO_FLOW_DISK_HOLD_ROUNDS` — grace park rounds under Hold before the
  run aborts (default 2).

Known boundaries:

- *Mid-run* reclaim of fan-out producers (`output_pattern` rules with
  per-instance values) fires only with full instance attribution: the
  recorded instance combos from
  `checkpoint.output_pattern_domains` are expanded to concrete paths, and
  every combo must resolve and every consumer (detected structurally —
  pattern producers register no DAG edges) must be completed before any
  deletion. If any instance combo cannot be attributed, the whole rule is
  skipped with a once-per-rule warning — no partial tombstone is written.
  The post-run sweep covers them regardless (see below).
- Free space is measured at the working directory's filesystem, which is
  volume-level (statvfs): thresholds apply to the whole volume, not to a
  quota.
- Keep scratch-heavy tools off the measured volume only if they are not
  cleaned by their rules; outputs declared by rules are always accounted
  for by the ladder.

### Rule execution environment

Rule shells, `pre_exec` hooks, rule-level `on_success`/`on_failure` hooks,
and workflow-level `on_complete`/`on_error` hooks run under a **cleared
environment**: the child starts from an empty environment plus a fixed
allowlist, never the engine's ambient environment. The allowlist is the
rule's own declared `envvars` (applied last, so they win), `PATH`, `HOME`,
`LANG`, every `LC_*` variable, and the `TMPDIR`/`TMP`/`TEMP` triple from
`[engine] tmp_dir` / `OXO_FLOW_TMPDIR`. This prevents a rule that declares
no environment from reading the engine's API keys and cloud credentials
out of its own process environment.

A workflow that genuinely needs an ambient variable opts it back in per
invocation:

```bash
OXO_FLOW_ENV_PASSTHROUGH=SLURM_JOB_ID,USER oxo-flow run workflow.oxoflow
```

The value is a comma-separated name list (whitespace around each name is
trimmed; empty entries ignored); only the names listed are re-admitted —
everything else stays hidden. It is an environment variable rather than an
`[engine]` key because the need is host/invocation-specific (a variable
present on one cluster but not another), mirroring `OXO_FLOW_TMPDIR`.

Engine tooling commands (conda/pixi/venv environment setup, teardown, and
`env_verify`) spawn through a different code path and keep the ambient
environment, so tool discovery and proxy settings still work.

Two CLI-side shell spawns run through this same allowlist policy,
so they cannot read the operator's ambient secrets either:

- The **reference build shell** (`[[references]]` `build`, including its
  `bash`-first / `sh`-fallback) — a reference whose `environment` is a
  `docker`/`singularity` kind gets the container-daemon admission below,
  exactly like a container rule.
- The **`oxo-flow batch` sugar shell** (`sh -c <template>`) — it has no
  `[engine]` section, so its scratch routing comes from `OXO_FLOW_TMPDIR`
  alone.

#### Local container rules (docker/singularity)

A container rule runs `docker run` / `apptainer exec` from inside that
cleared shell, so daemon and cache configuration the operator relies on
would otherwise be invisible to it. Rules whose environment kind is
`docker` or `singularity` therefore automatically re-admit these ambient
variables when they are set:

- Docker CLI: `DOCKER_HOST`, `DOCKER_CONFIG`, `DOCKER_CERT_PATH`,
  `DOCKER_TLS_VERIFY`, `DOCKER_BUILDKIT`
- Apptainer/Singularity: `APPTAINER_CACHEDIR`, `SINGULARITY_CACHEDIR`,
  `APPTAINER_BIND`, `SINGULARITY_BIND`, `APPTAINER_TMPDIR`,
  `SINGULARITY_TMPDIR`, `APPTAINER_LOCALCACHEDIR`,
  `SINGULARITY_LOCALCACHEDIR`

The list is exact-name (never a `DOCKER_*`/`APPTAINER_*` prefix, so an
unknown credential-bearing variable is not admitted by accident) and
applies only to container rules — the bare (non-container) path's
allowlist is unchanged. Declared `envvars` still win over the ambient
copy. Any other variable a container command needs — a proxy setting, a
private registry token, a site variable — must be declared in the rule's
`envvars` or listed in `OXO_FLOW_ENV_PASSTHROUGH`. No `podman` backend is
wired, so `PODMAN_*` is not admitted.

#### HPC cluster submissions

The same allowlist is applied to the job scripts `oxo-flow cluster submit`
generates for SLURM, PBS/Torque, SGE, and LSF. A
scheduler forwards the submitting shell's environment to every job by
default — SLURM's `--export=ALL`, PBS/SGE `-V`, LSF `-env` — which would
hand the credentials on the submit host to every rule running on the node.
The generated script therefore wraps both the rule command and the array
dispatch line in an explicit `env -i` prefix that admits only the
allowlisted names, the operator's `OXO_FLOW_ENV_PASSTHROUGH` list, and —
for a rule running through a local container runtime — the exact
container-daemon names in `CONTAINER_DAEMON_ENV_VARS` (the same admission
the local executor makes), so the isolated environment a rule
sees is the same on the cluster as it is locally. Declared per-rule
`envvars` are re-exported by the command itself and are unaffected.

This is done in the script body rather than through a submit flag because
SLURM rejects `--export=NONE` combined with an explicit list, and the other
schedulers spell the equivalent differently (`-V`/`-v`/`-env`); one
body-level mechanism covers all four HPC backends with a single shared
implementation. Two caveats to note:

- A configured `[engine]` shell prelude rides inside the wrapped command
  (the same path the local executor uses), so it executes *inside* the
  isolated `bash -c` and sees the same allowlisted environment as the rule
  body.
- Remote dispatch paths (Kubernetes, AWS Batch, GCP Batch) do not forward
  the submit host's environment into a job at all: a cloud job's environment
  is the container image's own `ENV`, the declared `envvars`, and the
  `OXO_FLOW_SENSITIVE_<n>` secret references — never the operator's ambient
  environment (pinned per backend by the cloud-dispatch boundary tests).
  A future change that adds env forwarding to any of them must
  re-admit the declared variables through this same policy rather than
  passing the ambient environment through. Locally executed
  `docker`/`singularity` rules do run under the allowlist (their CLI wrapper
  executes inside the rule shell) — see
  [Local container rules](#local-container-rules-dockersingularity) for
  the narrow daemon-variable admission.

### Protected data trees (`protected_data_trees`)

Vendor-delivered inputs (a sequencer drop, a reference bundle) must not
change silently while a pipeline is running against them. Declaring

```toml
[engine]
protected_data_trees = ["raw/", "reference/"]
```

makes the engine treat those workdir-relative trees as protected:

- **First observation** (first run/plan/dry-run after the key appears) records
  a baseline manifest in the checkpoint — per-file size + mtime, plus a
  sha256 content hash for files up to 64 MiB.
- **Every later plan/dry-run/run** diffs the tree against the baseline and
  prints a loud `✗ PROTECTED TREE DRIFT detected in N file(s):` section with
  one line per changed/removed/added file (a truncated file is labeled
  `(TRUNCATED)`, content edits carry the old→new hash, symlink changes are
  labeled `[symlink]`).
- **`run` refuses to execute** on drift:

  ```text
  Error: protected data tree drift detected (1 file(s) changed since baseline):
    raw/S1.fq: 4.0 B @2026-10-27 10:00:00 → 0 B @2026-10-27 10:05:00 (TRUNCATED)
  ```

  Restore the files, or pass `--allow-protected-drift` to run anyway (the
  drift is still printed; the baseline is NOT updated — a later clean run
  re-reports it until the tree is restored or the checkpoint's baselines are
  reset by deleting the entry). To re-baseline after an intentional change,
  remove the `protected_tree_baselines` entry from `.oxo-flow/checkpoint.json`
  (or the checkpoint file itself) — the next invocation adopts the current
  tree content as the new baseline.
- Trees that do not exist yet are adopted only once they appear — populating
  a tree is normal data arrival, not drift.
- `dry-run` reports the same section read-only (it never persists the
  baseline and never fails on drift — only `run` gates).

This is a detection surface, not an access control: out-of-band writes are
noticed within one invocation, not prevented. Combined with
`--provenance` checksums it catches damaged vendor data before any rule
consumes it. For a one-shot audit of a whole tree against the vendor's own
`md5.txt` sidecar (post-incident audits, post-recovery verification), use
[`oxo-flow verify-data`](verify-data.md). On a web-served instance the same
drift state is available per run as a read-only HTTP preview:
`GET /api/runs/{id}/protected-drift` (see
[Web API reference](../reference/web-api.md#protected-tree-drift-preview)) —
it never records baselines, so it is safe to poll before overriding a gate
with `allow_protected_drift` on `POST /api/runs`.

### Forcing Execution

To bypass checkpoints and re-execute rules that have already completed, use
[`oxo-flow clean`](./clean.md) to remove outputs and the checkpoint file
before running, or `--rerun` to re-execute this run's rules while keeping
checkpoint records for rules outside the run.

### Checkpoint re-entry (`checkpoint = true`)

A checkpoint rule discovers new values at runtime: after it completes, the
engine reads its `checkpoint_manifest`, merges the declared samples, and
executes the newly created rule instances in the same run. The checkpoint
records each re-entry (`reentries`), so a resume replays it and reconstructs
the same plan; invalidating the checkpoint rule revokes its samples until it
re-runs. A missing or unparsable manifest fails the checkpoint rule. See
[Workflow Format](../reference/workflow-format.md#checkpoint-re-entry) for
the config surface.

## Workflow lock (`--locked`)

`--locked` (or `[engine] locked = true`) verifies the workflow's
`oxo-flow.lock` **before any rule executes and before the run creates
outputs**, and fails closed when the lock is missing (`LOCK-001`), changed
(`LOCK-002`–`LOCK-005`, `LOCK-008`), unresolved (`LOCK-006`), or malformed
(`LOCK-007`). The workflow's `[engine] locked = true` key is the persistent
form; `--locked` is the explicit per-invocation form and wins. Any workflow
rewrite after the gate (the in-process type-admission repair, or the
verified-repair rerun) re-verifies the lock, so patched bytes never execute
under a lock that does not pin them.

Enforcement always reads `oxo-flow.lock` beside the workflow; there is no
lock-path override. Runs that execute a **staged copy** of the workflow
therefore need the lock staged with it: `POST /api/runs` callers upload it
as an `include_files` entry keyed `oxo-flow.lock`, and remote cluster runs
ship the same run workdir. Without it the web/queued/cluster run fails
closed with `LOCK-001` (never a bypass).

```bash
oxo-flow lock my_pipeline.oxoflow        # generate once, commit the result
oxo-flow run --locked my_pipeline.oxoflow
```

What is verified:

- the workflow file's content digest, resolved hash, and metadata-contract
  digest;
- the canonical `[config]` snapshot (`--arg` overrides and `--profile`
  merges happen before verification, so a run that changes config under a
  lock is drift — regenerate the lock with the same `--arg`/`--profile`
  flags if that context is intended);
- the include graph (local content digests, pinned module SHAs);
- each selected rule's environment identity, declared software, and
  statically resolvable `script` file content (a body edit is `LOCK-008`;
  a lock written before that field existed must be regenerated once).

Partial execution is not drift: `--samples`, `--target`, `--module`, and
`when` pruning run a subset of the pinned workflow. Unknown is never a
match: an `unresolved` environment identity fails even against an identical
`unresolved` value (`LOCK-006`); `system` environments record `unavailable`,
which matches only `unavailable`.

A verified run records `lock_digest` in its checkpoint and folds it into
`workflow_resolved_hash`. Without `--locked`/`[engine] locked`, no lock is
read and the run — including its checkpoint, provenance, and attestation
bytes — is unchanged.

Limits: a repair loop rewrites the workflow, so an enforced lock refuses the
verification rerun (`LOCK-002`, `REPAIR_RERUN_FAILED`) in **both** the
`--locked` and `[engine]` forms; review the fix and regenerate the lock
before re-running under enforcement. `publish` bundles do not include
`oxo-flow.lock`, so a bundle of a lock-enforced workflow fails closed
unless the lock is regenerated in the extracted bundle. See
[`lock`](lock.md).

## AI error recovery (`--ai-recover`)

`--ai-recover` turns a rule failure into a bounded diagnose → apply →
verify loop. The BioType type-admission abort is covered too:
when the preflight gate rejects a workflow (`declared biological type
contracts are violated …`) before any rule runs, the bail is routed through
the same loop — diagnose, authorized patch, then an **in-process**
re-admission that only "clears" once the patched workflow passes the type
gate (no subprocess rerun, since no rule has executed yet). AI can also
activate implicitly: a workflow with
`[ai] enabled = true` runs recovery on failure without the flag. The write
authorization comes from `[ai] auto_fix` (see
[workflow-format](../reference/workflow-format.md#ai-ai-companion-settings));
in every mode the model's own safety verdict and full workflow validation
gate the write, and an unauthorized or refused fix never touches the file.

When a required rule aborts the run and recovery is active:

1. The failure is diagnosed (`--ai-max-retries` bounds failed diagnosis
   calls) and a fix is proposed.
2. The resolved `auto_fix` mode decides whether the fix is written: `always`
   applies safe fixes automatically; `ask` prompts y/N on an interactive
   terminal and is denied headless; `never` only reports. The generated TOML
   must still validate as a complete workflow before it lands.
3. When the fix is applied, the engine prints `REPAIR_APPLIED session_id=<id>`
   — one line, on stderr and in the run log. These `REPAIR_*` prefixes are a
   stable machine-readable contract (automation and eval harnesses parse
   them verbatim; they are never colored or reworded).
4. The engine then attempts **one** verification rerun with the updated
   workflow: a subprocess `oxo-flow run <workflow> --resume-failed
   --no-ai-recover` against the same checkpoint — succeeded rules stay
   skipped, failed rules re-run, logs interleave with the parent's. The
   rerun's outcome is narrated as `REPAIR_RERUN_SUCCEEDED <detail>`,
   `REPAIR_RERUN_FAILED <detail>` (exit code included), or
   `REPAIR_RERUN_SKIPPED <reason>` (e.g. the loop guard, or the binary
   could not be resolved).
5. The outcome is recorded in the checkpoint's `repair_record`:
   `{applied, session_id, rerun_attempted, rerun_succeeded, detail,
   timestamp}`. The write is a load-preserve **append** onto the checkpoint
   file: a checkpoint already present at the run's checkpoint path (a reused
   workdir's previous-run ledger, including a type-admission abort that ran
   no rule) keeps every prior field — only the record is added — and an
   existing-but-unreadable checkpoint is never overwritten by the record
   write (the evidence survives for the next run's refuse-to-start gate).
   Legacy checkpoints without the field load unchanged, and
   the report's `ai-repair` section surfaces the record (see
   [`report`](report.md)).

Outcome semantics: a rerun that completes the workflow exits **0** — the
run finishes successfully (`✓ repair verified — rerun succeeded`, and the
`--json` summary carries `"status": "completed"` with a `repair` object);
a failed rerun keeps the ordinary failure path (non-zero exit,
`REPAIR_RERUN_FAILED`).

The loop is bounded by construction: at most one verification rerun per run
invocation, enforced by the `--no-ai-recover` flag the rerun child receives
and an internal `OXO_FLOW_REPAIR_RERUN` guard variable. A rerun therefore
never diagnoses, never rewrites the workflow, and never starts another
rerun — it only verifies the fix that was already authorized. `--no-ai-recover`
also disables recovery for a normal invocation (including the `[ai] enabled`
auto-detect).

## Reviewed-patch repair (`--apply-patch`)

`--apply-patch <FILE>` is the **surface-agnostic** half of the repair loop.
Where `--ai-recover` lets the model diagnose and propose a fix,
`--apply-patch` supplies the fix directly: `FILE` is a complete, already-repaired
`.oxoflow` document (typically reviewed by a human or produced by another tool
such as the web UI or an editor), and the CLI applies it verbatim. There is no
diff/patch grammar — the file IS the repaired workflow, which is what the
shared apply path validates and writes.

When a required rule fails and `--apply-patch` is set, the engine:

1. Reads `FILE` and parses it as a complete workflow. A missing or unparseable
   file is reported and the patch is **not** applied (the run keeps its normal
   failure path).
2. Applies it through the **same** internal path the AI-decided repair uses
   (`apply_fix`): the current workflow is validated for shape, the pre-edit
   original is archived, a `.bak` sibling is written, and the new document is
   written atomically. Because it is the same path, `FILE` must keep every rule
   name, include, `[config]` key, and top-level table the original had — a patch
   that would delete structure is refused.
3. Narrates `REPAIR_APPLIED session_id=reviewed-patch` (the reviewed path uses
   the fixed session label `reviewed-patch`).
4. Runs the **same** one-shot verification rerun described above, narrating
   `REPAIR_RERUN_SUCCEEDED` / `REPAIR_RERUN_FAILED` / `REPAIR_RERUN_SKIPPED`, and
   records the identical `repair_record` in the checkpoint.

The verified-repair contract is therefore the same whether the fix came from the
model or from a reviewed file: one apply, one bounded rerun, one `repair_record`.
Automation can produce a fix anywhere, hand it to `run --apply-patch`, and read
back the same outcome it would get from AI recovery.

### Interaction with `--ai-recover`

The two flags are mutually exclusive and **fail closed**: passing both is a
contradiction (a reviewed file pins the fix, `--ai-recover` lets the model pick
one) and `run` exits with a clear error before starting, rather than guessing
which wins. `--apply-patch` is also suppressed by `--no-ai-recover`, which the
verification rerun child receives — so a rerun never applies a patch and never
starts another repair cycle. `resume` does not accept `--apply-patch`:
reviewed-patch repair is a `run`-time decision.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success — the run finished with zero required-rule failures |
| `1` | Validation or parse failure — the workflow file could not be read, parsed, or validated |
| `1` | Run failure — a `required` rule failed, or a required non-optional rule was blocked (directly or transitively) because an optional upstream rule was skipped for missing inputs. A `required = false` rule failure still leaves the exit code at 0 (its dependents are blocked); a `required = false` dependent blocked by a skipped optional upstream also stays best-effort (exit 0). A plain `--keep-going` failure summary still exits non-zero |
| `130` / `143` / `129` | Interrupted — SIGINT / SIGTERM / SIGHUP stopped the run. In-flight rules are recorded as interrupted and `--json` reports status `"failed"`; this holds on the local and `run --profile` cluster paths, and even when every interrupted rule is `required = false` (an interrupt is never reported as success) |

Validation and run failures both exit `1`; the distinction is in the stderr
diagnostics (a parse error names the workflow file, a run failure lists the
failed rules). Machine consumers that need to separate the two should use
[`--json`](#json-output) and read `status`. Failure-specific exit codes on
other commands are documented per page — see [`report`](report.md#exit-codes)
and [`test`](test.md#exit-codes).

---

## Notes

- The workflow file is optional; if not specified, auto-discovery searches for `main.oxoflow` first, then any `*.oxoflow` file alphabetically
- If no `.oxoflow` file is found, an error message suggests running `oxo-flow init` to create one
- The DAG is built and validated before any rules execute
- Rules are executed in topological order; independent rules may run in parallel up to the `-j` limit
- If `--keep-going` is not set, execution stops at the first failure
- **`--keep-going` changes scheduling, never the verdict:** it runs the
  remaining rules past a failure, but the run still exits non-zero when a
  `required` rule failed — scripts and the web UI (which classifies by
  exit code) see the truth. Only `required = false` failures leave the
  exit code at 0.
- **Optional rules with blocked dependents:** an optional rule skipped because
  its inputs are absent (`optional = true` or `optional = "any"`) is a
  successful skip when nothing required depends on its output. If a
  non-optional dependent is blocked because the skipped producer wrote no
  output — directly or transitively through a blocked intermediate, including
  a `required = false` one — a `required = true` dependent fails the run
  (non-zero exit, `--json` `status: "failed"`, each blocked required rule in
  `results.failed` and `results.blocked`, and a failure summary naming the
  blocked rule and the skipped optional upstream). A `required = false`
  dependent stays best-effort and leaves the exit code at 0, but a required
  rule downstream of it still fails. In the local executor, a dependent whose
  own `when` condition is decided false at plan time is skipped by that gate
  before blocked-dependency classification — it counts only as skipped, is
  never `blocked` or failed, and keeps the run exit code at 0, matching
  `dry-run`'s `skip-when-condition`; a runtime-reader condition that defers at
  plan time is not decided false and remains subject to blocked
  classification. The skipped-optional verdict is a **local-executor**
  contract: `run --profile` (cluster driver) does not evaluate the local
  `optional_inputs_missing` gate, prunes plan-time gated-off rules from
  submission (omitted from cluster result counts rather than skipped), and
  propagates failed-upstream blocks before its dispatch-time runtime `when`
  gate, so this skip/blocked accounting and required-failure verdict do not
  apply there. See
  [Optional and Required Rules](../reference/workflow-format.md#optional-and-required-rules).
- The `--retry` flag re-runs failed jobs up to N times before marking them as failed
- A timeout of `0` means no timeout
- Resource constraints (`threads`, `memory`) in rules are checked against available resources before execution
- **Pre-flight budget check:** When `--max-threads`/`--max-memory` is explicitly set — or the workflow declares `[resource_budget] max_threads`/`max_memory` — the engine checks all rules *before* execution starts. Any rule whose requirements exceed the effective cap is reported immediately (fast-fail), preventing mid-pipeline failures. The workflow budget is a hard, versioned cap: it clamps a larger CLI request, a tighter CLI request still wins, and a silent CLI inherits it.
- **Cost budget (`[resource_budget] max_cost`):** a workflow may declare a spend cap as `max_cost = { amount = 10.0, currency = "USD", cpu_second_rate = 0.0001 }`. The declaration itself is validated at load time — `validate` and `lock` reject a malformed budget (a zero or non-finite `amount`, a negative rate, no positive rate, or an unknown `on_unknown`) with the same message as `run`. Unlike the pre-flight caps above, enforcement is a **run-time** gate: cost accrues from the resource ledger as rules complete, and once accrued cost reaches `amount` — or accrual is unknown under the default `on_unknown = "refuse"` — the scheduler dispatches no new ready rules. In-flight rules settle honestly: they run to completion and are not killed or rolled back. When nothing remains in flight and rules are still pending, the run aborts with the structured status `cost_budget_exceeded` (checkpoint saved, message naming the method, the accrued amount or "unknown", the cap, and any unknown residual, non-zero exit); a latched stop outranks the DAG deadlock diagnosis, so a capped run whose remaining rules are blocked on a failed upstream is never mis-reported as "Deadlock detected". If the breach lands on the run's last settle (nothing left undispatched), the run ends by its own counts and the summary still carries the `cost_budget` detail — the breach is visible on both the local and the cluster path, and the cluster path never re-labels a later deadline/stall failure as a budget stop. Accrual depends on per-rule CPU-seconds and GB-seconds; a metric no rule reported makes the accrual `null`, never `0`. `on_unknown = "report"` keeps the run going and surfaces the unbounded residual instead: the run summary carries `cost_budget` (`accrued: null`, `unknown_rules`, `on_unknown: "report"`, `pending_ready: []`), the console prints a `Cost budget:` line naming the offending rules, and `report --resource-ledger` shows the same accrual. A currency mismatch is always fail-closed. A workflow with no `max_cost` is unchanged. See [Resource budgets](../how-to/resource-tuning.md#resource-budgets).
- **Backend preflight:** before any rule executes, every unique environment spec of the pending rules is validated once — a missing backend (`conda`, `mamba`, `pixi`, `docker`, `singularity`, `modules`) or an unresolvable HPC module (named in the failure) aborts the run with one collapsed entry per root cause and "no rules were run" (see [Backend preflight](#backend-preflight-fail-fast-on-a-missing-environment-backend)).
- **Auto-detected capacity is soft:** Rules whose declared requests exceed the machine's detected threads/memory are not rejected — the declared request is the tool's upper bound (often an upstream HPC label), not a scheduling requirement. The engine warns and clamps the pool reservation, so an over-capacity rule runs alone (serialized) instead of blocking the workflow.
- **CPU-oversubscription warning:** the engine compares each scheduled parallel wave's worst-case demand (`min(-j, wave width) × heaviest rule threads`, both clamped to the effective pool ceiling) with the detected CPUs and warns at ≥ 80 % — the analogue of the memory clamp warning. The estimate covers only the rules the run will execute (`-t`/`--module` filtering included). A ceiling that leaves headroom silences it; a cap at or above the host still warns. See [CPU Oversubscription Warning](../how-to/resource-tuning.md#cpu-oversubscription-warning).
- **Deadlock detection:** If pending rules remain while nothing is running and none can become ready (typically an upstream failure), the engine reports `Deadlock detected: N rules stuck` with the stuck rule names. Resource waits cannot deadlock: over-capacity requests are clamped, and explicit budget violations fail fast before any rule runs.
- **Target-aware execution:** The `-t` flag supports prefix matching — `-t al` matches all rules whose names start with "al". Use this to run a subset of the workflow, similar to `make <target>`. Only the named targets and their transitive upstream dependencies are executed; downstream rules are excluded.
- **Default targets:** rules marked `target = true` are what `run`/`dry-run` build when neither `-t` nor `--module` selects anything — the marked rules and their transitive producers. With no marked rule the full DAG runs (backward compatible); an explicit `-t`/`--module` always wins.
- **Abort cancellation semantics:** with fail-fast aborts, rules that were merely *killed* by the abort (signal death, no exit code) are recorded as **cancelled**, not failed — they are excluded from `failed_rules` and the failure counts, and narrated like skips. A sibling that failed on its own merit (exit code present) keeps its failure record. The same contract applies on `run --profile`: a sibling cancelled by the driver's fail-fast abort is recorded `CANCELLED`, excluded from `failed_rules`, failure counts, and the `Failed rules:` listing. The checkpoint's per-rule `rule_runs` entries distinguish the two via their `status`/`skip_reason`/`signal` fields.
- Setting `--max-threads 0` or `--max-memory 0` auto-detects system resources
- **Cgroup-aware auto-detection:** on Linux the auto-detected memory ceiling
  is clamped to the tightest cgroup v2 `memory.max` applying to the engine
  process — a container cap, a systemd user slice (`user@.service` with
  `MemoryMax=`), or a `systemd-run --user -p MemoryMax=…` scope. Host RAM
  figures ignore these limits: on a 1007G box whose user slice caps sessions
  at 512G, scheduling against 1007G commits more memory than the kernel can
  back inside the cgroup and the OOM-killer tears the run down (exit 137
  cascading into a fail-fast teardown of healthy rules). The engine logs a
  `cgroup memory limit is below the detected host memory` warning with both
  figures when the clamp bites. The same clamp applies to the
  `{effective_memory_mb}` placeholder and to container `--memory` ceilings.
  For long cohort runs that park at the cap for hours, pair this with
  `--retry` so a transient OOM does not kill the whole run.
  The CPU side is cgroup-aware too: the detector (`num_cpus`) honours
  affinity/cpuset **and** cgroup v1/v2 CPU quotas (`container --cpus`,
  systemd `CPUQuota=`, `cpu.max`), so the auto-detected thread ceiling,
  `{effective_threads}`, and the oversubscription warning already reflect a
  quota.
- Environment setup is performed automatically before first use of each environment (conda, pixi, docker, singularity, venv)
- Use `--skip-env-setup` when environments are pre-built to avoid redundant setup
- Use `--cache-dir` to persist environment setup state across runs for faster startup (reclaim stale entries with `oxo-flow env gc` — the old post-run aging sweep was retired)
