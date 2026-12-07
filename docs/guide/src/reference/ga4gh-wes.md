# GA4GH WES 1.1.0 Server Surface

oxo-flow's web server exposes all eight operations of the
[GA4GH Workflow Execution Service (WES)](https://github.com/ga4gh/workflow-execution-service-schemas)
1.1.0 specification under the spec's mount template (`basePath` +
`apiVersion`, using the defaults `ga4gh/wes` + `v1`).

**This is an honest WES 1.1.0 operation implementation, not a certified
"WES-compliant" server.** The 1.1.0 spec defines eight operations over seven
paths; all eight are implemented and every deviation is documented below.
There is no official conformance suite to test against, so the claim is
exactly this page: the operations listed here behave as described, and
nothing beyond them is claimed — in particular `PREEMPTED` and `CANCELING`
are never emitted.

| Operation        | Method and path                                     |
| ---------------- | --------------------------------------------------- |
| `GetServiceInfo` | `GET /ga4gh/wes/v1/service-info`                    |
| `ListRuns`       | `GET /ga4gh/wes/v1/runs`                            |
| `RunWorkflow`    | `POST /ga4gh/wes/v1/runs`                           |
| `GetRunLog`      | `GET /ga4gh/wes/v1/runs/{run_id}`                   |
| `GetRunStatus`   | `GET /ga4gh/wes/v1/runs/{run_id}/status`            |
| `ListTasks`      | `GET /ga4gh/wes/v1/runs/{run_id}/tasks`             |
| `GetTask`        | `GET /ga4gh/wes/v1/runs/{run_id}/tasks/{task_id}`   |
| `CancelRun`      | `POST /ga4gh/wes/v1/runs/{run_id}/cancel`           |

## Authentication and errors

WES routes are not public. They sit behind the same authentication as the
`/api/runs` family: a session bearer token (`Authorization: Bearer …`) or an
`X-API-Key` header, in `team`/`hpc` modes (personal mode has no
authentication). Unauthenticated and forbidden requests answer the house
structured envelope, not the spec's optional `ErrorResponse`:

```json
{
  "code": "AUTH_REQUIRED",
  "message": "Authentication required in team/hpc mode",
  "detail": null,
  "suggestion": "Login at POST /api/auth/login to obtain a session token"
}
```

Every WES error uses this `{code, message, detail, suggestion}` shape — a
documented deviation from the WES schema's `{msg, status_code}`, chosen so
one error contract covers the whole server. Ownership applies: a non-admin
sees only their own runs; a foreign or unknown run id answers `404` with no
existence oracle.

`POST /ga4gh/wes/v1/runs` and `POST …/cancel` additionally require at least
the `user` role (viewers are read-only), and all eight operations answer
`503 {"code": "RUNS_REQUIRE_STORAGE_BACKEND"}` when no storage backend is
initialized — the same gate the `/api/runs` surface applies.

## Wire format (property casing)

The 1.1.0 schema's property names are the literal JSON wire names and they
are SNAKE_CASE — `run_id`, `start_time`, `end_time`, `exit_code`,
`system_logs`, `next_page_token`, `task_logs`, `task_logs_url`, `outputs`,
and the required `service-info` fields `workflow_type_versions`,
`supported_wes_versions`, `supported_filesystem_protocols`,
`workflow_engine_versions`, `default_workflow_engine_parameters`,
`system_state_counts`, `auth_instructions_url`. A `TaskLog` likewise uses
the spec's `id`, `name`, and `cmd` spellings (`tes_uri` is omitted — see
[Tasks](#tasks-listtasks-gettask)). This surface follows
the spec exactly (pinning tests assert the serialized keys, including that no
camelCase alias appears). Three explicit notes:

- `documentationUrl` (with `organization`, `type`, `version`) comes from the
  GA4GH DISCOVERY base schema (`Service`, service-info 1.0.0) that
  `ServiceInfo` extends, and that base spells it camelCase — the one
  camelCase name on this surface, kept as the base defines it.
- `total_runs` on a run-list page is a beyond-spec extension: the 1.1.0
  `RunListResponse` defines only `runs` and `next_page_token`, and spec
  clients ignore unknown properties.
- `state` on a `TaskLog` is a beyond-spec extension: the 1.1.0 `TaskLog`
  schema carries no state (it is the task's log, not its status; see
  [Tasks](#tasks-listtasks-gettask)). Additive and ignorable by spec clients.

## State mapping

The engine's run status maps onto the WES `State` enum through one total
function (`oxo-flow-web` `domains::ga4gh::service::wes_state`), unit-tested
against every variant of the core enum:

| Core `RunStatus` | WES `State`      | Meaning in oxo-flow                       |
| ---------------- | ---------------- | ----------------------------------------- |
| `queued`         | `QUEUED`         | Row persisted, CLI not yet dispatched     |
| `running`        | `RUNNING`        | The spawned CLI is executing              |
| `paused`         | `PAUSED`         | Suspended via the pause control           |
| `completed`      | `COMPLETE`       | CLI exited 0                              |
| `failed`         | `EXECUTOR_ERROR` | A rule failed / the CLI exited non-zero   |
| `cancelled`      | `CANCELED`       | Cancelled via the cancel control          |

Rules map onto the same enum through a second total function
(`domains::ga4gh::service::wes_state_for_node`), unit-tested against every
`NodeStatus` variant. The web's `Skipped` bucket is NOT a success: it holds
both `when`-gated rules and fail-fast abort collateral, so the task
projection resolves it from checkpoint evidence (`task_state_with_evidence`,
sharing `checkpoint_status::skip_class` with the SPA derivation) instead of
mapping it blindly:

| `NodeStatus`         | WES `State`                     | Meaning in oxo-flow                                        |
| -------------------- | ------------------------------- | ---------------------------------------------------------- |
| `pending`            | `QUEUED`                        | Recorded but not started (cluster submit placeholder)      |
| `running`            | `RUNNING`                       | The rule process is executing                              |
| `success`            | `COMPLETE`                      | The rule exited 0 (includes an up-to-date resume reuse)    |
| `failed`             | `EXECUTOR_ERROR`                | The rule failed or timed out                               |
| `cancelled`          | `CANCELED`                      | The rule was killed by the run's cancel                    |
| `skipped`            | `UNKNOWN` / `SYSTEM_ERROR`      | `when`-gated (UNKNOWN) or fail-fast abort collateral (`SYSTEM_ERROR`) |

A genuine up-to-date resume completion derives `Success` (not `Skipped`), so
it is `COMPLETE` with no note. A `when`-gated task reports `UNKNOWN` (WES has
no `SKIPPED`, and neither `COMPLETE` nor `EXECUTOR_ERROR` is true), and abort
collateral reports `SYSTEM_ERROR`; both add a `system_logs` note, and the
abort note carries the engine's recorded `skip_reason` verbatim.

A recorded attempt the checkpoint's status sets do not account for — a stale
in-flight entry once the run row is paused or terminal, or an inconsistent
checkpoint — renders that attempt's own outcome (`failed`/`timed_out` →
`EXECUTOR_ERROR`, `success` → `COMPLETE`, `cancelled` → `CANCELED`), never a
live-state claim and never `RUNNING` from a stale record.

Five of the eleven spec values are **never emitted** from a RUN status the
engine itself produced:

- `UNKNOWN` — only for a run status string this server version does not
  recognize, or for a task record the checkpoint's own status sets do not
  account for (forward-compatibility / inconsistency answers; the six
  canonical run strings and every accounted task never produce it).
- `INITIALIZING` — the engine has no separate assigning/preparing phase on
  this surface; a dispatched run is `RUNNING`.
- `SYSTEM_ERROR` — a system-level failure (spawn failure, disk guard abort)
  surfaces as `failed`, hence `EXECUTOR_ERROR`.
- `CANCELING` — cancellation persists as a single terminal write; there is
  no observable in-progress cancellation state on this API.
- `PREEMPTED` — nothing in the engine preempts runs.

`PAUSED` is emitted for a paused run (`paused` row status). A TASK is never
`PAUSED`: the engine has no per-rule pause state, so the per-task mapping
never produces it. At the TASK level, `SYSTEM_ERROR` is emitted only for
fail-fast abort collateral — a rule that failed on its own is
`EXECUTOR_ERROR`.

## Submitting a run (`POST /ga4gh/wes/v1/runs`)

The request is the spec's `multipart/form-data` form. The accepted mapping:

- `workflow_type` — REQUIRED, must be `OXO-FLOW` (case-insensitive). The
  spec text allows "another alternative supported by this WES instance", so
  declaring the native language is conformant and requires no CWL or WDL
  support. **Any other value — including `CWL` and `WDL` — is refused** with
  `400 UNSUPPORTED_WORKFLOW_TYPE` naming the refusal: oxo-flow does not
  import foreign workflow languages (see [LIMITATIONS](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md)).
- `workflow_type_version` — REQUIRED, must be `1` (the `.oxoflow` format
  version, `oxoflow-v1` schema). Anything else answers
  `400 UNSUPPORTED_WORKFLOW_TYPE_VERSION`.
- `workflow_url` — REQUIRED. Must reference a `workflow_attachment` part by
  its filename (an optional `file://` prefix is accepted). External URLs
  (`http(s)://`, `s3://`, `gs://`, `sftp://`) are refused with
  `400 UNSUPPORTED_WORKFLOW_URL`: the server never fetches remote documents
  on the caller's behalf (SSRF surface). An unresolvable reference answers
  `400 WORKFLOW_URL_UNRESOLVED` listing the attached filenames.
- `workflow_params` — REQUIRED (an empty object `{}` is valid). Interpreted
  as the workflow's `[config]` parameterization: every top-level key becomes
  a `KEY=VALUE` config override applied through the same helper the CLI
  preflight uses. Values must be scalars (string, number, boolean); nested
  objects, arrays, and `null` are refused with
  `400 INVALID_WORKFLOW_PARAM` rather than flattened — a flattened guess
  could silently change a declared `[config]` value's type. The overrides
  are validated exactly like the SPA's `config_overrides` (unknown keys
  warn inside the CLI; invalid values for declared keys hard-fail).
- `workflow_attachment` — file parts with a `Content-Disposition` filename.
  The part `workflow_url` selects becomes the primary workflow document;
  every OTHER part is staged beside it and resolved through the same
  hardened include path the SPA uses (`400 INVALID_INCLUDE_PATH` for
  absolute paths, `..`, duplicate/case-alias collisions, or a
  `workflow.oxoflow` key). Malicious filenames cannot escape the run
  workdir.
- `tags`, `workflow_engine_parameters` — shape-validated (`{string: string}`
  JSON) but **not persisted / not applied**. Documented non-behavior, not
  silent acceptance.
- `workflow_engine` — optional; if present it must be `OXO-FLOW`
  (`400 UNSUPPORTED_WORKFLOW_ENGINE` otherwise). `workflow_engine_version`
  is accepted and recorded in the `GetRunLog` request echo only.

The submission runs through the SAME create-run pipeline as the web UI:
rate limiting, durable quota admission, the one guarded run-row insert
(`claim_run_row`), pre-spawn staging with full compensation on failure, and
the same spawned `oxo-flow run` CLI process. WES submissions never carry a
`pipeline_id`, so the saved-pipeline serialization ("a concurrent
double-submit of the same saved pipeline admits exactly one") is not
exercised from this surface — what this surface exercises is the ad-hoc
shape: every run executes in its own freshly allocated `runs/<run_id>/`
workdir, so two concurrent submissions never collide. That exactly-one
property is the same shared `claim_run_row` helper WES rides, and it stays
pinned by `tests/admission_backend_parity.rs`. The response is the spec's
`RunId` message: `{"run_id": "…"}`.

## Reading a run

`GET /ga4gh/wes/v1/runs/{run_id}/status` returns exactly
`{"run_id": "…", "state": "…"}`. The state is the checkpoint-derived overall
status (the same computation `GET /api/runs/{id}/status` performs) mapped
through the table above; a run row without a workdir maps its stored status
directly.

`GET /ga4gh/wes/v1/runs/{run_id}` (GetRunLog) returns `run_id`, `state`, an
echoed `request` (the staged primary document name `workflow.oxoflow`, the
only supported language/version, and the run's config overrides re-projected
into a params object; `tags` echoes empty because client tags are not
persisted), `run_log`, `task_logs_url`, and — when the checkpoint records
output manifests — `outputs`.

The run-level `Log` aggregates ONE rule instance's evidence. The selection
rule (deliberate, and the most truthful mapping of a multi-rule run onto a
single log):

1. Consider only `rule_runs` records whose attempt TERMINATED (a recorded
   status, or an exit code for legacy records).
2. Prefer the non-success class (`failed` / `cancelled` / `timed_out` /
   legacy non-zero exit) when any record is in it, else the success class.
3. Within the preferred class take the latest `finished_at`; ties break by
   instance name.

Rationale: a workflow's stderr/stdout live per rule; the one a WES client
needs is the evidence of why the run ended the way it did — the last failing
attempt when there is one, else the last completed attempt. A run with no
terminal record (killed before any rule finished, or never started) carries
NO stream text at all — never a fabricated one.

`log.stdout` / `log.stderr` resolve through the same gated reader as the
per-node tail endpoint: a sidecar reference is read stat-first (a regular
file of exactly the recorded length); a missing, truncated, oversized, FIFO, or
otherwise untrusted sidecar degrades to the inline excerpt AND adds an
explicit `system_logs` entry naming the degradation. Unknown is never an
empty success. `log.exit_code` is `0` for `COMPLETE` (the engine attributes
completion from the CLI's exit code 0). For `EXECUTOR_ERROR` it is the
chosen attempt's recorded exit code when one exists, otherwise the CLI
wrapper's `.exit-code` record read with the executor's own hardened reader
(regular file, bounded, mtime-guarded against the run's start — a kill
before any rule recorded an attempt still names the CLI's exit), and absent
when neither is known. Every other state carries no exit code.

`task_logs_url` is an ABSOLUTE URL of the paginated task list
(`…/ga4gh/wes/v1/runs/{run_id}/tasks`), built from deployment configuration:
`OXO_FLOW_PUBLIC_URL` when declared (its mount path replaces `--base-path`),
else the configured bind host/port plus the `--base-path` mount. It is never
built from the request's `Host` or `X-Forwarded-*` headers —
`OXO_FLOW_TRUSTED_PROXY` governs forwarded CLIENT-IP trust for rate
limiting, not origin trust — so a client cannot spoof the advertised URL. It
is present for every owned run, including a run that has not started (that
list is then empty). The deprecated unbounded `task_logs` array is
deliberately omitted: the 1.1.0 spec itself deprecates it in favor of
`task_logs_url`, and returning every task's log inline would make a large
run's log response unbounded.

### Outputs projection

`outputs` is the checkpoint's recorded per-rule output manifest
(issue #1426), keyed by rule instance:

```json
{
  "outputs": {
    "align_S1": [
      {"path": "aligned.bam", "size": 4096, "sha256": "sha256:…"},
      {"path": "very-large.bam", "size": 99999999}
    ]
  }
}
```

The spec leaves the `outputs` object shape implementation-defined. Honesty
rules: the key is absent entirely when the checkpoint records no manifests
(a legacy checkpoint, or a run that produced no recorded outputs) — never an
empty object claiming the workflow produced nothing; `sha256` is present only
when the engine recorded one (outputs larger than the hash cap, directories,
and special files stay unhashed); and file existence is not re-checked here
— `provenance verify` owns that check.

## Tasks (`ListTasks`, `GetTask`)

### What is a task

A task is one rule instance the checkpoint has a `rule_runs` record for —
normally the record the engine writes when a rule succeeds, fails, times
out, or is cancelled. This is a recorded-execution view, not a planned-task
view, with two shapes worth naming:

- The cluster path writes a submit-time `running` placeholder; it is listed
  as `RUNNING`.
- A resumed / re-attempted rule keeps its PREVIOUS invocation's `rule_runs`
  record while it executes. While the RUN ROW says `running`, the task is
  listed with its current state (`RUNNING`), the preserved attempt's
  command, logs, timings, and exit code are suppressed, and a `system_logs`
  note says the record predates the current invocation — an old attempt is
  never presented as current evidence. Suppression requires ACTUAL liveness:
  once the row is `paused` or terminal (the process is stopped, or the lease
  reaper finalized the row after a crash), the checkpoint's in-flight set is
  stale, so the last recorded attempt is rendered instead — its own outcome
  (`failed → EXECUTOR_ERROR`, `success → COMPLETE`, …), with a neutral note
  and no "executing now" claim. A record that is still a `running`
  submit-time placeholder (written by the current invocation, whose pass
  marker a pause leaves set) is reported `UNKNOWN` with the accurate note
  that a submit placeholder is recorded and the run is not executing — it is
  never called a predating attempt.

A `when`-gated rule normally has no `rule_runs` record (only the
`when_verdicts` marker), so it is not listed. An up-to-date resume completion
DOES keep its `rule_runs` record and is listed as `COMPLETE`.

### Task id scheme

`task_id` is the checkpoint's rule-instance key **verbatim** (for example
`align_S1`, the expanded `rule_sample` identity). It is stable for the
lifetime of the checkpoint, identical in `ListTasks` items and the
`GetTask` path, and the same key `rule_runs` uses. Clients must
percent-encode reserved characters in the path (a task id containing `:`
is requested as `trim%3Afastq_S1`); the server decodes the segment and
matches the key byte-for-byte. The `name` field of a `TaskLog` is the same
instance key: the checkpoint persists no separate per-instance display name,
so this is an honest identity rather than a derived guess.

### Ordering and pagination

`ListTasks` returns tasks in the checkpoint's stable ascending task-id order
(the `rule_runs` `BTreeMap` key order) — the ordering is deterministic across
calls. Pagination follows the spec's query parameters:

- `page_size` — optional, default 50, capped at 500 (returning fewer items
  than requested is allowed). A zero or negative value answers
  `400 INVALID_PAGE_SIZE`: the spec forbids returning more than `page_size`,
  and a zero-sized page cannot make progress (an empty page with an empty
  continuation token would falsely tell the client the walk ended). A
  non-numeric value is the shared query extractor's `400 INVALID_QUERY`.
- `page_token` — the opaque `next_page_token` from the previous call, passed
  back verbatim. An absent or empty token starts at the first page. The
  token is `t1:<hex>` where the payload is the last task id served, so an
  arbitrary instance name survives query-string transport. A token this
  server did not mint answers `400 INVALID_PAGE_TOKEN` — never a silent
  first-page reset (which would loop a client forever). A well-formed token
  naming an id the checkpoint no longer has is simply an exclusive cursor.
- An empty `next_page_token` terminates the walk, per the spec.

The page walk is cursor-based, not a snapshot: rules that settle between
pages appear after the cursor and are never repeated, but a task id inserted
*before* the cursor by a concurrent checkpoint update is not revisited in
that walk.

### Task log projection

Each `TaskLog` carries the spec-required `id` and `name`, the `Log` fields,
and the additive per-rule `state`:

- `state` — the per-rule WES state (additive; the spec's `TaskLog` carries
  none). It is evidence-aware: a `when`-gated rule is `UNKNOWN`, abort
  collateral is `SYSTEM_ERROR`, and both carry a note; a preserved previous
  attempt never changes the current `RUNNING` state.
- `cmd` — the expanded command as a one-element array (the engine records a
  shell command string).
- `start_time` / `end_time` — from the record's own attempt timestamps, in
  the spec's `%Y-%m-%dT%H:%M:%SZ` form; absent when the record has none.
- `stdout` / `stderr` — the SAME OPT-02 gated sidecar reader as the run log
  (stat-first regular file + exact recorded length). Note the spec types
  these as URLs; this implementation returns the resolved text instead (the
  same documented deviation as the run-level log). A missing, truncated,
  oversized, or non-regular sidecar degrades to the inline excerpt plus an
  explicit `system_logs` note; nothing recorded stays absent — never an
  empty success.
- `exit_code` — the attempt's recorded code, absent when none was recorded
  (never fabricated as 0).
- `system_logs` — honest notes, absent when there is nothing to say: stream
  degradation, a non-success skip reason (abort collateral names the
  engine's recorded `skip_reason` verbatim), or a suppressed preserved
  previous attempt.
- `tes_uri` — omitted: this engine has no TES backend, so there is no
  extended task definition to reference.

An unknown run or task answers the house structured `404` (`NOT_FOUND` for
the run, `TASK_NOT_FOUND` for the task). A run that never started has no
tasks: `ListTasks` answers an empty page, `GetTask` a `TASK_NOT_FOUND`. An
existing-but-untrustworthy checkpoint answers the same structured
`400 INVALID_CHECKPOINT` as every sibling read.

## Listing runs (`GET /ga4gh/wes/v1/runs`)

`page_size` maps onto the run list's page limit (default 50, clamped into
1..=500; the server may return fewer items than requested). `page_token` is
the opaque continuation token this server minted as `next_page_token` — the
cursor-paginated run list's cursor value (the `created_at` of the previous
page's last row) — passed back verbatim. An empty `next_page_token` means no
more pages, per the spec. `total_runs` reports the caller-visible run count
for the whole matching population (`total_runs` is a beyond-spec extension:
the 1.1.0 `RunListResponse` defines only `runs` and `next_page_token`, and
clients must ignore unknown properties). Item states come from the stored row
status (cheap for a list); the per-run endpoints derive richer states from
the checkpoint.

## service-info

`GET /ga4gh/wes/v1/service-info` advertises:

- `type`: `{group: "org.ga4gh", artifact: "wes", version: "1.1.0"}`
- `workflow_type_versions`: `{"OXO-FLOW": {"workflow_type_version": ["1"]}}` —
  exactly the values `POST /runs` accepts
- `supported_wes_versions`: `["1.1.0"]`
- `supported_filesystem_protocols`: `["file"]` — submissions may reference
  attached files only; remote fetch is refused
- `workflow_engine_versions`: the running oxo-flow version
- `system_state_counts`: the caller-visible runs grouped by their mapped
  state (aggregate `GROUP BY` counts, scoped like the run list; absent keys
  have zero runs)
- `tags`: `wes_implementation=8-of-8-operations`, `task_operations=implemented`,
  `conformance=no-official-suite`, `workflow_import=oxo-flow-only`

The tags state exactly what is true: the full 1.1.0 operation surface is
implemented, and no official conformance suite was run because none exists.

## Documented deviations

Consolidated for a conformance reviewer:

- Error bodies use the house `{code, message, detail, suggestion}` envelope,
  not the spec's optional `{msg, status_code}`.
- `Log.stdout` / `Log.stderr` carry resolved text, not URLs (run and task
  logs alike).
- The deprecated `RunLog.task_logs` array is omitted; `task_logs_url` is the
  supported paginated path.
- A `TaskLog` carries an additive `state`; `tes_uri` is omitted.
- Tasks are recorded rule instances, not planned nodes: a `when`-gated rule
  is normally not listed, an up-to-date resume completion is listed as
  `COMPLETE`, and a resumed / re-attempted rule keeps its previous
  invocation's record in the checkpoint. While the run row is `running`
  that attempt's command, logs, timings, and exit code are suppressed (state
  `RUNNING`, with a note); on a `paused`/terminal row the last recorded
  attempt is rendered with its own outcome and a neutral note, never as a
  live execution (a current `running` submit placeholder is `UNKNOWN` with
  an accurate placeholder note, not a "predating attempt" claim).
- The web `Skipped` bucket is not success: a `when`-gated task reports
  `UNKNOWN`, and fail-fast abort collateral reports `SYSTEM_ERROR` with the
  engine's recorded skip reason; neither is `COMPLETE`.
- `page_size = 0` and negative values are rejected with
  `400 INVALID_PAGE_SIZE` rather than returning an empty page that would end
  the walk without a continuation token.
- `task_logs_url` is absolute and built from deployment configuration
  (`OXO_FLOW_PUBLIC_URL`, else the bind host/port and `--base-path`), never
  from the request `Host`/`X-Forwarded-*` headers. Behind a proxy that
  rewrites the origin without declaring `OXO_FLOW_PUBLIC_URL`, the URL names
  the internal bind.
- WES task logs reuse the OPT-02 sidecar reader, which trusts the absolute
  workdir recorded inside the tenant-writable checkpoint; reads are
  constrained to `.oxo-flow/rule-logs` (no `..`, no symlinked parents or
  terminals, exact recorded length), so a tenant that rewrites its own
  `checkpoint.json` can redirect reads only within that shape. See
  [security.md](security.md#layer-7-tenant-execution-isolation).
- `UNKNOWN`, `INITIALIZING`, `PAUSED` (per task), `CANCELING`, and
  `PREEMPTED` are never emitted from an ordinary engine status;
  `SYSTEM_ERROR` is emitted at run level never, and at task level only for
  abort collateral.
- `RunLog.outputs` uses an implementation-defined manifest shape.

## Provenance of a WES-created run

A run submitted through WES is a normal oxo-flow run in every respect: it
appears in the web UI and `GET /api/runs`, executes in its own workdir with
a checkpoint, and its provenance/attestation surfaces apply unchanged.
`GetRunLog`'s request echo reports the config overrides the run was admitted
with, re-projected as a params object, and `outputs` reports the recorded
output manifest.
