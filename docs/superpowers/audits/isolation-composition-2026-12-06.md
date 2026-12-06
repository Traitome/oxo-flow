# Stronger multi-tenant isolation composition — design and live acceptance (issue #1520 OPT-20)

Prototype evidence for OPT-20 ("Stronger multi-tenant isolation composition").
The item lifts a documented residual of the #1401 namespace work: `userns`
and Landlock are mutually exclusive (measured, `userns-isolation-2026-11-27`),
UDP/ICMP are unrestricted, `RLIMIT_NPROC` counts per real uid, and there is no
per-run dedicated uid. This campaign prototypes the composition the issue
names — **cgroup v2 + per-run uid + workdir/tmpdir confinement** — as a new
opt-in knob (`OXO_FLOW_WEB_ISOLATION=cgroupv2-uid`) at the same single spawn
choke point, with fail-closed semantics and a two-tenant adversarial suite
through the real web spawn path.

This is a **prototype** per the issue's own plan: the mode is opt-in,
fail-closed, and carries a security-review caveat. It is not a GA feature and
its privilege contract is explicit: the server process must run as root (or
with an equivalent capability grant). The boundary protects tenants from each
other, not tenants from the server.

Parts 1–3 are the design (written before the implementation). Part 4 is the
live tx-ubuntu validation, appended after the run. The residual matrix at the
end is part of the result.

## 1. Composition model

The mode combines three cooperating enforcement layers, each claiming
dimensions the #1401 residual list left uncovered:

1. **cgroup v2 — resource-charge partitioning.** Each run gets its own
   cgroup `<OXO_FLOW_CGROUP_ROOT>/<run-id>` on the unified hierarchy. The
   server enables `+cpu +memory +pids` on the delegation root (plus `+io`
   when the host offers it, accounting only) and writes per-run limits:
   `memory.max` (the run's declared `memory_limit_mb`, else
   `OXO_FLOW_CGROUP_MEMORY_MAX`, else unlimited), `pids.max`
   (`OXO_FLOW_CGROUP_PIDS_MAX`, else the `OXO_FLOW_WEB_RLIMIT_NPROC` value,
   else unlimited), and `cpu.max` (raw `OXO_FLOW_CGROUP_CPU_MAX` when set).
   The server migrates the child in a **`pre_exec` hook**: between fork and
   exec — before `setpriv` transitions the uid, so the writer is still the
   privileged server uid — the child writes its own pid into
   `cgroup.procs`, and the first exec'd process plus every descendant is
   born inside the run cgroup by fork inheritance. This is NOT the run's
   own self-migration: measured on tx-ubuntu (kernel 6.8.0-137), a
   non-root process starting in a systemd session scope gets EACCES from
   `write(2)` on an ownership-granted `cgroup.procs` — the kernel checks
   the SOURCE cgroup's file permission for the out-migration and the
   session scope is root-owned — while a root writer migrates any task
   unconditionally. The hook form is also race-free (the write completes
   before the first exec, so no fork can land outside the cgroup) and
   fail-closed (a failed migration errors the hook and refuses the
   spawn). Consequence: memory
   charged to tenant A is never charged to tenant B, and an allocation spike
   in A's cgroup OOM-kills only A's processes (`memory.events` records the
   `oom_kill`), leaving B untouched. MEASURED caveat (live host, 6 GiB
   swap): `memory.max` alone bounds the RAM charge, not the swap-backed
   total — a spike beyond the cap swaps out instead of OOM-killing; the
   `OXO_FLOW_CGROUP_SWAP_MAX` knob (`0` = no swap) restores hard-OOM
   semantics and the adversarial memory leg sets it. Teardown drains the
   cgroup
   (`cgroup.kill`, kernel 5.14+; per-pid SIGKILL fallback) and removes it;
   the uid is returned to the pool only when the cgroup is verifiably empty.

2. **Per-run dedicated uid — identity partitioning.** `OXO_FLOW_RUN_UID_POOL`
   (e.g. `24000-24015`) names a numeric uid range the operator reserved. The
   server leases one uid per active run from an in-process pool, spawns
   through `setpriv --reuid <uid> --regid <gid> --clear-groups -- …`
   (util-linux, same package as `unshare`), and returns the uid at teardown.
   No `/etc/passwd` entries are needed or created: the kernel accepts numeric
   setuid, and the probe refuses a pool uid that collides with an existing
   account. Consequences of distinct real uids: DAC now separates tenants'
   filesystems; `kill -0` on another tenant's process is denied by the
   kernel's uid check; and `RLIMIT_NPROC` — which the #1401 residual list
   documents as *counted per real uid* — becomes per-tenant partitioned: each
   run uid has its own process budget.

3. **Workdir/tmpdir confinement — filesystem boundary.** The run workdir's
   top-level directory is chowned to the run uid/gid with mode `0700`: only
   that run's uid (and the privileged server) can traverse into it, so tenant
   A cannot read tenant B's workdir, checkpoint, or outputs regardless of the
   files' inner modes. A per-run `HOME` (`<workdir>/.run-home`) and scratch
   (`<workdir>/.run-tmp`, exported as `TMPDIR`/`TMP`/`TEMP`) are created
   inside the workdir and owned by the run uid, closing the shared-`/tmp`
   channel; the engine state directory (`<workdir>/.oxo-flow`) is handed to
   the run uid too, so the CLI can persist its checkpoint and log sidecars
   (its staged contents stay server-owned and readable). POSIX ACLs via `setfacl` are deliberately not required —
   ownership plus the top-level traversal gate gives the same tenant
   separation without an `acl`-package dependency or a filesystem-support
   caveat. On teardown the top-level ownership is restored to its recorded
   pre-run state (best-effort); files the run created keep the run uid (they
   show numerically in `ls`) and remain server-manageable because the server
   is root.

**Spawn-path shape** (the `.exit-code` wrapper, env allowlist, rlimits, and
cancel machinery are unchanged):

```
sh -c <EXIT_CODE_WRAPPER> sh <exit-file> \
  setpriv --reuid U --regid G --clear-groups -- <oxo-bin> <args…>
```

with a `pre_exec` hook writing the child's pid into
`<cgroup>/cgroup.procs` before the first exec (the migration detail above).
`setpriv` execs the CLI directly, keeping the pid chain intact, so the
wrapper propagates the CLI's exit status exactly like the `unshare` mode
does.

## 2. Privilege contract, probing, fail-closed

The privileged host assumptions are explicit and probed, in order:

- Linux with a **cgroup v2 unified hierarchy** mounted at `/sys/fs/cgroup`
  (`cgroup.controllers` present);
- the server runs with **euid 0** (the documented contract; a sudo-helper
  variant for non-root servers is deferred hardening);
- util-linux **`setpriv`** is usable: the probe runs the exact wrapper argv
  with `true` as the payload and a pool uid;
- the **delegation root is preparable**: the server creates
  `<OXO_FLOW_CGROUP_ROOT>` (default `/sys/fs/cgroup/oxo-flow`,
  idempotent), enables the controllers on it, and verifies a scratch child
  cgroup can be created, limited, and removed. Enabling controllers on the
  hierarchy root fails closed when root processes sit directly in `/` (the
  kernel's no-internal-process rule) — the remediation names the systemd
  delegation alternative;
- every pool uid is non-zero, distinct, and **not an existing account**
  (file-based `/etc/passwd` check; non-file NSS backends are a documented
  residual).

A successful probe is cached for the server process lifetime (like
`userns`); a failed probe is retried on the next spawn and still fails
closed. Per-spawn setup (pool claim → cgroup create + limits → workdir
chown → home/tmp creation) is atomic: any step releases everything it
already claimed and refuses the spawn with a structured reason — the run
never proceeds partially isolated.

**Refused combinations** (fail-closed, mirroring the `userns` rules):
`cgroupv2-uid` + `OXO_FLOW_WEB_SANDBOX=landlock` is refused — the Landlock
ruleset is a static pre-exec grant set and cannot cover the wrapper's
`cgroup.procs` write without granting cgroupfs, whose write-set semantics
this prototype does not attempt; run one mode at a time. `cgroupv2-uid` +
the legacy `sudo` spawn payload (`auth_type=sudo`) is refused — `sudo`'s own
setuid transition conflicts with the pool uid. Any unrecognized
`OXO_FLOW_WEB_ISOLATION` value refuses the spawn. Off Linux the mode is a
structured error, like Landlock's off-Linux behavior.

## 3. What the mode claims, and what it does not

Claimed (each proven by the two-tenant adversarial suite
`crates/oxo-flow-web/tests/rb01_cgroup_uid_adversarial.rs` through
`POST /api/runs` → `spawn_background_run_with_args`):

- per-run dedicated uid (distinct real uids for two concurrent tenants);
- memory-charge partitioning (a tenant's memory spike OOMs inside its own
  cgroup; the other tenant's run completes);
- cross-tenant WORKDIR denial (tenant A cannot read tenant B's workdir);
- cross-tenant signal denial (`kill -0` on the other tenant's live process);
- per-run `RLIMIT_NPROC` partitioning (each uid's own budget, inherited);
- per-run scratch/home injection (`TMPDIR`/`HOME` inside the workdir; shared
  sticky `/tmp` remains subject to normal DAC);
- exit-code propagation, fail-closed refusal, cancel teardown (no surviving
  process, cgroup removed, uid released and reused).

Not claimed (residuals that remain, named in the docs in the same change):

- UDP/ICMP and the network in general: unrestricted by cgroups and uids (the
  Landlock mode covers TCP only, and the modes remain mutually exclusive);
- general filesystem confinement: the claim is scoped to cross-tenant
  WORKDIR reads. The run uid keeps normal host DAC and can read whatever
  DAC permits — other tenants' upload originals with world/group-readable
  modes, `/proc/<pid>/cmdline`, the server SQLite database when readable,
  shared sticky `/tmp`, and the rest of the host;
- the server is privileged (root) and trusted: this is a tenant↔tenant
  boundary, not a tenant↔server one;
- the uid pool is in-process: multi-instance server deployments would need
  cross-process leasing (deferred);
- `RLIMIT_NPROC` is partitioned per uid, but the host-wide aggregate across
  uids is not bounded by this mode;
- a server crash leaks the run's cgroup directory (the startup sweep is
  deferred); the uid leases are lost with the process and reused after
  restart;
- environment backends that write shared caches outside the workdir
  (`OXO_FLOW_ENV_STORE` / `OXO_FLOW_MODULE_CACHE`) are denied to the run
  uid; container backends need a daemon socket the run uid does not have;
- already-open inherited file descriptors (the execution-log handle) stay
  writable; `cgroup.kill` needs kernel 5.14+ (the per-pid fallback and the
  uid-retention path cover older kernels);
- local-only: cluster/remote runs execute on the remote host's controls.

## 4. Live validation (tx-ubuntu, 2026-12-06)

### Environment (pinned)

| Field | Value |
| --- | --- |
| Host | `tx-ubuntu` (VM-4-4-ubuntu), Ubuntu 24.04.4 LTS x86_64 |
| Kernel | 6.8.0-137-generic (Landlock ABI v5; cgroup v2 unified hierarchy, all controllers enabled on the root's `subtree_control`, zero internal root processes) |
| Memory / swap | 3.6 GiB RAM / 6 GiB swap (the swap matters — see finding 2) |
| util-linux | `setpriv` 2.39.3 |
| systemd | 255.4-1ubuntu8.17 |
| Rust | rustc 1.99.1 (58cf8f9c3 2026-10-13) |
| Source | `feat/1520-opt20-isolation` @ `889efea01d2168ce499a0a08c2f65426cd29ff74` (tar-piped to `~/opt20/src`; `CARGO_BUILD_JOBS=2`, isolated `CARGO_TARGET_DIR`) |
| Suite | `crates/oxo-flow-web/tests/rb01_cgroup_uid_adversarial.rs`, run as **root** (the mode's documented privilege contract) with `--test-threads=1 --nocapture`; uid pool `24801-24805` verified free of `/etc/passwd` collisions |
| Raw key logs | [`data/opt20-cgroup-uid-acceptance-2026-12-06-run1.log`](data/opt20-cgroup-uid-acceptance-2026-12-06-run1.log) and [`…-run2.log`](data/opt20-cgroup-uid-acceptance-2026-12-06-run2.log) |

### Results — every claimed dimension held

Two independent runs of the full suite passed (`1 passed; 0 failed`,
1.27 s / 1.28 s), each through the real spawn path
(`POST /api/runs` → `spawn_background_run_with_args` → exit-code wrapper →
`setpriv` → `pre_exec` migration → engine stub):

| Dimension | Result (control → isolated) |
| --- | --- |
| Fail-closed refusal | unusable `OXO_FLOW_CGROUP_ROOT` → run `failed`, reason in `execution.log`, no CLI executed, quota released (`active_runs=0`) |
| Per-run dedicated uid | server `0` → tenant A `24802`, tenant B `24801` (distinct, never root); `pidsmax` 4096 from the `RLIMIT_NPROC` knob |
| Cross-tenant filesystem | control `LISTED`/`LEAKED` → A: `fs-list-tenantb: denied`, `fs-read-tenantb: denied` (B's workdir `0700`, owned by 24801) |
| Cross-tenant / server signals | control `SIGNALLED` → A: `signal-server: denied`, `signal-tenantb: denied` |
| Scratch/home confinement | control `$HOME`=/tmp home, `TMPDIR` unset → A: `HOME`/`TMPDIR` inside its own workdir (`.run-home`, `.run-tmp`) |
| cgroup placement | control: session scope → A: `/oxo-flow-rb01c-<pid>/<run-id>` with its own `memory.max`/`pids.max` |
| Exit-code propagation | CLI exit 7 through `setpriv` → run recorded `failed` |
| Memory-charge partitioning | A: 128 MiB spike under 32 MiB `memory.max` + `memory.swap.max=0` → `child_exit=137`, `memory.events` `oom_kill=1` (read from inside the cgroup), run completed; concurrent tenant-B run completed untouched |
| Cancel + teardown | tenant B's marked sleeper cancelled → `cgroup_has_no_survivor=true`, cgroup removed, uid `24801` released and reused by the next run, workdir ownership restored to the server |

### Findings — what FAILED first and was fixed (honest negatives)

1. **Child self-migration is impossible for non-root writers (EACCES).**
   The original design had the run's own wrapper shell write its pid into
   `cgroup.procs` after `setpriv` dropped the uid, with the file
   ownership-granted. Measured: `openat` succeeds (the chown sticks) but
   `write(2)` returns **EACCES** whenever the migrating process starts in
   a systemd session scope (root-owned source `cgroup.procs`) — the
   kernel checks the source cgroup's file permission for the
   out-migration — while a root writer migrates any task unconditionally.
   A chown of the session scope's file was not pursued (systemd owns the
   hierarchy); the fix is the root `pre_exec` migration (design §1).
2. **`memory.max` alone does not force an OOM when the host has swap.**
   The first memory leg hung: the 128 MiB spike swapped out (6 GiB swap)
   and never tripped the 32 MiB cap. `OXO_FLOW_CGROUP_SWAP_MAX` (`0` =
   hard-OOM) was added and the adversarial leg sets it.

### Limits and residuals of this campaign

- One host, two measured passes of one suite; kernel 6.8.0-137, systemd
  255, util-linux 2.39.3, rustc 1.99.1. Other kernels/LSM configurations
  are covered only by the fail-closed probe.
- The spawned payload is a probe stub; the production executor, wrapper,
  env allowlist, rlimits, exit-record, and cancel path are exercised, but
  no real bioinformatics rule shell ran inside the composition.
- No fork-bomb was run (shared host; the per-uid `RLIMIT_NPROC`
  partitioning is asserted by inheritance and by the distinct-uid
  observation, matching the namespace campaign's constraint).
- The cpu.max knob and the io controller were enabled/validated only as
  far as the probe's scratch-cgroup check (no live cpu-throttling leg).
- Local runs only; no cluster/remote, multi-instance, or long-duration
  measurements. `make ci` (macOS) covers the compile and skip paths; the
  Linux suite above is the acceptance evidence.

## 5. Residual matrix (final state)

Newly enforced (the `cgroupv2-uid` prototype, proven above): per-run
dedicated uid, memory-charge partitioning (with the swap caveat),
cross-tenant WORKDIR reads, cross-tenant/server signals (DAC), per-run
process budget, per-run scratch/home injection, uid-leak-free teardown.
Still readable under normal host DAC (NOT claimed as confined): other
tenants' upload originals with world/group-readable modes,
`/proc/<pid>/cmdline`, the server SQLite database when its mode permits,
shared sticky `/tmp`, and the host filesystem generally. Still named and unenforced: UDP/ICMP and the network in general;
the privileged (root) server itself is trusted — the boundary is
tenant↔tenant; in-process uid pool (multi-instance leasing deferred);
server-crash cgroup-directory leaks (startup sweep deferred); env-store /
module-cache writes outside the workdir are denied to the run uid
(env-building backends and git-pinned includes need per-run writable
locations); container backends need a daemon socket the run uid lacks;
`cgroup.kill` needs kernel 5.14+ (per-pid fallback + uid retention cover
older kernels); already-open inherited fds stay writable; the uid pool has
no `/etc/passwd` entries and non-file NSS backends are not consulted;
Landlock composition remains refused (one mode at a time); local-only.
The updated doc matrix carries all of these:
`web-api.md` (Tenant isolation / the composition section),
`web-system-architecture.md` (stack item 4 alternative), `security.md`
(Layer 7), `deploy-modes.md` (host preparation), `AGENTS.md` (boundary
bullet + the seven knob rows).

## 6. Post-review remediation (security review, 2026-12-07)

A security review of the prototype found one BLOCKER and three MAJOR
issues; this section records the fixes and the re-run evidence.

**B1 — self-service root escalation via retry/resume (FIXED).** Setup used
`create_dir_all` + `std::fs::chown`/`set_permissions`, which FOLLOW
symlinks, on tenant-influenced paths: a rule (running as the run uid,
owning its workdir) could `rm -rf .run-home && ln -s /etc .run-home`, and
a retry/resume — which re-runs setup as ROOT in that same workdir — would
have chowned `/etc`. A userns predecessor can even replace the WHOLE
workdir with a symlink. Fix: setup refuses a symlinked/non-directory
workdir (`symlink_metadata`), opens it with `O_NOFOLLOW|O_DIRECTORY`, and
applies ownership/mode with `fchown`/`fchmod` on that descriptor; the
per-run `.run-home`/`.run-tmp` are created with `mkdirat`/`openat` under
the verified workdir descriptor so a planted symlink fails `ELOOP` and
refuses the spawn. Restore uses the same no-follow descriptor path and
never follows a symlinked workdir; teardown additionally skips the
restore when a newer run already owns the workdir (retry/resume race).
The adversarial suite now proves it live: the stub (as the run uid)
plants `.run-home -> /etc`, the retry is refused, `/etc` is byte-for-byte
untouched (uid/gid/mode), and no CLI executes; a second leg drives the
setup entry point with a symlinked workdir (the userns-predecessor case)
and asserts the same; a third leg replaces the plant run's real workdir
with a symlink to `/etc` and drives a RETRY through the real spawn path —
the executor refuses before its pre-setup writes (exit-record clear,
`execution.log`), so `/etc` is untouched and no `/etc/execution.log`
appears. That last leg drove an executor-side guard added in the same
change: the isolation mode is resolved before the first workdir file
operation, and under `cgroupv2-uid` a symlinked/non-directory workdir
refuses the spawn (the invalid-knob diagnostic is likewise only written
to a real directory).

**M1 — pre_exec must not allocate (FIXED).** The cgroup-migration hook
formatted the pid with `format!`/`into_bytes` in the forked child of a
multi-threaded server — a lost allocator lock could deadlock
`cmd.spawn()` forever, stranding the run "running" beyond cancel's reach.
The pid is now written into a fixed stack buffer with a raw `write(2)`.

**M2 — scope of the filesystem claim (FIXED).** The claim is now
cross-tenant WORKDIR reads, not general filesystem confinement. The
residual list names the surfaces normal host DAC still permits: other
tenants' upload originals with world/group-readable modes,
`/proc/<pid>/cmdline`, the server SQLite database when its mode allows,
shared sticky `/tmp`, and the host filesystem generally. The `/tmp`
wording was corrected from "sharing closed" to per-run `HOME`/`TMPDIR`
injection.

**M3 — merge reconciliation with #1547 (DONE).** The branch is rebased
onto `origin/main` (`e5fe78cf`, the AGENTS.md shrink that moved the
environment-variable reference to `docs/guide/src/reference/environment-variables.md`).
The `OXO_FLOW_WEB_ISOLATION` row there now lists all three accepted values
(`off`, `userns`, `cgroupv2-uid`), the seven new knob rows live beside it,
and AGENTS.md keeps only a one-sentence pointer in the boundary bullet.

**Delta review (same day): root-side workdir writes (FIXED).** A follow-up
review found that a tenant could plant SYMLINKS at engine-written paths in
its workdir and have the ROOT server follow them on the next write:

- `.exit-code`: the exit-code wrapper (`sh -c`, run as root after the rule
  exits) truncated whatever the tenant pointed `.exit-code` at (a victim
  file, another tenant's checkpoint, `/etc/passwd`). The wrapper now runs
  under `set -C` (noclobber), whose `O_EXCL` redirection refuses an
  existing file or symlink while creating a fresh record; a refused write
  leaves no record, and crash attribution treats that as unknown
  (fail-safe), never writing through the link.
- `execution.log`: created/truncated/appended by the root spawn path (the
  main create, three fail-closed diagnostics, and the spawn-error append).
  Every one now opens with `O_NOFOLLOW` (`open_write_nofollow`), so a
  planted symlink fails `ELOOP` and the run is refused.
- `metrics.jsonl`: the sampler's gate used `metadata` (which FOLLOWS a
  symlink) and then appended/truncated. The gate is now
  `symlink_metadata` requiring a regular non-symlink, and both the append
  and the trim-rewrite open `O_NOFOLLOW` (plus `O_NONBLOCK`, so a raced
  FIFO cannot block the open).
- the SSE log TAILER read `execution.log` through `File::open`; it now
  gates on `symlink_metadata` and opens `O_NOFOLLOW`.

**Delta review 2 (same day): root-side workdir READS (FIXED).** The
symmetric read side: `GET /api/runs/{id}/logs` stat'ed with following
`metadata` and read through a following `File::open`; diagnostics, the
AI-status context, and chat tools shared the same bounded-tail reader; the
web checkpoint loader (status/DAG/instances/repair/ga4gh/node-tail) read
`checkpoint.json` with a following stat/open. A rule could plant
`execution.log` or `checkpoint.json` as a symlink to `/etc/shadow` or
another tenant's checkpoint, and the root server would return the target's
bytes to the run OWNER. Fix, deliberately surgical: dedicated no-follow
variants were added to the shared readers (`is_regular_file_nofollow`,
`open_read_nofollow`, `read_tail_bounded_nofollow`,
`CheckpointState::load_from_file_nofollow` via a caller-supplied
`CheckpointReadPolicy`, `read_sidecar_nofollow` /
`resolve_full_tail_nofollow`) and the WEB callers switched to them, with
symlink_metadata gates on the leaf AND its parent directory (O_NOFOLLOW
only refuses the terminal component). The CLI keeps the historical
following semantics — refusing symlinked inputs engine-wide would be an
unrelated behavior regression. The same pass gated the apply-repair
`.oxo-flow` staging directory (real directories only; the atomic rename
never follows the final component) and the sampler's startup line count
(`symlink_metadata` + O_NOFOLLOW read). The provenance-verify endpoint
also gates the workdir and the checkpoint leaf before handing the path to
its CLI subprocess (a stat-then-exec race on a live run is the documented
residual of shell-out readers).
Host assumption named in the residuals: `fs.protected_hardlinks=1` (the
default) so a tenant cannot hardlink a victim it does not own into its
workdir; the symlink refusals do not cover host-permitted hardlinks.

The adversarial suite gained three legs: (D) a rule plants
`.exit-code -> tenant B victim`, exits 0 — the wrapper refuses, B's file
is byte-identical and the planted symlink survives; (E) a rule plants
`execution.log -> victim` and the RETRY (whose spawn opens the log as
root) is refused, victim unchanged; (F) a rule plants
`metrics.jsonl -> victim`, the sampler ticks for 6 s — no append, victim
unchanged. Unit tests pin the same contracts locally (noclobber wrapper;
the no-follow open helpers), and `read_exit_record_after` already refused
to READ a symlink.

**Minor fixes (all done):** every knob is parsed before any host state is
claimed (an invalid `OXO_FLOW_CGROUP_SWAP_MAX` cannot leave an empty
cgroup); the workdir-ownership flag is set only after both `fchown` and
`fchmod` succeed; the probe scratch cgroup is unique per attempt;
`OXO_FLOW_RUN_GID=0` is rejected; drain read errors other than `ENOENT`
retain the uid, and a provably-gone cgroup dir releases it; stale
accepted-values wording fixed in `web-api.md` and `userns.rs`.

**Delta review 3 (same day): the INTERMEDIATE `.oxo-flow` component
(FIXED).** Granting the run uid ownership of `.oxo-flow` (needed for the
CLI to checkpoint) made the directory REPLACEABLE: `rm -rf .oxo-flow && ln
-s <victim-dir>/.oxo-flow` turns every root-side reader's terminal stat
into the victim's regular file while `O_NOFOLLOW` still only guards the
terminal. Fix: one shared chain gate in `checkpoint_status`
(`checkpoint_chain_metadata` + `load_web_checkpoint`) requires the
WORKDIR, the `.oxo-flow` component, and the leaf to be real filesystem
objects, and every web checkpoint reader now routes through it: the poll
cache's identity path (a symlinked component takes the canonical
uncached-refusal branch: /status, /dag-status, /instances), node-tail,
provenance-verify, repair-record, protected-drift, AI-status, the GA4GH
WES GetRunLog surface, and cluster remote-output verification. The legacy
`workflow.oxoflow` fallback now reads through the same gated discipline
(`symlink_metadata` + `O_NOFOLLOW` + parse) instead of
`WorkflowConfig::from_file`, and the poll cache's identity helpers no
longer follow a terminal symlink. The adversarial suite gained an
intermediate-symlink leg: the rule replaces `.oxo-flow` with a symlink to
a victim directory holding a VALID checkpoint (completed rules, a rule-run
inline tail, and a repair record, each carrying a distinct marker); the
suite asserts /status, /nodes/{rule}/tail, /repair, /provenance-verify,
WES GetRunLog, and /diagnostics never surface any victim marker.

**Delta review 4 (same day): file-delivery opens (FIXED).** The run-files
endpoints use `canonicalize` for containment, then open the target — but a
LIVE rule can swap the canonical file for a symlink between the gate (or
the zip collection) and the actual read, and every read followed the new
link. Fix: `read_capped`, both `serve_file` opens (full and Range),
`crc32`, and the zip streamer's per-entry re-open now use
`open_read_nofollow`; `serve_file` and `etag` stat with `symlink_metadata`
and refuse a terminal symlink. The zip streamer re-opens each entry at
STREAM time before emitting its header, so a swapped entry is skipped
entirely (no header, no bytes, no central-directory record) instead of
shipping the target. An adversarial leg plants a declared output
(`out.txt`) as a symlink to another tenant's file and proves the
single-file download and the `?path=.` zip never contain the marker; a
unit test pins the swapped-entry refusal for READ/CRC/ZIP.

NITs noted (no disclosure, left as documented residuals): the
crash-recovery `.exit-code` read is stat-then-open (attribution only, the
value is a small exit code and the record cannot be redirected to data the
server would serve); the results walker's `lstat`-then-`read_dir` race can
misdirect NAMES/SIZES of directory entries (not file contents); and
`load_resolved_snapshot`'s workdir-top gate is not reachable under
cgroupv2-uid (the spawn guard refuses a symlinked workdir).

**Delta review 5 (same day): the DELIVERY TREE's intermediate components
(FIXED).** The zip walker `read_dir`ed a directory it had lstat'ed
earlier, and every later stat/CRC/stream traversed that component; a rule
swapping a real subdirectory for a symlink to `/etc` or a victim run dir
made `read_dir` follow it, entries stat as regular, and the victim's
content ship in the zip. Fix: a delivery-tree chain gate (`chain_is_real`)
verifies the FULL component chain from the canonical workdir down (every
intermediate a real directory, the leaf a regular file or directory as
expected, depth-limited to 64), applied before every `read_dir`, every CRC
open, and every delivery open in `serve_file`/`read_capped`; the zip
streamer re-checks the chain at stream time before its per-entry open. A
swapped component skips the entry (or refuses the request at the root),
never serving the target. Documented residual: a swap between the chain
check and the immediately following syscall is a small TOCTOU window (the
terminal is additionally `O_NOFOLLOW`-protected); an openat-style fd chain
would close it fully and is the portability trade recorded here.

The adversarial suite gained a delivery-tree leg: the rule leaves a real
`aaa/` directory; the test swaps it for a symlink to a victim directory
(before the request and continuously during 50 racing zip/single-file
requests) and asserts no response ever contains the victim's marker. A
unit test pins the chain gate + walker refusal of a swapped subdirectory.

### Post-remediation live re-run (tx-ubuntu, 2026-12-07)

Same host pin as §4 (Ubuntu 24.04.4, kernel 6.8.0-137, util-linux 2.39.3);
source `feat/1520-opt20-isolation` rebased onto `origin/main` @
`e5fe78cf`, including the B1 fixes. Raw logs:
[`data/opt20-cgroup-uid-acceptance-2026-12-07-run3.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run3.log)
and
[`…-run4.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run4.log).

Post-remediation passes: two after the first fix set (`1 passed; 0
failed`, 1.39 s / 1.30 s), two after the executor-side guard and the
real-retry symlinked-workdir leg (`1.52 s / 1.26 s`;
[`…-run5.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run5.log),
[`…-run6.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run6.log)),
two after the delta-review write-path hardening (7.65 s / 7.55 s), and
two after the read-side hardening (7.67 s / 7.74 s), two after the
intermediate-chain hardening (7.70 s / 7.70 s), and two after the
file-delivery hardening (7.99 s / 7.87 s), and two after the
delivery-tree chain hardening (8.12 s / 8.07 s — the metrics leg sleeps
one sampler tick and the delivery-tree leg races 50 requests;
[`…-run7.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run7.log),
[`…-run8.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run8.log),
[`…-run9.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run9.log),
[`…-run10.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run10.log),
[`…-run11.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run11.log),
[`…-run12.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run12.log),
[`…-run13.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run13.log),
[`…-run14.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run14.log),
[`…-run15.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run15.log),
[`…-run16.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-run16.log)),
including the new legs:

| Leg | Result |
| --- | --- |
| Symlink retry (B1) | `refused=true etc_untouched=true cli_executed=false` |
| Symlinked workdir (B1, userns-predecessor case; setup) | `refused=true etc_untouched=true` |
| Symlinked workdir through a REAL retry (executor pre-setup writes) | `status=failed refused=true etc_untouched=true no_root_write=true` |
| Symlinked `.exit-code` (root wrapper) | `refused=true victim_unchanged=true` |
| Symlinked `execution.log` (root open on retry) | `retry_refused=true victim_unchanged=true` |
| Symlinked `metrics.jsonl` (root sampler) | `refused=true victim_unchanged=true` |
| Symlinked `execution.log` read via `GET /api/runs/{id}/logs` | victim bytes NOT returned |
| Symlinked `checkpoint.json` read via `GET /api/runs/{id}/status` | victim marker NOT surfaced; structured 400 |
| Symlinked `.oxo-flow` INTERMEDIATE (victim dir with a valid checkpoint) | /status, /nodes/tail, /repair, /provenance-verify, WES GetRunLog, /diagnostics — no victim marker |
| Symlinked declared output (file delivery) | single-file download and `?path=.` zip — no victim marker |
| Intermediate dir swapped mid-zip | real `aaa/` -> symlink to a victim dir, before + during 50 racing requests — no victim marker |
| Fail-closed root, uid partitioning, control-leak denials, cgroup limits, exit-code, memory OOM (A only, B completed), cancel/teardown/uid reuse | all as in §4 |

An INTERIM post-remediation run
([`…-interim-closed-loop.log`](data/opt20-cgroup-uid-acceptance-2026-12-07-interim-closed-loop.log))
failed the memory leg because the test's process-wide env passthrough let
the CONCURRENT B tenant also run the 128 MiB spike: B was then OOM-killed
inside its own 32 MiB cgroup (isolation working as designed, but the leg's
"B unaffected" claim was not being tested). The stub now scopes the
allocation to tenant A's workdir; the two passing runs above are the
evidence. This is recorded as an honest negative: the first B fail was
test-setup leakage, not a cgroup defect.

**Updated residual statement.** The filesystem claim is scoped to
cross-tenant WORKDIR reads; normal host DAC still applies (see M2 above).
The symlink-refusing descriptor operations are part of the setup/teardown
contract, not a general sandbox.
