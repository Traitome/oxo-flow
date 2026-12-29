# DAG Engine

The Directed Acyclic Graph (DAG) engine is the core of oxo-flow's workflow execution model. It handles dependency resolution, validation, topological sorting, and parallel execution group identification.

---

## Overview

Every oxo-flow workflow is compiled into a DAG before execution. Each node represents a rule, and each edge represents a dependency (rule B depends on rule A's output).

```mermaid
graph TD
    A[fastqc] --> D[multiqc]
    B[trim_reads] --> C[align]
    C --> D
```

---

## Implementation

The DAG engine is implemented in `crates/oxo-flow-core/src/dag.rs` using the [`petgraph`](https://docs.rs/petgraph/) library.

### Key type

```rust
pub struct WorkflowDag {
    graph: DiGraph<DagNode, ()>,
    name_to_node: HashMap<String, NodeIndex>,
    output_to_node: HashMap<String, Vec<NodeIndex>>,
    exact_output_to_node: HashMap<String, Vec<NodeIndex>>,
    protected_output_claims: HashMap<NodeIndex, HashSet<String>>,
    input_producers: HashMap<String, HashMap<String, HashSet<String>>>,
    hard_inputs: HashMap<String, HashSet<String>>,
}

pub struct DagNode {
    pub name: String,
    pub rule_index: usize,
    pub optional: OptionalMode,
}
```

- `graph` — a directed graph where nodes are `DagNode` (rule name, index into the rule list, and the rule's `optional` mode) and edges are dependencies
- `name_to_node` — maps rule names to their graph node indices for O(1) lookup
- `output_to_node` — maps output file patterns to **all** nodes producing that output (a `Vec`, since several rules may declare the same output pattern); it also carries `output_pattern` claims for dependency inference
- `exact_output_to_node` — maps a declared `output` string to its producers only, so target resolution never mistakes a raw `output_pattern` template for a concrete artifact
- `protected_output_claims` — per-rule `protected_output` declarations; protected claims also register in `output_to_node`, but only they may act as shell-glob patterns when matching concrete inputs
- `input_producers` — maps consumer rule names to their expanded inputs and the producers satisfying each, enabling OR-per-output dead-node propagation
- `hard_inputs` — the expanded paths a consumer declared in its hard `input` list; `expand_inputs` gather groups are recorded in `input_producers` but never gate dead-node propagation

---

## Building the DAG

### `WorkflowDag::from_config()` / `from_rules()`

`WorkflowDag::from_config(&config)` is the normal constructor — `run`, `dry-run`, `graph`, and the web entry points all build the DAG with it. Given an expanded `WorkflowConfig`, the DAG is built by:

1. **Adding nodes** — one per rule, keyed by `rule.name`
2. **Inferring edges** — for each rule B, if any of B's inputs appear in another rule A's outputs, add an edge A → B. Before matching, `{config.x}` placeholders in input/output paths are expanded against the workflow config, and each rule's `protected_output` claims are concretized with its fan-out bindings, so a consumer of a producer's protected output gets a real edge. Edges come from exact path matches, declared directory inputs, glob inputs, concrete inputs matched against producer output templates by best-effort regex, `expand_inputs` patterns, and explicit `depends_on`.
3. **Cycle detection** — verify the graph is acyclic
4. **Validation** — reject duplicate rule names; inputs with no producer are treated as source files

```rust
let dag = WorkflowDag::from_config(&config)?;
```

`from_rules(&rules)` keeps the legacy no-config matching (no `{config.x}` expansion, no protected-output claims) and is used by tests and by the CWL/DSL exporters; `from_rules_with_config(&rules, &values)` expands `{config.x}` only.

Inference is strictly best-effort string matching: unresolved wildcards/globs that cannot be matched keep the legacy behavior (no edge, never an error) — use explicit `depends_on` when the data flow cannot be expressed by path matching.

If the DAG contains a cycle, an `OxoFlowError::CycleDetected` error is returned with the cycle path (e.g., `A → B → A`).

---

## Topological Sorting

### `execution_order()`

Returns rules in a valid execution order — every rule appears after all of its dependencies:

```rust
let order: Vec<String> = dag.execution_order()?;
// ["fastqc", "trim_reads", "align", "multiqc"]
```

The implementation uses petgraph's `toposort` (a DFS-based topological
sort), which also serves as a second cycle-detection pass — a cycle is
reported as a petgraph `Cycle` error and surfaced as `OxoFlowError::CycleDetected`.

---

## Target-Aware Execution

### `execution_order_for_targets()`

oxo-flow supports running only a subset of the workflow — similar to `make <target>` or `just <recipe>`. When you pass `-t <target>` to `oxo-flow run` or `oxo-flow dry-run`, the DAG engine computes the **minimal set of rules** needed to produce those targets.

```rust
let order: Vec<String> = dag.execution_order_for_targets(&["align", "sort_bam"])?;
// Returns align, sort_bam, and all upstream rules they transitively depend on
```

The returned list includes the specified targets **and every upstream rule they transitively depend on**, in valid execution order. Downstream rules (those that depend on the targets) are excluded.

#### Prefix Matching

Target names support prefix matching for convenience:

```bash
# Matches all rules whose names start with "qc_"
oxo-flow run pipeline.oxoflow -t qc_

# Disambiguates: "qc_fastqc", "qc_fastp", "qc_multiqc" all match
```

If a target name doesn't match any rule exactly, the engine first checks
whether it names a declared output artifact. Exactly one producer resolves
the target to that rule; several producers are an `AmbiguousTarget` error
(running an arbitrary first producer would silently execute the wrong
subset). If no output matches, the engine checks whether any rule names
start with the target. If multiple rules match, all are included. If no
rules match, a `RuleNotFound` error is returned with a list of available
rule names.

#### Use Cases

| Scenario | Command | Effect |
|---|---|---|
| Run only QC steps | `-t multiqc` | Executes fastqc → trim → align → multiqc |
| Run up to alignment | `-t align` | Stops after alignment, skips variant calling |
| Re-run a specific branch | `-t left -t right` | Runs source → left, source → right, skips merge |
| Resume from a checkpoint | `-t final_output` | Only runs what's needed to produce `final_output` |

#### How It Works

1. **Validate** all target names (exact rule → unique declared output → prefix fallback)
2. **Collect** transitive upstream dependencies via reverse BFS/DFS from each target
3. **Filter** the full topological order to include only the collected nodes
4. Return the filtered order — targets and their dependencies, in correct execution sequence

---

## Parallel Groups

### `parallel_groups()`

Returns rules grouped by execution level — rules in the same group have no dependencies on each other and can run concurrently:

```rust
let groups: Vec<Vec<String>> = dag.parallel_groups()?;
// [["fastqc", "trim_reads"], ["align"], ["multiqc"]]
```

This is used by `oxo-flow dry-run` to display the execution plan grouped by level, and by `oxo-flow run` to suggest a `-j` value: each group is evaluated against its own heaviest rule (`min(group width, cores ÷ heaviest threads in the group)`), and the suggestion is the maximum across groups — so a wide wave of light rules is not starved by an unrelated heavy wave. The resource pool still enforces declared threads at execution time, so running with a higher `-j` than suggested is safe.

---

## Critical Path Analysis

### `critical_path()`

The **critical path** is the longest chain of sequential dependencies through
the DAG. The implementation weights every edge as one step, so this is a
structural dependency-depth metric, not a wall-clock estimate.

```rust
let path: Vec<String> = dag.critical_path()?;
// e.g., ["fastqc", "trim_reads", "align", "call_variants"]
```

#### Why It Matters

| Concept | Meaning |
|---|---|
| **Critical path length** | Minimum number of sequential rule steps — cannot be parallelized away |
| **Non-critical rules** | Have shorter dependency depth, but may still dominate wall time if individually expensive |
| **Bottleneck identification** | Critical-path rules are structural priority candidates; measure actual durations separately |

#### Critical-Path-Prioritized Scheduling

Rules on this step-wise path are structural priority candidates: mark
expense-known bottlenecks with a high `priority` field and the run loop
schedules them before other ready rules. The metric itself has no durations
or resource weights, so it does not predict total execution time.

#### Example

In a diamond DAG (`source → left, source → right → merge`):

- Critical path: `source → left → merge` (3 steps)
- `right` is not on the longest step chain, but it can still be the slowest rule in wall time
- The `graph` command prints the critical path length as a step count:

```
Depth: 3, Width: 2, Critical path: 3 steps
```

#### Interpreting the Output

- **Short critical path** (= shallow DAG): Good — more opportunities for parallelism
- **Long critical path** (= deep DAG): Focus optimization on the critical rules — faster tools, more threads, larger instances
- **Critical path ≈ total rules**: Your workflow is mostly sequential — look for opportunities to split rules or parallelize

---

## DOT Export

### `to_dot()`

Generates a Graphviz DOT representation of the DAG:

```rust
let dot: String = dag.to_dot();
```

Output:

```dot
digraph {
    0 [ label = "fastqc"]
    1 [ label = "trim_reads"]
    2 [ label = "align"]
    3 [ label = "multiqc"]
    1 -> 2 [ ]
    0 -> 3 [ ]
    2 -> 3 [ ]
}
```

---

## Graph Metrics

| Method | Returns | Description |
|---|---|---|
| `node_count()` | `usize` | Number of rules in the DAG |
| `edge_count()` | `usize` | Number of dependency edges |
| `execution_order()` | `Vec<String>` | Topologically sorted rule names |
| `parallel_groups()` | `Vec<Vec<String>>` | Rules grouped by execution level |
| `to_dot()` | `String` | Graphviz DOT output |
| `root_rules()` | `Vec<String>` | Entry-point rules (no upstream dependencies) |
| `leaf_rules()` | `Vec<String>` | Terminal rules (no downstream dependents) |
| `dependencies(name)` | `Vec<String>` | Direct upstream dependencies of a rule |
| `dependents(name)` | `Vec<String>` | Direct downstream dependents of a rule |
| `critical_path()` | `Vec<String>` | Longest chain of sequential dependencies |
| `metrics()` | `DagMetrics` | Structural metrics (depth, width, critical path length) |

---

## Priority Scheduling

Rules can declare a `priority` field (integer, default `0`). When multiple rules are ready to execute, the scheduler sorts them by priority (higher values first), then by name for deterministic tie-breaking:

```toml
[[rules]]
name = "critical_qc"
priority = 10   # Runs before other ready rules
```

**Important:** Priority only affects ordering *among ready rules at the same time*. A low-priority rule with all dependencies satisfied will still run before a high-priority rule waiting on a dependency. Priority does not override topological constraints.

---

## Deadlock Detection

The scheduler includes automatic deadlock detection. A deadlock occurs when pending rules exist but none can run — typically because an upstream rule failed and its dependents stay pending forever, or because of an unresolvable dependency cycle.

Note: resource waits cannot deadlock. Requests beyond the machine's detected
capacity are clamped (an over-capacity rule reserves the whole pool and runs
alone — see `run.md`), and explicit `--max-threads`/`--max-memory` budget
violations fail fast in the pre-flight check, before any rule runs.

### `check_deadlock()`

After each scheduling cycle, the engine checks:

1. Are there pending rules?
2. Are any rules currently running?
3. If no rules are running but pending rules remain (none can ever become
   ready — e.g. their dependencies failed) → **Deadlock**

```rust
state.check_deadlock(&dag)?;
```

### Deadlock Scenarios

| Scenario | Error | Resolution |
|---|---|---|
| Circular dependency | `CycleDetected` — shows the cycle path (caught at DAG build, before scheduling) | Use `oxo-flow graph` to find and break the cycle |
| Rules stuck with no clear cause | `Config` error — "N rules stuck" with stuck rule names | Check dependency declarations and upstream failures (`oxo-flow status`) |

---

## DAG Analysis Utilities

### Root & Leaf Rules

```rust
let entry_points = dag.root_rules();  // Rules with no upstream deps — start here first
let final_outputs = dag.leaf_rules(); // Rules with no downstream deps — your end products
```

Use these to understand workflow structure: root rules are your entry points (typically consuming raw data), and leaf rules produce your final deliverables.

### Orphan Rules

The `WorkflowDag` API has no orphan query, and no dedicated orphan lint exists. The closest check is `oxo-flow validate`'s [W020](./glossary.md#diagnostic-codes) warning: a concrete input that does not exist on disk and is not produced by any rule ("input file 'X' does not exist", E010 for absolute paths). Inputs that exist on disk but match no rule's output are not linted.

### Output Collision Detection

Output-collision checking is enforced by `oxo-flow lint` (warning
**[W033](./glossary.md#diagnostic-codes)**): two rules writing the same output path — differently-named
wildcards over one template (`variants/{smp}.vcf` vs
`variants/{sample}.vcf`) and identical literal paths count too — trigger
a warning, because the second to finish silently overwrites the first.

```
W033: output collision: rules 'caller_a' ('variants/{smp}.vcf') and 'caller_b' ('variants/{sample}.vcf') write the same path
```

Resolve by giving each rule distinct output paths (e.g., `caller_a/{sample}.vcf`, `caller_b/{sample}.vcf`). See
[Troubleshooting → Output collisions](../how-to/troubleshooting.md#output-collisions-silent-overwrite).

---

## Content-Aware Cutoff

By default a rule that runs again takes everything downstream of it along,
even when its new output is identical to the old one. With

```toml
[engine]
content_aware_cutoff = true
```

each downstream rule is judged when its turn comes, after its upstream rules
have finished. It is skipped as up to date (`inputs unchanged, outputs
up-to-date`) only when **all** of this is proven:

- it would run only because an upstream rule ran again — not because its own
  definition, script, environment, config value, `when` result or external
  input changed, and not because of `--from-rule`;
- every input file has a recorded content hash, the hash is the same now,
  and the inputs still resolve to the same set of files;
- every recorded output exists and matches its recorded hash.

The skip counts and is recorded like any other up-to-date skip: hooks do not
run and the benchmark of the real execution is kept. A skipped rule counts as
unchanged for its own dependents, so a whole chain can be cut off. As soon as
an output differs, its dependents run.

Whatever cannot be proven runs, as without the key:

- inputs above the 64 MiB hash limit, outputs above
  `OXO_FLOW_MANIFEST_HASH_MAX_BYTES`, remote objects, `ancient()` inputs, and
  completions recorded before manifests existed;
- rules that had not completed when the run started, for example after an
  aborted run;
- a rule whose previous execution was interrupted, and the completed
  downstream that is forced to re-execute with it; likewise an
  `--verify-outputs` failure and its completed downstream;
- rules without inputs or outputs, and rules whose upstream rule ran again
  without feeding one of their inputs (`depends_on` alone);
- `temporary` rules, `checkpoint = true` rules, `output_pattern` producers and
  the rules created from their files, consumers that clean up chunks, and
  rules that interpolate the sample or pair lists the engine fills in.

`--rerun` bypasses the cutoff. Cluster-submitted runs choose their jobs before
anything has run, so the key has no effect there.

---

## Error Conditions

| Error | Cause | Resolution |
|---|---|---|
| `Cycle detected: A → B → A` | Two or more rules form a circular dependency | Use `oxo-flow graph` to visualize; break the cycle by removing an input/output connection or using `depends_on` to express the intended ordering |
| `Duplicate rule name` | Two rules share the same `name` field | Rename one rule; use `namespace` with `[[include]]` to avoid conflicts |
| `Rule not found: 'name'` | `-t` target references a non-existent rule | Check spelling; try prefix matching (`-t al` may match `align`); use `oxo-flow graph` to list all rule names (unknown `depends_on` references are caught by `oxo-flow validate`) |
| `resource budget too small for N rules` | A rule's request exceeds an explicit `--max-threads`/`--max-memory` budget | Increase the budget, lower the rule's declaration, or drop the flag (auto-detected capacity is soft — over-capacity rules are clamped and run alone) |
| `resource exhausted: rule 'x' requires N of resource group 'g' (declared capacity: M)` | A rule's group requirement exceeds the declared `[resource_groups]` capacity | Raise the declared capacity or lower the rule's group requirement |
| `resource busy: rule 'x' requires N of resource group 'g' which is at capacity right now (K free)` | The group is momentarily full and `[resource_groups.g] wait = "fail"` forbids waiting | Retry when the group frees, raise its `max`, or set `wait = "queue"` to wait for a slot instead of failing |

---

## Troubleshooting Common DAG Issues

### "My rules aren't running in parallel"

1. Check `oxo-flow graph` — look at **Width** in the header. If width=1, your DAG is purely sequential (no parallelism possible)
2. Verify your `-j` setting is > 1
3. Check that rules at the same depth level don't have implicit file dependencies between them
4. Resource constraints may serialize execution — check `--max-threads`/`--max-memory` aren't too restrictive

### "Rules print Running but never spawn a process"

A rule waiting for the resource pool is invisible from the outside — the
run log shows `Running:` but no child process, no verdict. The most common
cause is **shared resource-group starvation**: two rule sets claim the same
`[resource_groups]` entry while a priority or dependency pattern keeps the
high-priority side re-occupying the slots (e.g. merges at priority 20
failing on missing inputs while the dumps that produce those inputs starve
at priority 10).

Three engine mechanisms address this — together they make priority
starvation **impossible**, not merely unlikely:

1. **Fair dispatch (the backlog).** The run loop caps each round's
   submissions to the free `-j` slots and applies **priority aging** to
   the ready rules it passes over: every round a ready rule left
   unsubmitted by the cap gains +1 to its effective priority
   (`effective = declared + rounds waited`). A starved producer in the
   backlog therefore outranks fresh high-priority rules after `priority
   gap` rounds. Aging acts only on the dispatch backlog — a rule
   already handed to the executor is out of the ready list and never
   ages; its wait happens inside the resource pool, which FIFO
   acquisition (next) settles.
2. **FIFO resource acquisition (the guarantee).** Inside the resource
   pool, capacity is granted strictly in arrival order: the oldest
   waiter is served first, everyone else holds the line. The guarantee
   is inductive — free capacity only grows while waiters stand (holders
   always release), so the head eventually fits and the line drains. No
   later arrival can ever leapfrog a senior waiter, and a waiting rule
   holds nothing (reservations are atomic), so wait-for cycles cannot
   form: **a ready rule always runs, in a bounded time, no matter the
   priority pattern.**
3. **The wait is visible.** After 60 seconds of waiting, the run log
   emits, for each waiting rule:

```
waiting for resources: group 'limit_merge': need 1, have 0 held by [merge_R1_data, merge_R2_data]; top thread holders: [...]
```

For workflows that still wait: remove the shared-group claim (give each
rule set its own group), restore the missing `depends_on` edge so
downstream rules cannot start before their producers, or declare `output`
on producer rules that execute commands but declare nothing (`lint`
flags these with warning [W019](./glossary.md#diagnostic-codes)).

### "A rule I expect to run is being skipped"

1. Check `depends_on` — does the rule have unresolved explicit dependencies?
2. Check `when` conditions — is the condition evaluating to `false`?
3. Use `oxo-flow dry-run -t <rule_name>` to see whether the rule appears in
   the execution plan — with a checkpoint present, the per-rule markers
   show exactly why it would run or skip (`[run: input changed]`,
   `[rerun: downstream of X]`, `[skip: up to date]`); see
   [Checkpoint-Aware Rerun Preview](../commands/dry-run.md#checkpoint-aware-rerun-preview)
4. Check if the rule is an orphan (its inputs don't match any other rule's outputs)
5. Check the checkpoint — a rule marked `completed` is skipped while its
   recorded input file set is unchanged; changed inputs invalidate it
   automatically. Force execution with `--rerun` or by deleting
   `.oxo-flow/checkpoint.json` (see
   [Input changes and manifest invalidation](../commands/run.md#input-changes-and-manifest-invalidation))

**Durability & reuse guarantees**:

- The checkpoint is written **atomically** — serialized to a sibling
  `.tmp`, fsynced, renamed over the target, then the parent directory is
  fsynced. A crash or power loss leaves either the previous state or the
  complete new one, never a truncated file.
- With `--provenance`, recorded output checksums participate in the
  freshness gate: when every output of a rule has a recorded digest,
  reuse is decided by **content identity**, not mtime — a `touch` or
  clock skew cannot fake freshness, and diverging content re-executes
  (outputs beyond the hash cap keep the mtime comparison).
- Independently of `--provenance`, every successful rule records a
  declared-output manifest (size + a capped `sha256`). `resume` verifies
  it by default: a completed rule whose output is missing, resized, or
  content-changed re-executes instead of being reported up to date. Outputs
  above `OXO_FLOW_MANIFEST_HASH_MAX_BYTES` (default 64 MiB) and non-regular
  outputs are unverified under this default — raise the cap or pass
  `resume --trust-mtime`.
- Rule timeouts and aborts terminate the rule subtree with a **SIGTERM
  grace period** (10s) before escalating to SIGKILL, so well-behaved
  tools get a chance to flush state; descendants spawned during the
  grace window are caught by a re-scan before the KILL sweep.
- Abort demotion is **evidence-based twice over**: a failed rule
  is only demoted to *cancelled* when its pid was in the abort's kill
  snapshots **and** its record shows a pure signal death. A sibling the
  kernel OOM-killer shot at the same moment carries the same signal
  signature but no snapshot membership — its genuine failure record
  survives. The SIGINT teardown records engine-killed rules with
  `signal = SIGTERM, exit_code = none` (real evidence) instead of a
  fabricated exit code.
- Aborts kill auxiliary children too: every rule-side spawn
  (environment setup/verify, `pre_exec`, success/failure hooks) sets
  `kill_on_drop`, so cancelling a task kills its in-flight child instead
  of orphaning it — an interrupted `conda env create` can no longer
  outlive the env-create lock and corrupt a relaunched creation. The
  abort kill-sweep itself runs on the blocking pool (its SIGTERM grace
  poll sleeps up to 10s) and takes a **second** pid snapshot after
  `abort_all()` to catch attempts spawned during the first sweep.
- Scratch outputs move back to the workdir **atomically even across
  filesystems**: the copy lands in a temp sibling, is fsynced, renamed
  into place, and the parent directory fsynced — a crash leaves either
  nothing or the complete output, never a truncated one.
- Input manifests are **re-verified after each rule completes**: if an
  external writer changed an input mid-run, the run warns loudly and the
  next run re-executes the rule instead of trusting outputs built from a
  mixed file state.
- Uploaded remote outputs are **verified against the local file** before
  the rule is recorded as complete (size always; md5 when the store
  exposes a comparable digest — S3 single-part ETag, GCS `md5Hash`, or
  Azure `Content-MD5`).
- Rules with `cache_key` participate in **content-addressed reuse**: a
  cache entry whose key-plus-inputs-plus-command identity matches a
  previous run is restored instead of executing the shell (see
  [workflow format](workflow-format.md) for the participation limits).
- Declared sensitive values are masked in captured output in **plaintext
  and encoded forms** (base64, percent-encoding, JSON string escaping).
- Failed-rule aside files (`.oxo-failed`) age out automatically after
  7 days; the environment cache cleanup is recursive.

### "Why does my workflow have so many dependencies?"

- Each file-based input→output match creates one edge. A merge rule consuming outputs from 3 parallel branches will have 3 incoming edges
- Explicit `depends_on` entries also create edges
- The dependency count in `oxo-flow graph` header counts all edges — a high number is expected for complex workflows

### "My cycle error shows a confusing path"

The cycle path `A → B → C → A` shows you the circular chain. To break it:

1. Pick one edge in the cycle (e.g., `C → A`)
2. If it's file-based: rename one of the files so they don't match
3. If it's `depends_on`: remove the explicit dependency
4. Re-validate with `oxo-flow validate`

---

## Design Notes

- The DAG is immutable once built — modifications require rebuilding from rules
- Wildcard patterns are matched as templates during DAG construction (best-effort; two branches of the inference in `from_config`): a concrete consumer input with no `{` is matched against producer output templates by regex (`{...}` compiles to `\S+`, so `variants/{sample}.g.vcf.gz` covers `variants/cohort.g.vcf.gz`), while a consumer input that still contains a wildcard is unified with producer outputs by canonical template (`canonical_template`, every `{...}` → `{}`, issue #863) — so two rules whose wildcards sit at the same positions cross-link even when the wildcard names differ (`trimmed/{experiment}_R1.fq.gz` ↔ `trimmed/{control}_R1.fq.gz`). Full expansion happens at execution time, and `oxo-flow graph --expanded` shows the expanded runtime DAG
- The petgraph `DiGraph` provides efficient graph traversal with O(V + E) topological sort
- Cycle detection uses petgraph's DFS-based `toposort`; the DFS walk is also used to reconstruct the cycle path for error messages

---

## See Also

- [System Architecture](./architecture.md) — how the DAG engine fits into the system
- [`graph` command](../commands/graph.md) — CLI for DAG visualization
- [Workflow Format](./workflow-format.md) — how rules define the DAG structure
- [DAG Edit API](./dag-edit-api.md) — programmatic DAG manipulation (Web UI editor)
- [Troubleshooting](../how-to/troubleshooting.md) — common DAG issues and solutions
- [Resource Tuning](../how-to/resource-tuning.md) — using DAG metrics to optimize performance
