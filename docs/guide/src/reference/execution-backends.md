# Execution Backends

oxo-flow computes a fully determined **static plan** — topological order,
parallel groups, per-rule resource declarations — before any execution
begins. Execution backends do **not** re-understand the DAG: they map that
single plan onto a scheduler API. Because plan computation, invalidation,
and the checkpoint format stay single-implementation, the dry-run preview is
valid for every executor, and local and remote execution share the same
checkpoint semantics.

```text
.oxoflow file ──► wildcard expansion ──► static plan ──┬─► LocalExecutor (run)
                (single implementation)               └─► ExecutorBackend (scheduler)
```

## The static plan

`oxo_flow_core::backend::ScheduledPlan` is the executor-agnostic plan:

- `order` — topological execution order (`WorkflowDag::execution_order`),
- `groups` — parallel groups (`WorkflowDag::parallel_groups`),
- `rules` — one `ScheduledRule` per schedulable instance: the expanded rule
  (single source for script rendering and resource directives), the
  environment-wrapped shell command with `cd <workdir>` folded in, the
  workdir, instance-level dependencies, and `{config.x}` bindings.

## `ExecutorBackend` trait

```rust
#[async_trait::async_trait]
pub trait ExecutorBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn render_script(&self, rule: &ScheduledRule) -> Result<String>;
    async fn submit(&self, script_path: &Path) -> Result<String>;
    async fn poll(&self, job_ids: &[String]) -> Result<HashMap<String, BackendJobStatus>>;
    async fn cancel(&self, job_id: &str) -> Result<()>;
    async fn logs(&self, job_id: &str) -> Result<String>;

    // Provided methods (defaults shown):
    fn render_array_script(&self, rule: &Rule, cmd_dir: &str, count: usize)
        -> Result<String>  // default: Err "does not support job arrays"
        — render one ARRAY script for `count` same-rule instances whose
          per-index commands live in `cmd_dir`; backends without array
          support error and the driver falls back to per-job submission
    async fn terminal_status(&self, job_id: &str) -> Option<TerminalRecord>
        // default None — terminal record from the scheduler's accounting
        // store; None keeps the job in flight
    fn polls_elements_directly(&self) -> bool
        // default false — true when poll resolves individual array
        // elements: SLURM's `{base}_{index}` ids, Kubernetes Indexed Job
        // completion indexes, AWS Batch child job ids, GCP Batch task
        // indexes. PBS/SGE/LSF list only the base id through this
        // adapter's invocations (issue #136 H4)
}
```

The first implementation, `ClusterExecutor` (SLURM/PBS/SGE/LSF, extended
by k8s and the AWS/GCP/Tencent Batch backends), renders
scripts with the existing directive generator (`core/cluster.rs`, unchanged)
and performs real submission and tracking:

- `submit` — `sbatch --parsable <script>` for SLURM (bare job id on stdout,
  or `<jobid>;<cluster>` when a cluster name is configured — the numeric
  head is taken — fixing the `--dependency=afterok:Submitted batch job N`
  trap the old wrapper script had); PBS prints a bare id; SGE/LSF ids are
  parsed out of their submission sentences. All id capture shares one
  helper (`parse_job_id`), as does status-line parsing (`parse_status_line`),
  including array elements like `12345_12`.
- `poll` — `squeue -j <ids> --noheader -o "%i|%T"` and per-backend
  equivalents. PBS and LSF by-id listings share one invocation table with
  `cluster status` (`qstat -x <ids>` / `bjobs -a <ids>`), and the poller
  parses stdout rows even when the scheduler exits non-zero: a mixed
  live/finished id list makes OpenPBS `qstat` exit 35 or `bjobs` exit 1
  while still printing the live rows, and that is a normal poll, not an
  empty answer. Only a spawn failure or a non-zero exit with no parseable
  rows leaves the ids absent for the accounting probe.
- `cancel` / `logs` — `scancel` / scheduler records (`sacct` and
  equivalents; `cluster logs` additionally falls back to `scontrol show
  job` on SLURM). A `sacct` state carrying the truncation marker (`+`, as
  in `CANCELLED+` / `COMPLETED+`) settles on the same state word.

## `BackendDriver`

`oxo_flow_core::backend::driver::BackendDriver` executes a `ScheduledPlan`
through a backend. It never decides *what* to run — the caller computes the
will-run set from the shared invalidation predicates (the same ones the
dry-run preview uses). The driver:

- submits waves of at most `max_submitted` in-flight jobs (pending + running),
- polls at `poll_interval` and settles terminal jobs into `JobRecord`s — the
  same record type the local executor produces, so checkpoint recording is
  identical in shape,
- propagates failures: dependents of a failed rule are skipped
  (`blocked by failed upstream dependency`),
- cancels everything in flight on submit errors and poll timeouts,
- writes a greppable run directory: `events.jsonl` (append-only, source of
  truth) and `jobs/<rule>/` with `job.sh`, `job.id`, and `status.json`.
  Content-addressing stays inside the checkpoint — never in paths,
- supports checkpoint re-entry via two hooks (`on_checkpoint`, `merge`) so
  dynamically discovered instances execute in the same run (see
  [Checkpoint re-entry](#checkpoint-re-entry) below).

`DriverConfig` supplies the knobs, with these defaults (this table is the
single source for driver defaults — other pages link here instead of
restating it):

| Field | Default | Meaning |
|---|---|---|
| `max_submitted` | `50` | In-flight jobs (pending + running) before submissions top up as slots free |
| `max_array_size` | `1001` | Scheduler array limit — larger groups are chunked into several arrays |
| `no_arrays` | `false` | Set to submit every instance as its own job |
| `poll_interval` | `5s` | Delay between scheduler polls |
| `poll_timeout` | `None` | Overall wall-clock budget; unset means run until terminal states |

A `[cluster]` profile block overrides `max_submitted`, `max_array_size`, and
`poll_interval` (see
[Cluster submission](../commands/run.md#cluster-submission)); `no_arrays`,
`poll_timeout`, and the defaults themselves are driver-internal.

## Placement adapters (issue #1663)

`[cluster.placement]` is one scheduler-agnostic engine
([`oxo_flow_core::placement`]) over a normalized node inventory
(`name`, partition membership, usable state, total/allocated CPUs and
memory, total/allocated GPUs), with one probe and one submit-override
adapter per file-based HPC scheduler. Configuration and selection semantics
are documented in the [workflow format reference](./workflow-format.md);
this table records each adapter's commands, fields, and override syntax.

| Backend | Probe command(s) | Fields parsed | Submit overrides (before script path) |
|---|---|---|---|
| SLURM | `scontrol show node -o` | `NodeName`, `Partitions` (nodes with missing, empty, or `(null)` `Partitions` are skipped as outside the pool), `State` (base `IDLE`/`MIXED`/`ALLOCATED` plus optional safe flags `DYNAMIC`, `DYNAMIC_NORM`, `CLOUD`), `CPUAlloc`/`CPUTot`, `RealMemory`, `AllocMem`/`AllocTRES mem` or `FreeMem` on CR_CPU clusters, `CfgTRES gres/gpu` (or typed `gres/gpu:<model>`) or `Gres gpu:…` with `(...)` suffix stripped | `--partition=<p> [--nodelist=<n>]`; scheduler fallback `--partition=p1,p2` |
| PBS/Torque | `pbsnodes -a` (text, or recognized JSON) | PBS Pro: `state`, `queue`, `resources_available.ncpus`/`mem`, `resources_assigned.*`, optional `ngpus`/`gpus`; TORQUE: `state`, `np`, compound `status` (`ncpus`, `totmem`/`physmem`/`availmem` in kb), `jobs` lists (`slot/jobid`, `jobid/slot`, standalone jobid), NUMA `available_cores`/`available_threads`, `gpus`/`gres` | `-q <p> -l` with the complete resource list: PBS Pro keeps script resources and adds `host=<n>`; TORQUE replaces `nodes=` with `nodes=<n>:ppn=<threads>` and keeps all other script resources; scheduler fallback rejected at plan time |
| SGE | `qhost -q -F -st` (fallback `qhost -q -F` on older SGE rejecting `-st`) | header-indexed `NCPU`, `MEMTOT`, `MEMUSE`; queue lines `<qname> <type> <reserved>/<used>/<avail> [state]` (usable states empty/`-` only); resource lines `<src>:<name>=<value>` with decimal `gpu` counts (`2.000000[/4.000000]`) | `-q <p> [-l h=<n>]`; scheduler fallback `-q p1,p2` |
| LSF | `bhosts -X`, `lshosts`, `lsload`, `bqueues -l <partition>`, optional `bhosts -gpu` | status/`MAX`/`NJOBS` from `bhosts`; `ncpus`/`maxmem`/`RESOURCES ngpus=` from `lshosts`; available `mem` from `lsload`; `HOSTS` from `bqueues` (`all`, `alllocal`, `allremote`, `none`, host groups, spaced-colon section keys); GPU rows from `bhosts -gpu` | `-q <p> [-m <n>]`; scheduler fallback `-q "p1 p2"` |

Details worth knowing:

- **Fail-closed parsing.** Any malformed/partial probe output fails the
  attempt; `probe_timeout` bounds each command and kills the probe's process
  group on timeout; failures and snapshots missing a configured pool
  partition retry once (`PROBE_ATTEMPTS = 2`), then take the configured
  fallback (or fail closed for `fallback = "fail"`). A terminal failure is
  cached for 30s within the run so a wide ready wave does not replay the
  timeout chain. A node whose value for a `match` dimension is unknown does
  not match.
- **SLURM memory and states.** Free memory is `RealMemory − max(AllocMem,
  AllocTRES mem)` when that allocation is positive; on `CR_CPU` clusters
  (`AllocMem=0`, no `mem` in `AllocTRES`) the node's `FreeMem` is used
  instead. If `FreeMem` is also absent, an idle node is treated as fully
  free and an allocated node's memory is unknown (fail closed). Usable
  states are base `IDLE`/`MIXED`/`ALLOCATED` with only the benign flags
  `DYNAMIC`, `DYNAMIC_NORM`, `CLOUD` (so `IDLE+DYNAMIC`, `IDLE+CLOUD`, etc.
  are usable); every other flag (`DRAIN`, `DOWN`, `RESERVED`,
  `MAINT`/`MAINTENANCE`, `POWERED_DOWN`/`POWER_DOWN`, `PLANNED`,
  `PERFCTRS`, `REBOOT_ISSUED`, `INVALID_REG`, …) excludes the node.
- **PBS/TORQUE.** A `queue =` node attribute restricts the node to that
  queue; nodes without the attribute are unassociated and eligible for
  every pool partition (PBS semantics). PBS Pro/OpenPBS fields are parsed
  as before; TORQUE `np` gives CPU total (fallback status `ncpus`), status
  `totmem`/`physmem` give total memory and `availmem` gives free memory
  (kb → MB), the top-level `jobs` list gives allocated CPUs, and `gpus = N`
  / `gres` gives GPU total. TORQUE `jobs` accepts `slot/jobid` (with ranges
  such as `0-2/job`), `jobid/slot` (e.g. `110298.hpc-head01/0,
  110298.hpc-head01/1`), and standalone `jobid` (e.g.
  `113.torque-devtest-01`): slot-aware entries count unique `(jobid, slot)`
  pairs after range expansion. Standalone job IDs do not expose a CPU count
  (they may occupy a whole socket), so allocation stays unknown and CPU
  matching fails closed — a `job-exclusive` node with unknown allocation is
  never eligible for CPU rules — unless a documented NUMA field
  `available_cores`/`available_threads` supplies free capacity (then
  `allocated = np − available`, clamped to `np`). Malformed job tokens stay
  unknown rather than fabricating capacity. Busy nodes remain usable while
  known capacity fits. Allocation the output does not expose stays unknown
  and its `match` dimension fails closed. Usable states include `mixed`,
  `job-shared`, and `job-sharing` alongside `free`, `busy`, `job-exclusive`,
  `time-shared`; down/offline/stale/unknown/provisioning tokens exclude the
  node. On submit, `qsub -l` on the command
  line replaces the script's entire `#PBS -l` list, so the adapter repeats
  the script's complete resource list: TORQUE emits
  `nodes=<host>:ppn=<threads>` replacing the script `nodes=` token, while
  PBS Pro/OpenPBS preserves the script resources and adds `host=<host>`.
  mem/gpu/walltime (and script-level `extra_args` resources) therefore
  survive the placement override.
- **SGE.** Hosts reporting `-` in CPU/memory are unreachable and excluded.
  CPU allocation is the sum of queue-line used slots capped at `NCPU`; a
  host with no queue lines has unknown CPU allocation and no partition
  membership. A queue line whose state field is empty/`-` is eligible; any
  state flag (`u`, `a`/`A`, `C`, `s`/`S`, `d`/`D`, `E`, `c`, `o`, `P`, or a
  combination) excludes that queue while its used slots still count.
  `qhost -q -F -st` supplies `available/total`; when an older SGE rejects
  `-st` the fallback `qhost -q -F` reports availability only, modeled as
  observed free capacity with unknown total/allocation (no fabricated 0%
  allocation for `least-allocated`). Decimal values (`2.000000`) are
  parsed as floats; fractional GPU counts (e.g. `0.5`) are rejected as
  unknown rather than rounded. Site-specific GPU complex names (e.g.
  `cuda`) stay unknown.
- **LSF.** `bhosts` does not report allocated slots; `NJOBS` (capped at
  `MAX`) is treated as occupied slots, conservatively excluding a node that
  may still have free slots. Free memory is `maxmem − lsload mem`; a host
  missing from any of the three primary outputs is a partial-snapshot
  failure. GPU capacity is best-effort (`bhosts -gpu` row count; otherwise a
  numeric `ngpus=` in `lshosts` gives a total with unknown allocation, which
  fails a GPU match closed). `bqueues -l` `HOSTS` keywords `all`,
  `allremote`, and `alllocal` expand to every host in the probed cluster
  inventory (the adapter has no local/remote topology distinction); host
  groups (`name+N`), unknown host names, and `HOSTS: none` mark that queue
  unresolved/empty — never routed to, but other queues remain usable and
  snapshot coverage does not fail; `KEY : value` headers (spaces before the
  colon) terminate the `HOSTS` section.
- **In-flight reservations.** Fresh probe allocation credits a pending
  reservation only when it covers the reservation fully above its baseline
  (`observed >= baseline + reservation`); a smaller delta (a partial
  reflection or partial external allocation) leaves the reservation fully
  counted and can over-subtract. Residual approximation: an external
  allocation at least as large as a pending reservation is indistinguishable
  from the reservation's own reflected allocation without per-job scheduler
  queries and may credit it (residual under-subtraction).
- **Pending reasons.** Only placement-enabled runs query them (feature-off
  runs issue no extra scheduler call and keep `pending for Ns`): `WAITING`
  events append the scheduler pending reason where available — SLURM
  `squeue -j <ids> --noheader -o "%i|%r"` (`Resources`, `Priority`,
  `Dependency`, `JobArrayTaskLimit`, …), PBS `qstat -f` `comment`; SGE/LSF
  fall back to the elapsed wait only. The query is bounded by
  `probe_timeout` and uses the same process-group kill path.
- **Submission errors** append the chosen placement context
  (`chosen placement: partition '<p>', node '<n>'` or `(node chosen by
  scheduler)`), preserving the scheduler's own error text.

## Testing without a cluster

The workspace ships a **mock SLURM scheduler** at
`tests/fixtures/mock-scheduler/` — shell shims (`sbatch`, `squeue`,
`scancel`, `sacct`, and `scontrol`) that execute submitted scripts for real
in the background and record job state under `$MOCK_SCHEDULER_DIR`.
Integration tests construct a `ClusterExecutor` with
`.with_scheduler_dir(...)` and `.with_env("MOCK_SCHEDULER_DIR", ...)` to run
whole workflows through the driver in CI without any cluster. The shims
reproduce two real-scheduler behaviours worth knowing about: `sbatch`
returns immediately (the job's output pipe is fully detached) and failing
jobs still record a terminal state.

For placement tests, `scontrol show node -o` serves
`$MOCK_SCHEDULER_DIR/scontrol.out` (or per-call `scontrol.call-1`,
`scontrol.call-2`, … for retry/partial-snapshot sequences) and falls back to
the bundled two-partition fixture `nodes.scontrol` (CPU partition saturated
in memory, one drained CPU node, one idle GPU node with 4 GPUs, one DOWN GPU
node). Every probe invocation is logged to `scontrol-calls.log` (feature-off
tests assert it never exists); `scontrol.fail` / `scontrol.delay` simulate
failure/timeout. Mock `sbatch` records the full submission argv line and the
`--partition`/`--nodelist` values, can reject submissions via
`$dir/fail-submit`, and supports `MOCK_SCHEDULER_PENDING_MS` /
`MOCK_SCHEDULER_PENDING_REASON` so `WAITING` pending reasons can be tested;
mock `squeue` formats `%r`, `%P`, and `%N`.

The P1 acceptance tests (`tests/cluster_backend.rs`) assert the core claim:

- local execution and backend execution of the same workflow produce the
  same checkpoint semantics (completed sets, benchmarks, input manifests)
  and identical outputs,
- the dry-run preview's will-run set equals the set the driver submits,
- poll timeouts cancel in-flight jobs.

`run --profile <NAME>` now drives the backend when the profile carries a
`[cluster]` block (see [Cluster submission](../commands/run.md#cluster-submission)).
Its submission set is the dry-run preview's will-run set unioned with the
run's `force_rules` — the same bypass set the local executor receives, since
`run` has already applied and persisted its invalidation analysis by the time
the cluster path runs. The `when` gate then dominates `force_rules`: a
`when`-false rule is never submitted, even when config-drift invalidation would
force it, matching the local executor's gate ordering so mutually exclusive
variants that share one output can never race (issue #1576).

Runtime data-dependent `when` gates are re-evaluated at dispatch (issue #1627):
once a rule's declared dependencies have settled, the driver invokes the same
execution-time evaluator the local executor uses — typed `[config]` values plus
the merged wildcard scope, the run workdir, and the workflow root — and records
a gate that is false at dispatch as `Skipped` without submitting a scheduler
job. A panicked evaluator is a `Failed` rule (exit `-1`, no `when` verdict,
dependents blocked); an interrupted evaluation is `Cancelled`. A required gate
failure or cancellation follows the same fail-fast halt contract as a settled
required failure (in-flight jobs cancelled, no further waves dispatched, the
required-failure halt error when rules remain unrun). Dependents are
released as on the local path, and plan-time-false rules
stay pruned. The check runs when the rule becomes ready, so a gate may read only
files produced by declared upstream dependencies; a file written by an unrelated
rule is as racy here as on the local executor.

`tests/cluster_run_profile.rs` pins that combination to what the local executor
actually executes from identical state.

Backend maturity (details and audit links are indexed in
[`docs/superpowers/README.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/README.md)):

| Backend | Status | Live evidence | Gaps |
| :--- | :--- | :--- | :--- |
| Kubernetes | live-qualified for the tested scope | single-node k3s (2026-11-24), two-node k3s + NFS (2026-11-26; Indexed array per element, resource-forced placement, `provenance verify` 3/3), and a **kind live matrix (2026-12-07)** ([audit](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/kubernetes-live-matrix-2026-12-07.md)): PVC volumes (dynamic local-path provisioning and a static PV with host-visible outputs), image-based environment rendering, SIGINT cancel reconciliation, crash-recovery re-attach from a SIGKILLed driver (resume adopted the live Job, no duplicate submission), `resume --abandon-jobs` cancelling a live Job, and a three-node kind cluster (control-plane + two workers) with an NFS-backed PVC run in image mode; `provenance verify` closures for baseline 2/2, image 6/6, static PVC 1/1, and multinode 3/3 | HA/multi-control-plane and cloud-provider volumes; kind nodes are containers on one host (one kernel), so node loss and true multi-host networking are not exercised; completed Jobs are not garbage-collected by the engine |
| Tencent Batch | Prototype | 2026-11-26: named compute environment submit reached `SUCCEED`; poll, `DescribeTaskLogs`, and `TerminateJob` verified | no live array or artifact-pull campaign |
| AWS Batch | Prototype | CLI wrapper, mock/wire tests only | live campaign not run (no credentials); #1390 closed as not planned |
| GCP Batch | Prototype | CLI wrapper, mock/wire tests only | live campaign not run (endpoint unreachable); #1390 closed as not planned |
| SLURM / PBS / SGE | Supported | point-in-time real-scheduler matrix (OpenPBS 23.06, SoGE 8.1.9; 2026-09) | not re-run per commit |
| LSF | Experimental | none | community edition IBMid-gated; semantics cross-checked against IBM's bsub |

Per-element settlement is implemented for every backend that exposes
element-level status (SLURM `{base}_{index}` ids, Kubernetes Indexed
completion indexes, AWS Batch child ids, GCP Batch task indexes). SLURM's
grouped queued form (`131095_[1-2]`) is matched against the requested
element ids by its index range (no fixed array-size cap), so a still-pending
element keeps waiting rather than being treated
as absent from the queue. PBS/LSF/SGE
and Tencent arrays are polled by the array base id; their element records
name the aggregate verdict's provenance in `skip_reason` and invent no
base-level exit code or resource numbers. Missing accounting data is
unknown (`exit_code: null`), never `0`.

The cloud backend family (AWS/GCP/Tencent Batch) is prototyped behind CLI
wrappers; AWS Batch and GCP Batch are blocked at that layer and their live
campaign prerequisites are in
[`cloud-live-campaigns-todo-2026-11-26.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/cloud-live-campaigns-todo-2026-11-26.md).
See the audit ledger before describing any backend as production-ready.

Freshness note: the real-scheduler matrix is a point-in-time campaign. Before
citing it against current behavior, re-run `scripts/real-cluster-matrix/`
locally (its runners propagate case failures).

Accounting is read once per job as it settles, not once per poll, and feeds
both the run directory and the checkpoint benchmarks — see
[what a finished job records](../commands/run.md#what-a-finished-job-records).
Backends report only what their store proves: SLURM reads exit code, elapsed
time, peak RSS and total CPU from `sacct` (peak memory comes from the step
rows, which is where SLURM puts it — the allocation row leaves it blank), PBS
and SGE report the equivalent `resources_used` / `ru_*` fields, and LSF
reports state alone.

A polled verdict is not the final word: the driver reconciles a polled
completion against the accounting store before settling it. SGE deletion
states (`d`, `dr`, `dt`, `dR`) are not a verdict — `qstat` reports them as
`unknown`, and the poller then asks `qacct` for the job's terminal status.
When a job polls as completed but accounting says failed or cancelled (or
reports a non-zero exit code), the job settles as failed/cancelled with an
`skip_reason` naming the accounting verdict — a run never records `Success`
with a non-zero accounting exit code. `cluster status` uses the same state
table, so a deleting job shows `unknown` there too.

### Resource accounting coverage

The normalized `oxo-flow.resource-ledger/v1` document (`oxo-flow report
--resource-ledger`) reads the cluster path's persisted `resource_usage`
records. Each metric is `Option`: a backend that cannot prove a value
leaves it unknown, and every record carries a `ResourceSource` naming the
backend, tool, and raw fields — never a synthetic zero.

| Field | local | SLURM (`sacct`) | PBS (`qstat -x`) | SGE (`qacct`) | LSF (`bacct`) | SLURM fallback (`scontrol`) | k8s / AWS / GCP / Tencent |
|---|---|---|---|---|---|---|---|
| wall / elapsed | sampled | `ElapsedRaw`/`Elapsed` | `resources_used.walltime` | `ru_wallclock` | — | — | — |
| CPU seconds | sampled (rule process subtree) | `TotalCPU` (max over step rows) | `resources_used.cput` | `cpu` | — | — | — |
| peak RSS bytes | sampled subtree | `MaxRSS` (max over step rows) | `resources_used.mem` | `ru_maxrss` | — | — | — |
| I/O bytes | Linux `/proc/<pid>/io` | `AveDiskRead`/`AveDiskWrite` | — | — | — | — | — |
| scheduler wait | — | `Submit`→`Start` | — | — | — | — | — |
| nodes / cores | — | `NNodes` / `AllocCPUS` | — | — | — | — | — |
| exit code | process status | `ExitCode` | `Exit_status` | `exit_status` | state only | `ExitCode` | via the poller, not accounting |
| provenance | `sysinfo` + `proc` | `sacct` + raw fields | `qstat -x` + raw fields | `qacct` + raw fields | `bacct` note | `scontrol` note | `none` note |

"`—`" means the adapter does not parse that value from the store; the
ledger renders it as unknown (absent), not as a measured zero. LSF's
`bacct` columns vary too much between versions to parse blind, and the
cloud backends expose no accounting API in this adapter at all. A baseline
array record on PBS/LSF/SGE has its per-process numbers withdrawn (the
aggregate is not one element's measurement), so those elements report
unknown memory/CPU/I/O rather than the array's numbers.

## GPU mapping

A rule declares GPU needs through `resources.gpu` (simple count) and/or
`[rules.resources.gpu_spec]` (count plus SLURM-only model/memory). The two
forms are **alternatives, not additive**, and the backend mappings do not
share one precedence:

- SLURM, PBS, and SGE read `gpu_spec` when the table is present, and fall
  back to `resources.gpu` only when it is absent.
- LSF reads `resources.gpu` only. A `gpu_spec`-only rule renders no `-gpu`
  directive and submits a warning instead of silently running CPU-only.
- Kubernetes and AWS Batch read `resources.gpu` when the field is present,
  and fall back to `gpu_spec.count` only when it is absent.

`0` requests no GPUs, and `gpu_spec.model` / `memory_gb` are SLURM
concepts. The **local executor maps no GPU directive and tracks no GPU
capacity**; a GPU declaration is metadata there (see the
[workflow format](workflow-format.md#declaration-vs-enforcement)).

| Backend | GPU source | Rendered GPU directive |
|---|---|---|
| SLURM | `gpu_spec` when present, else `gpu` | `#SBATCH --gres=gpu:<count>` — or `gpu:<model>:<count>` / `gpu:<model>:<count>:<memory>g` from `gpu_spec`, plus `--mem-per-gpu` when `memory_gb` is set |
| PBS | `gpu_spec` when present (count only), else `gpu` | `gpu=<count>` in the resource list (site-specific complex naming) |
| SGE | `gpu_spec` when present (count only), else `gpu` | `#$ -l gpu=<count>` |
| LSF | `gpu` only — `gpu_spec` alone is **not mapped** | `#BSUB -gpu "num=<count>"` (a `gpu_spec`-only rule warns at submission and renders no directive) |
| Kubernetes | `gpu` when present, else `gpu_spec.count` | `resources.limits["nvidia.com/gpu"] = "<count>"` |
| AWS Batch | `gpu` when present, else `gpu_spec.count` | a `resourceRequirements` entry `{ "type": "GPU", "value": "<count>" }` |
| GCP Batch | none | **not mapped** — the generator omits the allocation-policy accelerator fields. GCP Batch attaches GPUs through `allocationPolicy.instances[].policy.accelerators[].count` plus `allocationPolicy.instances[].installGpuDrivers`, not the task payload's `computeResource`; GPU provisioning stays operator infrastructure (`backend/gcp_batch.rs` documents the boundary) |
| Tencent Batch | none | **not mapped** — the BatchCompute API (`2017-03-12`) has no GPU count/type field in `Task`, `AnonymousComputeEnv`/`NamedComputeEnv`, `EnvData`, or `ComputeEnvData`; `Gpu`/`GpuCount` exist only on the read-only `InstanceTypeQuotaItem` catalogue. GPU nodes are selected by CVM instance type (e.g. `GN7.2XLARGE32`) via `TENCENTBATCH_INSTANCE_TYPE` or the named environment referenced by `TENCENTBATCH_ENV_ID`. A submission declaring a GPU requirement emits a warning naming this omission (official data structures: <https://cloud.tencent.com/document/api/599/15912>) |

## Assumptions

- Outputs, workdir, and logs live on **shared storage** — every compute node
  sees the same files, so jobs can run anywhere and the driver's checkpoint
  bookkeeping stays meaningful.
- Jobs are POSIX shell scripts; the scheduler runs them with `/bin/bash`.

## Checkpoint re-entry

See [Workflow Format](workflow-format.md#checkpoint-re-entry) for the config
surface. A `checkpoint = true` rule writes a re-entry manifest at runtime;
when it completes, the engine merges the new values, re-expands the rule
templates, and executes the new instances in the same run. This works on the
local path (`oxo-flow run`); cluster submissions reject `checkpoint = true`
rules at plan time instead of silently skipping the dynamically discovered
instances. Every round is still a static plan, so previews stay deterministic
and resumes reconstruct the same plan.
