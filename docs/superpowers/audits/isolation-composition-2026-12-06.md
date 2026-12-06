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
   channel. POSIX ACLs via `setfacl` are deliberately not required —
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
- cross-tenant filesystem denial (tenant A cannot read tenant B's workdir);
- cross-tenant signal denial (`kill -0` on the other tenant's live process);
- per-tenant `RLIMIT_NPROC` partitioning (each uid's own budget, inherited);
- per-run scratch/home confinement (`TMPDIR`/`HOME` inside the workdir);
- exit-code propagation, fail-closed refusal, cancel teardown (no surviving
  process, cgroup removed, uid released and reused).

Not claimed (residuals that remain, named in the docs in the same change):

- UDP/ICMP and the network in general: unrestricted by cgroups and uids (the
  Landlock mode covers TCP only, and the modes remain mutually exclusive);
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

To be appended after the run: host/kernel pins, the build identity, the
per-leg results (which dimensions held, which failed), and the raw key log.
