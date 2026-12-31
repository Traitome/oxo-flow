# Web API

oxo-flow includes a built-in REST API server for building, validating, running, and monitoring bioinformatics workflows. The server is built with [axum](https://github.com/tokio-rs/axum) and follows a **domain-driven modular monolith** architecture.

---

## API Design Conventions

- **Envelope**: success responses are bare JSON objects/arrays; errors are `{ code, message, detail, suggestion }` — `detail` and `suggestion` are always present and are `null` when the error carries no extra context
- **Errors**: the `code` value is a stable semantic string per failure class (`AUTH_REQUIRED`, `NOT_FOUND`, `RUN_RATE_LIMITED`, `AI_TIMEOUT`, …). Engine [diagnostic codes](./glossary.md#diagnostic-codes) (`E0xx`) surface inside `message` (e.g. a parse failure reported as `RUN_ERROR` carries `E017: unknown key …` in its message), not as the envelope `code`
- **Lists**: `GET /api/runs` returns a cursor-paginated envelope `{ items, next_cursor, total }` (limit ≤ 500, `status`/`q` filters). `GET /api/audit` returns an offset-paginated envelope `{ entries, days, page, per_page, total }` (`per_page` ≤ 200). Every other list endpoint returns a bare array; most are capped at 100 items, with the documented exceptions `GET /api/chat/sessions` (20), `GET /api/files` (1000), and the pipeline revision list (50). `GET /api/templates` (all templates), `GET /api/users` (all accounts), `GET /api/clusters` (all connections), and `GET /api/auth/keys` (the acting user's machine credentials) are **not** capped — they are small administrative/self-service lists by design.
- **Versioning**: `/api/` prefix for all endpoints
- **Authentication**: in team/hpc mode, protected endpoints accept an `Authorization: Bearer <token>` session token or an `X-API-Key` header. The generated OpenAPI spec at `GET /api/openapi.json` declares both `bearerAuth` and `apiKey` security schemes and marks every operation's security: protected operations list both schemes, public operations declare `security: []`. The protected/public split is the same predicate the auth middleware uses (`server::is_public_route`), so the spec and the runtime gate cannot drift. Public endpoints (health, login, license, openapi.json, etc.) require no auth.
- **Self-discoverable**: OpenAPI 3.1 spec at `GET /api/openapi.json`. The spec is **code-generated** via [utoipa](https://github.com/juhaku/utoipa) from the `#[utoipa::path]` annotations on every route handler — there is no hand-maintained static file. Every body-parsing handler declares its `requestBody` schema, and every JSON request body references a named `ToSchema` component with documented properties (an empty `{}` schema fails the gate; the documented free-form exception list is currently empty). Human-facing operation text is curated in `crates/oxo-flow-web/src/openapi_docs.rs` and applied by the `DocumentationAddon` modifier: every operation carries a short descriptive summary and a one-sentence-or-longer description (no `METHOD /path` placeholders and no internal issue-number references), and the document declares top-level `tags` metadata with a one-line description per tag plus a relative `servers` entry: the served mount — `/` at the default root, the configured `--base-path` prefix (e.g. `/oxo-flow`) otherwise. `crates/oxo-flow-web/tests/openapi_gate.rs` is the drift gate: it asserts every route in the router appears in the generated spec, every `ApiJson<T>` handler documents a request body, every JSON body documents a non-empty schema, every operation declares its security posture, and every operation has a curated summary and description with declared tag metadata, so a new route without those annotations fails CI.

### Structured Error Format

All errors return a unified JSON format:

```json
{
  "code": "AUTH_REQUIRED",
  "message": "Authentication is required for this endpoint",
  "detail": "The request did not include a valid session token or Bearer token",
  "suggestion": "Please login at POST /api/auth/login to obtain a session token"
}
```

`detail` and `suggestion` are **always serialized**; when an error has no
extra context they are `null` rather than absent, so clients can parse the
four-field shape unconditionally (the OpenAPI `ApiError` schema marks both
nullable).

Rate limiting follows the same contract: over-limit `/api/...` requests get
`429 {"code":"RATE_LIMITED", "message":"Rate limit exceeded", "detail":"retry in Ns", ...}`
with a `Retry-After` header (sliding window, 100 requests / 60 s per
client IP by default; `OXO_FLOW_RATE_LIMIT_MAX` and
`OXO_FLOW_RATE_LIMIT_WINDOW_SECS` (capped at 86400) override the budget, and
invalid or zero values warn and fall back to the defaults). The limiter
covers only `/api` paths, including the JSON 404 for unknown `/api/...`
paths: the SPA shell (`/`), `/assets/...`, static files (`/favicon.svg` and
the other SVGs), SPA deep links, and every other non-API route (such as
`/ga4gh/wes/v1/...`) are never counted and never answered with 429 JSON.
Under `--base-path` the prefix is stripped before the check, so prefixed
`/api/...` requests are still limited.

`POST /api/auth/login` adds a dedicated brute-force guard: **10 failed
attempts per 5 minutes per (account, source IP)** trip a lockout that
answers the same structured `429 RATE_LIMITED` (the countdown is in
`detail`; the login handler's error tuple cannot attach a `Retry-After`
header) before any credential check runs. Per-account keying means a
sprayed username cannot lock out other accounts; a successful login
resets the counter; `OXO_FLOW_DISABLE_RATE_LIMIT=1` disables every
limiter — the API limiter, the login brute-force guard, and the dedicated
run-creation limiter (tests/dev only).

Malformed input is answered in the same envelope, never axum's bare-text
rejection: a query string that does not fit the endpoint's parameters gets
`400 INVALID_QUERY`, and a JSON body that does not deserialize against the
endpoint's schema gets `400 INVALID_BODY` — both carry axum's parse message
in `detail` and a pointer to `GET /api/openapi.json` in `suggestion`. A body
that deserializes but fails a handler-level required-field check answers an
endpoint-specific code instead (e.g. `POST /api/runs` without
`toml_content` gets `400 MISSING`). Clients should rely on the four-field
envelope and treat `code` as informative; the endpoint-specific sections
below name the codes each route can return.

Since the typed-body migration every JSON request body parses a typed
schema, including the optional bodies of `POST /api/runs/{id}/pause` and
`POST /api/runs/{id}/resume` (an absent body is still accepted). A value of
the wrong JSON type now answers `400 INVALID_BODY` instead of being
silently treated as absent: shapes that were previously tolerated — a
numeric `from_rule`, a non-string `reason`, a non-array `tags` — are
rejected. Required fields stay optional at the schema layer so a missing
one still answers the endpoint's stable `MISSING` / `MISSING_FIELD` code,
not a generic body error. The one deliberate exception is
`PUT /api/webhook.signature_scheme`: its deserializer stays free-form so a
non-string value (including an explicit `null`, which is not omission)
answers the dedicated `400 INVALID_SIGNATURE_SCHEME`.

#### Database errors

Storage-backed routes split into two answers, with named exceptions:

- **No storage backend initialized** → `503 {"code":"DB_ERROR","message":"Database not available"}`,
  produced by the shared `get_backend()` gate. Run endpoints sit behind the
  router-layer `503 RUNS_REQUIRE_STORAGE_BACKEND` gate instead. Three routes
  deliberately keep serving without storage: `GET /api/audit` answers 200
  with an empty page (no audit rows can exist), `GET`/`PUT /api/quota`
  answer 200 from process-local limits and usage, and `GET /api/health`
  answers 200 with `status: "degraded"`.
- **A storage operation fails** (query, insert, update, delete) →
  `500 {"code":"DB_ERROR","message":"Internal database error"}`, produced by
  the shared `db_err(context)` mapper, which logs the operation context.
  For responses generated by `db_err`/`DB_ERROR`, the underlying driver
  error is never echoed to the client.

Named exceptions to those defaults are deliberate and test-pinned:

- `500 AUDIT_WRITE_FAILED` carries the storage error in `detail` (see
  [Audit durability](#audit-durability) above): the failed write is exactly
  what the caller must diagnose.
- `POST /api/users` maps an insert failure to
  `409 {"code":"DB_ERROR","message":"Failed to create user (duplicate username or invalid role)"}`;
  409 is the documented user-facing contract for a duplicate or invalid
  account.
- A cancel that cannot resolve its persisted cluster row reports the
  generic reason `cluster resolution failed; the remote job could not be
  signalled` in `unresolved_jobs[].reason`; the driver error is logged
  server-side only.
- A local cancel whose persisted PID cannot be read (storage error) is not a
  500: the cancel proceeds and reports `cluster_id: ""` with reason
  `process id lookup failed; the local process could not be signalled` in
  `unresolved_jobs`; the driver error is logged server-side only.
- The run report's checkpoint read is infallible: an unreadable checkpoint
  logs a warning and contributes empty failure data (`failed_rules: []`).

Sign-in session persistence follows the same split: a missing backend answers
`503 DB_ERROR` before any credential check; a failed session/identity write
after a successful authentication answers `500 DB_ERROR` (never a 200 with a
dead token).

Credential lookups follow the same rule: a storage failure resolving an API
key (`X-API-Key` on protected routes, `/api/auth/me`, admin routes), a
session, or an SSE ticket's user role answers `500 DB_ERROR` — never `401`,
`403`, or `{"authenticated": false}`. Only a genuinely unknown or revoked
credential is rejected as unauthenticated; an SSE ticket for a deleted user
stays `401 INVALID_TOKEN`.

When storage cannot say what state a run is in, the server fails safe instead
of guessing: an unknown cancel state aborts a spawn, terminates an
already-spawned process group, and in remote dispatch refuses to launch or
cancels the wrapper — while `finalize_run` proceeds with its compare-and-set
terminal write (a storage error there cannot leave a completed run marked
running forever). A terminal broadcast whose owner row cannot be read is
skipped with an error log rather than emitted without a user (see
[Server-Sent Events](#server-sent-events)). A cancel or pause/resume that
loses its compare-and-set re-reads the row; if that re-read fails it answers
`500 DB_ERROR` instead of fabricating a state, and pause/resume leaves the
process group in its current state (no `SIGCONT`/`SIGSTOP` is sent). Share
landing reads map storage errors to `500 DB_ERROR` — `owner: null` /
`recent_run: null` are reserved for genuinely missing rows.

---

## Starting the Server

```bash
# Mode 1: Personal (default) — SQLite, no auth, localhost
oxo-flow serve

# Mode 2: Team — auth enabled, network-facing
oxo-flow serve --mode team

# Mode 3: HPC — cluster-aware
oxo-flow serve --mode hpc

# Or via the standalone binary:
oxo-flow-web --mode personal -p 3000
```

---

## System & Monitoring

### Health Check
```
GET /api/health
```
Returns status, version, mode, uptime, component health (database, filesystem, scheduler, AI provider), resource usage, and license info.

`components.database` is probed with a **4 s bound**: when the database is unreachable, or the pool cannot hand out a connection within that bound, the endpoint still answers HTTP 200 with `status: "degraded"` and `components.database.status: "error"` — it does not hold a load balancer for the pool's acquire timeout (measured at ~30 s under a partition before the fix). A request that already holds a connection to a black-holed server can still block in TCP retransmission; this endpoint cannot bound that.

In `hpc` mode, `components.scheduler` reports `{"status":"ok"}` when a scheduler backend is detected (the same cached probe `/api/hpc` uses); it is `null` in other modes or when no backend is installed.

`components.ai_key_storage` is `"encrypted"` when `OXO_FLOW_MASTER_KEY` is set, `"plaintext"` otherwise.

`components.ai_provider` is `{"status": "connected", "latency_ms": null}` while a provider is active and `{"status": "disabled", "latency_ms": null}` when AI is off — explicitly pinned with `OXO_FLOW_AI_PROVIDER=disabled`, disabled at runtime, or nothing resolved. The pin outranks every persisted tier: `~/.oxo-flow/ai_config.json`, the platform config file, and DB-persisted settings can supply credentials for any other provider value but cannot resurrect a disabled registry. In that state the AI endpoints answer the structured `AI_NOT_CONFIGURED` error without any outbound request. Configuration updates follow the same rule with one distinction: the runtime-only `POST /api/ai/config` answers `409 AI_DISABLED_BY_ENV` (it has no durable tier, so refusing is the only honest answer), while the persisted `PUT /api/ai/config/server` and `PUT /api/ai/config/user` still save the DB row (200, `applied_to_runtime: false`) — subject to the blank-key contract (a key-requiring provider with no usable stored/request key answers `400 AI_KEY_REQUIRED`) — Settings stays usable and the saved config applies after an unpinned restart — but never reconfigure the pinned runtime. The CLI config file `~/.oxo-flow/ai_config.json` is never written or cleared by any web configuration endpoint or startup tier: web reconfiguration persists only its sampling `temperature` (issue #1785). `POST /api/ai/test` answers `success: false` with `provider: "disabled"` without constructing a provider or opening a connection (see the AI endpoints section below).

`components.engine` reports the engine CLI the server spawns for runs, resolved once at startup by running `<binary> --version`:

```json
{
  "status": "ok",
  "components": {
    "engine": {
      "version": "0.39.0",
      "path": "/usr/local/bin/oxo-flow",
      "version_mismatch": false
    }
  }
}
```

`version_mismatch` is `true` when the engine's major.minor differs from the server's — runs will execute under the engine's semantics, and the server log carries a drift warning with a hint to pin `OXO_FLOW_BIN`. It is a non-optional boolean; when the probe failed (binary missing or unparseable `--version` output), the WHOLE `components.engine` object is `null` (not `version_mismatch`) and the run log header remains the version record.

### System Info
```
GET /api/system
```
Returns OS, architecture, PID, uptime, and version. **Team/hpc modes require authentication** (the endpoint left the anonymous whitelist in the v0.11 hardening).

The response also carries `engine` — the same engine-CLI info as `/api/health`'s `components.engine`.

### Runtime Metrics
```
GET /api/metrics
```
Returns real-time resource metrics: CPU%, memory (used/total/swap), active workflows, CPU count, and `total_requests` — completed HTTP requests handled by the traced application router since process start. Every API route is counted; in a `--base-path` deployment the outer `GET {base}/` SPA shell route is mounted outside the traced router and is not counted. It is NOT a run count — list `/api/runs` for run totals. **Team/hpc modes require authentication.**

### Audit Logs
```
GET /api/audit?days=7&page=1&per_page=50
```
Returns paginated structured audit entries:
```json
{
  "entries": [{ "timestamp", "user", "action", "resource", "result" }],
  "days": 7,
  "page": 1,
  "per_page": 50,
  "total": 128
}
```
`page` defaults to 1 and `per_page` defaults to 50 (max 200). **Team/hpc modes: admin-only** (the trail spans every user's actions; personal mode keeps the localhost trust model).

`user` is the actor's canonical `users.id`, stored verbatim with each row — the same identity sessions and ownership columns carry. That id is a UUID for DB-created/bootstrap accounts and the username itself for env-password-provisioned identities (`user`, `viewer`) and the `default` personal-mode pseudo-user, so a result set legitimately mixes both shapes. Historical rows are never rewritten; resolve a UUID to a human label through `GET /api/users` when one is needed (admin-only). The `result` field is `success`, `failure`, or `pending` (see the write-ahead note below): a `pending` row is a request whose audit intent was written but never finalized — the process died (or storage failed) between the mutation and its outcome write, so it is the audit trail's record of that action.

#### Audit durability

Audited writes are explicitly classified, and the class is part of the
route contract:

- **Required** — security-relevant actions: authentication attempts
  (`POST /api/auth/login`, logout, OAuth), user/role management
  (`POST /api/users`, `DELETE /api/users/{id}`), machine-key changes
  (`POST /api/auth/keys`, `DELETE /api/auth/keys/{id}`), run lifecycle
  control (`POST /api/runs` and `/{cancel,pause,resume,retry,resume-checkpoint,clean,apply-repair}`,
  and the GA4GH WES entry points `POST /ga4gh/wes/v1/runs` and
  `POST /ga4gh/wes/v1/runs/{id}/cancel`, which delegate to the same
  create/cancel handlers),
  pipeline deletion and share grants
  (`DELETE /api/pipelines/{id}`, `POST /api/pipelines/{id}/share`), AI
  provider key changes (`POST /api/ai/config`, `PUT /api/ai/config/server`,
  `PUT /api/ai/config/user`), cluster connection secrets
  (`POST /api/clusters`, `DELETE /api/clusters/{id}`), webhook configuration
  (`PUT /api/webhook`), and license upload (`POST /api/license/upload`).
  If the row cannot be written, the request **fails closed** with
  `500 {code: "AUDIT_WRITE_FAILED"}` carrying the storage error in
  `detail` and a remediation in `suggestion`. Exception: a response that is
  already a server error (5xx) is preserved, so the documented runs-domain
  `503 RUNS_REQUIRE_STORAGE_BACKEND` boundary still reaches the client on a
  deployment with no initialized storage backend.
- **Best-effort** — informational mutations (AI provider calls such as
  translation/explain/interpret/optimize/test, DAG edits, chat,
  pipeline create/update/fork/rollback, template writes, quota and
  event-ticket requests). A failed write is logged as a warning and the
  request answers normally.
- **Not audited** — explicitly read-only computation POSTs that mutate no
  state and carry no security-relevant action: `POST /api/pipelines/{parse,validate,prepare,dag,format,lint,stats}`,
  `POST /api/plugins/validate`,
  `POST /api/data/{analyze,perceive,samplesheet/parse}`,
  and the deterministic run-report renderers
  `POST /api/runs/{id}/report/{ask,visualize}`. The middleware returns
  before the write-ahead intent, so they write neither an `audit_logs` row
  nor a structured `audit` event. Saved-pipeline reads
  `POST /api/pipelines/{diff,export,search}` are **audited** (best-effort):
  they resolve saved pipeline ids and return persisted tenant content.
  `POST /api/data/reference` and `POST /api/data/verify` are audited
  (best-effort) as well, because they probe the host reference filesystem or
  spawn the `verify-data` subprocess over user files. AI provider calls
  (`/api/ai/*`, `/api/chat/*`), SSE ticket minting
  (`/api/events/ticket`), file uploads and DAG edit commands stay audited:
  they send workflow content to an external (possibly billable) provider,
  issue a credential, or persist real state.

**Write-ahead ordering.** The audit row is
committed **before** the handler mutates state, then finalized with the
observed outcome **after**: for every audited state-changing request the
middleware first durably inserts the audit row with `result = "pending"`,
runs the handler, and finally updates that same row to `success` or
`failure`. A crash or storage failure between the mutation and its outcome
write therefore leaves a durable `pending` row rather than no row — the
trail is never shorter than the set of committed mutations. The synthetic
`users` seed and the audit row commit in one transaction, so the seed cannot
survive without its row either. If the write-ahead insert itself cannot be
persisted the request degrades to the earlier ordering (the handler runs,
then the row is written) — a storage outage that blocks the header write is
the same outage the handler's own mutation hits, and the fail-closed /
5xx-preservation contract below is unchanged. A `pending` row is never
rewritten by any sweeper or recovery finalizer — by design it stays exactly
what it is: the durable record that the request died mid-flight and its
outcome is unknown. Reconcile such rows by inspecting the affected resource,
not by assuming either outcome.

A REQUIRED-audit failure still does **not** roll the action back: the pipeline
may already be deleted, the run retry may already have spawned, the key
revocation may already be applied, the account may already exist. The
`500 AUDIT_WRITE_FAILED` body says the action "may already have been applied"
and its `suggestion` tells the caller to verify the affected resource
(list/inspect it) before retrying, because a blind retry can duplicate the
effect (e.g. a second forked/deleted resource or a second run). Per-route
implication: every REQUIRED route listed above can answer this 500 **after**
applying its change; treat the 500 as "state unknown", not as "nothing
happened".

Both classes share one writer (the storage backend's `record_audit_log`)
behind the named `audit_required` / `audit_best_effort` helpers; no handler
writes the table directly. The middleware emits a structured `audit` event
for every audited mutation it handles, including when the database insert
fails, so machine consumers still see the attempt.

Successful sign-ins are the one handler-owned REQUIRED row: the middleware sees only the pre-auth request and would
misattribute the row to the `default` pseudo-user, so `POST /api/auth/login`
records its own canonical `users.id` row. That write is REQUIRED, so a
successful login on broken storage answers the same
`500 AUDIT_WRITE_FAILED` instead of the computed 200 — and the ordering
honesty applies here too: the session is persisted **before** the audit
write, so the `500` means a session token may already have been minted for
the account even though the sign-in response failed. Verify the session
state before retrying. Failed login attempts stay REQUIRED rows written by
the middleware. The license-upload metadata row stays best-effort: the
middleware already writes the REQUIRED row for `POST /api/license/upload`.

#### Audit chain export & verification

Every audit write (the write-ahead `pending` intent, the terminal finalize,
and the legacy post-handler row) also appends an immutable event to an
append-only, SHA-256 hash chain in the **same transaction** as the
`audit_logs` write. The chain lives in `audit_chain` (one row per event) plus
a one-row `audit_chain_head` cursor (`seq`, `hash`); an empty chain carries
`seq = 0` and the genesis hash of 64 hexadecimal zeros. Appends are
serialized — SQLite inside `BEGIN IMMEDIATE`, PostgreSQL behind a
`SELECT … FOR UPDATE` on the head row — so the sequence is gapless and
monotonic under concurrent writers. This is true by construction (the lock is
the serialization point). The measured PostgreSQL evidence is one host: two instances (including
separate network namespaces) produced byte-identical 40/70-event exports, and
an asymmetric partition plus a `SIGKILL` crash both left a verifiable chain
([campaign](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/postgres-two-instance-2026-11-26.md)).
Separate physical hosts, production-scale concurrency, media corruption, and
cross-host clock skew remain unmeasured. The
`(audit_id, phase)` unique index makes a retried finalize idempotent; the
first terminal outcome wins and a conflicting later outcome appends nothing.

The mutable `audit_logs` row remains the listing/UI surface. The chain is
immutable and carries the full canonical record of each event, so deleting or
mutating a log row after the fact is a finding rather than silent loss.

```
GET /api/audit/chain/export
```

**Admin-only** (personal mode keeps the localhost trust model). Returns the
canonical, deterministic `oxo-flow.audit-chain/v1` document:

```json
{
  "version": "oxo-flow.audit-chain/v1",
  "head": { "seq": 128, "hash": "…" },
  "events": [
    {
      "seq": 1,
      "audit_id": "5b7d0c81-…",
      "phase": "pending",
      "user_id": "user",
      "action": "POST /api/runs",
      "target": "/api/runs",
      "result": "pending",
      "metadata": null,
      "timestamp": "2026-11-25T10:00:00.000000Z",
      "prev_hash": "0000…0000",
      "hash": "…"
    }
  ],
  "audit_logs": [
    {
      "id": "5b7d0c81-…",
      "user_id": "user",
      "action": "POST /api/runs",
      "target": "/api/runs",
      "result": "success",
      "metadata": { "status": 200 },
      "timestamp": "2026-11-25T10:00:00.000000Z"
    }
  ]
}
```

`events` are ordered by `seq`; `audit_logs` is the full snapshot ordered by
id. Object keys are serialized sorted and metadata is canonical JSON, so two
exports of one database state are byte-identical. For a given event,
`hash = sha256(canonical_event)` where the canonical event is the sorted-key
JSON object of its fields plus the format tag (metadata normalized, `hash`
excluded); `prev_hash` is the predecessor's `hash`.

```
GET /api/audit/chain/verify
```

**Admin-only.** Reads the stored chain and audit rows in one snapshot
transaction — consistent with respect to chain appends; on PostgreSQL READ
COMMITTED a concurrent account-deletion cascade can land between the plain
`SELECT`s and surface a transient `MISSING_LOG_ROW` for an untampered chain
(see the architecture note) — and returns `{ok, events, head, findings}`.
Tampering is a **200** answer with `ok: false`, never an HTTP error, with one
documented exception: a structurally broken chain such as a missing/deleted
`audit_chain_head` row cannot be represented, so both endpoints answer
`500 DB_ERROR` (fail-closed; every audited write also fails).

Example tampering response:

```json
{
  "ok": false,
  "events": 128,
  "head": { "seq": 128, "hash": "…" },
  "findings": [
    { "code": "MISSING_LOG_ROW", "seq": 96, "message": "audit_logs row '…' is missing (deleted after chaining)" }
  ]
}
```

Finding codes: `SEQ_MISMATCH`, `PREV_HASH_MISMATCH`, `HASH_MISMATCH`,
`DUPLICATE_PHASE`, `INVALID_PHASE`, `CONFLICTING_TERMINAL`,
`HEAD_MISMATCH`, `GENESIS_MISMATCH`, `MISSING_LOG_ROW`, `LOG_MISMATCH`,
`UNCHAINED_LOG_ROW`, `DUPLICATE_LOG_ID`. Both endpoints answer
`503 {code: "DB_ERROR"}` when no storage backend is initialized. The offline
verifier cannot express a missing head: an export without a `head` field is
malformed input (`AUDIT_EXPORT_INVALID`, exit 4).

The same export verifies **offline** with
`oxo-flow audit verify <export.json>` (exit 0 valid, 2 invalid/tampered,
4 malformed with the named error `AUDIT_EXPORT_INVALID`) — see the
[`audit` command reference](../commands/audit.md).

The chain is local integrity, not a signature: an actor who can rewrite every
event and the head consistently passes both verifiers. Holding a previously
exported document is what makes a later wholesale rewrite visible. No
external notarization, legal compliance, or confidentiality is claimed.
Audit rows cascade-delete with their user account while chain events persist,
so such a deletion surfaces as `MISSING_LOG_ROW` (review it against the
account-deletion record).

### Server-Sent Events
```
GET /api/events
Accept: text/event-stream
```
SSE stream for real-time workflow execution events: terminal events
(`run_completed`, `run_failed`, `run_cancelled`) plus per-rule events
(`rule_started`, `rule_completed`, `rule_failed`, `rule_skipped` — parsed
live from the engine's execution log). Keepalive is axum's 15-second
comment ping; if the client falls behind the broadcast buffer, the stream
carries a synthetic `{"type":"lagged","data":{"missed":N}}` event —
refetch run state when you see it.

**Team/hpc modes require a one-time `?ticket=`** minted at
`POST /api/events/ticket` under normal bearer auth (EventSource cannot set
an Authorization header; the ticket is single-use, expires in 30 s, and
replaces the session token that used to travel — and leak — in the URL).
`POST /api/events/ticket` responds
`{"ticket": "...", "expires_in_secs": 30}`. The stream is filtered to the
subscriber's own runs — admins see everything. Events carry a `user` field
(the owning user id, or `null` for system-wide events). Run-scoped events
are delivered only to the owning user: if the server cannot resolve a run's
owner when it finalizes (a storage error on the `runs` row, or a row that no
longer exists), it logs an error and skips the broadcast rather than
emitting a userless (system-wide) event — a failed owner lookup never widens
visibility to every subscriber. The `run_started`
event's `data.username` field predates the canonical user model and also
carries the canonical user id (kept for wire compatibility — read the
envelope `user` field instead).

`run_completed` carries a `summary` field: the CLI's invalidation summary
extracted from the execution log — config changes, edited rule definitions,
and input-set changes that invalidated checkpoint records this run
(`null` when the run had no invalidation activity).

The stream ends when the server shuts down (SIGTERM/Ctrl+C): the response
is closed as part of the graceful drain, so an `EventSource` sees its
`error`/close at shutdown rather than a hung connection. Clients
should reconnect with backoff after an unexpected close.

---

## Authentication & Authorization

### Login
```
POST /api/auth/login
Content-Type: application/json

{"username": "admin", "password": "admin"}
```
Returns session token, username, and role.

> **Credentials are environment-driven, not hardcoded.** The example above
> only works when `OXO_FLOW_DEV_MODE=1` (accepts `password == username`) or
> when matching env passwords are set: `OXO_FLOW_ADMIN_PASSWORD`,
> `OXO_FLOW_USER_PASSWORD`, and `OXO_FLOW_VIEWER_PASSWORD` define the
> admin/user/viewer accounts. Without one of these the login returns 401 —
> set the env vars when launching `oxo-flow serve` (see
> [Web System Architecture](web-system-architecture.md)).
>
> **Identity is pinned server-side:** the shared user/viewer
> passwords never mint or adopt the `admin` identity (or any existing
> API-created account) — `admin` signs in only with
> `OXO_FLOW_ADMIN_PASSWORD`, and a username that belongs to a managed
> account requires that account's own password. OAuth identities are
> namespaced (`<provider>:<name>`) and can never collide with local
> usernames. Sessions store the canonical `users.id` resolved at login;
> role lookups match by id only and a session whose user row is gone
> (deleted user, stale pre-upgrade session) is rejected with 401.
>
> **Session lifetime is operator-tunable:** every minted session
> (login and OAuth callback) expires after `OXO_FLOW_SESSION_TTL_HOURS`
> hours — default `24`, minimum `1`, cap `8760` (one year). Unset keeps
> the historical 24-hour TTL; an unparseable or out-of-range value warns
> and falls back to the default. Existing sessions keep their minted
> expiry — the variable is read at session creation only.

### Check Session
```
GET /api/auth/me
Authorization: Bearer <token>
```
Returns `{"authenticated": true, "username": "admin", "role": "admin"}` or `{"authenticated": false}`.
A storage failure looking up the `X-API-Key` or the session answers
`500 DB_ERROR` — `{"authenticated": false}` is reserved for a genuinely
unknown or expired credential (and for a server with no storage backend).

### Sign Out
```
POST /api/auth/logout
Authorization: Bearer <token>
```
Revokes the presented session server-side — the token stops
authenticating immediately instead of living out its configured TTL. The
client should drop its local copy (`logged_out: true` on success).
Revocation is **fail-closed**: if the session row cannot be
deleted the endpoint answers `500 DB_ERROR` rather than `logged_out: true`,
so a client is never told a still-live token is dead. A token that was
already absent (e.g. a repeated logout) is the benign case and still
succeeds.
Deleting a user (`DELETE /api/users/{id}`) cascades: the deleted user's
sessions and API keys are removed with the account.

### License Status
```
GET /api/license
```
Returns license type, validity, commercial use flag, and contact info.

### Upload License
```
POST /api/license/upload
```
Admin-only outside personal mode; the payload is bounded (64 KiB). The
raw blob is **not** stored — only its size and SHA-256 land in the audit
trail (the endpoint does not yet activate licenses — no license format or
verification machinery exists yet; `GET /api/license` reports the built-in
academic license regardless of any upload).

### Users (admin)
```
GET    /api/users          # List users (admin only)
POST   /api/users          # Create user
DELETE /api/users/{id}     # Delete user
```

---

## Pipeline Lifecycle (v0.8 `/api/pipelines/*`)

> The pre-v0.8 `/api/workflows/*` endpoints no longer exist in the source — the running server exposes only the `/api/pipelines/*` API below.

### Parse
```
POST /api/pipelines/parse
Content-Type: application/json

{"toml_content": "<workflow TOML>", "format_version": "1.0"}
```
Returns structured pipeline: `pipeline_id`, `name`, `version`, `rules` (with summaries), `dag` (nodes + edges), `stats`. Pure function, zero side effects.

### Validate
```
POST /api/pipelines/validate
Content-Type: application/json

{"toml_content": "<TOML>", "base_dir": "inputs"}
```
The endpoint reads `toml_content` (required) and `base_dir`; a `pipeline_id`
is not resolved here — send the stored TOML itself. `base_dir` (optional,
for missing-input, relative input-existence diagnostics, and symlink-output
checks) must be a workspace-relative path: empty, `.`/`./`, trailing `/`,
absolute paths, `..` components, and NUL bytes are rejected with
`400 INVALID_BASE_DIR` (the directory need not exist); it resolves inside the
acting user's workspace, sandboxed to the tenant root: any symlink component
under `workspace/users/<user>/` (even a target that stays inside the root)
or a canonical target outside the root is refused, while a non-existent
relative path stays accepted. When supplied, `base_dir` is installed on the parsed
workflow before format validation (issue #1671), so W020 input-existence
diagnostics, this endpoint's `missing_inputs` list, and `W046` symlink-output
inspection all resolve relative to it. Without `base_dir`, `missing_inputs`
and `W046` perform no filesystem probe (every unresolved concrete input is
listed in `missing_inputs`), while the shared validator's W020 falls back to
the server process working directory. `missing_inputs` uses the same core
classification as CLI `validate --json` (issue #1677): optional rules,
zero-fan-out scatter rules, valid plain globs, produced inputs, and bound
wildcard instances follow the CLI semantics, so the two surfaces agree for
the same effective base directory.

Returns the CLI-shaped validation envelope (issue #81). In this example a
rule declares `input = ["reads.fastq"]` and the request sets
`base_dir: "inputs"`:

```json
{
  "valid": true,
  "errors": [
    {
      "code": "W020",
      "message": "input file 'reads.fastq' does not exist",
      "rule": "align",
      "suggestion": "verify the file path relative to the workflow directory or ensure it is generated upstream"
    }
  ],
  "rules": 2,
  "dependencies": 1,
  "missing_inputs": ["reads.fastq"],
  "warnings": [
    {
      "code": "W001",
      "message": "workflow has no description",
      "rule": null,
      "suggestion": "add description = \"...\" to the [workflow] section"
    },
    {
      "code": "W046",
      "message": "declared output 'refs/reference.fa' of rule 'stage_ref' is a symlink with absolute target '/data/genome/ref.fa' — ...",
      "rule": "stage_ref",
      "suggestion": "replace the symlink output with a regular file (copy or reflink the target); ..."
    }
  ]
}
```

- `valid` — `true` when no error-severity diagnostic was reported.
- `errors` — `ValidationError` array from the shared format-validation pass: blocking `E*` diagnostics, and also the warning-severity diagnostics that pass emits (for example absolute-path `W017`/`W018` and missing-input `W020`). W020 comes from the shared validator rather than this endpoint's `missing_inputs` pass, so the same path can appear in both; it follows the request `base_dir` when supplied (issue #1671) and falls back to the server working directory otherwise. A warning-severity entry does not make `valid` false. TOML syntax failures answer `valid: false` with a single `PARSE_ERROR` entry and its 1-based `line`.
- `rules` — count of declared `[[rules]]`.
- `dependencies` — sum of declared `depends_on` entries across rules.
- `missing_inputs` — `{config.*}`-expanded declared input strings that no rule produces and that were not found relative to `base_dir`; values are not prefixed with `base_dir`. The classification is shared with CLI `validate --json` (issue #1677):
`when`-gated-off rules, zero-fan-out scatter rules, and optional rules are
skipped; syntactically valid shell-glob inputs are skipped while malformed
globs stay listed; a wildcard template is listed only when no declared
sample domain could ever bind it, and with a declared domain the concrete
instances are materialized through the same expansion/readiness pass
dry-run uses; producer matching uses the shared expanded producer sets;
entries are deduplicated in first-occurrence order — see
[validate](../commands/validate.md).
- `warnings` — non-blocking `ValidationError` entries from the shared lint pass (`W*` best-practice findings such as `W001`), plus `W046` symlink-output warnings from this endpoint's inspection relative to `base_dir` when supplied (an existing declared output that is an absolute or `..` symlink). Warnings never affect `valid`.

Each `ValidationError` serializes `code`, `message`, `rule` (`string | null`),
and `suggestion` (`string | null`), plus two optional fields omitted when
absent: `coercion_rule` (synthesized conversion command for a fixable
BioTypes violation, issue #1322) and `line` (1-based TOML line, set only on
`PARSE_ERROR`).

### Prepare
```
POST /api/pipelines/prepare
Content-Type: application/json

{"toml_content": "<TOML>", "resolve_wildcards": true, "apply_defaults": true}
```
Expands wildcards, resolves environments. Returns `pipeline_id` (a generated UUID identifying the prepared plan; not persisted), `expanded_rules_count`, `wildcard_combinations`, `environment_setup_cmds`.

### Build DAG
```
POST /api/pipelines/dag
Content-Type: application/json

{"toml_content": "<TOML>"}
```
Returns `{ nodes, edges, parallel_groups, critical_path, metrics }` as structured JSON.
The endpoint reads the inline `toml_content`; a `pipeline_id` is not
resolved here (unlike `POST /api/ai/optimize`, `diff`, and `export`).

### Format
```
POST /api/pipelines/format
Content-Type: application/json

{"toml_content": "<TOML>"}
```
Returns canonical TOML formatting.

### Lint
```
POST /api/pipelines/lint
Content-Type: application/json

{"toml_content": "<TOML>"}
```
Returns the same `ValidateResponse` envelope as Validate with `valid: true`,
empty `errors`, and lint-level findings (e.g. missing description) in
`warnings`; `rules` and `dependencies` are `0` and `missing_inputs` is empty.

### Stats
```
POST /api/pipelines/stats
Content-Type: application/json

{"toml_content": "<TOML>"}
```
Returns aggregate pipeline statistics.

### Diff
```
POST /api/pipelines/diff
Content-Type: application/json

{"toml_a": "<TOML A>", "toml_b": "<TOML B>"}
```
Returns structured diffs: `{ diffs: [{ path, category, description, severity }] }`.

### Export
```
POST /api/pipelines/export
Content-Type: application/json

{"toml_content": "<TOML>", "format": "docker|singularity"}
```
Generates Dockerfile or Singularity definition. `format` must be `docker` or `singularity` (omitted defaults to `docker`); any other value answers `400 INVALID_FORMAT` — never a silent Dockerfile fallback.

### List / Save / Get / Update / Delete
```
GET    /api/pipelines              # List pipelines (most recent first, up to 100)
POST   /api/pipelines              # Save new pipeline
GET    /api/pipelines/{id}         # Get pipeline with TOML content
PUT    /api/pipelines/{id}         # Update pipeline
DELETE /api/pipelines/{id}         # Delete pipeline
POST   /api/pipelines/search       # Search by name, tags, content
```

#### Visibility policy

Every list, read, and write route evaluates ONE exported predicate —
`domains::workflow::visibility::can_read_pipeline` (re-exported at the
workflow domain root) — for reads, plus `can_write_pipeline` for mutations.
The policy is explicit and tested:

- **Owner:** a pipeline is always visible to its `user_id` owner.
- **Shared ("template"):** `visibility = "workspace"` makes a pipeline
  visible to every signed-in user. Personal mode has a single `default`
  pseudo-user, so there every pipeline is simply "own".
- **Other tenants:** another tenant's `private` or `link` pipeline is
  invisible. `link` is NOT a read grant — it exists so the owner can mint a
  share token, and the token (not this predicate) authorizes
  `GET /api/share/{token}` and `POST /api/pipelines/import`.
- **Admin override:** admins see every tenant's pipelines (and, as before,
  may modify them). This is the documented audit/administration exception.
- **Deleted:** deletion is a hard delete (the row is removed in both
  storage backends); a deleted pipeline is invisible to everyone — admins
  included — and every read answers `404`.
- **Unknown visibility values** fail closed as private.

List and search routes FILTER with the predicate; read/write routes answer
`404` — never `403` — when it returns false, so the existence of another
tenant's pipeline cannot be probed. Covered paths: `GET
/api/pipelines`, `POST /api/pipelines/search`, `GET`/`PUT`/`DELETE
/api/pipelines/{id}`, both revision routes, rollback, fork, share, `POST
/api/runs` with a `pipeline_id`, `POST /api/ai/optimize` with a
`pipeline_id`, and `POST /api/pipelines/diff`/`export` when they resolve
saved ids. Every read/write path above that answers 404 uses the same body —
`{"code": "NOT_FOUND", "message": "Pipeline {id} not found", ...}` — built by
one shared loader; run admission keeps its documented `PIPELINE_NOT_FOUND`
code but the same message.

Deliberate exemptions: the share landing and import routes authorize via
the share token; the `/api/templates` library is a global shared resource
whose rows carry no per-tenant visibility column (writes stay
owner/admin-gated); and the DAG edit endpoints operate on caller-supplied
TOML only, never on a stored pipeline.

The pipeline's `version` is always derived from the stored TOML's
`[workflow] version` key — the TOML is the source of truth.
An explicit `version` field on POST/PUT is ignored (never stored), so a
save whose content carries `version = "1.2.3"` reports `1.2.3` on the
next GET, and updating content without touching `[workflow] version`
bumps the reported version to match. This mirrors the CLI, where the
file on disk defines the version.

#### Optimistic concurrency (`ETag` / `If-Match`)

Every pipeline row carries a monotonic stored `revision`: it starts at `1`
on create and increments by exactly one on every successful write (PUT or
rollback). It is deliberately separate from the TOML `version` — a content
edit that leaves `[workflow] version` untouched still advances the token,
because the token detects writes, not semantic releases. It is not a JSON
body field; it travels as a strong HTTP validator so the response contract
stays backward compatible:

- `GET /api/pipelines/{id}`, `POST /api/pipelines` (create),
  `PUT /api/pipelines/{id}`, and `POST /api/pipelines/{id}/rollback`
  answer with `ETag: "<revision>"` (e.g. `ETag: "7"`).
- To make a write conditional, echo that value in `If-Match`:

```
PUT /api/pipelines/{id}
If-Match: "7"
Content-Type: application/json

{"toml_content": "<TOML>"}
```

The compare-and-swap is atomic in the storage backend — a single
`UPDATE ... WHERE id = ? AND revision = ?` guarded by the rows-affected
count, implemented in both the SQLite and PostgreSQL `StorageBackend` — not
a read-then-write race. A stale validator changes nothing and answers:

```
HTTP/1.1 409 Conflict

{"code": "PIPELINE_VERSION_CONFLICT",
 "message": "Pipeline <id> was modified by another writer",
 "detail": "expected revision 7 but the stored revision is 9",
 "suggestion": "Re-read GET /api/pipelines/<id> for its current ETag and retry with If-Match: \"9\"."}
```

A successful PUT answers `200` with the body and the NEW `ETag`. Omitting
`If-Match` keeps the historical unconditional update for backward
compatibility (the stored revision still advances, so a later conditional
writer can detect the intervening write); clients that care about lost
updates SHOULD always send it. `POST /api/pipelines/{id}/rollback` shares
the same contract. A malformed validator — non-integer, zero, negative, a
weak `W/"7"` form, a multi-token list, or `*` — is rejected with
`400 INVALID_IF_MATCH` rather than silently ignored.

The web editor is a conditional writer: it records the `ETag` returned by `GET /api/pipelines/{id}`, `POST /api/pipelines`, and `PUT /api/pipelines/{id}`, sends it as `If-Match` on every update, and replaces the stored validator with the new `ETag` from each successful response (an editor opened without a saved pipeline omits the header). A `409 PIPELINE_VERSION_CONFLICT` surfaces the server message and suggestion in the editor and offers a **Reload latest** action that re-reads the pipeline and its current `ETag`, so the next save is conditional on the new head instead of overwriting the concurrent edit.

---

## Execution & Runs

### Create Run

> **Database Backends**: run-record persistence and lifecycle routing use
> the unified `StorageBackend`, with SQLite and feature-gated PostgreSQL
> implementations. CI smoke-verifies schema bootstrap and core CRUD against a
> live PostgreSQL container; a 2026-11-05 historical run also passed a full
> contract round-trip and 554 web tests (not current CI evidence). The
> [2026-11-26 campaign](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/postgres-two-instance-2026-11-26.md)
> measured two instances, partitions, connection exhaustion, clean/crash
> restarts, and per-user quota on one host; separate physical hosts,
> production scale, per-query timeouts, and media corruption remain
> unvalidated. The runs gate is
> backend-agnostic: if no storage backend is initialized at all, these
> endpoints return
> `503 {"code": "RUNS_REQUIRE_STORAGE_BACKEND", "message", "detail", "suggestion"}`.
> Team/HPC execution must not be exposed to untrusted workflow authors
> without the tenant boundary below. The per-run execution boundary hardens
> the web spawn path along four axes: the child environment is allowlisted, so
> server secrets (`DATABASE_URL`, `OXO_FLOW_MASTER_KEY`, provider/MCP
> credentials) never reach a tenant-authored rule shell; operator-wide
> `RLIMIT_CPU`/`RLIMIT_NPROC` ceilings join the existing `RLIMIT_DATA` on
> Linux; the opt-in `OXO_FLOW_WEB_SANDBOX=landlock` mode installs a
> kernel Landlock ruleset so the spawned tree can only reach the run's own
> workdir and an explicit grant set (other tenants' workspaces, the server
> database, the operator's `$HOME`, `/proc`, and `/etc` are denied by the
> kernel; TCP bind/connect is denied on kernel 6.7+); the opt-in
> `OXO_FLOW_WEB_ISOLATION=userns` mode runs the CLI in a
> per-run user + PID namespace (root inside, the server uid outside; a
> private `/proc`; the run cannot see or signal host or sibling-tenant
> processes — host-side signals still reach it, which is exactly how cancel
> works); and the opt-in `OXO_FLOW_WEB_ISOLATION=cgroupv2-uid` prototype
> composes a per-run cgroup, a per-run dedicated uid from a reserved pool,
> and workdir/tmpdir confinement, so a tenant's memory spike is charged
> and OOM-killed inside its own cgroup and another tenant's workdir is
> unreachable (root server required — see the composition section). The
> enforcement
> is **opt-in and Linux-only** — with every mode off, a workflow that guesses
> another tenant's absolute path can still read (and write) it, and the
> residual matrix in [Tenant isolation and the run
> sandbox](#tenant-isolation-and-the-run-sandbox) says exactly what remains
> unenforced. Treat the boundary as real but conditional, not complete.

```
POST /api/runs
Content-Type: application/json

{"toml_content": "<workflow TOML>", "max_jobs": 4, "dry_run": false, "keep_going": false, "pipeline_id": "<uuid>", "cluster_id": "<cluster-id>", "samples": ["S1", "S2"], "targets": ["rule_name"], "include_files": {"envs/clinical/pixi.toml": "[env] ..."}, "config_overrides": ["min_quality=30"], "allow_protected_drift": false}
```
`toml_content` is the workflow source (required — the run is created from
it, not from a saved pipeline); `max_jobs`, `dry_run`, `keep_going`,
`pipeline_id`, `cluster_id`, `samples`, `targets`, `include_files`,
`config_overrides`, and `allow_protected_drift` are top-level fields
(not nested under a `config` object). Outside `personal` mode, the `viewer`
role is read-only on persistent workflow and run resources (`403 ACCESS_DENIED`
on run mutations, pipeline and template CRUD including rollback,
fork/share/import, multipart file uploads, and billable AI/chat endpoints;
viewers may still manage their own API keys, SSE tickets, and personal AI
preferences via `PUT /api/ai/config/user`), and a `pipeline_id` must be readable
by the acting user. This flat shape is the typed
`CreateRunRequest` schema — the OpenAPI spec declares it as the endpoint's
`requestBody`, and the handler parses exactly that type, so the spec, the
server, and the TypeScript client stay in lockstep. Returns
`{ run_id, status: "queued", estimated_resources, execution_plan }`.

`execution_plan` and `estimated_resources` are derived from the **resolved**
workflow, not from `toml_content` alone: when `include_files` are supplied, the
sources are written beside `workflow.oxoflow` and loaded through the same
`from_file` path the executor uses before the plan is built, so rules
contributed by an `[[include]]` — and a rule-level `extends` whose base lives in
one — appear in the reported plan and resource estimate. Without staged
sources the single-file parse is used, exactly as before. A BioType violation
contributed by a staged include keeps the stable
`400 TYPE_CONTRACT_VIOLATION` code.

Admission also runs the CLI's plan-time [E005](glossary.md#diagnostic-codes) undefined-config gate: a rule that references an undefined
`{config.<key>}` — in its command, `script`, input/output/log paths,
`output_pattern`, `benchmark`, a hook, a `when` condition, or an environment
spec field (inline `environment`, `[env_groups.<name>]`, `[defaults]
environment`; issue #1718) — is rejected
before any run row is written, with the same
`400 {"code":"RUN_ERROR","message":"workflow references undefined config variables …"}`
the CLI `run`/`dry-run` preflight produces. The gate evaluates the
**resolved** config (includes merged) **after** `config_overrides` are
applied, so a key supplied through `config_overrides` (or declared in
`[config]`, or defaulted by a module) satisfies the reference and the run is
admitted — parity with the spawned CLI, which would otherwise refuse the run
after the web had already persisted it. Like every other admission gate it
fails closed: no ghost `queued` row and no orphan `runs/<uuid>/` directory
(see the fail-closed note below). The same gate rejects invalid `when`
conditions (E018 bare identifier, W030 malformed `regex_extract(...)`, W048
malformed `json_value(...)`) with
the `workflow has invalid when conditions — fix before running …` header;
a non-numeric `len(config.<key>)` comparison (W029) is lint-only and never
blocks admission.

The same admission pass applies the CLI's plan-time **E024** gate: an engine-reserved placeholder the rule cannot bind on its surface
is rejected with
`400 {"code":"RUN_ERROR","message":"workflow references engine-reserved placeholders with no binding …"}`
before any run row is written. The predicate is the SAME core detector the
CLI `run`/`dry-run` preflight uses (`oxo_flow_core::format::reserved_placeholder_findings`),
evaluated on the resolved config exactly as the CLI evaluates it. The
diagnosed classes are `{log}`/`{log[0]}` without `log =` (every `{log[N]}`
with N > 0 is rejected even when `log =` is declared), `{memory}` without a
memory declaration, `{chunks}` outside a transform combine shell, and a
`{values.<name>}` reference no source can supply (no declared `[[values]]`
table, pair/group metadata column or `sample`/`group`, `input_groups` key,
or discovered `output_pattern` wildcard on a real consumer; a scatter
variable binds only its bare form, and `envvars`/string-parameter/
`benchmark` surfaces never receive the namespaced expansion — the
unambiguous namespaced form; a bare `{name}` with no declared table stays
literal because it may be a legitimate shell brace program). The
scanned surfaces are the ones the execution-time gate reaches: shell /
script path / lifecycle hooks / `log` / `benchmark`, a transform map shell
and combine shell, an input pattern only when a map-routed command
interpolates it (`{input}`, `{input[i]}`, `{input.key}`), a string
parameter only when a rendered command uses `{params.<key>}`, every
`envvars` value, and every output path. A reserved-looking name that the
fan-out actually binds (`scatter = { variable = "log", … }`, a
`[[sample_groups]]` metadata column named `log`, a `[[values]]` table) is
not flagged — the per-instance bindings recorded by expansion are part of
the model, and the exemption holds only when EVERY combo the rule fans out
over binds it (a column declared on just some `[[sample_groups]]`/`[[pairs]]`
entries is not exempt). The documented `[engine] strict_placeholders = false` escape
hatch is honored exactly as the CLI honors it (the workflow is admitted and
the spawned CLI executes with the literal tokens). The exception is a bare
`{log}`/`{memory}`/`{chunks}`/`{threads}`/`{effective_threads}`/`{effective_memory_mb}`/`{input}`/`{output}`
in an output path: the output-path gate is unconditional, so admission
rejects those even with the escape hatch and the run never starts. See
[`validate`](../commands/validate.md) for the diagnostic's full scope.

Admission also evaluates the workflow's **metadata contract**
(`[workflow.metadata_schema]` plus the `metadata_file` table, issue #1368) with
the SAME core evaluator the CLI `validate` / `dry-run` / `run` preflight uses,
on the same resolved, override-applied config, as-authored (admission has no
`--samples` filter — exactly the evaluation point the CLI preflight documents).
Error findings refuse the run with
`400 {"code":"RUN_ERROR","message":"metadata contract failed: N errors …"}`
BEFORE any run row, quota reservation, or workdir exists — the fail-before-row
principle the E005/E024/BioType gates already follow, so a bad sheet no longer
consumes quota and fails only inside the spawned CLI. `detail` carries every
finding, one per line
(`error [META-003] row 2 column 'sample' id 'S1': …`), in the evaluator's
canonical `(code, row, column, id)` sort — the same tuples, in the same order,
`validate --json` reports in its `metadata` array — and `suggestion` names the
`[workflow.metadata_schema]` escape hatch. Warning findings (`coverage = "warn"`,
or a schema-less table, which can only warn) are logged and the run proceeds,
like the CLI. The contract is judged over the sheet staged BESIDE the workflow:
pass the table through `include_files` (keyed by the declared `metadata_file`
path) so admission can read it. An unstaged or unreadable table never reaches
the contract gate: the resolved-workflow load fails closed with
`400 RUN_ERROR` naming the file before anything is persisted — admission never
guesses about a table it cannot read. Admission computes and stores no
`metadata_digest` of its own; the engine records the canonical digest per run in
the checkpoint (`provenance verify` reports it). A workflow without any
metadata evaluates to an empty verdict — the gate is a no-op for it, with no new
I/O and no new error path.

The effective workflow (includes merged, `extends` resolved) is also persisted
in the run's working directory as `.oxo-flow/resolved-workflow.oxoflow`.
Retry, checkpoint resume (quota budgeting), `/dag-status`, `/status`,
`/instances`, and `/protected-drift` load that snapshot — falling back to the
host document for single-document runs — so a staged-include run reports,
budgets, and re-executes the same plan the CLI executed. The host TOML stays in
`pipeline_snapshot` for display. The snapshot is serialized before
`apply_defaults` runs, so `{config.*}` placeholders in environment specs
(`[env_groups]`, `[defaults] environment`, inline `environment`) stay
unexpanded and config values — including `[config]` entries declared
`sensitive = true` — are never baked into persisted artifacts; the spawned CLI
resolves them against the same config. The snapshot also omits the
engine-computed `config.paired_pairs_list` and `config.paired_pairs_count`
keys — declaring them in `[config]` is rejected at load (see
[`[config]`](workflow-format.md#config-configuration-variables)) — and reload
re-derives both from the serialized `[[pairs]]`.

Run creation pays the dedicated #213 spawn budget: `OXO_FLOW_RUNS_RATE_LIMIT`
run-creation attempts per minute **per acting identity** (default 5; `0`
disables the limiter). The budget is keyed by the authenticated `users.id`
(the `default` pseudo-user in personal mode), independent of the per-IP
request limiter above. Over budget, the attempt is rejected before any
workflow parsing or process spawn with
`429 {"code": "RUN_RATE_LIMITED", "message": "… retry in Ns", "detail": "Allowance: N runs per minute …"}`;
like every `ApiResult` error it carries no `Retry-After` header — the
countdown lives in `message`. The sliding window refills once the oldest
counted attempt is older than 60 seconds. Retries and checkpoint resumes pay
the same budget (see [Smart Retry](#smart-retry)).

Before spawning the executor the run stages the acting user's uploaded
files (`POST /api/files` → `workspace/users/<user>/inputs/`) into the run's
working directory, so `metadata_file` and relative input paths resolve the
same way they do on the CLI. Files already present in the workdir are never
overwritten.

Run creation fails **closed** before the executor is spawned.
A create whose pre-spawn staging cannot complete answers
non-2xx instead of starting a run with missing sources, and compensates so
no ghost `queued` row survives:

- A failure to materialize the workflow source, any `include_files`
  entry beside `workflow.oxoflow`, or the effective resolved-workflow
  snapshot answers
  `500 {"code": "RUN_ERROR", "message": "Failed to materialize …"}`, and a
  failure to stage uploaded inputs answers
  `500 {"code": "RUN_ERROR", "message": "Failed to stage uploaded inputs for run <id>"}`.
- On any of those failures the handler releases the admitted spawn
  reservation, deletes the just-inserted run row, and removes the run's
  workdir — so a failed admission leaves no trace. The same compensation
  covers the cluster-resolution paths: a `cluster_id` that fails to load
  (`500 DB_ERROR`) or resolves to no enabled cluster (`404 CLUSTER_NOT_FOUND`)
  also removes the row and workdir rather than leaving a ghost `queued` run
  nothing will ever execute. (SQLite startup recovery scans
  `running`/`paused` rows only; a `queued` row that never spawned would
  otherwise be unreachable, which is why the row is removed rather than
  left behind.)
- The spawn happens only after the workflow, its includes, the resolved
  snapshot, the staged inputs, and the run row are durably committed, so a
  client never sees a `2xx` for a run whose workdir is incomplete. A losing
  concurrent create still answers `409` with no trace (see the
  saved-pipeline slot rule above).

Every run row also carries an **owner lease** (`owner_instance`,
`heartbeat_at`): the executor guard is created at claim time
(before pre-spawn staging) and moved into the spawn task, and its process
renews the heartbeat every 10 s; any instance may finalize a live run whose
owner has been silent for 90 s (swept every 30 s). A queued row with no
executor task is not heartbeated, so a failed pre-spawn step cannot pin it
forever. When the orphan's workdir is reachable and holds a wrapper
`.exit-code` record that postdates **this** run's `started_at`, the run is
attributed to that outcome (`completed` for 0); otherwise it is marked
`failed`. Only a `running` row is attributed from a record (never a
`queued` or `paused` one), and the record is removed only after the
terminal write succeeds — a failed write is retried on the next sweep with
the outcome preserved, and a retried/resumed run reusing a predecessor's
workdir cannot inherit its result because every local spawn clears the
record first. A process never reaps a row it is still monitoring, but it
does reap its own unmonitored rows; rows written before the lease migration
(NULL owner) are not reaped — a rolling upgrade does not misclassify an old
instance's live run. The measured `kill -9` ghost row is now reconciled
automatically in about 90-120 s; a lease longer than the TTL cannot be
renewed from a database partition, so another instance may finalize that
run first. Lease comparisons assume loosely synchronized clocks (one host
was measured). `/api/health` bounds its
database probe to 4 s and every PostgreSQL pool acquire to 5 s, so a broken
database surfaces as `degraded` / `500 DB_ERROR` in seconds instead of a
30 s hang; a request that already holds a connection to a black-holed server
can still block in TCP retransmission.

`pipeline_id` (optional) only *associates* the run with a saved pipeline —
the TOML still comes from `toml_content`. Every run created through this
endpoint, saved-pipeline or ad-hoc, gets its own immutable workdir
(`workspace/users/<user>/runs/<run_id>/`): the workflow snapshot,
`include_files`, staged inputs, checkpoint, logs, and outputs live there and
are never shared with another create. The run's `pipeline_snapshot` column stores the exact TOML it
was created from, so later edits to the saved pipeline cannot change what an
existing run executed or what `provenance verify` audits.

Saved-pipeline runs are admitted **one live run at a time** per pipeline: a
second `POST /api/runs` while a run of that pipeline is `queued`/`running`/
`paused` answers `409 RUN_NOT_TERMINAL`; a terminal (completed, failed,
cancelled) run releases the slot. The slot is global to the pipeline, not
per user: a `workspace`-shared pipeline admits one live run across all its
readers, so another identity's create gets the same 409 while the owner's run
is live. Pinned by `shared_pipeline_slot_is_global_across_identities`. This replaces the old checkpoint-reuse
across re-runs: a fresh create executes the whole pipeline. For
checkpoint-driven partial re-execution use
[retry](#smart-retry) (`POST /api/runs/{id}/retry`, re-executes in the
predecessor run's workdir) or `POST /api/runs/{id}/resume-checkpoint` —
those are explicit continuations of an
existing run lineage, not new run history. Ad-hoc runs are isolated by
their unique workdir and may run concurrently. Malformed or unknown
pipeline ids are rejected (`400 INVALID_PIPELINE_ID` /
`404 PIPELINE_NOT_FOUND`).

**Typed-workflow admission limit:** directly submitted typed workflows are
checked by the same core BioType validator as CLI preflight. Typed
declarations are detected structurally from parsed TOML, including both
table forms such as `[types.*]` / `[rules.types]` and inline forms such as
`types = { ... }`. The web admission layer resolves the full include graph
by staging `workflow.oxoflow` and all `include_files` sources on disk, then
re-parsing through the canonical `from_file` path (the same machinery the
CLI preflight uses) and running `validate_workflow_types` on the merged
config. This covers typed workflows with local include graphs and typed
includes. `config_overrides` are resolved and applied to that
admission graph through the same shared `oxo-flow-core::config` helpers the
CLI preflight uses, **before** the DAG is built and `validate_workflow_types`
runs — so a workflow whose routing depends on an overridden `{config.*}`
value is admitted on the same resolved graph the CLI later executes
. Unresolvable includes
(`repo = ...` git includes, missing files) surface as
`400 {"code":"RUN_ERROR"}` from the canonical parser — not a blanket
typed-admission rejection. Only the host workflow and locally staged sources
reached through `[[include]]` participate in that check; unrelated staged
assets are ignored.

Execution flags are forwarded to the CLI executor:

- `dry_run: true` spawns the preview subcommand (`oxo-flow dry-run`) —
  nothing executes; the log shows the would-be plan. Cluster (`cluster_id`)
  runs carry the flag into the remote wrapper command the same way: the
  remote command becomes `oxo-flow dry-run --json workflow.oxoflow --workdir .`
  (plus sample/target filters and config overrides, with no run-only flags).
- `max_jobs` defaults to **4** at this endpoint (the CLI flag itself
  defaults to 1): an omitted `max_jobs` still spawns the CLI with `-j 4` —
  locally and as the remote wrapper's `-j 4` — which is also the value the
  resource estimate assumes; `0` means auto (a width suggested from the
  expanded DAG and the host's cgroup-aware CPU count), `n` runs at most `n`
  jobs at once (clamped by `[resource_budget] max_jobs` exactly like the
  CLI). The quota charge follows that spawned width, not the estimate — see
  [Quota](#quota).
- `keep_going` (boolean, optional, default `false`) maps to
  `--keep-going` (the CLI also accepts `-k`). The default is the
  historical abort-on-required-failure policy: when a required rule
  fails, the engine cancels the run's in-flight jobs. With `true`,
  already-running independent rules finish, ready independent rules keep
  dispatching, dependents of the failure stay blocked (never executed),
  and the run still exits non-zero. Run-only — ignored for
  `dry_run: true` (nothing executes). Cluster (`cluster_id`) runs carry
  the flag into the remote wrapper command the same way. Web **retry**
  does not re-apply it: the runs row does not persist the failure policy,
  and a retry re-executes under the default. Pass `keep_going` on a new
  create request instead.
- `samples` (array of strings, optional) maps to `--samples` (comma-joined).
  Cluster (`cluster_id`) runs carry it into the remote wrapper command the
  same way (shell-quoted).
- `targets` (array of strings, optional) maps to `-t` per entry. Cluster
  (`cluster_id`) runs carry it into the remote wrapper command the same way
  (shell-quoted).
- `include_files` (object, optional) stages **[[include]] source files**
  alongside the workflow: keys are workflow-relative paths (e.g.
  `envs/clinical/pixi.toml`), values are the file contents. Keys are
  validated as relative workspace paths — absolute paths, `..` components,
  and degenerate keys (empty, `.`-only, trailing slash) are rejected
  (`400 INVALID_INCLUDE_PATH`). Keys are canonicalized before validation
  and staging, so aliases such as `./workflow.oxoflow` and duplicate
  canonical keys, including case-insensitive aliases, are rejected; any
  canonical key equal to
  `workflow.oxoflow` (case-insensitively) is refused because it would
  overwrite the main workflow. Files are written beside `workflow.oxoflow`
  in the run directory, where the CLI's
  `resolve_includes` resolves them unchanged — the same machinery local
  `oxo-flow run` uses. The resolved workflow is also persisted as
  `.oxo-flow/resolved-workflow.oxoflow` in the run workdir, and `/status`,
  `/dag-status`, `/instances`, and `/protected-drift` load that snapshot
  (see the resolved-snapshot section above), so status/DAG views see the
  same merged rule set the run executes.
  There is no per-key content cap beyond the request-body limit (2 MiB by
  default, `body_limit` in the server config).
  **Workflow-lock staging:** a workflow with
  `[engine] locked = true` is verified against `oxo-flow.lock` beside the
  staged workflow, so upload the lock as an `include_files` entry keyed
  `oxo-flow.lock`. Without it the run is admitted and then fails closed
  with `LOCK-001` (the lock gate always runs inside the spawned CLI; the
  web layer never bypasses it). There is no separate `lock_file` field.
- `config_overrides` (array of strings, optional) passes CLI config
  overrides through to the spawned run as `--arg=KEY=VALUE` entries. Each
  entry must be a non-empty `KEY=VALUE` string (`400
  INVALID_CONFIG_OVERRIDE` otherwise). Overrides are resolved through the
  shared `oxo-flow-core::config` resolver and applied to the admission graph
  itself before the DAG is built and `validate_workflow_types` runs, so the
  typed-admission check sees the same resolved workflow the spawned CLI
  executes. The spawned CLI additionally enforces unknown keys
  (it **warns on unknown keys**, which change nothing) and **hard-fails on an
  invalid value for a declared key** (e.g. `config 'min_quality' expects an
  integer`); those validation failures now also surface at admission as `400
  RUN_ERROR`. Override values containing shell metacharacters (`$`, backticks,
  `;`, `|`, `&`, `<`, `>`, `\`, `#`, or control characters such as newlines
  and tabs) are rejected at that same shared boundary as `400 RUN_ERROR`
  before any run row is written; spaces, apostrophes, ordinary quotes, and
  other punctuation remain valid. Accepted values are still interpolated as
  authored, so argument-boundary/globbing changes remain possible. A typo in
  an override key is therefore only a warning, not a run failure.
  Cluster (`cluster_id`) runs carry the same overrides into the remote
  wrapper command. Overrides and include-file keys are validated **before**
  the run row is persisted, so a `400` never leaves a ghost `queued` run
  behind (a `400` is validated before anything is written).
- `allow_protected_drift` (boolean, optional, default `false`) forwards
  `--allow-protected-drift` to the spawned run: the CLI's
  run gate refuses to execute when files under a
  [`protected_data_trees`](workflow-format.md) tree changed since the
  recorded baseline; this flag is the web escape hatch to proceed anyway
  (the CLI still narrates the drift into the run log). Cluster
  (`cluster_id`) runs carry the flag into the remote wrapper command the
  same way. Web **retry** keeps the gate — only the original create
  request may relax it, mirroring the CLI's own resume. The flag only
  affects actual runs; with `dry_run: true` it is ignored (there is no
  gate to bypass in preview). Preview the drift first with
  `GET /api/runs/{id}/protected-drift` (see below) before overriding.
- `provenance` (boolean, optional, default `false`) forwards
  `--provenance` to the spawned run: the CLI records `sha256` checksums of
  every rule output into the checkpoint so the run can later be audited
  with `GET /api/runs/{id}/provenance-verify` (see below) or the CLI's
  `provenance verify`. Run-only — ignored for `dry_run: true` (the CLI
  rejects the flag there). Cluster (`cluster_id`) runs carry the flag
  into the remote wrapper command the same way. Web **retry** does not
  re-apply it (checksums are recorded by the original create request
  only).
- `cluster_id` (optional) names a configured SSH cluster connection: the
  workdir is staged to that host and executed there (see
  [Cluster Connections](#cluster-connections-remote-execution)).

### List Runs

```
GET /api/runs?limit=100&cursor=<created_at>&status=<status>&q=<search>
```

Cursor pagination, not page numbers: pass the `created_at` of the last row
of the previous page as `cursor` (`created_at < cursor`). `limit` defaults
to 100 and is capped at 500. The response is the envelope
`{ items, next_cursor, total }`, where `next_cursor: null` means the last
page. Each item carries `dry_run` — see [Run Detail](#run-detail).

### Run Status
```
GET /api/runs/{id}/status
```
Real-time status: `{ status, phase, nodes: [{ rule, status, started_at, duration_ms, exit_code }], timeline, resources }`. A rule that did not run — when-gated off (`when_verdicts == false`) or abort-cancelled (`rule_runs` status `cancelled`, which records no set membership) — is surfaced as `skipped`, never as a forever-`pending` node. An existing-but-unreadable checkpoint answers `400 INVALID_CHECKPOINT` — see [Checkpoint read gates](#checkpoint-read-gates).

**Continuation runs and status sources.** `retry`, `apply-repair`, and `resume-checkpoint` spawn a NEW run row that continues in the PREDECESSOR's workdir and therefore shares its checkpoint. `status` follows the executor-owned run row: while the row is `queued`, `running`, or `paused` the endpoint reports that active status even when the shared checkpoint still carries the predecessor's failed node — this closes the first-poll window after spawn that used to answer `status: failed, phase: executing` while the new CLI was still parsing. `phase` comes from the same row, so status and phase agree. A terminal status (`completed`/`failed`/`cancelled`) is the executor's outcome for THIS run. The `nodes` table always reflects the workdir's latest checkpoint: after a successor rewrites it, a predecessor's node table can show the successor's final node states while the predecessor's own terminal `status` stays its historical outcome — predecessor rows are never rewritten, and their `failed_rules` view is likewise read from the shared checkpoint. Since issue #1520 OPT-07 the default payload carries NO `stdout_tail`/`stderr_tail` on failed nodes (a 1000-failed-node cohort measured at 110 KB default vs 4.3 MB with excerpts for every poller, and no SPA component reads them here); pass `?include=tails` to add the bounded excerpts, and read the full recorded tail per node from [Per-node tail](#per-node-tail).

Timing guarantees for `nodes[]`: a terminal node that actually executed (`success`, `failed`, or run-level `cancelled`) reports `started_at` (RFC 3339 UTC) and `duration_ms` from the checkpoint's `rule_runs` start/end pair — completed rules pair the recorded start with their benchmark wall time; failed and cancelled rules derive the duration from the pair. Both fields are `null` when the underlying data genuinely does not exist: `pending`, `running`, `skipped`, synthetic "outputs up-to-date" completions (the rule did not execute in this run), and checkpoints written by engines predating the timestamp fields. The one legacy exception is a `success` node from an old checkpoint that recorded a benchmark but no start: it keeps the real `duration_ms` with `started_at: null` rather than fabricating a start. An adopted cluster completion (a benchmark whose `recorded_as` is `adopted from <backend> job <id>`) is a real measurement: it reports `duration_ms` from the benchmark's wall time while `started_at` stays `null` (no local start timestamp was recorded).

### DAG Status
```
GET /api/runs/{id}/dag-status
```
DAG JSON with per-node live status. Color-coded: green=completed, blue=running, red=failed, gray=skipped or cancelled. Each node also carries the same `started_at`/`duration_ms` timing contract as [Run Status](#run-status) (`started_at` is an RFC 3339 UTC timestamp, not a duration substitute). Like `/status`, the default payload omits `stdout_tail`/`stderr_tail`; pass `?include=tails` to add the bounded excerpts on failed nodes (issue #1520 OPT-07). Each node's `environment` is the backend kind the rule runs in (`conda`, `mamba`, `pixi`, `docker`, `singularity`, `venv`, `modules`, or `system`), resolved from the run's own pipeline snapshot the way the run resolves it — the same `WorkflowConfig::apply_defaults` call `run`/`dry-run` make, which folds the documented precedence onto each rule: `env_group` → the rule's inline environment → `[defaults] environment`. Because the monitor runs the same fold as execution, the label can never claim a wrapping the run does not perform. It is `null` only for a node that no longer maps to a snapshot rule (an orphaned instance of a workflow edited since the run), never a fabricated `system`. A rule killed because the *run* was cancelled reports `status: "cancelled"` — never `failed` — while a rule with its own recorded exit code stays `failed` even if the run was later cancelled. `metrics` partitions the node set exactly: `completed_nodes` counts successful rules only, and `skipped_nodes` (when-gated off or abort-cancelled siblings of a failed run) plus `cancelled_nodes` (run-level cancellations) keep `completed + failed + cancelled + running + pending + skipped == total_nodes` true at every instant. The ETA average is computed over successful nodes' durations — failures, skips, and cancellations never inflate it.

### Diagnostics
```
GET /api/runs/{id}/diagnostics
```
Deterministic error analysis: `{ failed_nodes: [{ rule, error_pattern, likely_cause, suggestions, auto_fixable, fix_action, relevant_log_lines }], warnings, resource_bottlenecks }`. Uses 31 deterministic error patterns — zero AI in this endpoint. Diagnosis reads only the newest 256 KiB of `execution.log` (seek-based tail, torn first line dropped), never the whole file. The run report and the AI explain path (`POST /api/ai/explain`) share that exact `DIAGNOSTICS_LOG_TAIL_BYTES` window — the three surfaces cannot diverge.

### Run Detail
```
GET /api/runs/{id}
```
The full run row: `{ id, user_id, pipeline_id, workflow_name, pipeline_snapshot, duration_secs, status, phase, dry_run, workdir, artifacts_incomplete, cluster_id, started_at, finished_at, created_at }` — the identity other run endpoints key off. `workflow_name` and `duration_secs` are the same values list items carry (`duration_secs` is the elapsed time between `started_at` and `finished_at`, `null` until the run finishes). (`pipeline_id`/`pipeline_snapshot` may be `null` for legacy rows; no `pid` — the host process id stays engine-internal.) `dry_run` mirrors the creation request (`true` for preview runs spawned by `dry_run: true`) and appears in both the list and detail responses — legacy rows created before the column existed read as `false`.

`artifacts_incomplete` (also on list items) is non-null only when a cluster run's result pull failed: the remote execution finished but its outputs could not be transferred back, so the local workdir — the source for the run's logs, preview and report — is missing or stale. It carries the pull error text (including the remote exit code and, for a rejected member such as an absolute/`..` symlink output, the offending member, target, policy, and remediation). Such a run is **never** reported as `completed`: it is failed through the same non-success path a non-zero remote exit uses, so `status` reads `failed` with `phase` `failed` and the reason is both logged and persisted here for the UI.

`cluster_id` (also on list items) records the cluster a run was routed to, persisted at dispatch. It is `null` for local runs and for runs that carry no web cluster-domain routing fact — retry re-executes locally, and a resume row also carries `null` even though the spawned CLI `resume` may re-attach through the checkpoint's recorded cluster profile. It is the durable source of truth for cancellation (see Cancel below): it survives a server restart, which the in-memory routing registry does not.

### Run Preview
```
GET /api/runs/{id}/preview
```
The instance-level dry-run plan (`checkpoint_preview` + execution order), persisted by the executor as `dry-run-preview.json` when a dry-run completes. The preview is written atomically **before** a completed dry-run's terminal state is committed, so a client that observes such a run as terminal can read the preview immediately (the reverse order raced under load: a completed dry-run briefly answered `404 NO_PREVIEW`). The guarantee covers a dry-run finalized through the normal completion path: a run cancelled or failed before finalization never produces a preview, a preview outside the 16 MiB log-head window or behind an unreadable log head cannot be extracted, and a timed-out log-head read or a failed/timed-out preview write (each logged as a warning) leaves the run without one. Returns `404 NO_PREVIEW` for runs that never produced one, when the preview write failed, or when the workdir path is not a regular file (a rule-writable workdir may contain special files). A server-written preview file above 16 MiB returns `413 PREVIEW_TOO_LARGE`, and a preview document that cannot be parsed returns `500 PREVIEW_PARSE_ERROR`.

### Protected-Tree Drift Preview
```
GET /api/runs/{id}/protected-drift
```
Read-only drift audit of the run's `[engine] protected_data_trees`. The response mirrors the CLI dry-run's `protected_tree_drift` object:

```json
{
  "drifted_files": ["raw/S1.fq: 1024 B @<baseline-time> → 0 B @<current-time> (TRUNCATED)"],
  "new_trees": 0,
  "warnings": []
}
```

- `drifted_files` — one human-readable line per drifted file (removed / added / changed, with `(TRUNCATED)` and `sha256:` labels — the same `ManifestChange::describe` rendering as the CLI dry-run and the run-gate refusal).
- `new_trees` — trees declared under `[engine] protected_data_trees` that exist but have no baseline yet. The next real `oxo-flow run` adopts them; this preview never does.
- `warnings` — per-tree problems that did not block the audit (unreadable tree, ignored empty path values, invalid or escaping `protected_data_trees` entries and checkpoint baseline keys that are skipped — an absolute or `..` entry, a tree that resolves outside the workdir through a symlink, or a baseline key from an older checkpoint; the skipped key itself is never echoed, so a host path cannot leak through the warning line).

The preview is **read-only**: unlike `oxo-flow run`, which persists new baselines into the checkpoint, nothing is recorded here — repeated calls are stable, and the checkpoint file is never created or modified. A run that is clean but not yet baselined reports empty `drifted_files` with a non-zero `new_trees`. The audit reads the tree as it exists **now**: files can still change between this call and the next run, which is exactly the window `allow_protected_drift` on Create Run covers. The declared trees come from the workflow the run executed (the persisted resolved snapshot / the run workdir sources, with the host document as fallback for single-document runs). It **fails closed**: if no workflow source can be loaded, the endpoint answers `500 {"code": "WORKFLOW_UNREADABLE", …}` instead of reporting a clean empty result — "could not read the declaration" is never presented as "no drift". Returns `404` for unknown or foreign runs; `503` when runs are not available on this backend.

### Provenance Verify
```
GET /api/runs/{id}/provenance-verify
```
Audit the output-file checksums a run recorded into its checkpoint (CLI→web parity, `oxo-flow --json provenance verify <checkpoint>`). The endpoint shells out to the CLI binary against the run's `workdir/.oxo-flow/checkpoint.json` and forwards the verdict:

```json
{
  "checkpoint": "/abs/workdir/.oxo-flow/checkpoint.json",
  "matched": 1,
  "mismatched": 0,
  "missing": 1,
  "cleaned": 0,
  "ok": false,
  "entries": [
    {"file": "gone.txt", "status": "missing"},
    {"file": "out.txt", "status": "matched", "expected": "sha256:…", "actual": "sha256:…"}
  ],
  "workflow_content_check": {"status": "matched", "recorded": "sha256:…", "actual": "sha256:…"}
}
```

- `entries` — one per audited file, flat (the CLI nests them under `verify` in its `--json` document); `status` is `matched`, `mismatched`, `missing` (vanished output), or `cleaned` (temporary output swept by the end-of-run gate). Checksums use the CLI's `sha256:<hex>` form.
- `workflow_content_check` — the CLI's workflow-file re-hash verdict: `matched` (the workflow at its recorded path still hashes to the recorded digest), `changed` (bytes moved since the run — a drift finding that drives `ok: false` exactly like output drift), or `unverifiable` (missing/unreadable at its recorded path — reported without failing). `null` when the checkpoint records no content digest (legacy checkpoints).
- `ok` — `true` only when `mismatched == 0 && missing == 0` and the workflow content check is not `changed` (mirrors the CLI's exit 1 = drift policy; drift is a 200 finding here, not an HTTP error).
- `note` — present only when the checkpoint carries no stored checksums (the run was created without `provenance: true`): the CLI's hint to re-run with `--provenance`, plus `matched: 0` and empty `entries` (`ok: true`).

Checksum tracking is opt-in: pass `"provenance": true` on Create Run (forwarded as the CLI's `--provenance`) so the run records `sha256` checksums of its outputs into the checkpoint. The endpoint is **read-only** — verification never mutates the checkpoint. The checkpoint lives in the run's own workdir (`runs/<run_id>/.oxo-flow/checkpoint.json`), which no later run writes to, so a run's recorded checksums stay auditable for the life of the run tree; only `retry` and `resume-checkpoint` continue in that directory, by design. Errors: `404 NOT_FOUND` (unknown/foreign run), `404 NO_WORKDIR` (run has no workdir), `404 NO_CHECKPOINT` (no checkpoint under the workdir), `400 INVALID_CHECKPOINT` (the CLI rejected the checkpoint as malformed), `500 PROVENANCE_VERIFY_ERROR` (CLI output unparseable — usually a stale binary; set `OXO_FLOW_BIN` to the current one), `503` when runs are not available on this backend.

### AI Status
```
GET /api/runs/{id}/ai-status
```
Node-level execution statuses pulled from the run's checkpoint — the input the AI endpoints (explain/interpret) consume. The response is a `MonitorStatus` (`{ overall, alerts, resource_forecast, estimated_completion }`) plus the raw `timeline` of sampled metrics.
The monitor `status` object carries the legacy English `estimated_completion` string plus the additive structured `eta_state` (`"estimating"` | `"complete"`, absent when unknown) and `eta_seconds` (projected remaining seconds, null unless estimating) fields for localized rendering. Both structured fields are omitted when unknown and by older servers (the monitor then falls back to `estimated_completion`).

The memory figures come from the run's process-tree sampler (`metrics.jsonl`, refreshed every 5 s): on Linux each process contributes its proportional set size (PSS, from `/proc/<pid>/smaps_rollup`) so shared libraries and interpreter pages are not double-counted across the tree, falling back to RSS when PSS is unreadable; other platforms sum RSS. The percentage is computed against the **cgroup-aware memory limit** (`detect_system_limits().memory_mb`, else the host's physical total) and is clamped to `0..=100` (issue #1721) — a measurement above the limit reports `100.0%`, never an inflated figure like `774.9%`, and a non-finite value or a non-positive limit reports `0%`:

- `resource_forecast.oom_risk` = `clamp(memory_pct / 100, 0..=1)`.
- `resource_forecast.memory_trend` = `"rising (X%)"` above 80%, else `"stable"` (X is the clamped percentage).
- The memory alert (`alert_id: "resource:memory"`) fires above 80% (`warn`), above 90% (`alert`), above 95% (`critical`); its `prediction` names both what was measured and the limit — `"Run memory at 100.0% of the 24576 MB memory limit (1000000 MB used by the run's process tree) -- risk of OOM"` — and the critical suggestion says `"Reduce parallel jobs or raise the memory limit; the run is not paused automatically."` The alert is advisory only: `auto_fixable: false`, `needs_approval: false` — nothing in the monitor pauses or kills a run.

### Run Report
```
GET /api/runs/{id}/report
```
The deterministic report object the report page renders: run identity, node statuses with timings, output file tree. Zero AI — the same object answers `report/ask` and feeds `report/visualize`. `file_tree[].path` is relative to the run workdir with forward slashes (same listing source as `/results`: `name` is the basename, the path feeds straight into `GET /api/runs/{id}/files?path=`, and no absolute host path is returned; the engine's `execution.log` / `workflow.oxoflow` bookkeeping files stay out of the tree). Like the diagnostics endpoint, the report summarizes only the newest 256 KiB of `execution.log`; the full log stays on `GET /api/runs/{id}/logs`. The report is **failure-aware**: a failed run's narrative headline names the failed rules and exit codes, and carries `run_status` + `failed_rules: [{rule, exit_code, stderr_tail, stdout_tail}]` from the checkpoint's structured failure data. `key_findings` are classified from the diagnostics engine's structured pattern ids — an OOM finding requires the engine's `oom_killed` pattern, which is emitted for exit 137/SIGKILL or for an OOM-killer log pattern matched **together with** an OOM exit code (137/9); an exit-3 rule that merely logs "out of memory" is not classified as OOM. Rule names and free text are never substring-matched, so a rule called `boom` that exits 3 is not a memory issue. `qc_summary.total_files` counts FILES (directories are reported separately in `qc_summary.directories`), matching the "Output Files" stat the report page renders. The report stays infallible when the checkpoint cannot be read: it logs a warning and serves empty failure data (`failed_rules: []`) — see [Checkpoint read gates](#checkpoint-read-gates).

The normalized resource/cost ledger (`oxo-flow.resource-ledger/v1`) is a **CLI surface**: `oxo-flow report --run <DIR> --resource-ledger -f json|csv` (reconciliation against `--acct <sacct.csv>` is JSON-only — CSV + `--acct` fails closed as a usage error, because CSV cannot carry scheduler totals, reconciliation, or conflicts). This endpoint answers the SPA's report object and does not stream the ledger document; there is no ledger route. See [`report`](../commands/report.md#resource-ledger-resource-ledger) for the schema and unknown-vs-zero semantics, and [`run-on-cluster`](../how-to/run-on-cluster.md#resource-ledger-and-scheduler-limits) for the per-scheduler coverage matrix.

### Report Q&A
```
POST /api/runs/{id}/report/ask
Content-Type: application/json

{"question": "which rules failed and why"}
```
Answers from the deterministic report (pattern matching over failed nodes, durations, file tree) — not an LLM call. Returns the answer string. On a failed run, EVERY question answers from the failure data (rule, exit code, bounded stderr excerpt — falling back to the stdout tail when stderr is empty) — never a completion claim.

### Run Status exit codes and failure tails
`GET /api/runs/{id}/status`, `/dag-status`, and `/instances` populate `exit_code` and the terminal timing fields from the checkpoint's `rule_runs` records: a rule whose record carries a code (a completed rule's `0`, or a failure's recorded code) reports it. Since issue #1520 OPT-07 the per-node `stderr_tail`/`stdout_tail` are OMITTED from these polled responses by default — no SPA component reads them there, and shipping them multiplied the payload for every poller (measured: a synthetic 1000-failed-node checkpoint serializes to ~110 KB default vs ~4.3 MB with excerpts). External consumers opt in per request with `?include=tails`, which re-adds the bounded excerpts; the full recorded evidence is served per node by [Per-node tail](#per-node-tail). Unrecognized `include` tokens (e.g. a typo'd `include=tail`) are ignored silently — forward-compatible by design, so a consumer cannot accidentally widen a response; a widened-but-wrong payload is always the documented default. Since issue #1520 OPT-02 those checkpoint tails are bounded **excerpts** — at most 2 KiB per stream, first 1 KiB + last 1 KiB (`OXO_FLOW_TAIL_EXCERPT_BYTES`) — while the full capped tail (`OXO_FLOW_OUTPUT_TAIL_BYTES`, default 64 KiB) lives in a per-run sidecar under `<workdir>/.oxo-flow/rule-logs/` that the polled status endpoints deliberately do NOT open (a diagnostic read must not turn into per-request file I/O on the hot path); the per-node tail endpoint, the CLI `report`, and AI interpretation read the sidecar through the stat-first gate instead, reporting a missing/truncated/oversized sidecar as unknown, never as an empty success. Legacy checkpoints whose records carry a full inline tail and no sidecar reference stay readable as-is. A rule the engine settled **without** an accounting record — a synthetic up-to-date row, a pre-upgrade checkpoint, or cluster accounting a backend could not settle — reports `exit_code: null`: unknown is never rendered as a fabricated `0`, and the monitor shows `-`. The AI monitor (`/ai-status`) receives the same tails INTERNALLY — the response boundary strips them only on `/status`, `/dag-status`, and `/instances` — and classifies failures through the shared `DiagnosticsEngine` pattern table before falling back to exit-code-only signatures; its alerts carry a stable `alert_id` for cross-poll dedup. The AI chat `get_run_status` tool likewise still carries the excerpts (it answers "why did my rule fail?" from exactly this data).

### Checkpoint read gates

Every run-monitor endpoint loads the run's checkpoint through the engine's
stat-first, size-capped reader (cap `OXO_FLOW_CHECKPOINT_MAX_BYTES`, default
64 MiB). A checkpoint that **does not exist** is a run that never started
and keeps the historical contract: `/status`, `/dag-status`, and the other
read endpoints answer their normal empty 200. A checkpoint that **exists but
cannot be trusted** is never opened or buffered: a non-regular file (a
pre-planted FIFO, socket, or device — `open` on a writer-less FIFO would
block a polled endpoint forever), a file over the read cap, and corrupt JSON
all answer `400 INVALID_CHECKPOINT` with the message
`run checkpoint could not be read: …` (the structured
`{code, message, detail, suggestion}` format). The mapping applies to
`GET /api/runs/{id}/status`, `/dag-status`, `/diagnostics`, `/instances`,
`/ai-status`, `POST /api/runs/{id}/report/visualize`,
`POST /api/runs/{id}/retry`, and `POST /api/ai/explain`; the AI chat
`get_run_status` tool raises the same condition as a tool error. Two consumers deliberately degrade instead of
failing: the run report (an unreadable checkpoint is logged as a warning and
reported as empty failure data — the report stays infallible) and terminal
webhook delivery (best-effort; rule counts fall back to zero). The resolved-workflow snapshot
read behind the monitor endpoints
(`<workdir>/.oxo-flow/resolved-workflow.oxoflow`) is gated the same way
(regular file, 16 MiB cap) but falls back **silently**: a non-regular or
oversized snapshot makes the endpoint use the run row's host snapshot — the
documented source for staged-include runs — instead of erroring.

### Poll-path caching

The polled monitor endpoints (`/status`, `/dag-status`, `/instances`,
`/ai-status`) cache the parsed checkpoint, the derived node vector, the
resolved workflow/DAG state, and the metrics window behind each file's stat
identity (`dev + ino + size + mtime_ns` on Unix), so an unchanged
checkpoint answers from memory instead of re-parsing on every request
(issue #1520 OPT-06). Semantics a consumer can rely on:

- **Freshness**: the engine writes every checkpoint through the staged
  atomic-write protocol (temp file + rename), so a rewrite is a new inode
  and a new key — a poll after a write reflects the new content
  immediately, never a stale cached answer. The cache additionally carries
  a 1 s TTL as a backstop for coarse-timestamp filesystems (NFS), where a
  same-size rewrite could alias the old key; on local filesystems the
  nanosecond identity invalidates first.
- **Byte identity**: for an unchanged checkpoint the checkpoint-derived
  `nodes` payloads are byte-identical across polls; the `timeline` and
  `resources` fields are live and excluded from that guarantee.
- **Failures are never cached**: a FIFO/socket/device or oversized
  checkpoint answers `400 INVALID_CHECKPOINT` on every poll (the read
  gates above stay upstream of the cache), and a missing checkpoint keeps
  its empty-200 contract per poll.
- **Bound**: at most 8 entries per kind (parsed checkpoint, node vector,
  merged vector, workflow/DAG state, metrics window), least-recently-used
  evicted; entries live in the server process only and die with it, so
  different runs never share cached state.

Cancel/retry/resume are unaffected: they re-read through the same
stat-keyed readers, and the checkpoint they just wrote has a new identity.

### Report Visualization
```
POST /api/runs/{id}/report/visualize
Content-Type: application/json

{"type": "files" | "durations" | "volcano"}
```
Chart data built from real sources: `files` maps the run's file tree (`{name, size_bytes}`), everything else maps per-rule durations from the checkpoint — no canned rows. Accepted types are `files`, `durations`, `volcano`, `heatmap`, `coverage`, `pathway`, `bar`, and `line`; the type selects the dataset and is echoed in `chart_type`. Any other value answers `400 INVALID_CHART_TYPE` with the supported list — it is never echoed into a 200 spec.

### Smart Retry
```
POST /api/runs/{id}/retry
Content-Type: application/json

{"skip_succeeded": true}
```
The retry spawns a real run, so it pays the same runs-per-minute
limiter and the same atomic quota admission as run creation — a retry that
exceeds the budget answers `429 RUN_RATE_LIMITED` / `QUOTA_EXCEEDED` (a retry spawns
without `-j`, so its quota charge is the width-1 demand — the largest single
rule; see [Quota](#quota)). It
executes in the **predecessor run's workdir** (like `resume-checkpoint`):
retry is an explicit continuation of one run lineage, not a new entry in run
history, so it is the one path that writes into an existing run tree by
design. A fresh `POST /api/runs` never does — it always gets its own workdir.
The endpoint accepts **no repair payload**: the diagnostics `fix_action`
shown by the monitor is advisory (placeholder values, nothing applies it),
so the web UI labels its action "Retry unchanged" rather than claiming a
fix was applied. See
[Diagnostics Engine → Failure-panel actions in the web monitor](diagnostics-engine.md#failure-panel-actions-in-the-web-monitor).
Like every `ApiResult` error, the 429 carries no `Retry-After` header
(the typed tuple cannot carry headers) — the countdown lives in the
error `message` instead (`retry in {wait_secs}s`).
`skip_succeeded` (default `true`) chooses which rules re-execute. The
returned plan and the spawned CLI flags are derived from the same decision
(`retry_spawn_flags`): the flags decide which checkpoint records the CLI may
reuse. The plan is **pre-verification** and advisory — the retry spawn also
carries `--verify-outputs`, so strict manifest verification can only *expand*
the executed set (a rule listed in `will_skip` whose output fails
re-executes with its completed downstream); it never skips a rule whose
output failed verification. `will_rerun` is an estimate too: it adds the
failed/cancelled rules plus their direct dependents, while the engine's
runtime invalidation may cascade transitively:

- `skip_succeeded: true` — the retry spawns with `--resume-failed` (no
  `--rerun`). Failed and cancelled rules re-execute, the checkpoint's
  cascade invalidation re-runs their downstream dependents, and completed
  rules outside that closure keep their checkpoint records and are listed
  in `will_skip` (advisory — strict verification may still re-run one).
  `will_rerun` lists the expected re-executed set.
- `skip_succeeded: false` — the retry spawns with `--rerun`, which
  re-executes EVERY rule regardless of checkpoint state. `will_rerun` lists
  every rule in the workflow (DAG order) and `will_skip` is empty — the same
  set the execution runs.

`from_rule`: when set to a rule name (e.g. `"b"`), the retry
re-runs from that rule **downstream** — the engine computes the
transitive-dependent closure of the named rule in the DAG and invalidates
their checkpoint entries before the freshness gate runs, so downstream rules
re-execute with the new upstream outputs instead of silently passing the
freshness gate with stale artifacts. The spawned CLI receives
`--from-rule <name>` directly (the same closure computation the CLI's own
`--from-rule` flag runs — one engine, two surfaces). Failed and cancelled
rules in the named rule's upstream target set have no success checkpoint
record, so they re-execute as well; the plan lists them in `will_rerun`
alongside the downstream closure. `--from-rule` subsumes
`skip_succeeded` for the re-executed set: completed rules outside that set
keep their checkpoint state, so the plan lists them in `will_skip`
regardless of `skip_succeeded` (advisory: strict verification may still
re-run a listed rule). A `from_rule` naming a rule not in the DAG is
rejected **before** any run row is inserted or CLI spawned:
`400 {"code": "RULE_NOT_FOUND", "message": "from_rule '<name>' is not a rule
in the workflow this run executed — nothing was spawned"}`. The match is
exact — a prefix is not expanded.

The spawned CLI also carries `--verify-outputs`: a retry is a
continuation of the predecessor run, so every completed rule the plan reuses
must pass its recorded output-manifest check (size + capped `sha256`)
instead of the historical size+mtime gate. A rule whose output is missing,
resized, content-changed, or unhashed — plus its completed downstream —
re-executes before the run reports it up to date. The flag is sent for all
three retry shapes above; with `--rerun` every rule executes, so the check
is a no-op there. The local web spawn environment allowlist also forwards
`OXO_FLOW_MANIFEST_HASH_MAX_BYTES`, so a retry hashes with the operator's
cap rather than the 64 MiB default. Plain create is unaffected: it is a
fresh `run` and keeps the historical gate by design.

The retry **really executes**: the returned `new_run_id` is a real run in
the database (same workdir, same owner), spawned with the flag pair above so
the rules `will_rerun` lists re-execute despite their existing outputs and
the checkpoint's cascade invalidation re-runs their downstream dependents.
The retry **replays the original run's `config_overrides`**:
the new row carries the stored overrides forward and the spawned CLI
receives the same `--arg=KEY=VALUE` entries, so a retry re-executes with the
configuration it claims to redo instead of silently falling back to
defaults.
Returns `{ new_run_id, will_rerun: [...], will_skip: [...] }` — plus an
optional `note` when the plan is empty on a previously failed run (it died
before executing any rule, e.g. a configuration error at spawn; the retry
re-fails identically unless the error is fixed).
When `from_rule` is set, the plan's `will_rerun` list contains the named
rule plus every transitive dependent (the downstream closure) and any
failed/cancelled rule in its upstream target set (those re-execute too,
since they have no success checkpoint record), and `will_skip` contains the
remaining completed rules — the pre-verification reuse estimate; strict
manifest verification can still re-run one of them (and its completed
downstream).

### Apply Reviewed Repair
```
POST /api/runs/{id}/apply-repair
Content-Type: application/json

{"patch": "<complete repaired .oxoflow workflow TOML>"}
```
Applies a **reviewed** repair patch to a terminal FAILED run's workflow
. The `patch` is a whole
`.oxoflow` workflow document — the exact shape the CLI's verified-repair path
writes (`run --apply-patch`, see [Reviewed-patch repair](../commands/run.md#reviewed-patch-repair-apply-patch));
there is no diff grammar. The web layer validates that the patch parses as a
workflow through the shared core parser (`400 INVALID_PATCH` otherwise), but it
**never writes the workflow itself**: the patch is staged into the run workdir
at `.oxo-flow/reviewed-repair-<run_id>.oxoflow` and the spawned CLI's apply
path (shape validation → archive → atomic write) is the only workflow mutator,
so a patch that would drop rules or sections is refused by the same gate the
CLI surface uses — never blind-written.

The endpoint shells the **same CLI invocation the extension command and the
cross-surface parity harness** (`tests/remediation_continuity.rs`) run —
`run <workflow> --workdir <workdir> --apply-patch <patch>` through the web
executor's spawn machinery (same env allowlist, exit-code wrapper, and log
capture as every other web-spawned run). The patch applies only when a rule
fails during the re-attempt; then one bounded `--resume-failed` rerun verifies
it. The original run's `config_overrides` are replayed so the re-attempt
re-derives the same configuration (same rule fingerprints), exactly like
retry.

The request is a REAL run and pays the same budgets as create/retry: the run
rate limiter, the durable quota admission (width 1, like a retry — the
verification rerun spawns without `-j`; see [Quota](#quota)), and the atomic
workdir/pipeline claim (a second live run on the same workdir answers `409
RUN_NOT_TERMINAL`).
It continues the predecessor run's workdir — the third and last path allowed
to do so, alongside retry and resume-checkpoint — because the CLI apply path's
verification rerun is checkpoint-driven. The audit middleware records the
mutation with **required** durability (same class as retry/cancel).

Returns:

```json
{
  "run_id": "<new run id>",
  "repair_source_run": "<the failed run>",
  "patch_path": "<workdir>/.oxo-flow/reviewed-repair-<run_id>.oxoflow",
  "note": "Run <new run id> re-attempts the failed workflow with the reviewed patch..."
}
```

The `REPAIR_APPLIED` / `REPAIR_RERUN_*` outcome is produced **during** the
spawned run (the verification rerun executes real rules), so this endpoint
returns the new run handle; read the record with the GET below once the run
goes terminal. Errors: `404 NOT_FOUND` (unknown/foreign run), `409
RUN_NOT_TERMINAL` (run still active, or another run is live on its
workdir/pipeline), `409 RUN_NOT_FAILED` (a completed/cancelled run has
nothing to repair — the patch applies only to a failed re-attempt; retry the
run first if a repair is genuinely wanted), `404 NO_WORKDIR` (legacy row
without a workdir), `404 NO_CHECKPOINT` (no checkpoint under the workdir),
`400 INVALID_PATCH` (the patch is not a parseable workflow document), `503`
when runs are not available on this backend.

### Repair Record
```
GET /api/runs/{id}/repair
```
Reads the checkpoint's `repair_record` — the same
`REPAIR_APPLIED` / `REPAIR_RERUN_*` contract the CLI narrates and persists,
served verbatim through the engine's own checkpoint loader:

```json
{
  "run_id": "<id>",
  "checkpoint_present": true,
  "repair_record": {
    "applied": true,
    "session_id": "reviewed-patch",
    "rerun_attempted": true,
    "rerun_succeeded": true,
    "detail": "verification rerun completed the workflow",
    "timestamp": "<rfc3339>"
  }
}
```

`repair_record` is `null` when no repair was ever applied (legacy
checkpoints load with `None`); `checkpoint_present: false` distinguishes "no
checkpoint to read" from "no repair yet". The read-only endpoint works for
every surface's repair — a CLI-applied `--apply-patch` or AI-recovery repair
lands in the same field, so the web client can verify and audit a repair
that happened anywhere. Errors: `404 NOT_FOUND` (unknown/foreign run), `503`
when runs are not available on this backend.

### Cancel
```
POST /api/runs/{id}/cancel
```
Cancels a running/pending run. The response is
`{run_id, status, cancelled_at, unresolved_jobs}`.

A **remote** run is cancelled against the cluster recorded on its persisted
`runs.cluster_id` column, so cancellation survives a server restart — the
in-memory routing registry is consulted only as a fast path, not as the
source of truth. Because a routed job can outlive
the wrapper that launched it, the endpoint no longer reports a best-effort
signal as an unqualified success: every job the cancel path signalled but
could not **confirm** dead appears in `unresolved_jobs`, an array of
`{run_id, cluster_id, reason}` (empty when every target was confirmed gone).
This covers a remote process that survived `SIGTERM`/`SIGKILL`, a cluster
whose configuration was deleted out from under the run, and a DB error
resolving the cluster, and a local run whose persisted PID could not be read
(a storage error): that local target is listed with `cluster_id: ""` and
reason `process id lookup failed; the local process could not be signalled`,
never as a clean `[]`. Treat a non-empty `unresolved_jobs` as "the kill was
attempted but not verified" and follow up on the named job. If the cancel
itself loses the terminal-write compare-and-set to a competing finalizer, the
handler re-reads the winning row (`409 RUN_NOT_ACTIVE` naming its real
status, `404 NOT_FOUND` if the row is gone); a storage error on that re-read
answers `500 DB_ERROR` — it never invents a status.

### Pause / Resume
```
POST /api/runs/{id}/pause
POST /api/runs/{id}/resume
```
Pauses a running run (`{"reason": "..."}` optional; other body fields are
ignored) and resumes it. On **resume**, a `from_rule` field is rejected with
`400 UNSUPPORTED_FIELD` — a paused run continues in place, so re-running from a
specific rule has no meaning (see Smart Retry above: cancel the run and retry
it instead). **Pause** on a terminal run returns `409 RUN_NOT_ACTIVE`;
**resume** on any run that is not `paused` (including a terminal one)
returns `409 RUN_NOT_PAUSED`.

Both endpoints signal the run's live process group, so a row with no
registered group is refused with `409` rather than flipped in the DB:
**pause** answers `409 NO_PROCESS_GROUP` (a queued run has nothing to freeze)
and **resume** answers `409 RUN_NOT_RESUMABLE` (a paused run whose process has
exited has nothing to unfreeze — writing `running` would show it executing
with nothing behind it). In both cases the stored status is left unchanged.

The status flip itself is a compare-and-set: **pause** only moves a row that is
still `running`, and **resume** only moves a row that is still `paused`. If the
row leaves that state in the window between the handler's read and its guarded
write, the transition loses the race and the endpoint answers
`409 RUN_STATE_CHANGED` without rewriting the row. A losing request re-reads the
row and reconciles the process group with what it finds, so row and process
cannot disagree. It unfreezes the group (`SIGCONT`) only if the run is no longer
`paused` — i.e. it went terminal; if it observes `paused` the freeze came from a
concurrent **same-target pause** that won, and the loser leaves it frozen. It
re-freezes the group (`SIGSTOP`) only if the run is no longer `running` — i.e. it
went terminal; if it observes `running` the unfreeze came from a concurrent
**same-target resume** that won, and the loser leaves it running. The two
handlers are therefore idempotent under concurrent same-target requests and never
leave a terminal row whose process is frozen (or a paused row whose process is
running). If the re-read after a lost compare-and-set fails (storage error),
the endpoint answers `500 DB_ERROR` and leaves the process group in its
current state — it does not guess the winning state and does not send
`SIGCONT`/`SIGSTOP`; when the winning state is instead a missing row the
endpoint answers `409 RUN_STATE_CHANGED` (`row no longer exists`).

### Logs
```
GET /api/runs/{id}/logs
```
Returns the execution log text — bounded to the newest 8 MiB with an explicit `[log truncated …]` marker line when the log is larger (buffering a multi-GB log per request was a memory-amplification surface). Read the full file from the run workdir when the marker appears.

### Per-node tail
```
GET /api/runs/{id}/nodes/{rule}/tail
GET /api/runs/{id}/nodes/{rule}/tail?stream=stdout
```
The full recorded stdout/stderr tail of ONE rule instance (issue #1520 OPT-07) — the read surface for the evidence the polled status/DAG/instance responses omit by default. `{rule}` is the checkpoint's expanded instance name (`align_S1`); `stream` is `stderr` (default) or `stdout`, and any other value answers `400 INVALID_TAIL_STREAM`. The response is `{rule, stream, source, tail, note?}`:

- `source: "sidecar"` — the full capped tail, read from the run's per-rule sidecar under `<workdir>/.oxo-flow/rule-logs/` through the OPT-02 gated reader (stat-first regular-file check plus exact recorded-length match). This is the exact recorded tail, up to `OXO_FLOW_OUTPUT_TAIL_BYTES` (default 64 KiB).
- `source: "inline"` — the record's inline text IS the whole recorded tail: a legacy pre-OPT-02 checkpoint, output that fit the 2 KiB excerpt, or a sidecar write that degraded at record time.
- `source: "excerpt"` — the referenced sidecar could NOT be trusted (missing, non-regular, truncated, oversized, unreadable): the inline excerpt ships as the best available evidence and `note` names what happened. Unknown is never rendered as an empty success — a consumer can always distinguish "the tool was quiet" from "the tail is unavailable".
- `source: "not_recorded"` — nothing was captured on this stream; `tail` is absent rather than an empty string.

Errors: `404 NODE_NOT_FOUND` (no execution record for that rule/instance in the checkpoint), `404 NO_WORKDIR`, `404 NO_CHECKPOINT`, `400 INVALID_CHECKPOINT` (see [Checkpoint read gates](#checkpoint-read-gates)), `400 INVALID_TAIL_STREAM`, `404` for unknown or foreign runs.

### Results
```
GET /api/runs/{id}/results
```
Returns output file tree with sizes and types. Each entry carries `name` (the basename), `path`, `size_bytes`, and `is_dir`; `path` is relative to the run workdir with forward slashes (for example `results/sample1/peaks.bed`) and can be passed directly to `GET /api/runs/{id}/files?path=`. Absolute host paths are never returned.

### Files — download / preview / zip
```
GET /api/runs/{id}/files?path=<relative-path>
GET /api/runs/{id}/files?path=<relative-path>&preview=true
```
The read-only result-delivery layer:

- **file** → bytes with `ETag`, `Content-Disposition: attachment`, and
  single-range support (`Range: bytes=a-b` → 206; malformed/multi-range
  requests degrade to the full body per RFC 9110)
- **directory** → a streaming STORE-mode zip (no temporary archive)
- `preview=true` → truncated JSON for text-ish formats (100 KB cap) or
  inline image bytes; other types return `415 NO_PREVIEW`
- paths are sandboxed to the run's workdir (traversal rejected); sensitive
  filenames (.env, keys, credentials) are never served
- the engine's internal `.oxo-flow/` state (checkpoint, resolved snapshot,
  per-rule log sidecars, repair patches) is never served: a requested path
  whose first component is `.oxo-flow` (after normalizing `.` and repeated
  slashes — `./.oxo-flow/...` included) answers `400 INVALID_PATH`, and a
  directory zip skips the `.oxo-flow` subtree at any depth. A user output
  named `checkpoint.json` outside `.oxo-flow` stays served
- symlinks are never followed: a requested path that is, or passes
  through, a symlink (terminal or intermediate, in-tree or escaping)
  answers `415 NOT_REGULAR_FILE` with a structured message naming the
  policy and the fix (write a regular file / copy or reflink the target),
  and directory zip downloads skip symlink entries. Remote result-pull
  extraction accepts only relative in-tree symlink targets without `..`;
  absolute or `..` link targets fail the whole pull. See
  [Symlink outputs policy](../how-to/run-on-cluster.md#symlink-outputs-policy)
- browser downloads use the SPA's authenticated `fetch` path (`Authorization: Bearer`
  header → Blob → object URL); no token is placed in a download URL's query
  string, and an unauthenticated `401` redirects the SPA to the login page
  instead of saving an empty file

### Instances
```
GET /api/runs/{id}/instances
```
The sample×rule instance table: every expanded instance the checkpoint
knows about (`qc_auto-discovered_S1` → rule `qc`, group `auto-discovered`,
sample `S1`) with status, duration, and exit code — answers "which sample
under which rule failed". Like `/status`, the default rows omit
`stderr_tail`/`stdout_tail`; pass `?include=tails` to add the bounded
excerpts (issue #1520 OPT-07).

### Upload & list user inputs
```
POST /api/files        # multipart: field "path" (optional subdir) + file parts
GET  /api/files        # list the acting user's uploaded inputs (recursive, ≤ 1000 entries)
```
Uploads land in `workspace/users/<user>/inputs/` (chunked to disk, 8 GiB
per-file cap). A request whose body is not a readable
`multipart/form-data` form (no boundary, wrong content type) answers
`400 INVALID_MULTIPART` in the structured
`{code, message, detail, suggestion}` envelope — never axum's plain-text
extractor rejection. Once a valid boundary has been parsed, a malformed or
aborted stream is `413 UPLOAD_READ_ERROR` instead (a failure reading a plain
field value is `400 UPLOAD_READ_ERROR`); either way a partial upload is
removed and never silently reported as complete.

---

## Data Discovery

### Analyze Data
```
POST /api/data/analyze
Content-Type: application/json

{"paths": ["data/*.fastq.gz", "data/bams"], "max_depth": 2}
```
Deterministic file scanning + format inference + pipeline recommendation. Returns `{ files: [{ path, size, format, format_confidence, paired_with?, sample_name? }], summary, suggested_workflow }`.

Each `paths` entry is a workspace-relative file, directory, or glob (absolute paths and `..` are rejected; a trailing `/` is accepted for a directory). Globs expand against real files; a named directory is walked recursively, descending at most `max_depth` levels below it (`0` = only its direct files; omitted = 2). Entries reached through a glob or directory walk are echoed as workspace-relative paths; a directly named file echoes the client's own text.

**The scanner never follows symlinks.** An explicitly named file or directory that is, or runs through, a symlink is rejected with `400 DATA_ERROR` — the message names only the client-supplied path, never the link target. During a directory walk or a glob expansion, symlink entries are skipped and never descended (a glob whose literal prefix is a symlink is rejected outright), so an outside tree is neither read nor named. A path that does not exist, a glob that matches nothing, or an unreadable directory also answers a structured `400 DATA_ERROR` — the endpoint never returns a fabricated row for pattern text. Format detection uses the REAL file's extension (`filename extension matching`, **not AI**). `sample_name` is the real name with a paired-end marker (`_R1`/`_R2`, `_1.`/`_2.`) or else its recognized extension (`.fastq.gz`, `.fq.gz`, `.bam`, `.txt`, …) stripped. When there is NO paired-end marker and the extension is not in the format table, `sample_name` is `null` rather than a made-up stem — `mystery.xyz` reports `null`, while `mystery_R1.xyz` still reports `mystery` because the marker wins. `paired_with` echoes the mate's path when the scanned set contains a mutual pair and both files share a detected, non-unknown format; it is `null` otherwise. A scan finding more than 10 000 UNIQUE files — including a long explicit `paths` list, not just directory walks and globs; a file reached through several patterns or a directory matched by several `**` levels counts once — is a `400`, never a silently truncated list. A scan VISITING more than 10 000 unique directories — even directories that contain no files — is likewise a `400`: that bound limits the scan's work, so a pathological tree cannot make the endpoint arbitrarily slow before the file cap is reachable.

### Reference Discovery
```
POST /api/data/reference
Content-Type: application/json

{"genome": "hg38", "components": ["fasta", "gtf", "star_index"]}
```
Finds installed reference genome components and reports missing ones with download commands. `genome` must be a plain build name matching `[A-Za-z0-9._-]+` (not `.`/`..`, no `..` substring, no path separators, whitespace, or control characters); every component must be a known name (`fasta`, `gtf`, `star_index`, `bowtie2_index`, `bwa_index`) or a plain basename starting with an alphanumeric (`[A-Za-z0-9][A-Za-z0-9._-]*`, no leading `.`, no `..`, no separators). Unsafe values are rejected with `400 REF_ERROR` before any reference path is probed.

### Reference Status
```
GET /api/data/reference/status
```
Which common reference genomes have their expected components present at the standard `/data/references/` locations — the deterministic counterpart to the POST discovery above. Probed components per genome: `hg38` and `mm10` check `genome.fa`, `star` (STAR index directory) and `genes.gtf`; `mm39` checks only `genome.fa` and `star` (the `[[references]]` auto-build needs no annotation to construct an index). A genome counts as `installed` only when at least one probed component exists; builds with nothing on disk are reported under `missing_genomes`. Response shape (`components` is a legacy alias of `found` — both carry the absolute paths that exist on disk):

```
{
  "installed": [
    { "genome": "hg38", "components": ["/data/references/hg38/genome.fa", "..."],
      "found": ["..."], "missing_components": ["..."] }
  ],
  "missing_genomes": ["mm39"],
  "missing": ["/data/references/mm39/genome.fa"],
  "download_commands": ["# mm39: stage the expected files under /data/references/mm39 (genome.fa, STAR index) ..."]
}
```

`download_commands` carries staging *guidance*, not fetchable URLs: oxo-flow hosts no reference mirror. Point users at `reference_dir` + `[[references]]` auto-build in the workflow format for index construction.

### Data Perception
```
POST /api/data/perceive
Content-Type: application/json

{"paths": ["data/"], "description": "RNA-seq paired-end human samples"}
```
Data-profiling report built from paths (the SAME scanner as `/api/data/analyze`, with its glob/directory/max_depth semantics) or from a natural-language description. Powers the "what data do I have" panel. Path input fails closed exactly like Analyze Data: a nonexistent/unreadable path or a glob matching nothing is a structured `400 DATA_ERROR`, never a level-3 report with a fabricated "Scanned N files" claim. An existing path containing zero files is reported honestly (level 3, `Scanned 0 files`, a warning) with no format/`paired_end`/adapter claims. The old Level-1 "inferred from filenames" fallback is gone: it claimed files that never existed.

### Samplesheet Parsing
```
POST /api/data/samplesheet/parse
Content-Type: application/json

{"content": "sample,fastq_r1,fastq_r2,condition\nS1,a_R1.fastq.gz,a_R2.fastq.gz,ctrl"}
```
Parses pasted CSV/TSV samplesheet content into the standard column structure (`sample`, `fastq_r1`, `fastq_r2`, `condition`). The delimiter is detected from the header line — a tab makes it a TSV, otherwise a comma (semicolon-separated sheets are not supported and are rejected, not silently split on commas). Columns are mapped by header NAME, so a reordered standard sheet parses correctly; unknown columns are echoed in `detected_headers`. Returns `{ format: "standard", samples: [...], samples_count, detected_headers }` — the bridge from a spreadsheet to `[[sample_groups]]`. Malformed content is a structured `400 INVALID_SAMPLESHEET`, never a silent misparse: empty content, a header without a `sample`/`sample_name` column, a ragged row, an empty sample id, or a field that **begins** with a quote (the message names the row — the header is row 1). RFC 4180 quoting is deliberately not supported — a header or value that begins with `"` is rejected rather than silently keeping the quotes or splitting an embedded comma (re-export the sheet unquoted). A quote or backslash **inside** an unquoted field is literal data and is kept (sample ids such as `S"quote` parse; the TOML insertion step escapes them). A leading UTF-8 BOM is stripped, and a header-only sheet parses as zero samples.

### Verify Data
```
POST /api/data/verify
Content-Type: application/json

{"tree": "inputs/delivery-2026-10", "md5_content": "d41d8cd98f00b204e9800998ecf8427e  raw/S1.fq\nd41d8cd98f00b204e9800998ecf8427e  raw/S2.fq\n"}
```
Audits a delivered data tree against a vendor md5 sidecar — the web slice of the CLI's `oxo-flow verify-data` command. `tree` is workspace-relative (uploads live under `inputs/`, run workdirs under `runs/<id>/`; absolute paths and `..` are rejected). The sidecar arrives inline in the standard `md5sum` text format and is staged server-side; the CLI subprocess streams an md5 over every file.

Response is HTTP 200 even when drift is found — the counts ARE the finding:

```
{
  "tree": "inputs/delivery-2026-10",
  "matched": 12, "mismatched": 1, "missing": 0, "extra": 1,
  "entries": [
    {"file": "raw/S1.fq", "status": "matched", "expected": "d41d...", "actual": "d41d..."},
    {"file": "raw/S2.fq", "status": "mismatched", "expected": "aa...", "actual": "bb..."},
    {"file": "raw/unlisted.txt", "status": "extra", "actual": "cc..."}
  ]
}
```

`status` vocabulary: `matched`, `mismatched` (includes unreadable files, with a `note`), `missing`, `extra` (present but unlisted — always non-compliant). An `extra` entry may carry a `note` instead of an `actual` checksum in two cases: the file could not be read for checksumming, or a subdirectory of the tree could not be traversed at all (`tree walk failed` note — the audit is incomplete, the named path may be a directory, and the verdict has already failed with exit-equivalent `extra > 0`). An empty `md5_content` is rejected up front with `400 INVALID_SIDECAR` (`md5_content is empty — provide the vendor sidecar text`) — the web endpoint never fabricates an all-zero audit for an empty sidecar. A sidecar the CLI hard-rejects (malformed line, duplicate path, traversal) yields `400 INVALID_SIDECAR` with the CLI's stderr as detail. HTTP errors are otherwise reserved for infrastructure problems: `400 INVALID_TREE` (unknown path, traversal, or a tree whose path is, or passes through, a symlink under the user root — the same tenant-root containment as `base_dir`), `500 VERIFY_ERROR` (spawn failure or unparseable CLI output). Errors use the structured `{code, message, detail, suggestion}` shape. The inline sidecar counts against the server's default ~2 MiB JSON body limit (~50k entries); larger sidecars should be split by directory.

---

## Templates

```
GET    /api/templates
POST   /api/templates
GET    /api/templates/{id}
DELETE /api/templates/{id}
```
Built-in and user-created pipeline templates. System templates are read-only. The list endpoint does not accept filter query parameters.

---

## Plugins

### Validate Plugin
```
POST /api/plugins/validate
Content-Type: application/json

{"manifest": {"name": "...", "version": "1.0", "plugin_type": "rule"}, "trusted_keys": {"key1": "hex..."}}
```
Validates a plugin manifest and optionally verifies its HMAC signature against trusted keys. Returns `{ valid, name, version, plugin_type, signature_valid, errors }`.

---

## AI (Phase 2 — calls deterministic APIs above)

```
POST /api/ai/translate          # NL intent → validated .oxoflow (JSON response)
POST /api/ai/translate/stream   # Same, streamed over SSE (progress → done events)
POST /api/ai/explain            # Explain run failure + suggest fix (run owner or admin)
POST /api/ai/interpret          # Interpret results with caveats (run owner or admin)
POST /api/ai/optimize           # Optimize pipeline parameters (pipeline reader via id; owner-supplied TOML unaffected)
GET  /api/ai/config             # Get AI provider configuration (public; authenticated admins see provider/model)
POST /api/ai/config             # Update the shared provider (admin-only outside personal mode)
POST /api/ai/test               # Test the provider (admin-only outside personal mode)
GET  /api/ai/config/user        # The acting user's private provider config
PUT  /api/ai/config/user        # Set the acting user's private provider config
GET  /api/ai/config/server      # Server-level provider config (admin-only outside personal mode)
PUT  /api/ai/config/server      # Set the server-level provider config
GET  /api/ai/config/effective   # Shared runtime + per-tier provenance (a caller's private row overrides it for that caller; endpoint/model redacted for non-admins)
GET  /api/knowledge/tools       # Tool catalog the AI can call
GET  /api/knowledge/skills      # Skill catalog the AI can follow
```

Both knowledge endpoints accept `?q=<query>&limit=<1-50>` (default 20).
`/api/knowledge/tools` treats an empty `q` as a browse: it returns the
first `limit` Bioconda entries. `/api/knowledge/skills` tokenizes the
query and ranks matches (rare terms first); an empty or unmatched `q`
returns an empty `skills` array — `total` is always the full catalog
size, not the hit count.

The translate endpoints take `{ "intent": "<natural-language description>",
"context": { "data_analysis_id": "<uuid>" } }` — `intent` is REQUIRED (sending
only a `prompt` field fails deserialization); `context` is optional.

Provider construction happens on the request path. If the provider's
timeout-bearing HTTP client cannot be initialized at runtime (a TLS/transport
initialization failure), the request answers a structured
`500 {code: "AI_PROVIDER_INIT_FAILED"}` envelope instead of panicking the
handler task; `detail` carries only the sanitized error category — never an
endpoint URL or credential — and `suggestion` points at the server's
HTTP/TLS runtime. Every successfully constructed client keeps the 10 s
connect timeout and the `OXO_FLOW_AI_TIMEOUT_SECS` request timeout.

`POST /api/ai/test` requires a JSON request body — send `{}` when no
overrides are needed (a bodyless request answers `400 INVALID_BODY`). The
probe ignores provider fields in the body; it tests the resolved runtime
provider (or answers `provider: "disabled"` without dialing out under the
pin). The body is documented in the OpenAPI spec as `AiConfigRequest`.

`POST /api/ai/translate` (the non-streaming variant) budgets the WHOLE
generation — every tool and validation round — at
`OXO_FLOW_AI_TIMEOUT_SECS` (default 300 s). The route budget fires one
second before the provider client's per-request timeout, and a
timeout-class provider error is classified into the same answer, so the
documented response holds whichever timer expires first. When the budget
expires it answers `504 {code: "AI_TIMEOUT"}` with the standard
`{code, message, detail, suggestion}` body, and `suggestion` names the knob.
Use `POST /api/ai/translate/stream` for generations expected to run longer:
the SSE route is not capped by this total budget. A client that disconnects
mid-generation flips the generation's cancel flag; the orchestrator stops at
its next cancel point and archives one `Failed` session with the reason
`cancelled by caller` (no further provider call runs, and the stream does not
archive a second time).

`POST /api/ai/explain`, `POST /api/ai/interpret`, and
`POST /api/ai/optimize` run their single provider call under the same
non-streaming route budget (`OXO_FLOW_AI_TIMEOUT_SECS`): a spent route
budget or a timeout-class provider error answers `504 AI_TIMEOUT` (with the
last attempted provider and model in `detail`), while any other provider
failure answers `400` with the route's `AI_EXPLAIN_ERROR`,
`AI_INTERPRET_ERROR`, or `AI_OPTIMIZE_ERROR` code and a sanitized message
naming the provider and the attribution category (for example
`provider error (HTTP 500)`). The raw provider error — endpoint URL,
upstream response body — stays on the server log at DEBUG only. Chat
provider failures are sanitized the same way on the JSON route
(`CHAT_ERROR`) and the SSE `error` event.

### Translate provider attribution and fallback

The translate endpoints are the only web AI surface with a cross-provider
fallback chain (chat resolves the acting user's provider once). By default
(`auto`) the chain is: the acting user's provider → the configured runtime
provider → env-discovered Claude/OpenAI/Ollama (the env-discovered OpenAI
candidate is skipped when the runtime is itself an OpenAI-family provider —
`openai` or `openai-responses` — because both share `OPENAI_API_KEY`).
Every successful response
(JSON body, and the SSE `done` payload) carries additive attribution
fields next to the existing payload:

```json
{
  "provider": "openai",
  "model": "qwen3.8-flash-next-nothink",
  "fallback_used": true,
  "attempts": [
    { "provider": "openai", "model": "qwen3.8-flash-next-nothink", "success": false,
      "reason": "provider error (HTTP 502)" },
    { "provider": "claude", "model": "deepseek-flash[1m]", "success": true, "reason": null }
  ]
}
```

`provider`/`model` name the backend that actually produced the returned
pipeline, `fallback_used` is true only when an earlier provider failed, and
`attempts` preserves order and each failure reason. A cache hit returns the
original generation's attribution. The translate request cache is keyed by
the structured `(user_id, intent, data_summary)` tuple and is cleared on AI
configuration changes — a shared/runtime change clears every entry, a
user's own change clears that user's entries — so a config change never
keeps serving a pre-change generation (issue #1783). Every fallback logs a WARN naming the
from/to provider, model, and prior failure. When every attempt fails, the
`400 AI_TRANSLATE_ERROR` message names the last provider/model and the
orchestrator cause (for example `Agent exceeded max rounds (10)`). A
provider-side timeout's `504 AI_TIMEOUT` `detail` names the last attempted
provider; expiry of the whole-route budget returns the generic 504 detail
(the chain future is dropped before the last attempt is known).

**A billed attempt is terminal.** Failures that may already have billed the
provider — max-round exhaustion, an empty or invalid response, a tool error
(`AiError::may_have_billed`) — stop the chain instead of trying the next
candidate, so a second credential cannot pay twice for one generation. Only
failures with no completion evidence fall through: network errors,
authentication failures, rate limiting, HTTP 5xx, and timeouts. This is why
the example above uses a 502: an `Agent exceeded max rounds` attempt cannot
be followed by a successful fallback, it ends the request with the exhausted
chain `400`.
No API key or endpoint URL is ever included in these fields, attempts, logs,
or errors. Transport/HTTP failures are reduced to a sanitized category
(`network error`, `authentication failed`, `provider error (HTTP 502)`,
`request timed out`, `Agent exceeded max rounds (N)`, …) before they enter
`attempts[].reason`, the 400 message, or WARN logs — reqwest's
URL-carrying `Display` text never reaches a caller.

Set `OXO_FLOW_AI_FALLBACK=disabled` to limit the chain to the first usable
provider (the acting user's, else the runtime) — an explicit provider pin
then cannot spend a different credential. An explicit
`OXO_FLOW_AI_PROVIDER` alone does NOT disable the chain (the `auto` default
keeps it for resilience), so this knob is the absolute-pin switch.
Unrecognized values warn and keep `auto`. The default remains `auto` for
backward compatibility.

`GET /api/ai/config` stays public for anonymous feature discoverability:
non-admin callers outside personal mode (team/hpc) — including anonymous
callers — receive only
`{provider: "", model: null, api_url: null, is_configured}`. Personal mode
has no sign-in at all (loopback, single local user), so its callers always
receive the unmasked payload — the exception the SPA settings page relies
on. Presenting a
valid credential opts the request into normal authentication, so an admin
sees the configured provider, model, and URL (never the API key); an invalid
credential is rejected with `401` rather than silently downgraded to the
masked anonymous payload.

`POST /api/ai/test` reports the resolved backend AND the model that was
actually probed: `{success, message, provider, model}`. `model` is `null`
only when no provider is resolved (the pinned-disabled path); it is never
redacted in personal mode, where the local operator already sees the full
configuration. The endpoint is admin-only outside personal mode (a probe
spends money), so the model id is never exposed to an unprivileged caller.
API keys and key prefixes are never returned.

### Provider metadata is role-gated

Outside personal mode, provider metadata is admin-only:

- `GET /api/ai/config` is the public discoverability surface and stays the
  strictest mask: anonymous and non-admin callers receive only
  `is_configured` (`provider: ""`, `model: null`, `api_url: null`);
  authenticated admins see the full resolved configuration.
- `GET /api/ai/config/effective` is authenticated. Non-admin
  `user`/`viewer` callers receive the resolution chain's provider NAMES and
  enabled state, but `effective.model`, `effective.api_url`,
  `tiers.env_model`, `tiers.env_url`, `tiers.server_model`,
  `tiers.server_api_url`, `tiers.user_model`, and `tiers.user_api_url`
  are `null` — the endpoint
  URL identifies the internal AI proxy/gateway and the model id discloses
  the provider's shape. Admins receive the full chain.
- `GET /api/ai/config/user` returns a row the caller saved themselves in
  full (it is their own configuration). When no per-user row exists, the
  endpoint mirrors the SHARED runtime; that mirrored `api_url` and `model`
  are redacted for non-admins the same way. Its `effective_configured` flag
  is the caller-effective usability state (see below) and is computed from
  the acting caller's own resolution, so it is never redacted.
- `GET /api/ai/config/server` and `PUT /api/ai/config/server` stay
  admin-only (403 `ACCESS_DENIED` otherwise), as does the runtime-only
  `POST /api/ai/config`. `PUT /api/ai/config/user` is **not** admin-gated:
  it writes only the acting user's own row (outside personal mode a
  non-admin's save is persisted but not applied to the shared runtime —
  `applied_to_runtime: false`).
- API keys and key prefixes are never returned by any of these endpoints.

A non-disabled per-user row that cannot be used fails closed: a
key-requiring row whose stored key is absent, blank, or undecryptable, or
a row with an unknown provider name, resolves to the Noop/disabled provider
instead of borrowing the shared runtime, so chat and the single-provider
actions answer `503 AI_NOT_CONFIGURED` and translate refuses shared
fallback candidates for that caller. A `disabled` row still falls back to
the shared runtime. The accepted provider names are `claude`, `openai`
(Chat Completions), `openai-responses` (Responses API), `deepseek`, `ollama`,
and `disabled`; `openai-responses` requires `OPENAI_API_KEY` like `openai`
and is explicit-only — auto-detection never selects it from `OPENAI_API_KEY`.
`GET /api/ai/config/user` derives `api_key_set` and
`is_configured` from the decrypted non-blank credential (keyless `ollama`
is configured without a key; `disabled` and an unusable key are not), and
its no-row case mirrors the shared runtime with `api_key_set` false. Its
top-level `configured` field reports that stored-row state (the no-row
mirror included; `false` under `OXO_FLOW_AI_PROVIDER=disabled`), whereas
the additive `effective_configured` field answers whether a usable provider
resolves for the acting caller right now — computed through the same
per-user resolution `POST /api/chat/send` uses (`resolve_provider_for`:
the caller's own usable row, else the shared runtime fallback, else Noop;
the pin, a fail-closed keyless row, an unknown provider, or an
unconfigured shared runtime all yield `false`). A `disabled` per-user row
therefore reports `configured: false` while `effective_configured: true`
when the shared runtime is usable, and a team non-admin's own saved key
reports `effective_configured: true` while the shared runtime stays
unconfigured.
`GET /api/ai/config/server` reports `requires_reauth` true with an
explanatory `message` when the stored row names a supported key-requiring
provider whose credential is missing, blank, undecryptable, or whose
provider name is unknown, so the Settings page can ask for re-entry.

Personal mode is loopback single-user (no roles), so its local callers keep
the unmasked view — the exception the SPA settings page relies on.
`GET /api/ai/config/effective` rejects an unauthenticated caller with the
normal `401` auth gate.

The config endpoints form a three-level resolution chain: a user's private
provider overrides the server-wide one, which overrides environment
variables. `GET /api/ai/config/effective` shows the tier provenance and the
shared runtime: `effective` is the process-global registry — the provider a
caller uses when they have **no** private row; a caller with a saved private
row resolves that row instead (`provider_for()`), so `effective` is not
necessarily what that caller's request would use. Each `tiers.*` entry is
read from its own source — `tiers.user_*` from the caller's DB row,
`tiers.server_*` from the shared `user_id IS NULL` DB row (never from the
active runtime, which may be carrying an env or per-user override), and
`tiers.env_*` from the same provider-specific environment resolution the
runtime uses (`OPENAI_MODEL` — shared by `openai` and `openai-responses`,
`ANTHROPIC_MODEL`, `OLLAMA_MODEL`,
`OXO_FLOW_AI_MODEL`, the matching base-URL
variables, and `OXO_FLOW_AI_PROVIDER`; credential auto-detection fills in
the provider name when no explicit selection is set). The env tier reports
only values the environment supplies — a provider's built-in default model
or endpoint is never attributed to it — and an explicitly selected env
provider is reported even before its credential exists (so
`tiers.env_provider` can name a provider while `effective` is still
`disabled`). The `effective.model` field is the
model the active backend was actually constructed with: an explicit config
model wins, otherwise the environment override (`ANTHROPIC_MODEL`,
`OPENAI_MODEL`, `OLLAMA_MODEL`, `OXO_FLOW_AI_MODEL`) or the provider
default is reported — it is `null` only when no provider is configured.
`GET /api/ai/config` returns the same resolved model. API keys are never echoed back — the
per-user config row marks `api_key_set` instead. Rows are encrypted at rest only when
`OXO_FLOW_MASTER_KEY` is configured; without it, the local database uses the
documented plaintext compatibility mode.

There is deliberately no DELETE endpoint: resetting a tier means saving
`provider: "disabled"` through the same PUT endpoints. A disabled user-tier
row makes that user fall back to the shared runtime; a disabled server-tier
row disables the shared runtime (immediately via the same reconfiguration
path, and again on the next startup when the row is restored). Omitting
`provider` in a PUT body defaults to `"disabled"`, so a save that only flips
a toggle must carry the current provider over (the bundled Settings page
does exactly that).

The bundled Settings page's primary **Save** is role/state-aware: an admin
(and the personal-mode local operator) writes the durable shared tier
`PUT /api/ai/config/server`, which the server also applies to its runtime,
and then syncs the acting user's private row through
`PUT /api/ai/config/user` — because `provider_for()` prefers a private row
for that caller's requests, and personal mode's startup restore prefers the
pseudo-user `"default"` row (team/hpc modes read only the server row —
`user_id IS NULL` — so a user named `default` never becomes the shared
runtime provider on restart). The server save itself also mirrors the shared
values into the acting user's row (the personal-mode `"default"` row, or a
team admin's private row), preserving that row's advanced toggles, so the
two tiers agree immediately after a shared save (API-only clients get the
same consistency). A later user-tier save — the advanced-options button or
any API client — can still diverge the private row, and that tier retains
its documented per-caller precedence. The primary Save is an explicit shared
configuration action: it also overwrites an acting user's private row that
was set to `provider: "disabled"` (the personal fallback marker).

The blank-key contract is explicit and applies to **both** PUT endpoints:
a blank `api_key` means **keep the stored key only when the durable row
names the same provider and that key decrypts to a non-blank credential**.
Switching providers with a blank key has no reusable key, so one vendor's
credential is never sent to another vendor's endpoint, and the switch
overwrites any stale key with an empty value. On the shared tier, personal
mode may still promote the acting pseudo-user's stored key when it belongs
to the requested provider; otherwise the server tier rejects with
`400 AI_KEY_REQUIRED` (the administrator must type the key). On the user
tier, `PUT /api/ai/config/user` rejects a blank key for a key-requiring
provider with `400 AI_KEY_REQUIRED` in both personal and team modes unless
the stored row is the same provider and holds a usable key. Keyless
providers (`ollama`) and `disabled` are exempt; saving either stores an
empty credential and clears any stale key from a previous provider. A
keyless row is never silently accepted for a key-requiring provider,
because startup restore skips such rows and the saved shared provider would
be lost.

A non-admin `user`/`viewer` writes only
their own row through `PUT /api/ai/config/user` and never calls the
admin-only runtime endpoint `POST /api/ai/config`. The bundled SPA gates
its AI entry points (the Dashboard AI card and the chat composer on
`/chat` and the editor assistant) on the caller-effective state through
one shared helper: it reads `GET /api/ai/config/user` and prefers
`effective_configured` (falling back to `configured` when the field is
absent), falling back to the shared `is_configured` from
`GET /api/ai/config` only when the user call fails, and disables the UI
fail-closed (`false`) when both calls fail. Both PUT responses carry
`{status, provider, applied_to_runtime, disabled_by_env}` — under
`OXO_FLOW_AI_PROVIDER=disabled` the row persists while
`applied_to_runtime` stays `false`, and the page reports the saved-but-
pinned state instead of treating the pin as a failed save.

The primary Save is not transactional across tiers: if the personal/admin
mirror write (or the SPA's second PUT) fails after the shared tier was
written, the handler returns an error while the shared row and runtime keep
the new value. The state is recoverable — the next Save rewrites both tiers —
and no rollback is attempted; the shared tier is the primary write.

Provider names are validated before either configuration endpoint writes
to storage. An unsupported name returns `400 INVALID_AI_PROVIDER` and
leaves the existing configuration untouched. If storage succeeds but the
runtime cannot activate the new provider, the endpoint returns
`500 AI_RECONFIGURE_FAILED`; the durable row remains available for the
next startup, but the caller must correct the provider settings rather
than assuming the running process switched.

`api_url` is SSRF-screened before any configuration endpoint writes to
storage (issue #1779): `PUT /api/ai/config/user`, `PUT /api/ai/config/server`,
and `POST /api/ai/config` reject a non-`http(s)` scheme, a `localhost`/
`.localhost`/`.local`/`.internal` host, and any literal IP in forbidden
address space (loopback, private, link-local, unspecified, multicast,
broadcast, CGNAT, ULA, NAT64, 6to4, and IPv4-mapped forms) with
`400 INVALID_AI_API_URL` — the structured `suggestion` names the
`OXO_FLOW_AI_FETCH_ALLOW` exemption and the personal-mode rule, and the
stored row is left unchanged. The screen is syntactic and DNS-free (a save
never resolves the host). Team/hpc mode rejects loopback; **personal mode
keeps allowing loopback** (the single-user local deployment and its
documented local Ollama endpoint). Every host listed in
`OXO_FLOW_AI_FETCH_ALLOW` is exempt in any mode. The same screen runs as
defense in depth in `resolve_provider_for` (a disallowed stored URL fails
closed as Noop with no shared fallback) and `restore_ai_config_from_db`
(a disallowed stored row is skipped), and the provider HTTP client never
follows redirects (`reqwest::redirect::Policy::none()`), so a public
endpoint answering 3xx cannot become a same-origin probe of an internal
target. Operator-trusted env vars (`OXO_FLOW_AI_API_URL`, `OPENAI_BASE_URL`)
and the CLI are outside this screen.

Startup restore (`restore_ai_config_from_db`) reads its provider row from
storage. A storage error on that read logs a warning (with the driver error
only — never the row's URL, model, or key) and leaves the remaining
configuration tiers (platform file, environment) in control; it never
reconfigures the runtime from partial data.

### Pinned disabled AI (`OXO_FLOW_AI_PROVIDER=disabled`)

An explicit `disabled` is an operator-level switch: it outranks every
configuration tier and every runtime update. While it is set:

- `POST /api/ai/config` (runtime-only for `provider`/`api_url`/`model`/
  `api_key` — applying to the live registry is its only effect; the CLI
  config file keeps its provider, endpoint, model, and credential and only
  its sampling `temperature` is persisted, issue #1785) returns
  `409 AI_DISABLED_BY_ENV` with the standard `{code, message, detail,
  suggestion}` shape.
- `PUT /api/ai/config/server` and `PUT /api/ai/config/user` still persist
  the row and return `200` with `applied_to_runtime: false` (provided the
  save satisfies the blank-key contract above — a key-requiring provider
  with no usable stored/request key answers `400 AI_KEY_REQUIRED` even
  while pinned): Settings stays usable and the saved configuration applies
  after an unpinned restart, but the pinned runtime is never reconfigured.
- `POST /api/ai/test` returns `200` with `success: false`,
  `provider: "disabled"`, `model: null`, and a message stating that no
  connection was attempted. No provider is resolved and no HTTP client is
  constructed.
- `GET /api/ai/config` and `GET /api/ai/config/effective` report
  `provider: "disabled"` / `is_configured: false`. The per-user and
  server reads add `disabled_by_env: true` and report the effective
  `configured` as `false` (the per-user read also reports
  `effective_configured: false`, because the pin resolves every caller to
  Noop); the stored row is still returned so the Settings page can show
  what is saved.
- Generation, chat, explain, interpret, and optimize keep answering
  `503 AI_NOT_CONFIGURED`.

Lifting the pin requires restarting the server without the variable (or
with a provider name); runtime-only configuration saves (`POST
/api/ai/config`) are rejected, not queued, while it is set.

### The CLI config file is never rewritten by web configuration

The web server owns sampling configuration in its own tiers (DB rows,
the platform config file, environment) but never the CLI config file
`~/.oxo-flow/ai_config.json` (issue #1785). Every web-originated registry
reconfiguration — `POST /api/ai/config`, `PUT /api/ai/config/server`,
`PUT /api/ai/config/user` when applied to the runtime, `restore_ai_config_from_db`
at startup, and the platform `[ai]` tier — persists **only the sampling
`temperature` field** of that file. It never writes or clears its
`provider`, `api_url`, `model`, or `api_key`: an operator's saved CLI
provider, endpoint, model, and key survive every web save, DB restore, and
startup tier byte-for-byte, and the next `oxo-flow ai ...` CLI call keeps
resolving that saved provider.

The narrow writer's contract: an existing JSON object keeps every other
field as stored and only `"temperature"` is set (an already-equal value, or
a `null`/absent temperature being cleared, leaves the file untouched); a
missing file is created atomically as a temperature-only config
(`{"provider":"","api_key":"","api_url":"","model":"","temperature":v}`)
whose empty `provider` reads back as "no saved provider tier" (see the
`AiConfig::from_global_file` silent empty-provider rule in the AI CLI
reference); clearing temperature on a missing file is a no-op and never
creates a file. An unreadable, invalid-JSON, or non-object file is left
untouched with a warning, and an invalid temperature is never written. The
CLI's own `oxo-flow ai setup` remains the only writer of the file's
provider, endpoint, model, and credential fields.

See [AI Translation Layer](ai-translation.md) for details.

---

## Chat (v0.8 AI Companion)

```
POST /api/chat/send        # Streamed chat over SSE
POST /api/chat/send/json   # Same, single JSON response
GET  /api/chat/sessions    # The acting user's chat sessions (most recent 20)
```

**Chat session persistence is best-effort**: a
completed reply is persisted to the chat session store and the endpoint
still succeeds if that write fails — the failure is logged as a warning.
`GET /api/chat/sessions` returns an empty list when session storage is
unavailable or a read fails (and logs a warning naming the user and the
error, issue #1784), so an empty history is not proof that no
conversation happened. The SSE/JSON response remains the source of truth
for the current turn; `message` on the `done` event repeats the chat-mode
reply so a lost stream frame cannot leave an empty bubble.

### Intent routing

Chat requests are classified before any generation work happens, by a
deterministic keyword/pattern classifier (`domains/chat/intent.rs`) — no
extra model call, so routing never doubles a request's token cost. The
decision is returned as the `mode` field:

| Mode | Trigger | Behavior |
|------|---------|----------|
| `pipeline` | Pipeline vocabulary (workflow/pipeline/rules/TOML/DAG, omics assays, file formats, tool names); a product name plus a workflow artifact or production cue ("generate an oxo-flow workflow for X"); an IMPERATIVE-SHAPED request leading with a production verb (build/create/design/generate/write/convert/translate/…) or carrying "for me"; run-diagnosis wording; an attached `data_paths`/`samplesheet`; or an explicit `run_id` scope | The existing `PipelineGenAgent` loop: validated `.oxoflow` TOML plus `toml_content`, `rules`, and `dag` |
| `chat` | Greetings/small talk; any INTERROGATIVE-SHAPED turn that is not imperative-shaped — a trailing `?` or a leading what/why/how/where/who/is/are/does/can/explain/tell-me — including when it names the product or pipeline vocabulary; usage verbs (run/execute/update/edit/add/show) without a workflow artifact; meta-instructions ("Reply with the single word OK.") | One plain-text completion; `message` carries the reply; **no** pipeline generation |

The classifier's rules, in order:

- A bare product name (`oxo-flow` / `oxoflow`) is NOT pipeline intent. It
  counts only when the same message also carries a workflow artifact
  ("oxo-flow workflow") or a production cue (build/create/generate/write/
  design/convert/translate, …). "run oxo-flow" and "I want to run
  oxo-flow" are chat.
- An interrogative-shaped turn is chat even when it mentions pipeline
  vocabulary or the product, unless it is imperative-shaped. "What is a
  pipeline?", "How do I build a pipeline?", "Can you explain how to build
  a pipeline?", "Does oxo-flow update automatically?", and "Can oxo-flow
  edit workflows?" are chat; "Build me a pipeline?", "generate an oxo-flow
  workflow for X", and "Can you build a pipeline for me?" are generation
  (leading production verb or explicit "for me").
- Weak operational verbs — run, execute, update, edit, add, show — imply
  generation only next to an actual workflow artifact AND outside an
  interrogative shape: "run my samples" and "show me my data" are chat,
  while "run my workflow" and "update my workflow" are generation.
- A leading politeness marker (`please`) is transparent: it is not an
  interrogative word and does not hide the verb after it. "Please build a
  pipeline", "Please run my workflow", and "Please update my workflow" are
  generation; "Please explain how to build a pipeline" stays chat.

`context.data_paths` / `context.samplesheet`
and a request-level `run_id` always force generation (data analysis and
run diagnosis need the tool loop). `context.intent` is a pipeline label
hint only — it never changes the route, so the SPA's page name cannot turn
conversational turns into pipelines. Run-diagnosis wording ("why did my run
fail?") is checked before the interrogative override, because it needs the
tool loop.

### `POST /api/chat/send/json` — response shapes

Chat intent (one provider completion, no workflow):

```json
{ "mode": "chat", "message": "OK" }
```

Pipeline intent (the existing fields are unchanged; `mode` is added):

```json
{
  "mode": "pipeline",
  "pipeline_id": "…",
  "toml_content": "[workflow]\n…",
  "intent": "RNA-seq analysis",
  "data_report": null,
  "validation": { "valid": true, "errors": [] },
  "rules": [ … ],
  "dag": { "nodes": [ … ], "edges": [ … ], "parallel_groups": [ … ] }
}
```

Chat provider failures are sanitized on every transport: the JSON route
answers `400 CHAT_ERROR` with a message naming the provider and the
attribution category (for example `provider error (HTTP 500)`), and the SSE
`error` event carries the same sanitized text. A provider-client timeout
is classified into the route's `504 AI_TIMEOUT` answer on the JSON route;
the full provider error stays on the server log at DEBUG only.

### `POST /api/chat/send` — SSE event contract

The stream opens with a `ready` handshake, then forwards the real agent
loop (tool rounds, validation rounds) as typed events:

| Event | Payload | Meaning |
|-------|---------|---------|
| `ready` | `{keepalive_secs, idle_timeout_secs, mode}` | Handshake, sent before the first provider call. `keepalive_secs` is the comment-frame cadence; `idle_timeout_secs` (`3 × keepalive_secs`) is the **client watchdog budget** — silence longer than this means the connection is dead (proxies can drop it silently), and the client must abort and offer a retry rather than spin forever. `mode` is the intent route (`chat` or `pipeline`), so the client can pick its renderer up front. |
| `status` | `{message}` | Human-readable phase (`planning`, `executing tools`). Pipeline mode only. |
| `progress` | `{round, max_rounds, step, tool, elapsed_ms, prompt_tokens, completion_tokens}` | Structured loop progress, emitted at every phase boundary: `step` is `plan`, `generate`, `tool` (with `tool` naming the running tool), or `validate`. `elapsed_ms` is measured from loop start; token counts are cumulative. Clients render this to distinguish "slow" from "dead". Pipeline mode only. |
| `tool_call` | `{name, args}` | The model requested a grounded tool call. Pipeline mode only. |
| `tool_result` | `{name, summary}` | The tool finished; `summary` is a truncated preview (errors ride here too). Pipeline mode only. |
| `text` | `{chunk}` | One complete round response (token-level streaming is not implemented). Pipeline mode emits it for assistant prose returned alongside tool calls — before the `executing tools` status — as well as for the final reply. In `chat` mode this carries the whole plain-text reply. |
| `action` | `{action_type, data}` | Structured action — `pipeline_ready` carries the validated TOML and its validation result. Pipeline mode only; chat turns never emit it. |
| `error` | `{code, message}` | Terminal failure (`CHAT_ERROR`, `AI_NOT_CONFIGURED`, `EMPTY_MESSAGE`). In pipeline mode the loop aborts and its transcript is archived with `outcome: "Failed"` and the reason. |
| `done` | `{session_id, mode, rounds, prompt_tokens, completion_tokens}` / `{session_id, mode: "chat", message}` | Terminal success marker. Pipeline mode: always sent after `action`, clients stop reading here. Chat mode: `message` repeats the full reply (so a lost `text` frame cannot leave an empty bubble), and the token counters are omitted. The early `EMPTY_MESSAGE` / `AI_NOT_CONFIGURED` error paths also terminate with `{session_id, mode}`. |

Transport behavior:

- Keep-alive **comment frames** (`: ping`) are emitted every 15 s. They are
  not events, but they are bytes on the wire — an inactivity watchdog must
  treat them as traffic so a slow but healthy generation (8–14 minute runs
  are normal) is never cut off.
- Each provider request is bounded by `OXO_FLOW_AI_TIMEOUT_SECS` (default
  300 s). A stalled endpoint surfaces as an `error` event within that budget,
  never as an indefinite hang.
- A client that disconnects mid-generation flips the loop's cancel flag; the
  orchestrator stops between provider calls and before each tool rather than
  burning paid rounds nobody is reading. The aborted run is archived (below).
- The browser-side watchdog is derived from `ready.idle_timeout_secs`; on
  expiry the client aborts the fetch, renders the error with a Retry action,
  and re-enables the send button.
- `POST /api/chat/send/json` (the non-streaming variant) is subject to the
  same whole-generation route budget as `POST /api/ai/translate` (described
  in the AI section above): every tool and validation round budgeted at
  `OXO_FLOW_AI_TIMEOUT_SECS` (default 300 s), firing one second before the
  provider client's per-request timeout, with `504 {code: "AI_TIMEOUT"}`
  when it expires. The SSE route above is not capped by this total budget;
  use it for generations expected to run longer.

### Chat session archives

Every agent-loop run — successful or aborted — is persisted under
`.oxo-flow/ai_sessions/` as `<timestamp>-<command>-<id>.json`; set
`OXO_FLOW_AI_SESSION_DIR` to redirect the archive (tests and CI point it at
a scratch directory so a run never writes into an operator's real archive).
Successful generations archive `outcome: "Success"`; a run that fails
archives `outcome: "Failed"` with an `error` reason (the post-mortem
record). A run aborted by a JSON route's total budget (the `504 AI_TIMEOUT`
path) also archives `outcome: "Failed"` with the timeout reason — the route
timer drops the orchestrator future before it can archive its own failure,
so the route writes the synthetic record. Writes are temp-sibling + atomic
rename, so a reader never observes
a truncated file. Pruning
only reclaims archives older than ten minutes, so a fresh failure record — or
the file an operator is inspecting — is never rotated out by concurrent
writers. A client disconnect on the streaming routes (`POST /api/chat/send`
and `POST /api/ai/translate/stream`) cancels the agent loop and persists one
`Failed` archive with `cancelled by caller` — the streaming translate route
included since issue #1782. Chat-intent replies do not run the agent loop and therefore produce
no archive; they are appended to the chat session store like every other
assistant message.

### AI provider probe

`POST /api/ai/test` is **single-flight**: concurrent callers share one
outbound provider round-trip (queued behind an async mutex) and a result
younger than 10 seconds is reused. The probe calls the provider directly and
never writes an `ai_sessions` archive, so repeated settings checks cannot
pollute the audit trail or trip the provider's rate limiter.

---

## OAuth

```
POST /api/auth/oauth/authorize   # Begin the OAuth flow → provider authorize URL
POST /api/auth/oauth/callback    # Provider callback → session token
```

The redirect URI is `OXO_FLOW_OAUTH_REDIRECT_URI` when set; otherwise the
default derives from the port the server actually bound —
`http://localhost:{bound_port}/api/auth/oauth/callback` (`oxo-flow serve`
defaults to 8080, `oxo-flow-web` to 3000), falling back to the 3000 constant
`http://localhost:3000/api/auth/oauth/callback` only when no port has been
bound yet (see the environment table in `AGENTS.md`). Both endpoints resolve
it with the same precedence — an explicit request value, then the environment
variable, then the bound-port default — and the callback may echo it as
`redirect_uri`; whichever value the callback presents must equal the one the
state was issued for.

### State binding and single use

`POST /api/auth/oauth/authorize` issues a CSRF `state` bound server-side to
`(provider, redirect URI, issued-at timestamp)`. The callback verifies AND
consumes it in one atomic delete, before any token exchange:

- unknown, malformed, or already-consumed (replayed) state →
  `400 {code:"OAUTH_INVALID_STATE"}`;
- a state older than the 10-minute TTL → `400 {code:"OAUTH_INVALID_STATE"}`
  with an "expired" message;
- a state issued for a different provider or a different redirect URI →
  `400 {code:"OAUTH_STATE_MISMATCH"}`.

A mismatched binding still consumes the state: it can never be retried, and
two concurrent callbacks can never both validate the same value.

### Browser binding

The state is also bound to the browser that started the flow, closing the
login-CSRF variant where an attacker starts an authorize flow, obtains a
valid state, and tricks another browser into completing the callback:

- `POST /api/auth/oauth/authorize` generates a random per-flow binding value
  and returns it as the `oxoflow_oauth_binding` cookie — `HttpOnly`,
  `SameSite=Lax`, `Path` scoped to the OAuth routes (the parent of the
  request path, e.g. `/api/auth/oauth`), and `Max-Age=600` (the state TTL).
  `Secure` is added only when the browser-facing callback origin is https;
  a plain-http localhost deployment never carries it, because browsers drop
  `Secure` cookies on http. The raw value is never returned in the response
  body; only its SHA-256 digest is stored next to the state row
  (`oauth_states.binding_hash`, with idempotent SQLite and PostgreSQL
  migrations).
- `POST /api/auth/oauth/callback` requires the cookie to hash to the stored
  binding. Missing, mismatched, or empty bindings — and historical rows
  written before the migration (empty digest) — answer the same
  `400 {code:"OAUTH_STATE_MISMATCH"}` as a provider/redirect mismatch. A
  browser-binding mismatch does not say which component failed; the binding
  is checked before the provider/redirect bindings for that reason. (The
  provider and redirect checks themselves name the expected value, by
  design — that is what makes a misconfiguration diagnosable.)
- A binding mismatch still consumes the state (single use). Handler-generated
  callback responses clear the cookie on success and failure; a request
  rejected by body extraction (malformed JSON → `400 INVALID_BODY`) answers
  before the handler, so that short-lived cookie simply expires.

The shipped SPA has no OAuth sign-in UI. A browser client that implements
the two steps must use same-origin requests so the browser stores and
returns the cookie automatically; non-browser API clients must capture the
`Set-Cookie` value from the authorize response and send it back on the
callback request.

Scope: this proves that a callback can only complete a flow started by the
browser presenting the same binding value — cross-browser completion and
cookie-less replay are rejected by the tests below. It is not a claim that
login CSRF is impossible in every threat model (e.g. an attacker able to
write cookies into the victim's browser is outside this control).

### Redirect allowlist

The redirect target's **origin** must appear in a server-side allowlist
derived from the origin configuration the server already trusts — there is
no separate OAuth-redirect setting:

- `OXO_FLOW_ALLOWED_ORIGINS` (comma-separated), or the built-in localhost
  origins when it is unset — the same list the CORS layer uses;
- the origin of the server-configured `OXO_FLOW_OAUTH_REDIRECT_URI`, or of
  the bound-port default fallback when it is unset, which every working
  deployment needs;
- the origin declared by `OXO_FLOW_PUBLIC_URL`, when set (reverse-proxy
  deployments).

Paths are not constrained — the provider's registered callback URI pins the
path, while the origin is what stops a crafted authorize request from
sending the authorization code to another host. An off-list target is
rejected with `400 {code:"OAUTH_REDIRECT_NOT_ALLOWED"}` at authorize time,
and again at callback time (defense in depth) if the configuration changed
between issue and callback.

The local user record is idempotent on the provider identity: the canonical
users row is keyed by the namespaced id `oauth:{provider}:{provider_user_id}`
(e.g. the ORCID iD), so re-login reuses the same row. Display names are NOT
unique across provider accounts — two ORCID accounts can share a given name —
so when a display name is already taken the row is persisted under a fallback
username derived from the unique provider id (`{provider}:{provider_user_id}`);
the login still succeeds and the session always resolves to a real user row.
When no storage backend is initialized the callback answers
`503 {code:"DB_ERROR"}`; when the user-row or session write fails it answers
`500 {code:"DB_ERROR"}`. Either way it never mints a session that would fail
closed on every subsequent request (see [Database errors](#database-errors)).

---

## Collaboration (Phase 3)

```
POST /api/pipelines/{id}/fork    # Fork into workspace (owner = session user)
POST /api/pipelines/{id}/share   # Share (link/public only; URL follows the actual transport)
POST /api/pipelines/import       # Import from oxo+http(s):// share URL
GET  /api/share/{token}          # PUBLIC landing payload (no session required)
```
`GET /api/share/{token}` powers the share landing page: pipeline identity,
DAG rule order, TOML, owner, expiry, and the most recent terminal run —
the token itself is the authorization. Expired links return `410`.
A storage error reading the owner or the recent terminal run answers
`500 DB_ERROR` (`owner: null` / `recent_run: null` mean the row is genuinely
absent, not that the read failed); a missing source pipeline returns `404`.

Share URLs minted by `POST .../share` use `oxo+http://` by default (the
server has no native TLS) and `oxo+https://` only when `OXO_FLOW_PUBLIC_URL`
declares a public HTTPS origin; the import endpoint accepts both schemes.
An override that carries its own mount path (e.g.
`https://flows.example.com/oxo-flow` behind a sub-path proxy) replaces the
local `--base-path` prefix instead of being appended to it.

In the SPA, an unauthenticated `POST /api/pipelines/import` redirects to `/login?reason=share-import&next=%2Fshare%2F<token>`: after signing in, the visitor resumes the share landing page they came from instead of the dashboard. `next` is honored only when it is a same-origin absolute path (leading `/`, never `//` or `/\`, no control characters or scheme); any other value is dropped and the login lands on `/`.

See [Collaboration](../how-to/collaboration.md) for details.

### Version History
```
GET  /api/pipelines/{id}/revisions        # Snapshot list (newest first, ≤ 50)
GET  /api/pipelines/{id}/revisions/{rev}  # One snapshot's full TOML
POST /api/pipelines/{id}/rollback         # {"revision_id": ...} — restore
```
`{rev}` is the snapshot's **UUID** (`id` in the revisions list), not an
ordinal — `GET /api/pipelines/{id}/revisions/1` is a `404`, not the first
snapshot. The same UUID is what `revision_id` takes on rollback.

Every save/update snapshots the previous content; rollback preserves the
current version as a new revision (nothing is lost).

Snapshot insertion is transactional with the pipeline write:
on create the row and its initial snapshot, and on update/rollback the row
write and its pre-write snapshot (plus the 50-row retention prune), commit
in one storage transaction. If the snapshot insert fails, the pipeline
write rolls back and the request fails — a successful response can never
be missing its revision row. The snapshots and the compare-and-swap both
run on SQLite and PostgreSQL. (The pre-existing `save_pipeline` upsert
used by fork/import does not write revision rows; fork/import copies carry
`revision = 1` and no history.)

## Run Administration

```
POST /api/runs/{id}/clean              # CLI clean on the run's workdir
POST /api/runs/{id}/resume-checkpoint  # CLI resume from .oxo-flow/checkpoint.json
```
`clean` is **terminal-only and never overridable from the web**: it deletes
the workflow's declared outputs in the run workdir, and the endpoint spawns
the CLI with `--force` (without it `clean` defaults to a dry-run listing), so
the safety guard is the web layer's own. A non-terminal run (`queued`,
`running`, `paused`) answers `409 RUN_NOT_TERMINAL` (the same code and shape
as retry), and so does a terminal run whose workdir is currently held by
**another** live run — a retry / resume-checkpoint / apply-repair successor
reuses its predecessor's workdir, so the terminal predecessor is refused while
that successor is live — or by a live non-web `oxo-flow` process holding the
workdir lock. If the spawned CLI still reports the workdir locked (a `run`
acquired the lock between the pre-checks and the spawn), the refusal maps to
the same structured `409 RUN_NOT_TERMINAL` instead of a `200` with a non-zero
`exit_code`. A terminal idle run answers `200` with the CLI output echoed.

`resume-checkpoint` continues an unfinished run in place as a NEW run row
(`{"max_jobs": 2}` optional; the quota charge uses this width, `1` when
omitted — see [Quota](#quota)). It spawns the CLI's `resume`, which re-attaches
to the scheduler jobs the checkpoint records through the profile the original
cluster run recorded: live jobs are waited for and verified
successes adopted. The endpoint deliberately passes no `--abandon-jobs`, so a
recorded job is never cancelled from the web surface; if unsettled jobs are
recorded and no usable profile exists, the spawned resume fails closed (the
row ends `failed`) rather than duplicating the work. Both are ownership-checked
like every other run endpoint.

## Webhooks

```
GET /api/webhook   # admin-only outside personal mode — { enabled, url, secret_set, events, signature_scheme }, secret never echoed
PUT /api/webhook   # admin-only outside personal mode — {"enabled": true, "url": "https://...", "secret": "...", "events": [...], "signature_scheme": "..."}
```
Runs POST a signed payload to the configured URL on terminal states. The
signature scheme is configurable:

- `hmac-sha256` — RFC 2104 HMAC (`X-OxoFlow-Signature: hmac-sha256=<hex>`).
  This is the default for a new web-server row and for a workflow `[webhook]`
  section.
- `sha256-keyed` — frozen `sha256(secret‖body)` compatibility. Existing
  web-server rows keep this scheme when an update omits `signature_scheme`;
  it is not the default for a new row.

An unknown or non-string `signature_scheme` returns
`400 INVALID_SIGNATURE_SCHEME` rather than being silently coerced. The PUT
response and subsequent GET report the scheme actually stored. The settings
UI exposes the choice and labels the legacy scheme as compatibility-only.

`events` is an exact subscription: a terminal run posts only the event it
actually reached, so `["workflow_completed"]` stays silent on a failed run
and `["workflow_failed"]` stays silent on a successful one. An empty list
(a saved `[]`, or a row predating per-event filtering) subscribes to both
terminal events. A stored `events` value that is not valid JSON logs a
warning (`webhook config events JSON is invalid`) and fails closed — it is
never defaulted to an empty list (which would broaden delivery to both
events): delivery is disabled until the row is fixed, and both `GET` and
`PUT /api/webhook` treat such a row (and an unreadable config read) as
unconfigured, so enabling delivery after that requires a fresh `secret`
(`400 WEBHOOK_SECRET_REQUIRED` otherwise).

Validation on `PUT`: `url` must parse as an absolute
`http://` or `https://` URL with a host (`400 INVALID_URL` otherwise — a
bare `https://` prefix no longer passes). Enabling delivery requires a
usable signing secret: either supply `secret` in the request or leave a
previously stored one in place (`400 WEBHOOK_SECRET_REQUIRED` otherwise) —
a webhook URL is a bearer credential, and unsigned delivery lets anyone who
learns the URL forge events. Disabling (`enabled: false`) never demands a
secret. A stored secret that fails to decrypt (e.g. the master key was
rotated) reads as absent: enable is refused until a fresh `secret` is
supplied — silently signing with an empty key would
produce forgeable deliveries.

Admin-only outside personal mode — the endpoint is shared infrastructure.

## API Keys

```
POST   /api/auth/keys       # {"name": "ci-bot"} → { id, name, key } (shown once)
GET    /api/auth/keys       # The acting user's key metadata: id, name, created_at, last_used_at (never the key or its hash)
DELETE /api/auth/keys/{id}  # Revoke immediately
```
Machine credentials: send `X-API-Key: oxo_...` instead of a Bearer session.
Keys resolve to the same ownership context (a key's requests see exactly
what its owner sees), are stored as SHA-256 hashes, and revocation is
immediate.

## Quota

Runs are admitted against a **durable, atomic** per-user quota. The limits
check and the run's resource reservation commit together in the storage
backend (SQLite/PostgreSQL), so two concurrent `POST /api/runs` can never
both pass a limit of one; counters survive server restart, and every server
instance pointed at the same database enforces the same numbers. Over-limit requests get `429 QUOTA_EXCEEDED` with the
violation list, and a rejected request never inserts a run row.

```
GET  /api/quota           # current limits and usage
PUT  /api/quota           # update limits (admin-only; personal mode bypasses admin checks)
```

`PUT /api/quota` accepts `{ max_concurrent_runs, max_total_threads, max_total_memory_mb, max_runs_per_day }` — all four fields are required (no defaults applied server-side). The limits are persisted through the storage backend (one singleton row), so they survive restart and apply to every instance; on a server running without storage the update stays process-local.
Usage is visible at `GET /api/quota` (`{ enabled, limits: {…}, usage: { active_runs, used_threads, used_memory_mb, runs_today } }`) and is read from the durable counters. `runs_today` is a rolling 24-hour window that restarts lazily on the next admission (a restart does not reset it). Every terminal path (completed/failed/cancelled) releases the run's reservation idempotently; reservations whose run row is terminal or missing are reclaimed at server startup.

**What a run is charged (peak concurrent demand, issue #1720).** A run's
thread and memory charge is what it can actually consume *at once*, not the
sum of every rule's declaration. The demand is computed on the effective
config — the same preflight order the CLI runs, on a clone so the request's
config is not mutated: `[defaults]` `threads` / `memory` fill every rule that
declares neither field, and fan-out constructs (`[[pairs]]` / `[[sample_groups]]`
/ `[[values]]`, scatter, transform, `input_groups`, `output_pattern`,
`expand_inputs`) are expanded with the same `expand_wildcards()` the CLI runs,
so the DAG, the peak, and the auto width reflect the **instances** the run
executes — a 50-sample rule is 50 independent instances, not one template
rule. Expansion is skipped — and the defaulted template DAG is charged — when
it would read disk at admission (the staging dir holds no data files:
`input_groups`, `transform.split.glob`, and `when` runtime file atoms such as
`file_exists`), when the projected fan-out exceeds the engine's combination
ceiling (`MAX_COMBINATIONS`, 100 000), when a `when_workdir` is set, or when
expansion fails, leaves deferred `output_pattern` consumers (instantiated only
at runtime from discovered files), or removes every rule.

The demand is an upper bound on concurrent demand at the spawned CLI's width:
for each rule, itself plus the top `width − 1` rules that are incomparable
with it in the DAG (neither depends on it nor is its ancestor), computed
independently for threads and memory (declared memory via
`effective_memory()`); the largest such sum over rules is the peak. A
sequential chain charges one rule's largest declaration regardless of width;
independent rules charge the top `width` rules; two heavy rules on parallel
branches can overlap and both count even at `width = 2`. `width` is the
concurrency the spawned CLI really uses: `max_jobs` as sent on the request
(`n` → `n`, also clamped by `[resource_budget] max_jobs` exactly like the
CLI; `0` → the same auto width `run -j 0` resolves to and `dry-run` prints,
computed from the expanded DAG and the host's cgroup-aware CPU count and
capped by `[resource_budget] max_threads` / `max_jobs`); on create, an
omitted `max_jobs` resolves to the endpoint's default **4** (the spawned
CLI runs `-j 4`, locally and remotely — see [Create Run](#create-run)).
Retry and apply-repair spawn without `-j` (width 1); `resume-checkpoint`
uses `max_jobs.unwrap_or(1)`. Statically `when`-gated-off rules are excluded (the
same predicate as the run plan, including the braced `{config.<key>}` form;
per-instance placeholders such as `{sample}` are never treated as gated
off). A workflow whose DAG cannot be built falls back to the all-rules sum.
The charge is then clamped to what this machine can run — the cgroup-aware
CPU count and memory ceiling (`detect_system_limits()`) — because the engine
clamps to the host anyway: a 3-rule sequential chain declaring `threads = 32`
and `memory = "200G"` per rule charges 32 threads (clamped to the machine) /
200 GB, not `96` threads / `600 GB`. The unclamped peak is kept separately as
the run's declared-resource ceiling (see
[Declared-resource enforcement](#declared-resource-enforcement)), so the
cluster host — which may be larger than the web server — still receives the
full declaration.

An over-limit admission answers `429` with all four structured fields:

```json
{
  "code": "QUOTA_EXCEEDED",
  "message": "Quota exceeded: Thread limit would be exceeded: 64+10 > 64 — see /api/quota for limits",
  "detail": "This run is charged 10 threads / 24576 MB (peak concurrent demand at width 4, bounded by this machine's limits: 16 CPUs, 65536 MB memory).",
  "suggestion": "Raise the per-user quota (admin: PUT /api/quota) or lower the run's max_jobs / declared threads, or wait for an active run to finish."
}
```

`detail` names the numbers that were charged, the width the peak was computed
at, and this machine's detected limits the charge was bounded by (a
memory-unknown host reads `memory unknown`), and the web editor shows the
whole error as a dismissible alert at the top of the editor (see [Build a
Workflow on the Web Canvas](../how-to/web-editor.md#validation-dry-run-run)).

### Declared-resource enforcement

Declared resources are enforced, not only counted:

- **Memory, Linux local runs**: when a workflow declares memory
  (`[rules.resources] memory`, or the deprecated per-rule `memory`), the
  executor installs `RLIMIT_DATA` on the spawned CLI and every rule
  subprocess at the run's peak concurrent declared memory — the peak
  concurrent demand described under [Quota](#quota), unclamped by the web
  host (issue #1720) — with a 512 MB floor so the engine itself can start.
  A process that allocates past the ceiling fails the allocation, so the
  rule dies and the run fails — observable rejection, not an advisory
  overage. The ceiling is forwarded unclamped, so a rule that declares more
  memory than this host has still gets its full declaration (on a host
  smaller than the declaration the operating system's own memory limit
  applies). Runs that declare no memory have no claim to enforce.
- **Operator-wide CPU / process ceilings (web spawn path, Linux)**: on top of
  the declared-memory ceiling the web spawn path can install two
  operator-wide `pre_exec` limits on the spawned CLI (and therefore its whole
  process tree), configured through the server environment rather than the
  workflow:

  - `OXO_FLOW_WEB_RLIMIT_CPU_SECS` — `RLIMIT_CPU`, in CPU-seconds.
  - `OXO_FLOW_WEB_RLIMIT_NPROC` — `RLIMIT_NPROC`, a per-real-uid process cap.

  Both default to unset, and `0` (or any unparseable value) means "do not
  install" — nothing changes unless the operator opts in, so a typo can never
  silently disable the ceiling. A process past `RLIMIT_CPU` is sent `SIGXCPU`
  (then `SIGKILL`), so a runaway rule fails observably instead of pinning a
  server core. `RLIMIT_NPROC` counts every process owned by the server's real
  uid, not just this run's tree — set it well above the server's steady-state
  process count (it is a fork-bomb backstop, not a per-run quota). Both are
  Linux-only; off Linux the install is a no-op.

- **Child environment allowlist (local web spawn path)**: the spawned CLI no longer
  inherits the server's environment. The web spawn path reuses the engine's own
  rule-shell policy (`apply_rule_env_allowlist`), so the child sees only
  `PATH`/`HOME`/`LANG`/`LC_*`, the engine's non-secret configuration knobs
  (e.g. `OXO_FLOW_TMPDIR`, `OXO_FLOW_MODULE_CACHE`, `OXO_FLOW_STRICT_PLACEHOLDERS`,
  `OXO_FLOW_MANIFEST_HASH_MAX_BYTES`, `OXO_FLOW_BIN`), and the explicitly
  declared passthrough names — never
  `DATABASE_URL`, `OXO_FLOW_MASTER_KEY`, provider keys, or MCP tokens. The
  passthrough contract is reproduced end-to-end: the server forwards both
  the `OXO_FLOW_ENV_PASSTHROUGH` list and the named variables themselves, so
  the CLI child's rule shells re-admit exactly the values an operator's
  direct `oxo-flow run` would see. This is
  the same policy the local executor already applied to rule shells, so the web
  path is no longer the weaker surface.
- **Other platforms**: Darwin rejects `RLIMIT_DATA`/`RLIMIT_AS` changes with
  `EINVAL`; there the local ceiling remains advisory (the quota counters
  still apply). See the follow-up tracking issue for portable enforcement.
- **Remote (cluster) runs**: the local process-tree rlimit cannot travel to
  the cluster host, so the remote wrapper instead forwards the declared
  ceilings as engine flags — `--max-memory <MB>` and `--max-threads <n>`,
  emitted only when the workflow declares them (a `0`/unset ceiling
  auto-detects remotely, exactly like a local run with nothing declared).
  The forwarded values are the unclamped peak concurrent demand (issue
  #1720): never clamped to the web host's machine, and never below the
  largest single rule's declaration (the cluster host may be larger than the
  web server). On the cluster host those drive the engine's scheduler
  `ResourcePool` and `check_budget_feasibility` gate, so a rule requiring
  more than the declared peak hard-fails before it is scheduled. The
  mechanism differs from a local Linux run (rlimit vs. scheduler budget) but
  both cap the same declared peak; the remote path additionally applies a
  thread ceiling, which the local web path does not (the engine auto-detects
  there).

### Tenant isolation and the run sandbox

Directory confinement to a per-user workspace is not an OS boundary: without
kernel help, a tenant-authored rule shell can open any path the *server
account* can open. `OXO_FLOW_WEB_SANDBOX=landlock` (Linux
5.13+) installs a kernel **Landlock** ruleset in a `pre_exec` hook on the
web spawn path, so the `oxo-flow` CLI — and every rule shell it spawns, by
inheritance — is restricted by the kernel itself, regardless of uid. The
grant set is:

- **read + execute**: `/usr`, `/bin`, `/sbin`, `/lib`, `/lib32`, `/lib64`
  (system binaries, dynamic libraries, locale data), the resolved engine
  binary and its parent directory, plus `OXO_FLOW_SANDBOX_READ_PATHS`
  (operator data/tool trees).
- **read + write + create**: the run workdir, the run scratch dir
  (`OXO_FLOW_TMPDIR`, defaulted to `<workdir>/.oxo-flow/tmp` per run),
  `OXO_FLOW_MODULE_CACHE` / `OXO_FLOW_ENV_STORE` when the operator set them,
  the engine's env-create lock dir (`$HOME/.oxo-flow/locks`), and
  `OXO_FLOW_SANDBOX_WRITE_PATHS`. Grant trees are shared across the server
  account's runs — grant data trees, never another tenant's workspace.
- **everything else is denied**: `/proc` (so the server's own environment
  cannot be re-read through `/proc/<pid>/environ` — the env allowlist alone
  would not survive that bypass), `/sys`, `/etc`, the server's `$HOME`, the
  workspace root, and other tenants' workdirs. `truncate(2)` and device
  ioctls are handled too, so neither is a bypass. The only device files
  granted are the minimal set every process needs — `/dev/null`, `/dev/zero`,
  `/dev/urandom`, `/dev/random` (read+write, as individual files); the rest of
  `/dev` stays denied. Sandboxed starts also pre-create the run scratch dir
  and run rule shells without rc/profile files (`--noprofile --norc`), so a
  denied `$HOME`/`/etc` cannot break ordinary shell startup.
- **network (kernel 6.7+, Landlock ABI v4)**: TCP `bind`/`connect` are
  denied outright (`OXO_FLOW_WEB_SANDBOX_NET=require` fails the spawn on
  kernels too old to deny TCP; `deny` — the default — warns and proceeds
  filesystem-only). On kernels 6.10+/6.12+ (ABI v5/v6) abstract-UNIX-socket
  and cross-process signal scoping is additionally handled, so a sandboxed
  run cannot signal the server or sibling runs.

The mechanism is **fail-closed**: a requested sandbox that cannot be honored
(kernel without Landlock, relative grant paths, unparseable knob values,
`require`-mode on an ABI < 4 kernel, or the legacy `sudo` payload which
`no_new_privs` would break) refuses the spawn and marks the run failed with
the precise reason — it never silently runs unsandboxed. The sandbox also
injects `OXO_FLOW_TMPDIR` (per-run scratch) and, when the server resolved an
absolute engine binary, `OXO_FLOW_BIN` into the child, because
`/proc/self/exe` is denied inside the sandbox and the engine's
repair-verification rerun resolves its binary through `OXO_FLOW_BIN`.

**Enforced vs residual, per dimension** (the adversarial suite
`crates/oxo-flow-web/tests/rb01_sandbox_adversarial.rs` proves the enforced
rows through the real spawn path, with an unsandboxed control run proving
every probe would catch a regression):

| Dimension | Enforced by | When |
|---|---|---|
| Environment/credentials | `apply_rule_env_allowlist` | always, all platforms |
| CPU | `RLIMIT_CPU` (`OXO_FLOW_WEB_RLIMIT_CPU_SECS`) | Linux, knob set |
| Memory | `RLIMIT_DATA` (declared `[rules.resources] memory`) | Linux, workflow declares memory |
| Process count | `RLIMIT_NPROC` (`OXO_FLOW_WEB_RLIMIT_NPROC`) | Linux, knob set |
| Filesystem reachability | Landlock ruleset (`OXO_FLOW_WEB_SANDBOX=landlock`) | Linux 5.13+, sandbox enabled |
| TCP network | Landlock handled-net, all TCP denied | kernel 6.7+, sandbox enabled |
| Signals to outside processes / abstract UNIX sockets | Landlock scoped | kernel 6.10+/6.12+, sandbox enabled |
| uid inside the run | user namespace (`OXO_FLOW_WEB_ISOLATION=userns`) | Linux, host allows unprivileged userns, mode enabled |
| Host process visibility (`/proc`) | PID namespace + private `/proc` | same |
| Run → host / cross-tenant signals | PID namespace boundary (`userns`); DAC uid check (`cgroupv2-uid`) | per mode |
| Cancel/SIGTERM teardown of the whole tree | process-group kill + `unshare --kill-child=SIGTERM` | `userns` |
| Dedicated per-run uid | numeric uid pool (`OXO_FLOW_WEB_ISOLATION=cgroupv2-uid`) | Linux, root server, mode enabled |
| Memory-charge partitioning | per-run cgroup `memory.max` + OOM isolation | same |
| Per-tenant process budget | cgroup `pids.max` + per-uid `RLIMIT_NPROC` | same (with the knob set) |
| Cross-tenant workdir reads | workdir `0700` + distinct uid | same |
| Per-run scratch/home (`/tmp` sharing closed) | workdir-internal `HOME`/`TMPDIR` | same |

Not enforced (residual, honest list): with the sandbox **off** (default),
none of the filesystem/network rows apply — today's behavior is unchanged;
on non-Linux platforms the sandbox is unavailable (a requested mode fails
closed); UDP and ICMP are outside the Landlock ABI on 6.x kernels; without
`OXO_FLOW_WEB_ISOLATION=userns` there is no PID namespace (the run shares
the kernel process table — mitigated, not eliminated, by the `/proc`
denial); already-open inherited file descriptors (the execution-log handle)
stay writable; a granted
`OXO_FLOW_MODULE_CACHE`/`OXO_FLOW_ENV_STORE`/write path is a shared
same-uid channel across all runs; git-based remote `[[include]]` needs
`OXO_FLOW_MODULE_CACHE` set and may still fail reading the operator's
`~/.gitconfig` (vendored includes are the sandboxed pattern); per-run uid
isolation via dedicated OS accounts (`sudo`-prefixed spawns) and per-tenant
containers remain deployment modes, not enforced features (the opt-in
`cgroupv2-uid` prototype now leases a per-run uid from a reserved pool —
see its section and residuals). Remote (cluster)
runs execute on the cluster host under the cluster's own controls, outside
this boundary.

### Per-run user + PID namespace isolation

`OXO_FLOW_WEB_ISOLATION` adds an
independent, opt-in boundary for **local** web-spawned runs:

- unset, empty, or `off` — disabled (the default; behavior is unchanged);
- `userns` — the CLI is spawned through
  `unshare --user --map-root-user --pid --fork --mount-proc --kill-child=SIGTERM -- …`.
  The server uid maps to uid 0 inside the namespace, so files created on the
  run workdir (checkpoint, logs, outputs) keep the server uid outside and
  ownership is unchanged. The CLI becomes PID 1 of a fresh PID namespace,
  reaps its rule shells, and sees a private `/proc`; host processes and
  other tenants' runs are invisible, and the run cannot signal them or any
  host process. The boundary is **one-directional**: host-side signals keep
  working — an ancestor PID namespace can signal every descendant, which is
  exactly how cancel reaches the namespace. The `.exit-code` wrapper is
  preserved:
  `unshare` exits with the CLI's status, so run outcomes are recorded
  exactly as before;
- `cgroupv2-uid` — the cgroup v2 + per-run uid composition described in
  [Per-run cgroup + uid composition](#per-run-cgroup-uid-composition-prototype)
  (Linux, root server; mutually exclusive with `userns` by construction —
  one value selects one mode);
- any other value (including unrecognized strings) — a configuration error
  that **fails the spawn** (a typo never silently disables the requested
  isolation).

**Fail-closed availability.** The mode is probed before use with the exact
wrapper argv (`… --kill-child=SIGTERM -- true`, the same shape a run uses)
as the server uid; a successful probe is cached for the server process
lifetime, while a failed probe is retried on the next spawn (a transient
failure must not disable the mode until restart). A requested-but-unavailable
mode refuses the spawn
and marks the run failed with a structured reason naming the host
prerequisite — it never degrades to an unisolated run. The host
requirements are:

- unprivileged user namespaces enabled (`kernel.unprivileged_userns_clone=1`);
- on Ubuntu 24.04, an AppArmor profile granting `userns,` to the server
  binary (or `kernel.apparmor_restrict_unprivileged_userns=0`; relaxing the
  sysctl is a host-wide decision and is not done by the server);
- util-linux `unshare` installed.

**Composition.** `RLIMIT_DATA`/`RLIMIT_CPU`/`RLIMIT_NPROC` are installed on
the wrapper and inherited by `unshare`, the CLI, and every rule shell.
`userns` and `OXO_FLOW_WEB_SANDBOX=landlock` are **mutually exclusive**
(fail-closed). This was measured on tx-ubuntu (Landlock ABI 4, util-linux
2.39.3): granting `/proc/self/{uid_map,gid_map,setgroups}` — as file rules
or as a rule on `/proc/self` — does not let `unshare` initialize; the map
open returns `EACCES`. With `--fork` util-linux clones and the child writes
its own dynamic `/proc/<pid>/uid_map`, an inode no pre-exec static ruleset
can name, and the no-fork self-mapping shape is denied after exec too. Only
a host-`/proc` grant would cover it, which would re-expose every process —
the disclosure both modes exist to prevent. Run one mode at a time.

**Cancellation.** The supervisor's process-group SIGTERM reaches `sh`,
`unshare`, and the namespace init DIRECTLY — that direct signal is what
gives a CLI that traps SIGTERM a graceful shutdown window (util-linux
`unshare` ignores SIGINT/SIGTERM while it waits for its child and does not
forward them). `--kill-child=SIGTERM` is a **backstop**: it fires only when
the `unshare` parent itself terminates (SIGKILL, crash), at which point it
signals the init. An init that ignores SIGTERM (PID 1 ignores catchable
signals without a handler) is covered by the existing 5 s SIGKILL
escalation, after which the kernel tears down the namespace. SIGKILL and
SIGSTOP — the final kill and pause/resume — are kernel-only signals and are
delivered to init directly. The adversarial suite
`crates/oxo-flow-web/tests/rb01_userns_adversarial.rs` asserts both the
graceful SIGTERM-only teardown (no SIGKILL sent, completed inside the
escalation window) and that the cancelled real run leaves no process in the
namespace.

**Residuals (not claimed as covered):**

- the mapping is single-uid: root inside, the server uid outside. Per-run
  dedicated uids need subordinate ID ranges and are out of scope;
- `RLIMIT_NPROC` is accounted per real uid and is not partitioned by
  namespaces — a namespace does not give each tenant its own process budget
  (PID exhaustion by a same-uid tenant remains a shared resource);
- UDP/ICMP and the network in general are unrestricted by namespaces;
- filesystem reachability is **not** restricted by namespaces — use the
  Landlock mode (one mode at a time) if the run must not read host paths;
- hosts may disable unprivileged user namespaces; the mode then fails
  closed with the remediation named;
- **local-only**: cluster/remote runs execute on another host and are not
  covered (the remote host's own controls apply).

### Per-run cgroup + uid composition (prototype)

`OXO_FLOW_WEB_ISOLATION=cgroupv2-uid` is the third mode (issue #1520
OPT-20, a **prototype** pending security review): instead of namespaces it
composes a **per-run cgroup v2**, a **per-run dedicated uid**, and
**workdir/tmpdir confinement**. It closes dimensions the two modes above
leave open — memory-charge partitioning, per-run process budgets, and
cross-tenant WORKDIR separation — under an explicit privilege contract.

**How a run is isolated.** The server (running as root) leases a numeric
uid from `OXO_FLOW_RUN_UID_POOL` (e.g. `24000-24015`), creates a cgroup
`<OXO_FLOW_CGROUP_ROOT>/<run-id>` with `memory.max` (the run's declared
memory, else `OXO_FLOW_CGROUP_MEMORY_MAX`, else unlimited), `pids.max`
(`OXO_FLOW_CGROUP_PIDS_MAX`, else the `OXO_FLOW_WEB_RLIMIT_NPROC` value),
and `cpu.max` (`OXO_FLOW_CGROUP_CPU_MAX`) when the host offers the
controllers, chowns the run workdir to the run uid with mode `0700`, and
creates per-run `HOME` (`<workdir>/.run-home`) and scratch
(`<workdir>/.run-tmp`, exported as `TMPDIR`/`TMP`/`TEMP`) inside it. The
spawn wraps the CLI in

```
setpriv --reuid <uid> --regid <gid> --clear-groups -- <oxo-bin> <args…>
```

plus a `pre_exec` hook: the child — still the privileged server uid at that
point, before `setpriv` transitions it — writes its own pid into
`<cgroup>/cgroup.procs` before the first exec, so the CLI and every
descendant is born inside the cgroup (a non-root self-migration is NOT
possible here: measured on the validation host, the kernel checks the
source cgroup's file permission for the out-migration, and a run starting
in a systemd session scope gets EACCES; the hook form is also race-free —
no fork can land outside the cgroup — and fail-closed: a failed migration
refuses the spawn). The `.exit-code` wrapper, the env allowlist, and the
rlimits are unchanged (`setpriv` execs the CLI, keeping the pid chain).

**What this claims** (each dimension proven by the two-tenant adversarial
suite `crates/oxo-flow-web/tests/rb01_cgroup_uid_adversarial.rs` through
the real spawn path, with an isolation-off control run proving every probe
leaks):

- **per-run dedicated uid**: two concurrent tenants hold distinct real
  uids, neither root nor the server uid;
- **memory-charge partitioning**: a tenant's 128 MiB allocation under a
  32 MiB `memory.max` is OOM-killed inside its own cgroup
  (`memory.events` records `oom_kill`), while a concurrent tenant's run
  completes untouched;
- **cross-tenant workdir denial**: tenant A cannot list or read tenant
  B's WORKDIR (the `0700` top-level gate with a distinct uid). This is a
  workdir boundary, not general filesystem confinement: the run uid
  retains normal host DAC, see the residuals below;
- **cross-tenant signal denial**: `kill -0` on the other tenant's live
  process and on the server is denied (the kernel's uid check);
- **per-run process budget**: `RLIMIT_NPROC` is counted per real uid, so
  with distinct run uids each RUN gets its own process budget (the cgroup
  `pids.max` carries the same number);
- **per-run scratch/home**: the run's `HOME`/`TMPDIR` live inside its own
  confined workdir. This does NOT close shared `/tmp` for paths the run
  names explicitly — world-writable sticky `/tmp` remains subject to
  normal host DAC (see residuals);
- **teardown**: cancel (root may signal any uid) kills the group, the
  lease guard drains the cgroup (`cgroup.kill` on kernel 5.14+, per-pid
  SIGKILL fallback), removes it, restores the workdir ownership, and
  returns the uid to the pool — a uid is reused only after its cgroup
  verifiably drained.

**Privilege contract (fail-closed).** The server must run as root (euid 0)
— it creates cgroups, chowns workdirs, and applies the uid. This is a
tenant↔tenant boundary: the server itself is privileged and trusted; the
runs are not root. The probe verifies, before the first spawn (success
cached for the process lifetime; failures retried): cgroup v2 unified
hierarchy at `/sys/fs/cgroup`; euid 0; usable `setpriv` (exact wrapper
argv); a preparable delegation root (`OXO_FLOW_CGROUP_ROOT`, default
`/sys/fs/cgroup/oxo-flow` — the controllers are enabled idempotently on
the parent's and the root's `cgroup.subtree_control`; the kernel's
no-internal-process rule failing the root write names the systemd
delegation alternative); and every pool uid is non-zero and NOT an
existing `/etc/passwd` account (file-based check). A requested-but-
unavailable mode refuses the spawn with the remediation named — never a
silent downgrade. Off Linux the mode is a structured refusal, like
Landlock's off-Linux behavior.

**Refused combinations**: `cgroupv2-uid` + `OXO_FLOW_WEB_SANDBOX=landlock`
(the wrapper's `cgroup.procs` write cannot be granted by a static ruleset
without widening to cgroupfs) and `cgroupv2-uid` + the legacy `sudo`
spawn payload (the pool uid replaces sudo's own uid transition). Run one
mode at a time. The mode is **local-only**: cluster/remote runs execute on
the remote host's controls.

**Residuals (not claimed as covered):**

- UDP/ICMP and the network in general are unrestricted — cgroups and uids
  do not filter sockets, and the Landlock TCP denial remains a separate,
  mutually exclusive mode;
- the uid pool is per server process: multi-instance deployments would
  need cross-process leasing (deferred); a server crash loses the leases
  and leaks the run's cgroup directories (remove them manually; the
  startup sweep is deferred);
- `RLIMIT_NPROC` is partitioned per uid, but the host-wide aggregate
  across uids is not bounded by this mode;
- environment backends that write shared caches outside the workdir
  (`OXO_FLOW_ENV_STORE`, `OXO_FLOW_MODULE_CACHE`) are denied to the run
  uid — conda/pixi/venv env creation and git-pinned includes fail under
  this mode unless the operator relocates those stores into per-run
  writable locations; container backends need a daemon socket the run uid
  does not have;
- `memory.max` bounds the RAM charge; swap is uncapped unless
  `OXO_FLOW_CGROUP_SWAP_MAX` is set (`0` = hard-OOM at `memory.max`;
  measured on the validation host, whose 6 GiB of swap turned a 128 MiB
  spike under a 32 MiB cap into swap-out instead of an OOM kill);
- the filesystem claim is scoped to OTHER TENANTS' WORKDIRS. The run uid
  keeps normal host DAC and can still read anything that DAC permits:
  other tenants' uploaded originals whose mode is world/group-readable
  (`0755`/`0644`), `/proc/<pid>/cmdline` of same-readable processes, the
  server's SQLite database file when its mode/ownership allows, shared
  sticky `/tmp` files, and the rest of the host filesystem. No general
  filesystem confinement is claimed for this mode (use the Landlock mode,
  one mode at a time, for kernel-enforced path denial);
- the setup/teardown path refuses symlinked or non-directory workdir
  targets and applies ownership through `O_NOFOLLOW|O_DIRECTORY`
  descriptors (a tenant-planted `.run-home`/`.run-tmp` symlink, or a
  userns predecessor replacing the whole workdir with a symlink, refuses
  the spawn instead of redirecting a root chown);
- the run-FILES delivery endpoints (single-file download/preview/Range,
  the CRCs, and the directory zip) refuse any requested path that is or
  passes through a symlink by walking its raw components with
  `symlink_metadata` (terminal or intermediate, in-tree or escaping; issue
  #1621), verify the FULL component chain from the canonical workdir down
  (no symlinked intermediate directory; depth limited) immediately before
  every `read_dir`, CRC, and delivery open, and re-open every byte source
  with `O_NOFOLLOW` — a live rule that swaps a canonical file OR an
  intermediate directory for a symlink between the gate and the read
  cannot ship the target (a swapped zip entry is skipped entirely).
  Residual: a swap between the chain check and the following syscall is a
  small TOCTOU window; the terminal is `O_NOFOLLOW`-protected;
- every ROOT-side READ from the run workdir refuses symlinks on EVERY
  path component (the `.exit-code` wrapper is noclobber-protected too):
  the log/status/diagnostics/AI/chat endpoints, the checkpoint loader, the
  rule-log sidecars, the resolved-workflow snapshot, the dry-run preview,
  and the provenance-verify pre-check read with `symlink_metadata` +
  `O_NOFOLLOW`, and the checkpoint is read through ONE shared chain gate
  (workdir → `.oxo-flow` → `checkpoint.json`) — a tenant-planted
  `execution.log`, `checkpoint.json`, sidecar, or an INTERMEDIATE
  `.oxo-flow` directory symlink is never followed for the run owner;
- every ROOT-side write into the run workdir refuses terminal symlinks:
  the `.exit-code` wrapper writes under `set -C` (noclobber refuses an
  existing file or symlink), `execution.log` is created/appended with
  `O_NOFOLLOW`, `metrics.jsonl` is gated with `symlink_metadata` and
  opened `O_NOFOLLOW`, and the SSE log tailer reads `O_NOFOLLOW` — a
  tenant-planted symlink at any of these paths is refused, never
  followed;
- files the run created keep the run uid after teardown (they show
  numerically in `ls`; the server manages them as root);
- already-open inherited file descriptors (the execution-log handle) stay
  writable by the run;
- the uid pool has no `/etc/passwd` entries (tools show numeric owners);
  non-file NSS backends are not consulted by the collision check;
- **host assumption**: `fs.protected_hardlinks=1` (the default on
  mainstream distributions) is required so a tenant cannot create a hard
  link to a file it does not own inside its workdir; the engine's
  symlink-refusing reads and writes do not cover hardlinked victims that
  the host lets the tenant create.

## Cluster Connections & Remote Execution

```
GET    /api/clusters                  # configured SSH connections
POST   /api/clusters                  # upsert (admin-only outside personal mode)
DELETE /api/clusters/{id}
POST   /api/clusters/{id}/probe       # SSH connectivity + scheduler detection (admin-only outside personal mode)
```
The stored `ssh_key` is a secret: it is never returned by any
response (including the upsert echo) — clients see `ssh_key_set: true |
false` instead. When `OXO_FLOW_MASTER_KEY` is set, the key is sealed at
rest with the same AES-256-GCM scheme as AI provider keys; without it, the
database stores plaintext compatibility-mode rows.
`ssh_key` accepts a **path or key material**: material is written to a
private `0600` temp file for the SSH invocation, so either form works.
On `POST /api/clusters` (upsert by `id`), omitting `ssh_key` (or sending an
empty/blank value) **keeps the stored key** — clients never see the stored
key, so a blank field means "unchanged" — and sending a new value replaces
it. To remove a stored key, send `clear_ssh_key: true` (default `false`),
which clears it regardless; combining `clear_ssh_key: true` with a
non-empty `ssh_key` is rejected with `400 INVALID_CLUSTER`. The upsert echo
reports the stored state via `ssh_key_set`. `ssh_host` and `ssh_user` are
rejected with `400 INVALID_CLUSTER` when they contain whitespace, start
with `-`, or contain `@`, `#`, or `=` (shell metacharacters and control
characters are rejected for `ssh_host`, `ssh_user`, and `remote_dir`
alike); `remote_dir` may contain spaces. The ssh destination is passed
after `--`, so a legacy stored `-`-shaped host can never be parsed as an
ssh option. Probe failures from ssh are reported with a generic
`"Could not reach cluster scheduler"` message (raw ssh diagnostics, which
name hosts and key paths, stay in the server log); only a missing local
`ssh` binary is surfaced verbatim as `failed to run ssh: ...`, and a
probe that exceeds its deadline returns `"SSH probe timed out"`.
`POST /api/runs` accepts `cluster_id`: the run then stages its workdir to
the remote host (tar over stdio — no rsync), launches it detached (own
session via `setsid`, with `nohup` fallback) so the launch call returns
while the workflow keeps running, and pulls the results back on completion
so every downstream endpoint (logs, files, report) works unchanged. The
pulled stream is extracted through the engine's validated archive reader:
absolute/`..` member paths and link targets that are absolute or contain
any `..` component are rejected by name, every member is verified on disk,
and `execution.log`, `.exit-code`, plus a run-specific completion record
tarred **after** the result tree must be present — a truncated stream
cannot carry the record. If that pull fails,
the run is **not** finalized as a success — it is failed with the pull
error and the run row records `artifacts_incomplete` (see
[Run Detail](#run-detail)), because the local workdir the downstream
endpoints read may be missing or stale.
Every SSH call is bounded by an overall wall-clock deadline, not just the
TCP connect (`ConnectTimeout=8`, plus `ServerAliveInterval=15` /
`ServerAliveCountMax=2` keepalives): the cluster probe has a 30 s deadline
(expiry returns `ok: false, error: "SSH probe timed out"`), a single remote
command (launch, poll, cancel) 60 s, staging 300 s, and the result pull
600 s. On expiry the ssh child is killed; a timed-out poll counts as a poll
error, and a timed-out launch/staging/pull takes the existing failure path.
A pulled run is finalized as a success only after its declared outputs are
re-verified locally: once the transfer is intact, the server loads the run's
resolved-snapshot workflow, expands its wildcards exactly as the remote CLI
did, and checks every declared output of every **completed** rule through the
engine's single output-existence oracle (`rule_outputs_exist_with_patterns`,
so `{sample}` / `[[values]]` fan-out and `output_pattern` rules are covered
concretely). A completed rule whose declared output is absent from the pulled
tree fails the run through the same path as a broken pull — it is failed and
the row records `artifacts_incomplete` naming the rule and the missing path —
so the remote engine's exit-0 is no longer the sole contract.
When the workflow or checkpoint cannot be resolved the
re-check is skipped rather than failing a legitimate run. Cancel kills the
wrapper's recorded process group, so the remote CLI and rule subprocesses stop
rather than being orphaned. A launch call that reports failure (non-zero ssh
exit or transport error) is treated as "the detached wrapper may be live":
the server best-effort issues the same remote cancel before the run row goes
terminal, so a retry cannot collide with a still-running wrapper in the same
remote directory. See
[Run on a cluster](../how-to/run-on-cluster.md).

---

## HPC

```
GET /api/hpc
```
Returns scheduler status (SLURM, PBS/Torque, LSF, SGE), available queues, and node count. Nodes are deduplicated by name (SLURM lists a node once per partition it belongs to). If the blocking status probe fails (task panic or cancellation), the route answers `500 HPC_STATUS_FAILED` and logs the failure — never a default `200` snapshot. This route is only mounted when the server runs in `hpc` mode, and the generated OpenAPI document only advertises it in that mode.

---

## DAG Editing

```
POST /api/pipeline/{id}/command   # Apply an edit command (add/remove rule, connect, ...)
POST /api/pipeline/{id}/undo      # Revert the last edit (JSON body: {"toml_content": ...})
POST /api/pipeline/{id}/redo      # Re-apply the last undone edit (JSON body: {"toml_content": ...})
```

`undo`/`redo` require a JSON body carrying the caller's current TOML; a
recorded transition is applied only when it matches that state exactly.

**Scope, caps, and lifetime.**

- **Scope** — history is keyed by the acting identity *and* the pipeline id.
  The identity is the same `users.id` the other pipeline handlers resolve
  (the authenticated session/API-key user; the `default` pseudo-user in
  personal mode). Two users editing the same pipeline id own independent
  stacks and cannot see or undo each other's edits.
- **Caps** — at most `MAX_EDIT_HISTORY_DEPTH` (50) transitions per stack;
  the oldest is dropped on overflow. At most `MAX_EDIT_HISTORY_PIPELINES`
  (256) stacks are kept process-wide; recording an edit for a new
  identity/pipeline pair evicts the least-recently-used stack.
- **Lifetime** — history is in-memory only. A server restart empties every
  stack, and `undo`/`redo` then fail closed with HTTP `409` and code
  `EDIT_HISTORY_UNAVAILABLE` (with a suggestion to re-apply the change)
  instead of silently no-opping or guessing an undo target. A client
  document that is not the recorded history tip is refused with HTTP `409`
  and `EDIT_HISTORY_STALE`; `404 NO_UNDO` / `NO_REDO` mean history exists
  but that direction is exhausted.

See [DAG Edit API](dag-edit-api.md) for the full command reference.

---

## GA4GH WES 1.1.0 Surface

The server mounts all eight GA4GH Workflow Execution Service 1.1.0
operations under `/ga4gh/wes/v1/...`: `GetServiceInfo`, `ListRuns`,
`RunWorkflow` (multipart form; `workflow_type` must be `OXO-FLOW` —
CWL/WDL documents are refused with a structured 400), `GetRunLog`,
`GetRunStatus`, `ListTasks`, `GetTask`, and `CancelRun`. The routes inherit
the bearer/X-API-Key authentication and the structured
`{code, message, detail, suggestion}` error envelope of every other route on
this page, and a run submitted through WES is a normal oxo-flow run (same
admission, quota, staging, and spawned CLI pipeline as `POST /api/runs`).
All eight operations are implemented, but the surface is never documented as
"WES-compliant" — no official conformance suite exists, and the deviations
are listed in [GA4GH WES Surface](ga4gh-wes.md), which also covers the full
mapping contracts (state tables, request mapping, log aggregation, task
pagination, and the outputs projection).

---

## See Also

- [System Architecture](architecture.md) — Domain-driven module structure
- [Web System Architecture](web-system-architecture.md) — Router design and middleware
- [AI Translation Layer](ai-translation.md) — AI integration design
- [Diagnostics Engine](diagnostics-engine.md) — Error pattern library
- [Deployment Modes](../how-to/deploy-modes.md) — Personal/Team/HPC
