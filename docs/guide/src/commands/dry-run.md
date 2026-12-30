# `oxo-flow dry-run`

Simulate execution without running any commands. Shows the execution plan, rule order, and expanded shell or script commands — and, when a checkpoint exists, predicts the **actual incremental plan**: which rules would re-run, which cascade downstream, and which stay protected.

---

## Usage

```
oxo-flow dry-run [OPTIONS] [WORKFLOW] [KEY=VALUE]...
```

`plan` is an alias for `dry-run` — `oxo-flow plan [OPTIONS] [WORKFLOW]
[KEY=VALUE]...` is byte-identical, flag for flag. The documentation speaks
of the execution **plan** (this page's "Plan:" headline, the checkpoint
preview's `plan` array in `--json`); the subcommand now matches that
vocabulary.

`dry-run` accepts the same configuration inputs as `run` — `--arg`,
trailing `KEY=VALUE` overrides, `--profile`, `--rerun`, and
`--resume-failed` — and predicts the execution set with the exact same
machinery. The preview also mirrors the
executor's freshness gate: a rule with no checkpoint entry whose outputs
are up to date is predicted as skipped, exactly as `run` would skip it.

---

## Arguments

| Argument | Description |
|---|---|
| `[WORKFLOW]` | Path to the `.oxoflow` workflow file. **Optional** — if not specified, auto-discovery searches for: (1) `main.oxoflow` in current directory, (2) alphabetically first `*.oxoflow` file in current directory. |
| `[KEY=VALUE]...` | Direct config overrides as trailing positionals — the same forms `run` accepts (`KEY=VALUE`, `--KEY=VALUE`, and the declared-key-only `--KEY VALUE`; see [run](run.md)). Command flags must come **before** the overrides. |

---

## Options

| Option | Short | Description |
|---|---|---|
| `--target` | `-t` | Run only specific target rules or declared output artifacts and their dependencies (repeatable; exact rule name, exact output, or rule-name prefix). A shared output produced by multiple rules is an ambiguity error |
| `--module` | — | Run one include module and the producers of its declared inputs (repeatable; unions with `--target`). Module names are the include's `name` field or its file stem |
| `--samples <LIST>` | — | Same semantics as [`run`](run.md#options): `@path` **replaces** the workflow's samples from a samplesheet, `+@path` **appends** (same-name groups merge, new groups added), applied in the given order; names **filter** (or **declare** when the workflow ships no samples), `first:N` (pilot) and `ready` (samples whose entry inputs are complete) **filter**. Filters apply after every sheet operation and combine as a **union**. Repeatable, comma-separated |
| `--workdir <DIR>` | `-d` | Resolve relative paths against this directory (default: the workflow file's directory) |
| `--profile <NAME>` | — | Execution profile loaded from `profiles/<NAME>.toml` — the SAME merge semantics as `run` |
| `--resolve-placement` | — | With a cluster-routed `--profile` whose effective `[cluster]` carries `[cluster.placement]`, perform one read-only scheduler probe (bounded by `probe_timeout`) and print an approximate preview of the partition/node choice for each planned rule (JSON `placement.resolved[]`). Rules are statically batched by array signature and capped by `min(max_array_size, max_submitted)`; per-round quota, runtime `when`, settle timing, and cross-rule in-flight competition are not simulated (a real run may split chunks differently). Never submits or mutates scheduler state; default dry-run performs no probe at all |
| `--arg <KEY=VALUE>` | — | Set a workflow config value (overrides `[config]` defaults). Repeatable |
| `KEY=VALUE`… | — | Direct config overrides as trailing positionals (`KEY=VALUE`, `--KEY=VALUE`, `--KEY VALUE`) — the same forms `run` accepts; command flags must come before them |
| `--rerun` | — | Preview `run --rerun`: every rule in the execution set is forced (`when`-false rules still skip) |
| `--resume-failed` | — | Preview `run --resume-failed`: failed rules re-run, completed rules stay skipped |
| `--verify-outputs` | — | Preview strict output verification (`run --verify-outputs` / `resume` default): verify recorded output manifests read-only for checkpoint-completed rules and report which rules (and their completed downstream) would re-execute. Never mutates the checkpoint or outputs. `--rerun` bypasses verification exactly as on `run` |
| `--skip-ref-build` | — | Skip automatic reference/index building (assume pre-built) — the preview otherwise lists the builds the run would perform (missing output, newer source, or changed definition/source/config fingerprint) |
| `--cache-dir <PATH>` | — | Directory for caching environment setup state — accepted for 1:1 run→dry-run transcription (the preview reads no env cache, so it is ignored). A misordered `--cache-dir` after overrides gets the same ordering hint as under `run` |
| `--ai` | — | Enable AI-powered analysis of the workflow |
| `--ai-max-retries <N>` | — | Maximum AI analysis attempts when a call fails (default: 1; only a failed call is retried; integer 0-100, values outside that range are rejected at argument parsing). This bounds **analysis** attempts on this command — the generation-side `--ai-max-retries` on [`template`](template.md#options) (default 10, bounding orchestrator rounds) is a separate knob (see [`run`](run.md#options) for the full dual-contract note) |
| `--verbose` | `-v` | Enable debug-level logging |
| `--quiet` | — | Suppress informational output — the version banner is omitted; the plan preview and its summary are printed regardless (verified: output is byte-identical with `--quiet`) |
| `--no-color` | — | Disable colored output (also honors the `NO_COLOR` environment variable) |

---

## Scientific Preflight

Every dry-run runs deterministic, evidence-backed scientific checks on the
workflow design and prints findings (e.g. `SCI-VQSR-COHORT`,
`SCI-MUTECT2-TUMOR-ONLY`). With `--ai`, the findings are also passed to the
model for a plain-language explanation.

The `SCI-FEATURECOUNTS-STRAND` check fires only when featureCounts is
actually **invoked** (a command word) without a strandness flag — a rule
that merely passes a `.../featurecounts` output *path* to another tool
stays silent. It also stays silent when the config declares
`strandedness = "unstranded"` (the default `-s 0` is then deliberate), and
its advice is evidence-driven: determine strandedness with RSeQC
`infer_experiment.py` or the samplesheet's strandedness column before
setting `-s 1`/`-s 2`.

The `SCI-AGG-RACE` check flags an aggregation rule whose inputs/outputs/
shell/when, `expand_inputs` patterns, or authored transform stages
(`transform.map` / `transform.combine.shell`) activate a fan-out dimension
— `{sample}` / `{group}`, a pair wildcard, a `[[values]]` table name, or
an `output_pattern` producer's fresh wildcard — while the declared outputs
are **not keyed by that dimension** (the check is per-dimension). Expansion creates one instance per fan-out element; every
instance of an unkeyed dimension bakes the SAME concrete output path:
concurrently they race, sequentially they duplicate work N−1 times. The
check is per-dimension, so a rule whose outputs carry one dimension's
wildcard (say `{pair_id}`) while another active dimension (say a
`[[values]]` table referenced from `expand_inputs`) is unkeyed still
fires — the warning names each unkeyed dimension. The remedy is either
the documented aggregation idiom (bind the dimension through
`variables`/`expand_inputs` so the rule becomes a single instance) or
keying the outputs by the dimension's wildcard for a genuine per-element
rule. The detector mirrors the engine's fan-out semantics, so fully keyed
rules, `input_groups` rules, `output_pattern` producers, consumers keyed
by the producer's fresh wildcard, and `when`-gated-off rules stay
silent. The check needs no expansion context, so [`validate`](validate.md)
reports the same `SCI-AGG-RACE` finding (as a warning, exit `0`) before a
dry-run is ever needed.

Dry-run also prints the four **advisory** data-inspecting checks:
`SCI-REF-NAMING` (reference `.fai` vs BAM `@SQ`/VCF `##contig` chromosome
spelling), `SCI-BAM-M5` (a BAM `@SQ M5` checksum vs the declared reference
contig's MD5), `SCI-COUNTS-INT` (a `.mtx` matrix whose sampled values are
non-integral), and `SCI-DB-LOAD` (a STAR/Kraken2 database directory larger
than the rule's declared memory). They read bounded local evidence
read-only and yield **no finding** when the evidence is absent, unreadable,
truncated, non-regular, or malformed; a rule whose static `when` is a
context-free decided false is skipped like the static preflight (a
wildcard/meta-dependent gate is evaluated, not skipped), a path merely
echoed/commented is not evidence, and evidence resolves against the
workflow file's directory on
the executing host (the submit host for a cluster profile), not
`--workdir`. They never change the exit code and are never fed back as AI
contract failures. See the
[data-inspecting advisories](../reference/diagnostics-engine.md#7-data-inspecting-advisories-issue-1471-waves-12)
for the exact evidence sources, bounds, and unknown semantics.

```bash
# A 2-sample pilot of a VQSR workflow fails for scientific reasons —
# the preflight says so before any compute is spent
oxo-flow dry-run pipeline.oxoflow --samples first:2
```

## Sample Readiness

Every dry-run on a sample-scoped workflow reports **which samples have
complete entry inputs** and which are still waiting for data — designed for
incremental data arrival, when a sequencing center delivers fastq files in
batches:

```console
$ oxo-flow dry-run pipeline.oxoflow
Plan: would run: 100 | skip: 0 | completed: 0 (DAG size: 100)
Sample readiness: 87/100 complete, 13 waiting
    ⏳ NA12891 (missing: data/NA12891_R2.fastq.gz)
    ⏳ NA12892 (missing: data/NA12892_R2.fastq.gz)
    … and 11 more waiting
```

Rules are judged per sample:

- A sample is **ready** when every external input belonging to it exists.
  External inputs are rule inputs (after wildcard and `{config.x}`
  expansion) that the workflow itself does not produce; intermediate
  products are the DAG's job, so they are never checked. Files a rule
  declares in `protected_output` count as workflow-produced too — a rule
  may declare expensive secondary artifacts only there (deliberately
  absent from `output`), and downstream `expand_inputs` consumers read
  them during the run, so they are not "missing".
- Optional rules (`optional = true` / `optional = "any"`) do not block
  readiness — the executor skips them only when their inputs are still
  absent when the rule runs. Plan-time classification (shared by `dry-run`
  and `validate --json`) evaluates rules in topological order and treats an
  optional input as satisfiable when it exists on disk **or** is covered by a
  declared output of an earlier rule in the plan that will run or preserve
  outputs (exact path, glob-input match, protected shell-glob claim, or
  directory path; `{config.*}` expanded; issue #1667). Ordinary `output`
  entries are literal file paths: `data[1].txt` matches only that exact
  filename and never claims `data1.txt`. Plain inputs containing glob
  metacharacters remain shell-glob patterns — `input = ["data[1].txt"]`
  matches `data1.txt`, not the literal file `data[1].txt` (escape it as
  `data[[]1].txt` to match the literal name). Only `protected_output`
  declarations opt into shell-glob semantics (`ref/*.secret`), and they are
  DAG producer claims too, so the producer is ordered before its consumers
  regardless of rule names or `priority`; protected glob claims satisfy
  concrete/glob/directory inputs, matching directory filters and glob inputs
  by pattern overlap (`ref/*.secret` overlaps `a*` or `ref/a*.secret`), while
  disjoint spellings do not match (issue #1668). That overlap is optimistic
  plan-time satisfaction, not a guarantee of concrete files: a producer
  declaring `ref/*.secret` that later writes only `ref/a.secret` can make an
  overlapping `ref/b*` consumer look satisfiable in the preview while `run`
  checks the actual files and skips it; disjoint patterns are still rejected.
  Plain glob-shaped inputs (`data[1].txt`, `data*.txt`) are shell-glob
  patterns, not literal paths; validate/W020 do not flag the pattern text of
  syntactically valid globs as missing, while malformed globs (`ref/[abc`,
  `ref/a**b`) are reported missing consistently by lint, validate, dry-run,
  and run.
  Only outputs that still exist on disk count for
  up-to-date/preserved or fresh-skipped rules; preserved shell-glob
  declarations are expanded to their concrete existing files, so a surviving
  sibling never credits a deleted one and a deleted `protected_output` does
  not satisfy a consumer. Preserved/tombstone
  `Skipped` also dominates optional missing inputs unless a recorded
  non-ancient input went missing (manifest invalidation); `ancient` inputs do
  not invalidate a preserved rule. Rules skipped by `when`, zero scatter
  fan-out, tombstone deletion, or an optional skip itself — and non-optional
  rules **blocked** by a skipped optional chain (#1624) — do not satisfy a
  consumer, so a downstream optional rule fed by a blocked rule is classified
  `SkippedOptional` too; blocked non-optional rules appear in the plan as
  `skip` with reason `blocked by skipped optional upstream '<root>'` (machine
  tag `skip-blocked-optional-dependency`). The executor runs the optional-input
  gate before freshness, so an optional rule with a fresh output and an absent
  optional input is also `SkippedOptional`, not `skip-fresh`. Optional rules
  whose inputs are genuinely absent (no planned producer) are classified
  under `optional_skipped` (`[{"rule": "...", "missing": ["..."]}]`) instead
  of `missing_inputs`, and the preview plan marks them
  `[skip: optional inputs missing]` so a clean tree agrees with `run` for
  concrete planned producers (protected-glob overlap is optimistic; see
  above). A
  patterned `input = { path = "...", pattern = "..." }` directory input is
  satisfied only by a directory containing a matching entry (or a planned
  output matching the pattern); a filter matching a directory entry
  (including an empty subdirectory) counts as present, while a directory with
  no matching entry counts as missing for required and optional rules alike
  across dry-run, validate/W020, readiness, the run preflight, and the
  executor's optional gate. The `pattern`
  filter is `{config.*}`-expanded, supports glob character classes/ranges
  (`[ab]`, `[0-9]`, `[!a]`) and literal `]`/`-` edge cases like
  `glob::glob`, and `**` is recursive in both the filesystem walk and the
  DAG/overlap matcher: a `**` path component matches any depth including
  zero, so a trailing `/**` matches direct files as well as nested ones while
  still requiring at least one component (it does not match the prefix
  directory itself); a pattern ending in `/` matches directory entries
  (`**/`, `sub/**/`, `**/sub/`, `**/*.secret/`). Recursive patterns normalize
  `./`, repeated `/`, and `/./` like `glob::glob`, and literal prefixes
  (including bracket-escaped literal components such as `qc[[]1]`) prune the
  walk to their own subtree; bracket-escaped spellings that would resolve to
  `..` (`[.][.]`, `[.].`, `.[.]`) do not traverse parents (only a raw `..`
  component does). Directory-input path spellings normalize `.`/`./`,
  repeated `/`, and `/./` for both declared paths and literal producer outputs;
  a relative-root directory input matches only relative outputs strictly
  below it, and an empty expanded input (for example `{config.extra}`
  defaulting to `""`) contributes no edge or missing-source requirement.
  The recursive walk follows symlinked directories using an ancestor-chain
  canonical-path cycle guard — distinct aliases are each enumerated while loops
  terminate; patterns whose literal root resolves through a loop alias to a
  lexical ancestor (for example `b/loop/**/*.txt` with `b/loop -> ..`) are
  excluded entirely rather than traversed. It skips unreadable child subtrees
  with a warning (deduplicated per path for the process lifetime; each CLI
  command is a separate process) so readable matches survive; an unreadable
  literal root yields no matches (snapshot/collection reports the root read
  error), and non-recursive patterns keep `glob::glob` stat semantics, so `*/`
  can match an unreadable child directory that recursive `**/` skips. Matched
  unreadable child directories in non-recursive patterns are skipped during
  manifest collection while readable matches remain recorded. Unfiltered
  directory inputs follow snapshot branch semantics: a real directory must be
  listable, a stat-able symlink to a directory is accepted as a single entry,
  and a declared `FilePatterns::Dir` on a regular file is missing/skipped
  consistently; a listable but non-traversable directory (for example mode
  `400`) remains present, skips stat-inaccessible children with warnings, and
  may record an empty or partial manifest (best-effort change tracking). It
  also skips entries
  whose target cannot be stat'ed (dangling symlinks) and non-UTF-8 names, so
  they never count as present in readiness, validate/W020, dry-run, optional
  gates, run, or preserved shell-glob expansion (unfiltered directory scans
  ignore dangling symlinks too). Malformed patterns — unterminated classes or
  holes such as `[abc` and `a**b`, and classes containing `/` such as
  `ref/[/]` or `ref/[a/b]` that `glob::glob` rejects when splitting path
  components — match nothing and are unresolvable consistently across
  dry-run, validate, readiness, and the executor. A missing-source refusal for
  an unmatched directory pattern names the pattern; unfiltered directory-shaped
  inputs (declared `Dir` without a filter, `Dir` on a regular file, or plain
  trailing-slash/trailing-`/.`/extensionless paths) use `input directory
  '<path>' does not exist` wording instead of calling them missing files.
  A fixed directory path containing glob metacharacters
  (e.g. `qc[1]`) is matched literally — including a `FilePatterns::Dir`
  form with no `pattern` (missing such a directory is a missing source and
  its contents are tracked in the input manifest). If a genuinely
  skipped optional rule leaves a **required** non-optional downstream rule
  blocked (directly or transitively), the plan is **not runnable**: the
  required consumer is listed in `blocked` with `code: "OPTIONAL_DEPENDENCY"` /
  `kind: "optional_dependency"` and dry-run exits non-zero, matching the local
  `run` failure (issue #1624). Optional dependents and `required = false`
  dependents do not block the plan.
  (This gate is local-only: the `run --profile` cluster driver does not
  evaluate `optional_inputs_missing`. See
  [Optional and Required Rules](../reference/workflow-format.md#optional-and-required-rules).)
- Remote storage URIs (`s3://…`, `gs://…`, …) are unknown locally and never
  counted as missing local paths for optional classification; for
  `optional = "any"` an unknown remote input vetoes the skip because it may
  be the input that exists.
- Required rules are different: a required source input that no rule produces
  and that is absent makes the plan **not runnable** (exit non-zero, issue
  #1646) — the same refusal `run` reports before scheduling. See
  [Runnability and refusal parity](#runnability-and-refusal-parity).
- Missing files that belong to no specific sample (such as shared references
  whose path names no sample) are reported under `missing_global`. They do
  **not** change individual samples' ready/waiting counts — a sample can
  report ready while a workflow-level input is missing — and a required
  missing source still fails `run`'s missing-source gate.
- Relative paths resolve against the workflow file's directory, or
  `--workdir` when given — the same place rules run from — so the report is
  accurate even when you invoke `dry-run` from another directory. When
  `--workdir` differs from the workflow directory, workflow-repo inputs the
  run's [workdir source linking](run.md#custom-working-directory) will
  actually materialize there count as present, and the per-rule input status
  uses that same view (DAG-produced intermediates are not listed). Skipped
  input classes (ancient, `expand_inputs_baked`, remote, chunks, cleanup,
  `[[references]]` outputs), directory targets, repo-relative targets
  containing `..` (not linked — use the normalized path; for example
  `sub/../data/S1.fq` stays unlinked), unusable workdir ancestor paths (a
  non-directory or dangling symlink in the target parent chain), and workdirs
  inside the workflow repo are not counted as materialized, so the readiness
  report and per-rule status agree on which external inputs are present
  (issue #1644). Trailing-slash plain inputs are literal directories even when
  their names contain glob metacharacters (`qc[1]/S1/`), so readiness checks
  `workdir.join(input)` directly instead of treating them as absent patterns.
  Equivalent spellings of the workflow path or `--workdir` (`./sub`, `sub/`,
  `sub/.`, or an absolute path) normalize to the same effective base before
  checkpoint lookup, input-manifest keying, and output checks, so they
  produce identical plan results and do not falsely report changed inputs;
  display fields such as `checkpoint_preview.path` and the suggested command
  keep the invocation spelling (issues #1671, #1679). A symlink followed by
  `..` uses the same lexical normalization as `run`'s effective workdir and
  sidecars, so `run --workdir link/../target` and the matching `dry-run`
  reach the same checkpoint and outputs.
- `--samples ready` previews only the ready samples, but the readiness
  section still covers the whole cohort so you can see what was left out.
- When **zero** samples are ready the preview is an empty no-op: the command
  exits 0 with the cohort report, an empty plan (`nothing_runnable: true`
  and `runnable: false` in JSON), and no execution command suggestion,
  rather than failing wildcard expansion on the emptied sample domain.
  `run --samples ready` then aborts with the waiting list.

With `--json` the same report is machine-readable:

```json
"samples": {
  "total": 100, "ready": 87, "waiting_count": 13,
  "ready_names": ["NA12878", "…"],
  "waiting": [{"name": "NA12891", "missing": ["data/NA12891_R2.fastq.gz"]}],
  "missing_global": []
}
```

See [`run`](run.md#incremental-data-arrival-samples-ready) for the matching
`--samples ready` execution mode.

## Disk Feasibility Preflight

When the workflow declares `[engine] min_free_disk`, dry-run prints the
SAME disk preflight `run` prints, measured at dry-run's base directory —
`--workdir`, or the workflow file's directory — and the message names the
measured path. If that directory does not exist yet,
dry-run measures its nearest existing ancestor (read-only; dry-run never
creates the workdir) and says so in the message. Pass the same `--workdir`
the run will use to preview the exact volume:

- `workdir starts below [engine] min_free_disk: …` — the run will enter
  Hold immediately and (with nothing in flight) abort after the Hold grace
  rounds (`OXO_FLOW_DISK_HOLD_ROUNDS` × `OXO_FLOW_DISK_TICK_SECS`, default
  ~2 minutes) unless space frees up.
- `[engine] min_free_disk … exceeds the total capacity of the workdir
  volume …` — the threshold can never be satisfied on that volume, no
  matter what is deleted.

Both are warnings only: dry-run's exit code is unchanged, because a preview
may run on a different host or a later `--workdir`, and the run-time Hold
reclaims intermediates before aborting. See
[`[engine]` in the workflow format reference](../reference/workflow-format.md#engine-runtime-disk-pressure-guard)
for the response ladder.

## Runnability and Refusal Parity

`dry-run` refuses the plans `run` rejects before scheduling instead of
exiting 0 and recommending execution (issue #1646):

- **E011 shell-safety blocks** — a rule that would execute whose rendered
  shell (or `pre_exec`) is rejected by the same workdir-aware
  `validate_shell_safety_in_workdir` gate `run` applies before spawning. The
  diagnostic and remediation hint are the executor's own wording; a command
  whose recursive deletion targets a path inside the workdir remains allowed
  (and is not labelled blocked). Local plans validate the shared effective
  command (script/interpreter build, scratch/workflow-root anchoring, shell
  prelude, sensitive routing); cluster-routed `--profile` plans validate
  `pre_exec` in the embedded post-prelude/post-routing form the cluster job
  script uses. That cluster check is an approximation of the compute-node
  form: it does not render the full scheduler job script (the guarded
  pre_exec-failure subshell with its marker files, or the environment
  wrapper), which is built when the job is submitted.
- **Command preparation and wildcard validation** — a rule whose effective
  command cannot be built (`COMMAND_PREP`) or whose wildcard/instance
  bindings violate the executor's charset, substitution-floor, or
  rendered-command instance checks (`WILDCARD_INJECTION`) is refused with
  the same error `run` reports before spawning. Rejected rule `interpreter`
  and `[workflow.interpreter_map]` values fail workflow loading before any
  plan is rendered; `COMMAND_PREP` is the plan-time backstop for a
  construction failure that reaches command preparation.
- **Missing required source inputs** — a required input with no producer in
  the DAG that is absent on disk, reported with `run`'s exact
  `workflow is missing N required source input(s) — no rule produces …`
  message and per-rule lines.
- **Cluster-only directives on a cluster-routed `--profile`** (issue #1659) —
  when `--profile` routes to a cluster (`[cluster]` in effect), rules that
  would execute (`scratch = true`, `localrule = true`, `checkpoint = true`)
  are refused with the SAME actionable message `run --profile` and `cluster
  submit` (including `cluster submit --dry-run`) raise, naming every
  offender in sorted order — expanded/defaulted `sample_pattern` instances,
  re-entry-replayed instances, and deferred `output_pattern` consumer
  templates whose producer would execute (reported by template name, since
  their instances are only known after the producer runs) included.
  Persisted `checkpoint.output_pattern_domains` are replayed read-only from
  the post-invalidation checkpoint (config/input invalidation already
  applied — the same snapshot `run --profile` replays), so replayed consumer
  instances appear in the plan and a non-skip replayed consumer is gated
  exactly like `run --profile` even when its producer is a completed skip; a
  stale domain whose producer is now invalidated is not replayed. `when`-false
  and otherwise skipped rules outside the execution set are not offenders.
  Local plans and non-cluster profiles keep honoring these directives.
- **Cluster placement policy validation** (issue #1663) — when a
  cluster-routed `--profile` carries `[cluster.placement]`, the table is
  validated with the same rules as `run --profile` and `cluster submit`:
  unknown/invalid values (empty or duplicate partitions, whitespace or comma
  in a partition, unknown strategy/fallback/match dimension, empty match,
  mismatched probe, non-positive or over-300s probe_timeout) and placement on
  a non-HPC/cloud backend block the plan with
  `code: "CLUSTER_PLACEMENT"`, `kind: "cluster_plan_gate"`,
  `directive: "[cluster.placement]"`, `rules: []`, and the shared actionable
  `message`. Unknown placement keys in the workflow are rejected earlier by
  the key whitelist (`E017`).

When blocked, the plan still renders (so the broken rule and its command are
visible), but `dry-run` exits non-zero **after** printing its (human or
`--json`) plan document, and it does not print the `To execute: oxo-flow run
…` suggestion (an explicit `plan is not runnable` line replaces it). Optional
rules with absent inputs are not blockers by themselves; they are classified
as `SkippedOptional` / `skip-optional-inputs` (`optional_skipped` in JSON)
and the rest of the plan stays runnable. The exception is a genuinely skipped
optional rule blocking a **required** non-optional downstream rule (directly
or transitively): `run` fails that rule under the #1624 contract, so the plan
adds an `OPTIONAL_DEPENDENCY` blocker and is not runnable. A downstream rule
whose own `when` condition is decided false at plan time is not a blocker for
the local executor: `when` dominates blocked-dependency classification (both
here and in local `run`), so the rule is reported as
`skip / when condition false` (`skip-when-condition`) and the plan stays
runnable even when an optional upstream skipped or an intermediate was blocked.
A runtime-reader condition that defers at plan time (`reads_count`/`wc_lines`/
`file_size`/`regex_extract`/`json_value` over missing or pending files) is not decided
false and remains subject to blocked classification; `run --profile` prunes
plan-time gated-off rules from submission rather than counting them skipped.

`--json` adds these top-level fields:

```json
"runnable": false,
"blocked": [
  {
    "code": "E011",
    "kind": "shell_safety",
    "rule": "evil",
    "source": "shell",
    "description": "dangerous recursive deletion of root/home",
    "message": "validation error: Shell command blocked: dangerous recursive deletion pattern detected in 'rm -rf /'",
    "suggestion": "Recursive deletions must target paths inside the run workdir; remove dangerous shell constructs or use a script file instead"
  },
  {
    "code": "MISSING_SOURCE",
    "kind": "missing_source",
    "rule": "consume",
    "input": "data/raw.txt",
    "message": "rule 'consume': input 'data/raw.txt' does not exist and no rule produces it"
  },
  {
    "code": "OPTIONAL_DEPENDENCY",
    "kind": "optional_dependency",
    "rule": "consumer",
    "dependency": "opt",
    "optional_upstream": "opt",
    "missing": ["data/absent.txt"],
    "message": "required rule 'consumer' depends on skipped optional rule 'opt' (missing: data/absent.txt) — run would fail with the rule blocked by the skipped upstream dependency",
    "suggestion": "provide the optional rule's missing input(s), add fallback input to an optional = \"any\" rule, make the dependent optional or required = false, or gate it with a when condition"
  },
  {
    "code": "CLUSTER_SCRATCH",
    "kind": "cluster_plan_gate",
    "directive": "scratch = true",
    "rule": "sort_bam",
    "rules": ["sort_bam"],
    "message": "`scratch = true` cannot be honored on the cluster path — 1 rule would run directly in the shared workdir, where fixed-filename outputs collide across concurrent instances; remove `scratch = true` or run the workflow on the local path (`oxo-flow run`) instead:\n  sort_bam"
  }
],
"optional_skipped": [{"rule": "optional_step", "missing": ["data/absent.txt"]}]
```

`runnable` is `true` only when `blocked` is empty and the existing
`metadata` contract has no error findings and `env_manifest_issues` is empty
(those pre-existing gates also exit non-zero after the document). `blocked`
entries use `code: "E011"` / `kind: "shell_safety"` for shell-safety blocks,
`code: "COMMAND_PREP"` / `kind: "command_preparation"` when a rule command
cannot be prepared (run fails the rule before spawn), `code:
"WILDCARD_INJECTION"` / `kind: "wildcard_validation"` for rejected wildcard
values/instance bindings, `code: "MISSING_SOURCE"` /
`kind: "missing_source"` for absent required sources,
`code: "OPTIONAL_DEPENDENCY"` / `kind: "optional_dependency"` for a required
non-optional rule blocked by a genuinely skipped optional upstream (fields
`rule`, `dependency` — the direct skipped upstream dependency —
`optional_upstream` — the root skipped optional producer — `missing`, and the
shared `message` / `suggestion`), and the cluster plan gates (`kind:
"cluster_plan_gate"`) with
`code: "CLUSTER_CHECKPOINT_REENTRY"` / `"CLUSTER_LOCALRULE"` /
`"CLUSTER_SCRATCH"` (rule directives; `directive`, `rules` sorted
offenders; `rule` is also present when exactly one rule declares it) or
`"CLUSTER_PLACEMENT"` (cluster-level `[cluster.placement]` validation;
`directive: "[cluster.placement]"`, `rules: []`), and the shared actionable
`message`; `blocked` is empty on an executable plan.
`optional_skipped` is
shared with `validate --json` when both judge the same effective config and
workdir (`validate` always resolves against the workflow file's directory;
`dry-run --workdir`, `--profile`, `--samples`, and config overrides can
change its base/effective config).

## Strict Output Verification Preview

`dry-run --verify-outputs` previews `run --verify-outputs` and `resume`'s
default manifest verification (issue #1426/#1646). It verifies recorded
output manifests for checkpoint-completed rules **read-only** with the same
shared verifier `run` uses (no checkpoint write, no file mutation), on the
same post-invalidation checkpoint state `run` judges (interrupted, config,
and input invalidation phases already applied; a config-invalidated or
interrupted rule reports that reason instead of a strict failure). The
`failures` evidence and `invalidated` rerun set cover completed rules in the
previewed execution set: a failed rule and its completed downstream are shown
as `run` / `rerun`, while never-completed consumers and out-of-target rules
are not reported as invalidated reruns (`run` may still clear checkpoint
credit for completed dependent records outside a target subset). `--rerun`
bypasses verification exactly as on `run`. `resume --trust-mtime` restores
size+mtime fidelity on resume; `dry-run` has no `--trust-mtime` flag and
previews the strict check as-is. The JSON document gains an additive
`output_verification` object only when the flag is present:

```json
"output_verification": {
  "enabled": true,
  "failures": [
    {"rule": "producer", "path": "a.txt",
     "reason": "output 'a.txt' content hash does not match the manifest"}
  ],
  "invalidated": ["consumer", "producer"]
}
```

An executable preview exits 0; `--json` stays one document per invocation.

## Checkpoint-Aware Rerun Preview

dry-run loads `.oxo-flow/checkpoint.json` **read-only** and classifies every
rule in the execution set exactly the way `run` would — same config-impact
fingerprints, same input manifests, same DAG downstream closure — so the
preview matches what an actual `run` will do. Without a checkpoint the same
classification still runs against an empty state (every rule "never
completed", `when` conditions still honored). A warning makes the absent
checkpoint explicit instead of implying a completed-run state:

```console
⚠ no checkpoint at ./.oxo-flow/checkpoint.json — treating every rule as never completed
```

```console
$ oxo-flow dry-run pipeline.oxoflow --samples NA12891
Plan: would run: 12 | skip: 0 | completed: 705 (DAG size: 717)
Checkpoint: ./.oxo-flow/checkpoint.json (modified 2026-08-10 14:32)
  completed: 705 | will run: 12 | will skip: 0 | protected (outside this run): 693
  rerun cascade: trim_cohort_NA12891 → align_cohort_NA12891 → combine_gvcfs → genotype_gvcfs → vqsr_snps
  1. trim_cohort_NA12891  [run: input changed]
  2. align_cohort_NA12891  [rerun: downstream of trim_cohort_NA12891]
  ...
  12. vqsr_snps  [rerun: downstream of trim_cohort_NA12891]
```

The other 99 samples' 693 completed rules are outside this execution set —
their work stays untouched, counted as `protected`.

Per-rule status markers:

| Marker | Meaning |
|---|---|
| `[run: never completed]` | No checkpoint entry — it will execute |
| `[run: input changed]` | Input files differ from the manifest recorded at completion |
| `[run: config changed]` | Config value or rule definition changed since completion; the next line names the changed field(s), e.g. `     changed: shell`, `     changed: params, shell`, or `     changed: environment: images/a.sif → images/b.sif` (issue #1719) |
| `[run: outputs missing]` | Declared outputs no longer exist |
| `[rerun: downstream of X]` | Was completed, but sits downstream of a rule that will execute (the cascade) |
| `[rerun: upstream of X]` | A completed producer regenerates first because rule X needs its (tombstoned or missing) outputs — lazy cascade-up |
| `[skip: up to date]` | Checkpoint hit — work stays protected |
| `[skip: when condition false]` | The rule's `when` condition evaluates to false against the merged config — `run` skips it regardless of invalidation state |
| `[skip: optional inputs missing]` | Optional rule with absent inputs — local execution skips it (cluster-routed `--profile` plans do not apply this gate) |
| `[run: interrupted mid-run — outputs may be partial]` | The previous execution died mid-flight; outputs are untrusted and re-run |
| `[run: strict output verification failed: …]` | `--verify-outputs` found a completed rule's recorded output manifest missing/changed/unhashed — it and its completed downstream re-run |

With `[engine] content_aware_cutoff = true`, a rule that would run only because
of an upstream rule carries an extra line, `may be skipped if the output of X
stays the same`. It is still counted under `would run`: whether the output
stays the same is known only after X has run. The annotation follows the
runtime cutoff's data-flow rule: every executed upstream output must feed one
of the downstream rule's inputs, so a rule linked to an upstream only through
`depends_on` is never annotated. With `--json` the same rules
carry `may_skip_if_unchanged`, the list of those upstream rules. See
[Content-aware cutoff](../reference/dag-engine.md#content-aware-cutoff).

The headline (`Plan: would run: N | skip: M | completed: K`) answers the
question that matters before any run: **what happens next** — how many
rules execute, how many are skipped, and how much completed work the
checkpoint holds. The total rule count in the DAG is shown as
`DAG size`, not as the headline number — the headline answers "what
happens next", while a bare rule count could read as "everything
re-runs" when most rules are actually up to date. The summary line also
answers how much prior work survives (`protected`): rules outside this
execution set stay untouched. The cascade line makes the infection chain
visible — one sample's data change reaching the queue-level rules is
exactly the part users cannot see from the DAG alone.

`--profile <NAME>` applies the SAME merge `run` uses (profile values fill in
config keys the workflow does not set), so a preview computed with the
profile matches what a profiled `run` would invalidate — and a preview
without it flags exactly the drift. When references are declared, the preview
lists the ones the run would rebuild ("References: N reference build(s) would
run") using the same freshness helper as `run`: a missing output, a source
newer than the output, or a changed definition/source/config fingerprint (the
stored reference checkpoint is read, never written). Pass `--skip-ref-build`
to assume they are pre-built, mirroring the run flag.

Temporary rules (`temporary = true`) are modeled exactly like `run` treats
them: a tombstoned rule whose outputs were deleted by design shows
`[skip: up to date]` while no dependent needs them, and flips to
`[rerun: upstream of X]` the moment a dependent will execute again —
regenerating the intermediate is part of the predicted plan, so the preview
and the actual run stay identical. See
[`run`](run.md#temporary-rules-temporary-true) for the execution-side
semantics.

### Plan-time `when` warnings (`plan_warnings`, W047)

Per-instance `when` conditions (`wildcard.<key>` / `{meta.<column>}`) are
decided at plan time. When such an instance is dropped because its condition
depends on a runtime file atom that is not available yet — most commonly
`file_exists('results/reference/.long_contig.flag')` for a flag a producer
rule writes during the run — dry-run prints a **W047** warning naming the
rule, the `wildcard.*` and `{meta.*}` context/values, authored condition,
expanded concrete missing path(s), and the rule declaring a matching output
when one exists:

```console
WARN [W047] when dropped wildcard-gated instance of rule 'gatk_long' at plan time
(wildcard.input_type="bam"): runtime file path(s) not yet available:
'results/reference/.long_contig.flag' (declared output of rule(s):
resolve_long_contig_mode); condition: `wildcard.input_type == 'bam' &&
file_exists('results/reference/.long_contig.flag')`. …
```

The warning is additive and appears under the top-level `"plan_warnings"`
array in `--json` (omitted when empty). The instance is still not in the
plan — pre-create an ordinary positive missing path before planning, arrange
inputs so it exists, or replace the runtime file atom with plan-time values
(`config.*`, `wildcard.*`, `{meta.*}`). Only positively-polarity,
non-pending missing targets are offered for pre-creation; a missing target
under `!file_exists(...)` is already satisfied and omitted. Runtime-reader
paths are expanded (`counts/S1.txt`, not `counts/{sample}.txt`) and matched
for `produced_by` against concrete instantiated instance outputs, never raw
templates (so `out/summary.txt` is not pending for producer
`out/{sample}.txt` with only `S1`). Stale pending outputs — including under
a negated runtime reader such as `!(wc_lines('counts.txt') > 100)` — warn
with pending-output wording ("pending output path(s) not yet regenerated")
and do not offer pre-create/`touch` remediation because a producer
regenerates them. Rule-level pending detection uses concrete outputs too.
Ordinary plan-time pruning (non-matching wildcard, config flag, a present
`file_exists` target, or a non-instantiated name matching a template) stays
silent. The tracing W047 line may also be printed once by other commands
that expand wildcards (`validate`, `lint`, `touch`, `dry-run --samples`),
deduplicated per process and capped at 100 distinct warnings per expansion;
a non-wildcard rule-level `when` is not filtered at plan time and never
emits W047. Runtime `output_pattern` consumer warnings are runtime-phase and
appear in `run --json`. See
[Conditional rules](../how-to/conditional-rules.md).

### Orphaned `sample_pattern` completions

A [`sample_pattern`](../reference/workflow-format.md) discovery domain is
re-derived from disk on every preview. The checkpoint remembers the domain
its completion records were built from, so when a sample file disappears
the instance leaves the plan while the checkpoint keeps claiming it
completed and its output stays on disk. dry-run reports each such orphan
on stderr and, with `--json`, in the additive top-level
`orphaned_completions` array (present only when non-empty):

```
Warning: 1 instance completed with sample_pattern 'data/{sample}.txt' whose sample file is no longer discovered — the checkpoint still claims it as complete, but it is not in the current plan; recorded outputs are left on disk (never deleted automatically):
  ⚠ count_auto-discovered_b — sample 'b' is gone from the discovery domain (recorded output: res/b.count)
  hint: restore the sample file to re-admit it (a changed input re-executes the rule); if the sample is retired, remove the stale output and completion record
```

```json
"orphaned_completions": [
  {
    "rule": "count_auto-discovered_b",
    "sample": "b",
    "pattern": "data/{sample}.txt",
    "outputs": ["res/b.count"]
  }
]
```

`outputs` lists the recorded declared outputs and is empty when the
checkpoint has no output manifest for the rule. Nothing is deleted — the
preview is still read-only. `--samples` filtering does not count as
vanishing: the domain is captured from the disk scan before the filter, so
samples merely excluded from this preview stay quiet. Restoring the sample
file clears the report and, with changed content, triggers the ordinary
input-manifest re-execution. See
[Orphaned completions](status.md#orphaned-completions) for the same report
in `status`.

The preview is strictly read-only and never mutates the checkpoint; it is
orthogonal to `run --rerun` (which forces execution) — the preview only
**predicts**, it changes no execution semantics. With `--json` the same
prediction is machine-readable:

```json
"checkpoint_preview": {
  "path": ".oxo-flow/checkpoint.json",
  "modified": "2026-08-10 14:32:00",
  "completed_total": 705,
  "summary": {"will_run": 12, "will_skip": 0, "protected_outside": 693},
  "plan": [
    {"name": "trim_cohort_NA12891", "status": "run-input-changed", "cascaded_from": null},
    {"name": "combine_gvcfs", "status": "run-cascaded", "cascaded_from": "trim_cohort_NA12891"},
    {"name": "qc", "status": "run-config-changed", "cascaded_from": null, "detail": "environment: images/a.sif → images/b.sif"}
  ],
  "cascade_chains": [["trim_cohort_NA12891", "combine_gvcfs", "genotype_gvcfs", "vqsr_snps"]]
}
```

Top-level fields: `"profile"` (the `--profile` name, when given),
`"placement"` (issue #1663; `null` unless the plan is cluster-routed with a
valid `[cluster.placement]`: an object with `policy` — effective
`partitions`, `strategy`, `match`, `probe`, `probe_timeout`,
`respect_rule_partition`, `fallback` — and `eligible_pool`, plus `resolved`
(`[{rule, partition, node, source, strategy?, fallback_reason?}]`) only when
`--resolve-placement` was passed), and
`"reference_builds"` (reference names the run would build — a missing output,
a newer source, or a changed definition/source/config fingerprint, evaluated
with the same freshness helper as `run`; `--skip-ref-build` empties the list;
a cluster (`--profile`) run shares this plan and materializes these builds on
the submit host before submitting jobs — issue #1580). `"orphaned_completions"` appears only
when a previously discovered sample is gone from the `sample_pattern`
domain (see [Orphaned `sample_pattern` completions](#orphaned-sample_pattern-completions)).
`"output_symlink_warnings"` is additive and appears only when a concrete
declared output already exists under the preview base as an absolute/`..`
symlink ([W046](../reference/glossary.md#diagnostic-codes), the same
existing-output check `validate` runs; a fresh run's runtime-created symlink is
not decidable at preview time) — an array of `{"code", "rule", "message",
"suggestion"}` objects, mirrored by an `Output symlink warnings:` block on
stderr. Dry-run inspects plan-expanded concrete instances (when expansion
succeeds): unresolved wildcard/`output_pattern` templates and `scratch = true`
rules are skipped, and absolute/`..` declared output paths are never
inspected. Dry-run emits neither E009 nor W017 for such paths (those are format
diagnostics: `lint` reports W017 for absolute outputs and E009 for `..`
outputs, and `validate` reports E009 for `..` but does not surface W017). A
dangling symlink warns with dangling-target wording (local verification fails
it as missing, not as a pass). See
[Symlink outputs policy](../how-to/run-on-cluster.md#symlink-outputs-policy).

Declared environment spec files for pending rules are preflighted exactly
like `run` does at start-up: every non-skip rule's local `conda`/`mamba`
YAML and `pixi = "…"` manifest spec is resolved against the workflow
directory and existence/dependency-checked, but only when that candidate is
in contention for selection on this host (issue #1649) — the first
host-usable candidate under the author/operator preference order, or every
eligible candidate when none is usable. An unused fallback's missing or
invalid spec is not reported.
Issues appear under the top-level key
`"env_manifest_issues"` (an array of `{"rule", "spec", "backend", "message"}`
objects, `spec` already resolved), the human stderr output gains a matching
block, and — like a cycle or a parse error — a non-empty list fails the
command with a non-zero exit **after** the JSON document is printed, so
machine consumers read the JSON from stdout and the failure reason from
stderr or the exit code:

```json
"env_manifest_issues": [
  {"rule": "trim_cohort_NA12891", "spec": "envs/trim/pixi.toml",
   "backend": "pixi", "message": "pixi manifest 'envs/trim/pixi.toml' not found — …"}
]
```

Status values: `run-never-completed`, `run-input-changed`,
`run-config-changed`, `run-outputs-missing`, `run-cascaded`,
`run-cascaded-upstream`, `run-forced`, `run-interrupted`,
`run-output-verification-failed`, `skip`, `skip-fresh`,
`skip-when-condition`, `skip-optional-inputs`,
`skip-blocked-optional-dependency`.
The metadata contract appears under the top-level keys
`"metadata"` (the same stable, sorted findings array `validate --json`
reports — see the [metadata contract reference](../reference/workflow-format.md#metadata-contract-workflowmetadata_schema))
and `"metadata_digest"` (the canonical `sha256:<hex>` digest of the
contract plus effective rows, or `null`). Error findings make the preview
exit non-zero **after** the JSON document is printed; warnings keep exit
0. Declaring `[workflow.metadata_schema]` is the strictness switch — a
schema-less metadata table only produces warnings. The section is
evaluated on the as-authored workflow, before `--samples` filtering.

`--json` also emits the **execution-plan surface** at the top level
(`schema_version: 1`) — the structured mirror of the human stderr plan,
for CI scripts and tooling that today grep the colored text:

```json
"plan": [
  {"name": "trim_cohort_NA12891", "status": "run", "reason": "input changed",
   "cascaded_from": null, "threads": 4, "memory": "16G",
   "environment": "conda", "command": "trimmomatic PE …",
   "inputs": […], "outputs": […],
   "inputs_expanded": […], "outputs_expanded": […]}
],
"summary": {"would_execute": 12, "will_skip": 0, "total_rules": 12},
"suggested_jobs": 2,
"sample_groups": [{"name": "cohort", "samples": […]}],
"pairs": [{"pair_id": "…", "experiment": "…", "control": "…"}],
"missing_inputs": ["inputs/A.txt", "inputs/B.txt"],
"runnable": false,
"blocked": [{"code": "MISSING_SOURCE", "kind": "missing_source",
  "rule": "trim", "input": "inputs/A.txt",
  "message": "rule 'trim': input 'inputs/A.txt' does not exist and no rule produces it"}],
"optional_skipped": [{"rule": "optional_qc", "missing": ["inputs/extra.txt"]}]
```

`status` ∈ `run | skip | rerun` matches the stderr bracket prefix;
`reason` carries the status text. Optional rules whose inputs are absent use
`skip` with reason `optional inputs missing` (machine tag
`skip-optional-inputs`), non-optional rules blocked by a skipped optional
chain use `skip` with reason `blocked by skipped optional upstream '<root>'`
(machine tag `skip-blocked-optional-dependency`), and strict-verification
failures use `run` with
reason `strict output verification failed: …` (machine tag
`run-output-verification-failed`). `environment` names the backend the
resolver selects on this host for the rule's effective environment —
following the author's `prefer` order, the operator preference
(`OXO_FLOW_ENV_PREFER` > `[cluster] environment_prefer`), and host
capability (issue #1605) — never the legacy first-declared field. When the
spec allows more than one candidate, the plan entry (and the corresponding
`rules` array entry) also carries `environment_candidates` with the full
priority order, and the human listing renders
`env=<selected> (candidates: …)`. When no candidate is usable on the preview
host the entry also carries `"environment_unavailable": true` (the human line
says `unavailable on this host`) — the preview still renders for offline
inspection, and `run` is the fail-closed gate. An operator preference that
excludes every declared backend fails the plan gate before any listing (E026).
A rule invalidated by a rule-definition change (status `run-config-changed`,
reason `config changed`) also carries `detail` — the same changed-field text
the human `changed:` line prints (`"shell"`, `"params, shell"`,
`"environment: images/a.sif → images/b.sif"`; issue #1719). The field is
additive and present only when the checkpoint recorded per-field fingerprints
and the change is attributable; older checkpoints keep the bare status.
The human stderr output is otherwise
unchanged by `--json`. `inputs`/`outputs` carry the declared patterns as written;
`inputs_expanded`/`outputs_expanded` are the exact per-instance paths
the engine will touch — `{config.x}` values **and** the instance's own
fan-out bindings (`[[sample_groups]]`/`[[pairs]]` metadata columns,
`[[values]]`, scatter) resolved, the same scope the executor spawns the
rule with and therefore the same expansion the human listing shows.
`command` is the shell or script command rendered from that same per-instance
scope: for a `script =` rule it is the expanded, interpreter-resolved script
command (interpreter override and `[workflow.interpreter_map]` applied, the
same command the executor builds), a rule declaring both shows the shell
command followed by the script command, and `command` is `null` only when the
rule declares neither `shell` nor `script`. Workdir-relative paths stay as
authored (the preview has no run workdir; at run time the executor anchors a
relative script path to the workdir).
`missing_inputs` is the flattened, deduplicated
list behind the `input ✗` lines and `Sample readiness:` section — the same
field and semantics `validate --json` reports when both judge the same
effective config and workdir, so a CI gate sees the static unproducible
inputs without parsing the human text. Optional rules'
missing inputs are classified separately under `optional_skipped` (same shape
and contents as `validate --json` under the same effective config/workdir;
inputs that are declared outputs of an earlier planned rule that will run or
preserve outputs are satisfiable and not listed, issue #1667) and never
appear in `missing_inputs`; `runnable` and `blocked` mirror the
refusal gates described in
[Runnability and refusal parity](#runnability-and-refusal-parity). Directory
inputs
produced by upstream rules are satisfied by any upstream declared output
under the directory (the same directory matching the DAG uses; the consuming
rule's own write-back outputs are excluded unless an upstream rule also
declares that shared path), so they do not appear in `missing_inputs` on a
fresh workdir.

### `--json` error contract

With `--json`, stdout is always exactly **one** JSON document, success or
failure, once argument parsing succeeds. **Exception:** a clap-level parse
error (unknown option/subcommand, missing required argument) exits `2` with
clap's stderr diagnostics and **no** JSON document on stdout — there is no
parsed command to report. An ambiguous multi-backend environment without `prefer` (E026) or a
malformed `prefer` list fails even earlier as a plan-time gate (the same
check `validate` reports), with no plan built. When dry-run fails before the
plan can be built
(unreadable workflow, TOML parse error, invalid `--arg` override, …) that
document is the shared failure envelope and the command exits 1:

```json
{
  "command": "dry-run",
  "errors": [{"code": "PARSE", "message": "…"}],
  "workflow": "broken.oxoflow"
}
```

`code` is `NOT_FOUND` when the workflow file does not exist (a typo'd path
is never mislabeled as a syntax problem), `PARSE` for workflow
parse/deserialization failures (the same codes `validate --json` and
`lint --json` report) and `ERROR` for other pre-plan
failures, including an unknown trailing `--flag` (the override parser's
error is wrapped in the envelope). A `--json` placed after trailing
override tokens is still recognized as the global flag for the envelope;
the misplaced flag itself is reported with guidance. A failure detected
**after** the plan document is printed (E011 shell-safety blocks, missing
required source inputs, cluster-only directives on a cluster-routed
`--profile`, metadata contract errors, or declared pixi manifests that do
not exist) keeps the single-document contract: the plan is printed once with
`runnable: false` (and `blocked` findings for the first three) and the
command exits non-zero — no second document is emitted. The suggested
`To execute:` run command is printed only for executable plans, and is
derived from the active invocation (issue #1659): it carries the actual
`--profile <name>`, an explicit `-d <workdir>`, selection flags (`-t`,
`--module`, `--samples`), the applied run context (`--rerun`,
`--resume-failed`, `--verify-outputs`, `--skip-ref-build`, `--cache-dir`),
and non-sensitive config overrides. `--arg KEY=VALUE` entries are emitted as
flags before the trailing positional overrides (`KEY=VALUE` / `--KEY=VALUE`
/ `--KEY VALUE`), preserving the positional-then-`--arg` precedence (a
duplicate key keeps the `--arg` value). Sensitive overrides
(`[config] key = { sensitive = true }`) are omitted from the suggestion so
their values never echo into terminal output. A cluster-routed profile
suggests `oxo-flow run <workflow> --profile <name>` without the local-only
`-j` counter; a local plan keeps `-j <n>`. A cluster-routed profile with
`[cluster.placement]` also prints the effective policy and eligible pool
(human `Placement:` block; JSON `placement.policy` / `eligible_pool`) without
probing the scheduler. Passing `--resolve-placement` runs one explicit
read-only probe and adds an **approximate preview** of the per-rule
would-be choices under
`Placement: resolved (read-only probe, nothing submitted)` / JSON
`placement.resolved[]`. The preview statically batches rules by array
signature (template, directives, dependency set), capped by
`min(max_array_size, max_submitted)`, and accounts each static chunk's
element reservation in throwaway state; it does not simulate per-round
quota, runtime `when` gates, settle timing, or cross-rule in-flight
competition, so an actual run may split chunks differently. The flag
requires a cluster-routed profile with `[cluster.placement]` and never
submits a job.

Pre-plan failures include the shared plan-time gates, so dry-run and
`run` refuse the same workflows with the same words: an undefined
`{config.<key>}` ([E005](../reference/glossary.md#diagnostic-codes), never softened), an
invalid `when` condition (E018 bare identifier, W030 malformed
`regex_extract(...)`, W048 malformed `json_value(...)`; header `workflow has invalid when conditions — fix
before running: …`), and an engine-reserved placeholder the rule declares
nothing for — `{log}`/`{log[0]}` without `log =`,
`{memory}` without memory, `{chunks}` outside a transform combine shell,
`{log[N]}` with N > 0, or a `{values.<name>}` reference no `[[values]]`
table or fan-out binding of the rule supplies — `envvars` values, string
parameter values, and the `benchmark` path never receive the namespaced
expansion, so the token is rejected there even when a table or binding
supplies the name (E024). E024 honors the migration escape
hatch: with `[engine] strict_placeholders = false` (or
`OXO_FLOW_STRICT_PLACEHOLDERS=0`) dry-run prints warnings and plans the run
as before — except for a bare `{log}`/`{memory}`/`{chunks}`/`{threads}`/
`{effective_threads}`/`{effective_memory_mb}`/`{input}`/`{output}` in an
output path, which the unconditional output-path gate rejects, so the plan
gate still fails closed on those.

## Examples

### Preview with auto-discovery

```bash
# Auto-discover workflow in current directory
oxo-flow dry-run
```

### Preview a specific workflow

```bash
oxo-flow dry-run pipeline.oxoflow
```

### Preview a specific target rule and its dependencies

```bash
oxo-flow dry-run pipeline.oxoflow -t align
```

### Preview multiple target rules

```bash
oxo-flow dry-run pipeline.oxoflow -t align -t sort_bam
```

### With verbose output

```bash
oxo-flow dry-run pipeline.oxoflow -v
```

---

### Checkpoint re-entry in previews

Recorded re-entries whose checkpoint rule is still up-to-date replay into the
preview: the preview shows the same static plan a real run would execute
(round-1 instances appear as up-to-date skips). Checkpoint rules that may add
instances at runtime are listed under the `reentry` section of `--json`
(`recorded` + `possible`). See
[Workflow Format](../reference/workflow-format.md#checkpoint-re-entry).

## Output

```
⚠ no checkpoint at ./.oxo-flow/checkpoint.json — treating every rule as never completed
Checkpoint: ./.oxo-flow/checkpoint.json (modified unknown time)
Plan: would run: 3 | skip: 0 | completed: 0 (DAG size: 3)
  1. generate_data  [run: never completed]
     threads=1
     outputs: ["data/raw.csv"]
     command: mkdir -p data
echo 'id,name,value' > data/raw.csv
for i in $(seq 1 100); do echo "$i,item_$i,$((i * 37 % 1000))"; done >> data/raw.csv

  2. transform  [run: never completed]
     threads=1
     outputs: ["data/filtered.csv"]
     command: head -1 data/raw.csv > data/filtered.csv
awk -F',' 'NR>1 && $3 > 500' data/raw.csv >> data/filtered.csv

     input ✗: data/raw.csv
  3. summarize  [run: never completed]
     threads=1
     outputs: ["results/summary.txt"]
     command: mkdir -p results
total=$(tail -n +2 data/filtered.csv | wc -l)
echo 'Welcome to oxo-flow' > results/summary.txt
echo "Filtered records: $total" >> results/summary.txt
echo "Generated by oxo-flow file-pipeline" >> results/summary.txt

     input ✗: data/filtered.csv

Summary: 3 rules, total 3 threads declared, max 1 threads/rule

To execute:  oxo-flow run 02_file_pipeline.oxoflow -j 1
```

The human-readable plan goes to **stderr** (including the `Summary:` and
`To execute:` lines) so it stays visible above redirected job output; with
`--json` the machine-readable report goes to **stdout** instead. The sample
above is a first run on fresh state: a `⚠ no checkpoint …` warning and a
`Checkpoint:` line precede the plan, and each rule carries a `[run: never
completed]` marker (see below); with an existing checkpoint the warning is
replaced by checkpoint status details and completed rules instead show
`[skipped]`/re-entry markers. The sample-scoped output also includes a
`Sample readiness:` section.
When the checkpoint file exists but is **corrupt**, the warning names the
corruption instead of claiming the checkpoint is missing — the plan then
degrades to empty state so dry-run stays usable as the recovery tool,
while `oxo-flow run` refuses to start on the same file until it is fixed
or removed.

---

## Notes

- The workflow file is optional; if not specified, auto-discovery searches for `main.oxoflow` first, then any `*.oxoflow` file alphabetically
- If no `.oxoflow` file is found, an error message suggests running `oxo-flow init` to create one
- No shell commands are executed — the dry-run is read-only
- The checkpoint is loaded **read-only** too — dry-run never saves, baselines
  nothing, and invalidates nothing on disk
- The preview mirrors `run`'s incremental semantics; it is orthogonal to
  `run --rerun` (which forces execution) and `run`'s config-change
  invalidation — see [Run](run.md) for those
- Shell and script commands are shown in full — they may span multiple lines;
  a `script =` rule's command shows placeholders expanded and the interpreter
  resolved, with workdir-relative paths as authored
- The environment type (conda, docker, etc.) is shown for each rule
- Thread and resource settings are displayed per rule
- Use dry-run to verify your workflow before committing compute resources
- When `--target` is specified, only the named rules (or the unique producers
  of named output artifacts) and all rules they depend on (transitively) are
  shown — downstream rules are excluded
