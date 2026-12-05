# GA4GH WES 1.1.0 Server Surface (Stage 1)

oxo-flow's web server exposes the [GA4GH Workflow Execution Service (WES)](https://github.com/ga4gh/workflow-execution-service-schemas)
1.1.0 run operations under the spec's mount template (`basePath` + `apiVersion`,
using the defaults `ga4gh/wes` + `v1`).

**This is a partial WES implementation, not a "WES-compliant" server.** The
1.1.0 spec defines eight operations over seven paths; stage 1 ships the six
core run operations and documents every deviation below. There is no official
conformance suite to test against, so the honest claim is exactly this page:
the operations listed here behave as described, and nothing beyond them is
claimed.

Implemented (stage 1):

- `GET /ga4gh/wes/v1/service-info` — `GetServiceInfo`
- `GET /ga4gh/wes/v1/runs` — `ListRuns`
- `POST /ga4gh/wes/v1/runs` — `RunWorkflow`
- `GET /ga4gh/wes/v1/runs/{run_id}` — `GetRunLog`
- `GET /ga4gh/wes/v1/runs/{run_id}/status` — `GetRunStatus`
- `POST /ga4gh/wes/v1/runs/{run_id}/cancel` — `CancelRun`

Not implemented (stage 2, issue #1526):

- `GET /ga4gh/wes/v1/runs/{run_id}/tasks` — `ListTasks`
- `GET /ga4gh/wes/v1/runs/{run_id}/tasks/{task_id}` — `GetTask`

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
the `user` role (viewers are read-only), and all six operations answer
`503 {"code": "RUNS_REQUIRE_STORAGE_BACKEND"}` when no storage backend is
initialized — the same gate the `/api/runs` surface applies.

## Wire format (property casing)

The 1.1.0 schema's property names are the literal JSON wire names and they
are SNAKE_CASE — `run_id`, `start_time`, `end_time`, `exit_code`,
`system_logs`, `next_page_token`, `total_runs`, and the required
`service-info` fields `workflow_type_versions`, `supported_wes_versions`,
`supported_filesystem_protocols`, `workflow_engine_versions`,
`default_workflow_engine_parameters`, `system_state_counts`,
`auth_instructions_url`. This surface follows the spec exactly (a pinning
test asserts the serialized keys, including that no camelCase alias
appears). Two explicit notes:

- `documentationUrl` (with `organization`, `type`, `version`) comes from the
  GA4GH DISCOVERY base schema (`Service`, service-info 1.0.0) that
  `ServiceInfo` extends, and that base spells it camelCase — the one
  camelCase name on this surface, kept as the base defines it.
- `total_runs` on a run-list page is a beyond-spec extension: the 1.1.0
  `RunListResponse` defines only `runs` and `next_page_token`, and spec
  clients ignore unknown properties.

## State mapping

The engine's run status maps onto the WES `State` enum through one total
function (`oxo-flow-web` `domains::ga4gh::service::wes_state`), unit-tested
against every variant of the core enum:

| Core `RunStatus` | WES `State`   | Meaning in oxo-flow                       |
| ---------------- | ------------- | ----------------------------------------- |
| `queued`         | `QUEUED`      | Row persisted, CLI not yet dispatched     |
| `running`        | `RUNNING`     | The spawned CLI is executing              |
| `paused`         | `PAUSED`      | Suspended via the pause control           |
| `completed`      | `COMPLETE`    | CLI exited 0                              |
| `failed`         | `EXECUTOR_ERROR` | A rule failed / the CLI exited non-zero |
| `cancelled`      | `CANCELED`    | Cancelled via the cancel control          |

Five of the eleven spec values are **never emitted** from a status the
engine itself produced:

- `UNKNOWN` — only for a status string this server version does not
  recognize (a forward-compatibility answer; the six canonical strings never
  produce it).
- `INITIALIZING` — the engine has no separate assigning/preparing phase on
  this surface; a dispatched run is `RUNNING`.
- `SYSTEM_ERROR` — a system-level failure (spawn failure, disk guard abort)
  surfaces as `failed`, hence `EXECUTOR_ERROR`.
- `CANCELING` — cancellation persists as a single terminal write; there is
  no observable in-progress cancellation state on this API.
- `PREEMPTED` — nothing in the engine preempts runs.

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
  JSON) but **not persisted / not applied** in stage 1. Documented
  non-behavior, not silent acceptance.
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
persisted), and `run_log`.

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

`task_logs` / `task_logs_url` and `outputs` are omitted in stage 1: the task
operations are stage 2, and there is no honest run-level output projection
yet.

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
- `tags`: `wes_implementation=partial-stage-1`, `task_operations=not-implemented`,
  `workflow_import=oxo-flow-only`

## Provenance of a WES-created run

A run submitted through WES is a normal oxo-flow run in every respect: it
appears in the web UI and `GET /api/runs`, executes in its own workdir with
a checkpoint, and its provenance/attestation surfaces apply unchanged.
`GetRunLog`'s request echo reports the config overrides the run was admitted
with, re-projected as a params object.
