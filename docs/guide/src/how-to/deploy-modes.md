# Deployment Modes

oxo-flow supports three deployment modes from a single binary.
Choose the mode that fits your team size and infrastructure.

## Quick Reference

```bash
# Personal workstation (default)
oxo-flow serve

# Team server
oxo-flow serve --mode team

# HPC submit panel
oxo-flow serve --mode hpc
```

## Mode 1: Personal (Default)

**Use when**: You're the only user, working on your own machine.

| Setting | Value |
|---------|-------|
| Network | `127.0.0.1:8080` (localhost only) |
| Database | SQLite file (`oxo-flow.db`) — override with `DATABASE_URL` |
| Auth | None (single user) — management endpoints (Users, Audit) follow the same localhost trust model |
| Workspace | `workspace/users/local_user/runs/<run_id>` |

```bash
# Start
oxo-flow serve

# With custom port
oxo-flow serve -p 9090

# Open browser
open http://localhost:8080
```

!!! warning "Personal mode in a container"

    Personal mode always binds loopback: it forces loopback `127.0.0.1` with a
    startup warning instead of binding `0.0.0.0`, so `docker run -p 3000:3000`
    in personal mode is not reachable: the container serves its own
    `127.0.0.1:3000` while the published port resolves to the container's
    network IP. Run the container with `--network host` (`OXO_FLOW_PORT` then
    names the host port), or use team mode with published ports. The
    `docker compose` defaults already select team mode for this reason (the
    Docker image runs the standalone `oxo-flow-web` binary with
    `OXO_FLOW_MODE=team`).

!!! note "Two entry points, two default bind addresses"

    `oxo-flow serve` defaults to `127.0.0.1:8080` (a local-first CLI
    workflow); the standalone `oxo-flow-web` binary — the Docker image's
    entrypoint — defaults to `0.0.0.0:3000` so a published container port is
    reachable. The difference is intentional. Both entry points share the same
    `effective_bind_host` rule: personal mode forces loopback `127.0.0.1` with
    a startup warning when a non-loopback `--host` is given, team/HPC bind the
    configured `--host`, and `OXO_FLOW_DEV_MODE=1` refuses to start on a
    non-loopback host.

## Mode 2: Team

**Use when**: Multiple users share a server or cloud instance.

| Setting | Value |
|---------|-------|
| Network | `127.0.0.1:8080` by default — pass `--host 0.0.0.0` to bind all interfaces |
| Database | SQLite (default) or PostgreSQL — see [Database Selection](#database-selection-database_url) |
| Run execution | Backend-routed code exists for SQLite and PostgreSQL; CI smoke-verifies schema bootstrap + core CRUD on live PostgreSQL. A 2026-11-26 campaign measured two instances, partitions, connection exhaustion, restarts, quota, and owner-lease recovery on one host; separate hosts, production scale, per-query timeouts, and media corruption remain unvalidated. Team mode's OS-level tenant boundary is opt-in and fail-closed (`OXO_FLOW_WEB_SANDBOX=landlock`, `OXO_FLOW_WEB_ISOLATION=userns`); with neither mode set, expose it only to fully trusted workflow authors |
| Auth | Password env vars (`OXO_FLOW_ADMIN_PASSWORD` / `OXO_FLOW_USER_PASSWORD` / `OXO_FLOW_VIEWER_PASSWORD`) + optional ORCID/GitHub OAuth |
| Workspace | `workspace/users/<username>/runs/<run_id>` |

```bash
# Start with SQLite (default) and bind to all interfaces
oxo-flow serve --mode team --host 0.0.0.0

# Set auth credentials
export OXO_FLOW_ADMIN_PASSWORD=...
export OXO_FLOW_USER_PASSWORD=...
export OXO_FLOW_VIEWER_PASSWORD=...
export ORCID_CLIENT_ID=...
export ORCID_CLIENT_SECRET=...
# Test the ORCID flow against sandbox.orcid.org instead of production (optional)
# export ORCID_SANDBOX=1
export GITHUB_CLIENT_ID=...
export GITHUB_CLIENT_SECRET=...

oxo-flow serve --mode team
```

**Authentication**: role-based password authentication comes from the
`OXO_FLOW_*_PASSWORD` environment variables (with a dev-mode fallback when
`OXO_FLOW_DEV_MODE=1`). ORCID and GitHub OAuth are available as separate
login endpoints when their client credentials are configured — there is no
automatic fallback chain between mechanisms.

**User management**: beyond the env-var credentials, accounts created on
the **Users** page (or `POST /api/users`) carry a bcrypt-hashed password in
the database and sign in through the same `/api/auth/login` endpoint.
Audited state-changing requests write an audit entry visible on the **Audit**
page or through `GET /api/audit`, with the acting user and recorded outcome.
Explicitly read-only computation POSTs (pipeline validate/parse/DAG/lint/…,
data analysis, report ask/visualize) are not recorded — they mutate nothing.
Saved-pipeline content reads (`diff`/`export`/`search`), reference discovery,
and data verification are recorded (best-effort): they return persisted tenant
data, probe the host filesystem, or spawn a subprocess.
The entry's durability is explicit per action:

- **Security-relevant actions** — authentication attempts, user/role
  changes, machine-key changes, run creation and lifecycle control,
  pipeline deletion and share grants, AI provider key changes, cluster
  connection secrets, webhook configuration, and license upload — **fail
  closed**: if the row cannot be written the request answers
  `500 AUDIT_WRITE_FAILED` instead of acknowledging the action.
- **Informational mutations** — AI provider calls (translate/explain/
  interpret/optimize/test), DAG edits, chat, and pipeline
  create/update/fork — log a warning and still answer normally if the write
  fails.

The audit row is written **ahead** of the handler (a durable `pending` intent)
and finalized with the observed outcome after it, so a crash
between the mutation and its outcome write leaves a `pending` row instead of
no row. A REQUIRED-audit `500` still means the action **may already have been
applied** — verify the affected resource before retrying, since a blind retry
can duplicate the effect. Successful sign-ins are a handler-owned REQUIRED row
(the middleware only sees the pre-auth request and would misattribute it);
the session is persisted before the audit write, so a login `500` means a
session token may already have been minted. For every audited mutation the
middleware handles, the structured event stream emits an `audit` event even
when the database insert fails. Do not treat a missing entry as proof that
no action occurred; check the structured event stream as well. The trail
spans all users and is admin-only outside personal mode.

**Audit-chain backup/restore caveat.** Every audit write also
appends an immutable SHA-256-chained event (`audit_chain` + the one-row
`audit_chain_head`) in the same transaction, and
`GET /api/audit/chain/verify` reports tampering as `ok:false` findings. The
chain is stored in the same database as `audit_logs`:

- A **consistent** backup/restore of the whole database preserves the chain
  and verifies cleanly.
- A **partial** restore — restoring `audit_logs` without `audit_chain` (or an
  older chain with newer rows) — is reported as `MISSING_LOG_ROW`,
  `UNCHAINED_LOG_ROW`, or `HEAD_MISMATCH`. That is the feature working, not
  corruption of the verifier; restore both tables (and the head row) together.
  A restore that drops the `audit_chain_head` row is structural, not a
  finding: both endpoints answer `500 DB_ERROR` until the head is restored,
  and every audited write fails closed.
- `pg_dump`/`sqlite3 .backup` of the whole database is consistent; copying
  only the log table is not.
- Export (`GET /api/audit/chain/export`) and archive the document off-host
  before a migration or restore. A previously held export is the only way to
  detect a wholesale, self-consistent rewrite of the live chain.
- Deleting a user cascades their `audit_logs` rows but not the immutable
  chain, so verification flags `MISSING_LOG_ROW` for them; correlate with the
  account-deletion audit record. On PostgreSQL, a concurrent user deletion
  during an export can land between the snapshot's plain `SELECT`s and
  surface a **transient** `MISSING_LOG_ROW` for an untampered chain (each
  READ COMMITTED statement takes a fresh snapshot); re-run the export after
  the deletion commits.
- **Rolling upgrades**: an older server binary sharing the database writes
  audit rows without chain events. Those rows surface as
  `UNCHAINED_LOG_ROW` (they are newer than the first chain event). Stop old
  instances before treating verification as clean, or accept the findings as
  the honest record of un-chained writes.

See [Web System Architecture → Hash-chained audit trail](../reference/web-system-architecture.md#hash-chained-audit-trail)
and the [`audit` command reference](../commands/audit.md).

**Workspace isolation**:
```
workspace/
└── users/
    └── <username>/
        └── runs/<run_id>/
```

## Mode 3: HPC

**Use when**: The web UI is a submit panel; actual execution happens on a cluster.

| Setting | Value |
|---------|-------|
| Network | `127.0.0.1:8080` by default — pass `--host 0.0.0.0` to bind all interfaces |
| Database | SQLite or PostgreSQL — see [Database Selection](#database-selection-database_url) |
| Auth | Same as Team mode |
| Executor | SLURM / PBS / LSF / SGE |
| Resources | Scheduler-managed |

```bash
oxo-flow serve --mode hpc
```

**Connecting the app to a cluster** (the deployment model):

- **App anywhere, cluster elsewhere.** The web UI can run on your
  workstation, a lab portal server, or any cloud VM — it does not need to
  live on the cluster. Cluster execution happens where the CLI runs:
  SSH into the login node (or run the CLI there directly) and use
  `oxo-flow cluster submit` / `oxo-flow run --profile cluster` to dispatch
  work through SLURM/PBS/LSF/SGE.
- **App on the login node (`--mode hpc`).** When the web server itself runs
  on a cluster login node, hpc mode detects the scheduler at startup
  (`sinfo`/`qstat`/`pbsnodes`/`bjobs`) and exposes `GET /api/hpc` with live
  queue/partition status in the UI.
- **App mounted at a sub-path.** On shared portal servers the app can be
  mounted under any prefix with `--base-path /oxo-flow` — the router, the
  SPA, and all asset URLs follow the mount point automatically (the SPA
  index gets a `<base>` tag injected at serve time), so it composes with
  reverse proxies without a rebuild.

```bash
# App on the login node, mounted under /oxo-flow
oxo-flow serve --mode hpc --base-path /oxo-flow

# App on your workstation, cluster execution via the CLI on the login node
ssh login-node
oxo-flow cluster submit workflow.oxoflow -b slurm
```

## Switching Modes

```bash
# Environment variable (alternative to --mode flag)
export OXO_FLOW_MODE=team
oxo-flow serve
```

## Database Selection (`DATABASE_URL`)

All serving entry points — `oxo-flow serve`, the standalone
`oxo-flow-web` binary, and the desktop app — share one database-selection
rule: `DATABASE_URL` starting with `postgres://` (or `postgresql://`)
selects the PostgreSQL backend; anything else (including unset, which
defaults to `sqlite://oxo-flow.db` in the working directory) stays SQLite.

```bash
# PostgreSQL (storage-backed web metadata and backend-routed run records)
export DATABASE_URL=postgres://oxo:secret@db.lab.example.edu:5432/oxo_flow
oxo-flow serve --mode team --host 0.0.0.0
```

Two constraints apply:

- **Build feature**: PostgreSQL support is a compile-time feature. The
  published Docker image is built WITHOUT it — rebuild with
  `cargo build --features postgres` (or the equivalent in your own
  image). On a build without the feature, a `postgres://` `DATABASE_URL`
  aborts startup with a clear error instead of silently falling back.
- **Run execution**: the `StorageBackend` trait has PostgreSQL code paths
  for run-record persistence, and CI smoke-verifies schema bootstrap + core
  CRUD against a live server. The
  [2026-11-26 campaign](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/postgres-two-instance-2026-11-26.md)
  measured two instances, partitions, connection exhaustion, clean/crash
  restarts, per-user quota, and owner-lease reconciliation on one host;
  separate physical hosts, production scale, per-query timeouts, and media
  corruption remain unvalidated. The runs gate is backend-agnostic — any
  initialized backend passes, and `503 RUNS_REQUIRE_STORAGE_BACKEND` means no
  backend was initialized.
- **Tenant safety**: team/HPC authorization is not an OS or container
  execution boundary. A normal workflow can run shell commands under the
  server account and may access server environment secrets. Do not
  invite untrusted tenants until the workspace isolation described in
  [Multi-Tenancy](#multi-tenancy) is supplemented with your own
  OS-level isolation (dedicated service user, container, or similar).

## Startup Verification

On startup, oxo-flow prints the version banner, the serve mode and address, and tracing log lines:

```
oxo-flow v0.38.1 — Rust-native bioinformatics pipeline engine
Serve: Starting oxo-flow web server in personal mode on 127.0.0.1:8080
 INFO Logging initialized at logs
 INFO AI registry initialized: provider=disabled, model=default, enabled=false
 INFO Building router for mode: personal
 INFO Starting oxo-flow web server in personal mode on 127.0.0.1:8080
```

Log lines carry timestamps in a terminal, and the mode, host, and port follow `--mode`/`--host`/`-p`.

The banner line is interactive-terminal decoration: when stderr is redirected
(`oxo-flow serve > serve.log 2>&1`, nohup, service managers), it is omitted —
the log lines alone identify the running version.

## Platform Configuration

Server-tier settings, AI defaults, and SSH cluster definitions can live in
a **platform config file** — the lowest-precedence layer (CLI flag > env
var > config file > built-in default). The file is looked up at
`OXO_FLOW_CONFIG`, then `oxo-flow.web.toml` in the working directory, then
`~/.config/oxo-flow/web.toml`.

```toml
[server]
mode = "team"            # personal | team | hpc
host = "0.0.0.0"
port = 8080
base_path = "/oxoflow"   # sub-path mounts behind a reverse proxy

[ai]
provider = "deepseek"    # claude | openai | openai-responses | deepseek | ollama | disabled
api_url = "https://api.deepseek.com"
model = "deepseek-v4-pro"
temperature = 0.2        # sampling temperature: finite number 0.0-2.0
api_key_env = "DEEPSEEK_API_KEY"   # secrets stay in env vars, never inline

[[clusters]]
id = "lab-slurm"                  # stable key (import is idempotent)
name = "Lab SLURM cluster"
ssh_host = "login.lab.example.edu"
ssh_port = 22
ssh_user = "bioinf"
ssh_key = "~/.ssh/id_ed25519"
scheduler = "slurm"               # auto | slurm | pbs | lsf | sge
remote_dir = "~/oxo-flow-jobs"
```

The same choices are editable at runtime on the **Clusters & Servers**
page: add an SSH endpoint and press **Probe** — the server performs a
real SSH round-trip (BatchMode; 8 s connect timeout, ServerAlive
keepalives, and an overall 30 s probe deadline), reports the remote hostname
and detects the scheduler (`slurm`/`pbs`/`lsf`/`sge`) with its version. The
other web SSH calls are bounded too: a single remote command (launch, poll,
cancel) has a 60 s deadline, staging 300 s, and the result pull 600 s; on
expiry the ssh child is killed and the call fails into the existing
probe/launch/pull error paths.
Unknown fields in the config file are rejected loudly, not silently
ignored.

For `[ai]`, the file is applied as a startup tier after environment
detection. Auto-detected shell credentials (`OPENAI_API_KEY`,
`OLLAMA_HOST`, …) are not an explicit provider choice, so they do not
prevent the file's `provider`, `api_url`, `model`, and `temperature` from
taking effect; an explicit `OXO_FLOW_AI_PROVIDER` still outranks the file.
The `provider` value selects the wire protocol: `openai` (Chat Completions),
`openai-responses` (Responses API), `claude` (Anthropic Messages),
`deepseek`, `ollama`, or `disabled`; the Settings page offers the same
choices, including **OpenAI Responses API**.
Without `provider`, the file's `api_url`, `model`, `temperature`, and
`api_key_env` override whichever provider the environment, saved config,
or auto-detection selected (nothing is built when none is active).
The platform file owns the sampling temperature: removing `temperature`
(or the whole `[ai]` section) resets the runtime and persisted value to
the provider default, so a later settings save or DB restore cannot
resurrect it. DB-persisted settings apply after the file and override its
`provider`, `api_url`, `model`, and credential, while preserving the
applied temperature — DB rows have no temperature column, and settings
saves pass no temperature either. A provider switch never carries the
previous provider's stored API key forward; `api_key_env` must name a
credential for the new provider. None of these web tiers rewrites the CLI
config file `~/.oxo-flow/ai_config.json`'s `provider`, `api_url`, `model`,
or `api_key`: every web-originated reconfiguration (including this
startup `[ai]` tier, settings saves, and DB restore) persists only that
file's sampling `temperature` field (issue #1785). `temperature` must be a finite number
from 0 to 2; an invalid value fails platform-config parsing (the file is
logged and ignored). Blank optional values follow the empty-means-unset
contract: a whitespace-only `api_key_env` is ignored, an unset/blank
referenced env value supplies no key, and blank `api_url`/`model` become
unset.

## Multi-Tenancy

Team/HPC modes scope every resource to the acting user:

- **Ownership**: runs and pipelines are owned by the session's user;
  foreign resources 404 (existence never leaks). Admins see and control
  everything; viewers/guests get read access to workspace-visible
  pipelines only.
- **Anonymous surface**: `/api/system`, `/api/metrics`, `/api/ai/test`,
  and `/api/hpc` require authentication; `GET /api/ai/config` stays
  public; `/api/events` requires a one-time `?ticket=` from
  `POST /api/events/ticket` (EventSource cannot set headers) and
  streams only the subscriber's runs; `/api/share/{token}`
  is public by design (the token is the credential).
- **Env-password logins** auto-provision a real users row (previously any
  username shared the `default` pseudo-user's identity).
- **API keys** (`X-API-Key: oxo_…`) are first-class machine credentials
  with the owner's exact permissions; stored hashed, instantly revocable.
- **Shared infrastructure**: the server AI provider, webhook endpoint, and
  SSH cluster connections are admin-managed outside personal mode.

### Execution boundary for local runs

Directory scoping is not an OS boundary. The web spawn path always strips
the server environment from the child (no `DATABASE_URL`, master key,
provider/MCP credentials, or sign-in passwords), and opt-in, fail-closed
kernel modes add real isolation for locally executed runs:

- `OXO_FLOW_WEB_SANDBOX=landlock` (Linux 5.13+) — a Landlock ruleset denies
  `/proc`, `/sys`, `/etc`, the server `$HOME`, the workspace root, and other
  tenants' workdirs; TCP is denied on kernel 6.7+. This is the mode to use
  when tenant rules must not read host files.
- `OXO_FLOW_WEB_ISOLATION=userns` — the CLI runs in a per-run user + PID
  namespace (root inside, the server uid outside; a private `/proc`; the run
  cannot signal or see host/sibling processes, while host-side signals still
  reach it — that is how cancel works). It does **not** confine the
  filesystem or network; run one mode at a time.
- `OXO_FLOW_WEB_ISOLATION=cgroupv2-uid` (prototype, pending security
  review) — the composition for the dimensions namespaces do not cover: a
  per-run dedicated uid from a reserved pool, a per-run cgroup v2
  (memory/pids — a tenant's memory spike is OOM-killed inside its own
  cgroup), and workdir/tmpdir confinement (`0700` workdir owned by the run
  uid; workdir-internal `HOME`/`TMPDIR`). Another tenant's workdir is
  unreadable and its processes unsignalable; each tenant gets its own
  per-uid `RLIMIT_NPROC` budget.

`userns` needs unprivileged user namespaces on the host. Ubuntu 24.04
blocks them by default. Grant the server binary the permission with an
AppArmor profile rather than relaxing the host-wide sysctl:

```text
# /etc/apparmor.d/oxo-flow-userns
abi <abi/4.0>,
include <tunables/global>

profile oxo-flow-userns /usr/local/bin/oxo-flow-web flags=(unconfined) {
  userns,
}
```

```bash
sudo apparmor_parser -r /etc/apparmor.d/oxo-flow-userns
```

The server probes the exact `unshare --user --map-root-user --pid --fork
--mount-proc --kill-child=SIGTERM -- true` invocation before the first run
and caches a successful verdict; a failed probe is retried on the next
spawn. If the mode cannot be installed, the spawn is refused
with the remediation named — it never silently runs unisolated. All modes
apply to **local** runs only; cluster/remote runs execute on the remote
host under that host's controls. See the
[web API reference](../reference/web-api.md#per-run-user-pid-namespace-isolation)
for the enforced-vs-residual matrix, including the honest residuals
(single-uid mapping, `RLIMIT_NPROC` counted per real uid, UDP/ICMP,
namespace-only mode not confining files).

`cgroupv2-uid` carries an explicit **privilege contract**: the server must
run as root (it creates cgroups, chowns workdirs, applies the uid) and
util-linux `setpriv` must be installed. Prepare the host once:

```bash
# Reserve a numeric uid pool — accounts NOT created; the uids must be free
# (the probe refuses a range that overlaps /etc/passwd).
# Example: 24000-24015 (16 concurrent isolated runs).

# Give the server a delegation root it can create per-run cgroups under.
sudo mkdir -p /sys/fs/cgroup/oxo-flow   # or let the server create it

# Run the server as root (systemd unit with User=root, or a container with
# the cgroup filesystem mounted and writable).
```

Set `OXO_FLOW_RUN_UID_POOL=24000-24015` (and optionally `OXO_FLOW_RUN_GID`,
`OXO_FLOW_CGROUP_MEMORY_MAX`, `OXO_FLOW_CGROUP_PIDS_MAX`,
`OXO_FLOW_CGROUP_CPU_MAX`, `OXO_FLOW_CGROUP_ROOT`) alongside
`OXO_FLOW_WEB_ISOLATION=cgroupv2-uid`. The probe verifies the cgroup v2
hierarchy, root, `setpriv`, and the delegation root before the first spawn
and refuses with the remediation named when anything is missing. This mode
is a **prototype** (issue #1520 OPT-20) pending security review: the
boundary protects tenants from each other, not tenants from the privileged
server; the uid pool is per server process, and a server crash leaks the
run's cgroup directories until removed manually.

## Server Data Layout (`OXO_FLOW_WORKSPACE`)

The web server keeps all user-scoped data under one workspace root,
`OXO_FLOW_WORKSPACE` (default: a relative `workspace/` directory under the
server process's cwd):

- `users/<username>/inputs/` — files uploaded via `POST /api/files`;
  mirrored into each new run's workdir at Create Run
  (`POST /api/runs`, which stages `include_files` straight into the run
  dir without touching `inputs/`)
- `users/<username>/runs/<run_id>/` — each run's own immutable workdir
  (the spawned CLI runs here; the workflow snapshot, checkpoint, logs,
  outputs, and envs live under it). Every create request — including for a
  saved pipeline — gets a fresh directory, so a later run can never
  overwrite an earlier run's artifacts); only
  `retry`/`resume-checkpoint` continue their predecessor's directory.
- `users/<username>/pipelines/<pipeline_id>/` — legacy earlier run
  workdir. New creates no longer use it, but retrying or resuming a run
  created before the upgrade still writes into that run's recorded workdir
  here. Leave the tree in place while any pre-upgrade run may be retried;
  archive it only once those runs are no longer needed

Usernames and run ids are traversal-validated before they are joined onto
the root. In container or systemd deployments, point `OXO_FLOW_WORKSPACE`
at a persistent volume — a server started from a different cwd otherwise
silently loses sight of previous runs. The workspace root is server-tier
configuration only; it has no per-user override.

## Per-User AI Credentials

Every user-facing AI call (chat, translate, explain, interpret, optimize)
resolves the **acting user's own saved provider** (`PUT /api/ai/config/user`)
before falling back to the shared runtime:

- resolution order per call: the user's row when it is usable → the
  shared runtime (server-level provider or environment) when no row exists
  or the row is `disabled`; a non-disabled key-requiring row without a
  usable key fails closed (`503 AI_NOT_CONFIGURED`) instead of borrowing
  the shared key
- a non-admin's saved key **never reconfigures the shared runtime** — it
  is cached per user and invalidated on every config write
- the blank-key contract applies to `PUT /api/ai/config/user` in both
  modes: a key-requiring provider rejects a blank key with `400 AI_KEY_REQUIRED`
  unless the stored row is the same provider and its decrypted key is
  non-blank, and a provider switch never carries the old key over; keyless
  `ollama` and `disabled` store an empty credential
- `GET /api/ai/config/user` reports `api_key_set` and `is_configured` from
  the decrypted credential (keyless `ollama` is configured, `disabled` is
  not); a user with no row mirrors the shared runtime
- server-level writes (`POST /api/ai/config`, `PUT /api/ai/config/server`)
  stay admin-only outside personal mode and invalidate all per-user
  fallbacks

## Testing & Development

`OXO_FLOW_DISABLE_RATE_LIMIT=1` disables the per-IP rate limiter — the
browser e2e suite (and any local automation) legitimately exceeds the
100 req/min budget and must set it. Never set it on a team/hpc
production server: the limiter is the brute-force protection.

## Run Control Status (all modes)

Run control uses process signaling, but lifecycle truth remains
prototype-grade:

- **Cancel** attempts SIGTERM, then SIGKILL after a grace period, against the
  run's process group. Cancellation errors and races with completion are not
  yet reconciled through monotonic compare-and-set transitions.
- **Pause/resume** sends SIGSTOP/SIGCONT, but persistence failures and missing
  process groups can leave the database state inconsistent with the process.
- **Crash restart** on SQLite probes and re-attaches unfinished runs by pid
  (one web process per database file: SQLite recovery force-adopts live
  rows); on PostgreSQL, runs carry an owner lease
  (`owner_instance`/`heartbeat_at`, renewed every 10 s while an executor
  guard is registered — created at claim time, before pre-spawn staging —
  90 s TTL) and a 30 s reaper finalizes a live run whose web process died,
  attributing the wrapper's `.exit-code` read-only and only when it
  postdates this run's `started_at` (a reused workdir's predecessor record
  is rejected; for a remote run no predecessor record survives, and the
  pulled record's mtime comes from the submit host's clock, so it is not a
  reliable freshness signal under clock skew — a documented residual). The
  record is removed
  only after the terminal write succeeds, so a transient write failure is
  retried on the next sweep. A process never reaps a row it still monitors
  but does reap its own unmonitored rows; pre-lease rows are skipped. The
  lease does not make every race provably safe: an orphaned CLI is not
  signalled, a live owner partitioned from the database longer than the
  TTL can be finalized by another instance, and lease comparisons assume
  loosely synchronized clocks (one host measured). A reaper finalization
  writes no audit row (it has no acting user).

Do not present these controls as crash-consistent or compliance-grade;
treat run records written under crash/restart races as provisional until
verified against the workspace files.

## Production Deployment

Two pieces complete a production serve: a supervised service and — when
users reach the server over a network — a reverse proxy in front of it.

### systemd service

```ini
# /etc/systemd/system/oxo-flow.service
[Unit]
Description=oxo-flow web server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=oxo
Group=oxo
WorkingDirectory=/opt/oxo-flow
EnvironmentFile=-/etc/oxo-flow/server.env
ExecStart=/usr/local/bin/oxo-flow serve
Restart=on-failure
RestartSec=2
TimeoutStopSec=15

[Install]
WantedBy=multi-user.target
```

Keep secrets in the EnvironmentFile (`chmod 600`), never inline in the
unit:

```bash
# /etc/oxo-flow/server.env
OXO_FLOW_MODE=team
OXO_FLOW_HOST=127.0.0.1
OXO_FLOW_ADMIN_PASSWORD=…
DEEPSEEK_API_KEY=…
```

A stop (`systemctl stop oxo-flow`) delivers SIGTERM; the server drains
connections and exits. Runs in flight are not force-killed. Cancel them from
the UI before a planned stop and verify the terminal state; restart recovery
is not yet qualified for unattended production use (see
[Run Control Status](#run-control-status-all-modes)).

### nginx reverse proxy

Behind a reverse proxy every request arrives at oxo-flow with the
proxy's own IP as the transport peer — the rate limiter would key all
clients into one shared bucket (a single abuser locks everyone out).
Set `OXO_FLOW_TRUSTED_PROXY=1` so the limiter keys on the forwarded
`X-Forwarded-For` / `X-Real-IP` headers instead. Only enable this when
the proxy in front **overwrites** those headers on every request (both
recipes below do, via `X-Real-IP $remote_addr`); if clients can reach
the server without passing through it, a caller could spoof the header
and bypass the limiter.

```nginx
server {
    listen 80;
    server_name flows.lab.example.edu;

    location /oxo-flow/ {
        proxy_pass http://127.0.0.1:8080;   # no trailing slash: keep the mount prefix
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        # Server-Sent Events (/api/events) require unbuffered streaming.
        proxy_buffering off;
        proxy_read_timeout 300s;
    }
}
```

Start the app with the matching mount point and the trusted-proxy flag
(the headers the recipe sets above are what the limiter then reads):

```bash
oxo-flow serve --mode team --base-path /oxo-flow
```

```bash
# /etc/oxo-flow/server.env (append)
OXO_FLOW_TRUSTED_PROXY=1
```

For TLS-terminating proxies (the common public deployment), also declare
the public origin so minted share URLs tell the truth about the transport
— by default they carry `oxo+http://` with the local bind
host/port, which is unreachable from outside the proxy:

```bash
# /etc/oxo-flow/server.env (append) — public HTTPS entry point
OXO_FLOW_PUBLIC_URL=https://flows.lab.example.edu/oxo-flow
```

Share URLs then become `oxo+https://flows.lab.example.edu/oxo-flow/share/<token>`
(see [Collaboration](collaboration.md)); the import API accepts both
schemes, so previously minted links keep working.

## Performance

The server is a native binary: there is no interpreter or JVM to boot.
Startup is dominated by process initialization, binding the listening socket,
and opening/initializing the database, and idle memory grows with the loaded
workspace (users, pipelines, run history) and the database backend. This
guide makes **no startup-time or memory claim** for any mode — published
figures from other machines do not transfer to yours.

Measure the deployment shape on the hardware you will use. On Linux, this
reports the wall time to a healthy server and the process RSS (sample RSS
over time if you need a growth curve, not just one point):

```bash
start_ns=$(date +%s%N)
oxo-flow serve --mode personal --port 3000 &
server_pid=$!
if ! timeout 30 bash -c \
  'until curl --fail --silent http://127.0.0.1:3000/api/health >/dev/null; do sleep 0.1; done'
then
  echo "server did not become healthy within 30 s" >&2
  kill "$server_pid" 2>/dev/null || true
  exit 1
fi
echo "startup: $(( ($(date +%s%N) - start_ns) / 1000000 )) ms"
ps -o rss= -p "$server_pid"   # RSS in KiB at the first healthy answer
kill "$server_pid"
```

For peak RSS over the whole server lifetime, run it in the foreground under
GNU time and stop it with `Ctrl-C`:

```bash
/usr/bin/time -v oxo-flow serve --mode personal --port 3000
```

The same recipes work for `--mode team`/`--mode hpc` with the credentials and
bind options you actually deploy. A single number is a point observation, not
a capacity plan: repeat it for the workspace size and concurrency you expect.

`scripts/deploy-smoke.sh` is the functional counterpart — it exercises each
deployment shape above in an isolated temp dir and exits non-zero on any
failed assertion; use it to verify behavior, and the measurement above for
capacity planning.

## Deployment Smoke Tests

`scripts/deploy-smoke.sh` is the repeatable acceptance suite for the
deployment shapes above — every scenario runs in an isolated temp dir,
asserts against the live server, and cleans up after itself:

| Scenario | What it verifies |
|---|---|
| 1. Personal mode | API + health + SPA on a source build |
| 2. Standalone web binary | the release-style binary serves independently |
| 3. Sub-path mount | API under `--base-path`, root excluded, SPA `<base>` injection, assets |
| 4. Platform config file | port/base_path defaults + `[[clusters]]` seeding |
| 5. Team mode | 401 without a session; env-credential login → session → authenticated access |
| 6. HPC mode | scheduler endpoint responds with structured status |
| 7. Desktop bundle | the `.app` serves the SPA self-contained (`OXO_APP=…`) |

```bash
# Against the local debug build
scripts/deploy-smoke.sh

# Against a release build / packaged app
OXO_BIN=target/release/oxo-flow \
OXO_APP=target/release/bundle/osx/oxo-flow.app \
scripts/deploy-smoke.sh
```

Run it on every machine you deploy to — it exits non-zero on any failed
assertion, so it doubles as a CI gate for packaging.
