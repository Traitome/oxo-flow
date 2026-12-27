//! Curated documentation for the generated OpenAPI 3.1 specification.
//!
//! The `#[utoipa::path]` annotations carry route shapes (methods, paths,
//! request bodies, responses, parameters); the human-facing `summary` and
//! `description` of every operation, plus the top-level tag metadata, live
//! here so the published document reads like an API reference instead of
//! mirroring source doc comments (which carry development notes and
//! internal issue references).
//!
//! [`crate::openapi::DocumentationAddon`] applies this table to every
//! operation in the generated spec, and `tests/openapi_gate.rs` asserts the
//! result: no `METHOD /path` or empty summaries, no issue-number leaks, and
//! declared tag metadata. A new route must add an entry here or the gate
//! fails.

/// Curated summary and description for one OpenAPI operation.
pub struct OperationDoc {
    /// Uppercase HTTP method (`GET`, `POST`, ...).
    pub method: &'static str,
    /// Route path exactly as registered (including `{param}` placeholders).
    pub path: &'static str,
    /// Short single-line operation summary.
    pub summary: &'static str,
    /// Longer operation description (may contain markdown and inline code).
    pub description: &'static str,
}

/// Top-level OpenAPI tag metadata: `(name, description)`, sorted by name.
pub const TAGS: &[(&str, &str)] = &[
    (
        "ai",
        "AI provider configuration and AI-assisted workflow generation, analysis, and explanation.",
    ),
    (
        "auth",
        "Authentication, sessions, user accounts, and API keys.",
    ),
    (
        "chat",
        "Conversational AI copilot and chat session history.",
    ),
    (
        "clusters",
        "Cluster connection configuration and connectivity probes.",
    ),
    (
        "collaboration",
        "Pipeline sharing, forking, and import from share links.",
    ),
    (
        "dag",
        "In-memory DAG edit commands with identity-scoped undo and redo.",
    ),
    (
        "data",
        "Data file analysis, reference genome discovery, and samplesheet parsing.",
    ),
    ("files", "User input uploads and run output downloads."),
    (
        "ga4gh-wes",
        "GA4GH WES 1.1.0 workflow execution service surface.",
    ),
    ("hpc", "HPC scheduler status (hpc mode only)."),
    ("license", "License status and upload."),
    (
        "observability",
        "Health, metrics, audit trail, webhooks, quotas, and real-time events.",
    ),
    ("runs", "Run creation, monitoring, control, and reporting."),
    ("templates", "Reusable pipeline templates."),
    (
        "workflow",
        "Pipeline authoring, parsing, validation, DAG, and workflow computation.",
    ),
];

/// One entry per operation in the generated spec, grouped by domain.
pub const OPERATIONS: &[OperationDoc] = &[
    OperationDoc {
        method: "GET",
        path: "/api/ai/config",
        summary: "Get the active AI provider configuration",
        description: "Reports the active runtime AI provider, model, endpoint URL, and whether AI is configured. Outside personal mode only admins see the provider metadata; anonymous and non-admin callers receive `is_configured` alone.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/ai/config",
        summary: "Reconfigure the runtime AI provider",
        description: "Applies a provider, API key, endpoint URL, and model to the live AI registry (admin-only outside personal mode). Answers `409 AI_DISABLED_BY_ENV` while `OXO_FLOW_AI_PROVIDER=disabled` pins the process off.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/ai/config/effective",
        summary: "Get the AI configuration resolution chain",
        description: "Reports the effective runtime provider together with per-field provenance for the user, server, and environment tiers and the documented resolution order. Endpoint URLs and model ids are redacted for non-admins outside personal mode.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/ai/config/server",
        summary: "Get the stored server AI configuration",
        description: "Reads the shared server-tier AI provider row, its usable-configured state, and whether the stored credential requires re-entry (admin-only outside personal mode).",
    },
    OperationDoc {
        method: "PUT",
        path: "/api/ai/config/server",
        summary: "Save the server AI configuration",
        description: "Persists the shared server-tier AI provider configuration and activates it unless the process is pinned disabled (admin-only outside personal mode). A blank API key keeps the stored credential for the same provider; a key-requiring provider with no usable key answers `400 AI_KEY_REQUIRED`.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/ai/config/user",
        summary: "Get the acting user's AI configuration",
        description: "Returns the acting user's stored AI provider row — provider, endpoint, model, feature toggles, and `api_key_set`; the API key itself never leaves the server. Without a user row the shared runtime metadata is mirrored. `configured` reports the stored-row state (pinned-disabled or unusable stored rows are false), while `effective_configured` runs the same per-user provider resolution chat uses — the caller's own usable row, else the shared runtime fallback — so it reports whether a provider is usable for this caller right now.",
    },
    OperationDoc {
        method: "PUT",
        path: "/api/ai/config/user",
        summary: "Save the acting user's AI configuration",
        description: "Persists the acting user's own AI provider row (provider, endpoint, model, API key, feature toggles). A blank API key keeps the stored credential for the same provider; a key-requiring provider with no usable key fails closed as `400 AI_KEY_REQUIRED` rather than borrowing the shared server key.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/ai/explain",
        summary: "Explain a run's diagnostics with AI",
        description: "Generates a natural-language explanation of a run's diagnostics using the configured AI provider. The call is bounded by `OXO_FLOW_AI_TIMEOUT_SECS` (expiry answers `504 AI_TIMEOUT`).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/ai/interpret",
        summary: "Interpret run results with AI",
        description: "Interprets a run's stored results and workdir data using the configured AI provider. The call is bounded by `OXO_FLOW_AI_TIMEOUT_SECS` (expiry answers `504 AI_TIMEOUT`).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/ai/optimize",
        summary: "Suggest workflow optimizations with AI",
        description: "Analyses a workflow — inline TOML or a saved `pipeline_id` — and returns AI optimization suggestions. The call is bounded by `OXO_FLOW_AI_TIMEOUT_SECS` (expiry answers `504 AI_TIMEOUT`).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/ai/test",
        summary: "Test the configured AI provider connectivity",
        description: "Runs a connectivity probe against the resolved AI provider and reports the tested provider and model. Concurrent probes are de-duplicated and a recent result is reused; no `ai_sessions` archive is written (admin-only outside personal mode).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/ai/translate",
        summary: "Translate an intent into a workflow (JSON)",
        description: "Runs the shared pipeline-generation agent loop and returns the generated workflow, validation results, and provider attribution as a standard JSON response. The whole generation is bounded by `OXO_FLOW_AI_TIMEOUT_SECS` (expiry answers `504 AI_TIMEOUT`).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/ai/translate/stream",
        summary: "Translate an intent into a workflow (SSE)",
        description: "Streams translation progress as named SSE events: `progress` per step, `done` carrying the full `TranslateResponse` (or `{}` after an error), and `error` carrying the structured error envelope. An error always terminates with `done` so clients never hang.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/knowledge/skills",
        summary: "Search the embedded bioSkills database",
        description: "Searches the embedded bioSkills knowledge base for workflow skills matching the query. `limit` defaults to 20 and is clamped to 1..=50.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/knowledge/tools",
        summary: "Search the embedded Bioconda tool database",
        description: "Searches the embedded Bioconda tool catalogue matching the query. `limit` defaults to 20 and is clamped to 1..=50.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/auth/keys",
        summary: "List the acting user's API keys",
        description: "Lists metadata (`id`, `name`, `created_at`, `last_used_at`) for the acting user's API keys. Neither the key hash nor the plaintext is ever returned.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/auth/keys",
        summary: "Create an API key for the acting user",
        description: "Generates a new machine credential for the acting user. The plaintext key is returned exactly once in this response and stored only as a hash.",
    },
    OperationDoc {
        method: "DELETE",
        path: "/api/auth/keys/{id}",
        summary: "Revoke one of the acting user's API keys",
        description: "Revokes the named API key owned by the acting user; answers `404` when the key does not exist or belongs to another user.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/auth/login",
        summary: "Sign in and obtain a session token",
        description: "Authenticates a username and password and returns a session token. Failed attempts are throttled per (account, source IP) before the credential check runs; newly minted sessions expire after `OXO_FLOW_SESSION_TTL_HOURS` (default 24).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/auth/logout",
        summary: "Revoke the presented session",
        description: "Deletes the presented session server-side so the token stops authenticating immediately. Fails closed with `500 DB_ERROR` if the session row cannot be deleted.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/auth/me",
        summary: "Get the current session identity",
        description: "Returns the authenticated username and role, or `{authenticated: false}` when no valid session is presented.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/auth/oauth/authorize",
        summary: "Start an OAuth2 authorization flow",
        description: "Returns the OAuth provider's authorization URL to redirect the user to and sets the HttpOnly browser-binding cookie the callback requires.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/auth/oauth/callback",
        summary: "Complete an OAuth2 login callback",
        description: "Exchanges the OAuth2 authorization code for an access token and creates a session. Requires the browser-binding cookie issued by `/api/auth/oauth/authorize` and always clears it.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/users",
        summary: "List user accounts",
        description: "Lists all user accounts (admin only outside personal mode).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/users",
        summary: "Create a user account",
        description: "Creates a local user account with a role (admin only outside personal mode).",
    },
    OperationDoc {
        method: "DELETE",
        path: "/api/users/{id}",
        summary: "Delete a user account",
        description: "Deletes a user account and cascades its sessions and API keys (admin only outside personal mode).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/chat/send",
        summary: "Send a chat message with SSE streaming",
        description: "Runs the chat agent loop against the acting user's AI provider and streams typed SSE events (`status`, `tool_call`, `tool_result`, `text`, `action`, `done`, `error`).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/chat/send/json",
        summary: "Send a chat message and get a JSON response",
        description: "Runs the same chat agent loop and returns the reply as a single JSON response. The whole generation is bounded by `OXO_FLOW_AI_TIMEOUT_SECS` (expiry answers `504 AI_TIMEOUT`).",
    },
    OperationDoc {
        method: "GET",
        path: "/api/chat/sessions",
        summary: "List the acting user's chat sessions",
        description: "Lists the acting user's persisted chat sessions.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/clusters",
        summary: "List configured cluster connections",
        description: "Lists every configured cluster connection. Stored SSH keys are never echoed; `ssh_key_set` reports whether one is present.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/clusters",
        summary: "Create or update a cluster connection",
        description: "Creates or updates (upserts by id) a cluster connection after validating its definition (admin-only outside personal mode). On update, omitting `ssh_key` (or sending a blank value) keeps the stored key; `clear_ssh_key: true` removes it; combining `clear_ssh_key` with a non-empty `ssh_key` answers `400 INVALID_CLUSTER`. The response reports `ssh_key_set` for the stored state.",
    },
    OperationDoc {
        method: "DELETE",
        path: "/api/clusters/{id}",
        summary: "Delete a cluster connection",
        description: "Deletes the named cluster connection (admin-only outside personal mode).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/clusters/{id}/probe",
        summary: "Probe cluster connectivity and scheduler",
        description: "Actively probes a cluster connection: SSH connectivity plus scheduler detection (admin-only outside personal mode; the probe uses the stored SSH credential).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/{id}/fork",
        summary: "Fork a pipeline into the caller's workspace",
        description: "Creates a private copy of a readable pipeline owned by the acting user, recording the source in `forked_from`.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/{id}/share",
        summary: "Create a share link for a pipeline",
        description: "Creates an anonymous read-only share link for a pipeline the caller owns or administers. `visibility` must be `link` (alias `public`); `expires_in_days` is capped at 3650.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/import",
        summary: "Import a pipeline from a share link",
        description: "Imports a copy of a shared pipeline from an `oxo+http://` or `oxo+https://` share URL into the acting user's workspace. Unknown or expired share tokens are rejected.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/share/{token}",
        summary: "Get the public landing payload for a share link",
        description: "Public read-only landing payload for a share token: pipeline identity, DAG summary, workflow TOML, and the most recent run's outcome. The share row itself is the authorization.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipeline/{id}/command",
        summary: "Apply a structured DAG edit command",
        description: "Applies a structured edit command to the working TOML and records the edit in the acting identity's undo history.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipeline/{id}/redo",
        summary: "Redo the next undone DAG edit",
        description: "Re-applies the next edit from the acting identity's redo stack. Scoped to the acting identity and in-memory only.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipeline/{id}/undo",
        summary: "Undo the last DAG edit",
        description: "Reverts the acting identity's last recorded edit. Scoped to the acting identity and in-memory only; fails closed with `409 EDIT_HISTORY_UNAVAILABLE` when no stack exists (e.g. after a restart) or `409 EDIT_HISTORY_STALE` when the supplied TOML is not the history tip.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/data/analyze",
        summary: "Analyze files in the user's workspace",
        description: "Scans workspace-relative paths for data files and returns a structured analysis of types, sizes, and grouping. Paths are sandboxed to the acting user's workspace.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/data/perceive",
        summary: "Perceive data files and infer structure",
        description: "Scans the given workspace paths and returns a structured data-perception report. Paths are sandboxed to the acting user's workspace; unreadable or empty paths fail closed with `400 DATA_ERROR`.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/data/reference",
        summary: "Discover reference genome files",
        description: "Discovers reference genome components for the requested genome build and returns the found and missing component names. `genome` must be a plain build name (`[A-Za-z0-9._-]+`, no path separators or `..`) and each component a known name (`fasta`, `gtf`, `star_index`, `bowtie2_index`, `bwa_index`) or plain basename; unsafe inputs are rejected with `400 REF_ERROR` before any path is probed.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/data/reference/status",
        summary: "Get installed reference genome status",
        description: "Deterministic filesystem probe of the standard `/data/references/` layout for common genome builds; a build is reported as `installed` only when at least one expected component exists. `download_commands` carries guidance, not fetchable URLs.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/data/samplesheet/parse",
        summary: "Parse a samplesheet",
        description: "Parses inline CSV/TSV samplesheet text and returns the detected columns and rows. An empty body is rejected with `400 INVALID_SAMPLESHEET`.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/data/verify",
        summary: "Verify a data tree against an md5 sidecar",
        description: "Audits a workspace-relative data tree against an inline vendor md5 sidecar (the web surface of the CLI `verify-data` command). HTTP 200 carries the audit findings; anomalies are data, not HTTP errors.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/files",
        summary: "List the acting user's uploaded inputs",
        description: "Recursively lists files in the acting user's inputs workspace, capped at 1000 entries.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/files",
        summary: "Upload input files",
        description: "Multipart upload into the acting user's inputs workspace (`workspace/users/{user}/inputs/...`), with an optional `path` field for a subdirectory and an 8 GiB per-file cap.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/files",
        summary: "Download, preview, or zip run outputs",
        description: "Serves a run's output files: a single file with `ETag` and range support, a directory as a streaming zip, or a `preview=true` excerpt. Paths are sandboxed to the run workdir and symlinks are never dereferenced.",
    },
    OperationDoc {
        method: "GET",
        path: "/ga4gh/wes/v1/runs",
        summary: "List workflow runs (WES ListRuns)",
        description: "GA4GH WES `ListRuns`: cursor-paginated list of the caller's runs, with `page_size` (default 50, max 500) and opaque `page_token` pagination.",
    },
    OperationDoc {
        method: "POST",
        path: "/ga4gh/wes/v1/runs",
        summary: "Submit a workflow run (WES RunWorkflow)",
        description: "GA4GH WES `RunWorkflow`: accepts a multipart form with an attached `.oxoflow` workflow and translates it onto the web create-run contract. `OXO-FLOW` is the only accepted workflow type.",
    },
    OperationDoc {
        method: "GET",
        path: "/ga4gh/wes/v1/runs/{run_id}",
        summary: "Get run logs (WES GetRunLog)",
        description: "GA4GH WES `GetRunLog`: returns the run-level log aggregating one node's recorded evidence, the run's outputs, and a `task_logs_url` pointing at `ListTasks`.",
    },
    OperationDoc {
        method: "POST",
        path: "/ga4gh/wes/v1/runs/{run_id}/cancel",
        summary: "Cancel a run (WES CancelRun)",
        description: "GA4GH WES `CancelRun`: delegates to the web run-cancel path with the same signalling and first-terminal-write-wins persistence; returns the WES `RunId`.",
    },
    OperationDoc {
        method: "GET",
        path: "/ga4gh/wes/v1/runs/{run_id}/status",
        summary: "Get run status (WES GetRunStatus)",
        description: "GA4GH WES `GetRunStatus`: returns `{run_id, state}` derived from the run row and checkpoint.",
    },
    OperationDoc {
        method: "GET",
        path: "/ga4gh/wes/v1/runs/{run_id}/tasks",
        summary: "List run tasks (WES ListTasks)",
        description: "GA4GH WES `ListTasks`: paginated list of terminal rule instances recorded in the checkpoint's `rule_runs` map, in stable ascending task-id order with an opaque `t1:` cursor.",
    },
    OperationDoc {
        method: "GET",
        path: "/ga4gh/wes/v1/runs/{run_id}/tasks/{task_id}",
        summary: "Get a task log (WES GetTask)",
        description: "GA4GH WES `GetTask`: returns a spec-shaped `TaskLog` for one recorded rule instance; unknown runs or tasks answer the structured 404.",
    },
    OperationDoc {
        method: "GET",
        path: "/ga4gh/wes/v1/service-info",
        summary: "Get WES service information",
        description: "GA4GH WES `GetServiceInfo`: advertises the accepted workflow type (`OXO-FLOW`, `.oxoflow` format v1), the attachment-only filesystem surface, and state counts over caller-visible runs.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/hpc",
        summary: "Get HPC scheduler status",
        description: "Returns cluster scheduler status via the scheduler probe. Mounted and advertised only in `hpc` mode.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/license",
        summary: "Get license status",
        description: "Returns license type, validity, commercial-use flag, and contact information.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/license/upload",
        summary: "Upload a license payload",
        description: "Accepts a bounded license payload (admin-only outside personal mode). The raw blob is not persisted — only its size and SHA-256 land in the audit trail; `GET /api/license` continues to report the built-in academic license.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/audit",
        summary: "List the audit trail",
        description: "Paginated audit log for compliance review (`days` default 7, `page` default 1, `per_page` default 50, max 200). Admin-only in team and hpc modes.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/audit/chain/export",
        summary: "Export the hash-chained audit log",
        description: "Returns the canonical `oxo-flow.audit-chain/v1` document — the current head, chain events, and the full `audit_logs` snapshot — for offline verification. Admin-only; bytes are deterministic for a given database state, and the chain is not a signature.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/audit/chain/verify",
        summary: "Verify the audit hash chain",
        description: "Verifies the stored audit chain and audit rows, returning `{ok, events, head, findings}`. Tampering is a 200 finding with `ok: false`; a structurally broken chain answers `500 DB_ERROR`.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/events",
        summary: "Subscribe to real-time execution events (SSE)",
        description: "Server-Sent Events stream of real-time execution events. Team and hpc modes require a one-time `?ticket=` minted at `POST /api/events/ticket`; the stream is filtered to the subscriber's own runs, and admins receive all.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/events/ticket",
        summary: "Mint a one-time SSE connection ticket",
        description: "Mints a one-time ticket that authenticates a single `GET /api/events?ticket=` handshake.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/health",
        summary: "Health check",
        description: "Reports status, version, mode, uptime, component health (database, filesystem, scheduler, AI provider, engine CLI), resource usage, and license info.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/metrics",
        summary: "Get runtime resource metrics",
        description: "Returns real-time process metrics: CPU%, memory, active workflows, CPU count, and `total_requests` handled since process start.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/openapi.json",
        summary: "Get the OpenAPI specification",
        description: "Returns the code-generated OpenAPI 3.1 specification derived from the handler annotations. Routes are filtered per serving mode: the hpc-only route is omitted outside `hpc` mode.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/quota",
        summary: "Get resource quota limits and usage",
        description: "Returns team-mode resource quota limits plus the acting user's current usage. When a storage backend is active the durable row is the source.",
    },
    OperationDoc {
        method: "PUT",
        path: "/api/quota",
        summary: "Update resource quota limits",
        description: "Updates the resource quota limits (admin only). Persisted through the storage backend when one is active; process-local otherwise.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/system",
        summary: "Get system information",
        description: "Returns OS, architecture, PID, uptime, version, and the resolved engine CLI info. Requires authentication in team and hpc modes.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/webhook",
        summary: "Get webhook configuration",
        description: "Returns the current webhook configuration; the secret is never echoed back. Admin-only outside personal mode.",
    },
    OperationDoc {
        method: "PUT",
        path: "/api/webhook",
        summary: "Configure the outbound webhook",
        description: "Sets the outbound webhook URL, events, and optional signature scheme. Admin-only outside personal mode; an invalid `signature_scheme` answers `400 INVALID_SIGNATURE_SCHEME`.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs",
        summary: "List runs",
        description: "Cursor-paginated list of runs (`{items, next_cursor, total}`). `limit` defaults to 100 (max 500); `cursor` is the `created_at` of the last row of the previous page; supports `status` and `q` filters.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/runs",
        summary: "Create and start a run",
        description: "Admits, stages, and spawns a new run from inline workflow TOML (plus optional includes, `config_overrides`, and uploaded inputs). Pays the per-identity run-creation limiter and durable quota admission; pre-spawn failures compensate without leaving a `queued` row.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}",
        summary: "Get run details",
        description: "Returns the full run row: identity, workflow snapshot, status, phase, workdir, timing, `dry_run`, `artifacts_incomplete`, and `cluster_id`.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/ai-status",
        summary: "Get run node statuses for AI monitoring",
        description: "Returns node-level execution statuses from the run's checkpoint together with the sampled resource timeline — the input the AI monitor and the explain and interpret endpoints consume. The monitor status carries the legacy English `estimated_completion` string plus the structured `eta_state` (\"estimating\" | \"complete\", absent when unknown) and `eta_seconds` (projected remaining seconds, null unless estimating) fields for localized rendering.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/runs/{id}/apply-repair",
        summary: "Apply a reviewed repair patch to a failed run",
        description: "Stages a reviewed whole-workflow repair patch and spawns a real run that re-attempts the failed workflow (`run --apply-patch`), which runs the repaired workflow once as a bounded verification rerun. The web layer never writes the workflow itself; the request pays the same budgets as create and retry.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/runs/{id}/cancel",
        summary: "Cancel a run",
        description: "Cancels a running or pending run (local process group or remote cluster job) and returns `{run_id, status, cancelled_at, unresolved_jobs}`. Non-empty `unresolved_jobs` names signals that could not be confirmed dead.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/runs/{id}/clean",
        summary: "Clean a run's chunk files and stale state",
        description: "Runs the CLI `clean` command against the run workdir (declared outputs, chunk files and stale state); quick, synchronous, with output echoed. Terminal runs only: a non-terminal run, a terminal run whose workdir is held by another live run, or a workdir locked by an active oxo-flow process answers `409 RUN_NOT_TERMINAL`.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/dag-status",
        summary: "Get DAG status for a run",
        description: "DAG JSON with per-node live status, timing, resolved environment backend, and partitioned node metrics. Pass `include=tails` to add bounded tail excerpts on failed nodes.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/diagnostics",
        summary: "Get deterministic run diagnostics",
        description: "Deterministic error analysis of failed nodes using the shared pattern table (no AI): failed nodes with likely cause, suggestions, and relevant log lines, plus warnings and resource bottlenecks.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/instances",
        summary: "List sample-by-rule instances for a run",
        description: "Returns the expanded instance table from the checkpoint (which concrete sample under which rule failed, ran, or is pending) with status, duration, and exit code. Pass `include=tails` for bounded excerpts.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/logs",
        summary: "Get the execution log",
        description: "Returns the execution log text, bounded to the newest 8 MiB with an explicit truncation marker when larger.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/nodes/{rule}/tail",
        summary: "Get the full recorded tail of one rule instance",
        description: "Returns the full recorded stdout/stderr tail for one expanded rule instance, resolved through the gated sidecar reader. `stream` is `stderr` (default) or `stdout`; `source` distinguishes sidecar, inline, excerpt, and not-recorded evidence.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/runs/{id}/pause",
        summary: "Pause a running run",
        description: "Freezes the run's live process group and moves the row from `running` to `paused` via compare-and-set. Answers `409 RUN_NOT_ACTIVE`, `409 NO_PROCESS_GROUP`, or `409 RUN_STATE_CHANGED` when the transition cannot be made.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/preview",
        summary: "Get the instance-level dry-run preview",
        description: "Returns the instance-level dry-run plan (`checkpoint_preview` + execution order) persisted when a dry-run completes. Answers `404 NO_PREVIEW`, `413 PREVIEW_TOO_LARGE`, or `500 PREVIEW_PARSE_ERROR` when unavailable or unreadable.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/protected-drift",
        summary: "Preview protected-tree drift for a run",
        description: "Read-only drift audit of the run's `[engine] protected_data_trees` against the checkpoint's baseline manifests; baselines are never persisted here and repeated calls are stable. Fails closed when no workflow source can be loaded.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/provenance-verify",
        summary: "Verify a run's recorded output checksums",
        description: "Re-hashes the run's recorded output checksums via the CLI's `provenance verify` against the checkpoint (read-only). HTTP 200 carries drift findings; `ok` mirrors the CLI's exit code.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/repair",
        summary: "Get the run's repair record",
        description: "Reads the checkpoint's `repair_record` (`REPAIR_APPLIED` / `REPAIR_RERUN_*`) for a run, distinguishing no checkpoint from no repair yet. Read-only; works for repairs applied by any surface.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/report",
        summary: "Get the deterministic run report",
        description: "Returns the deterministic report object the report page renders: run identity, node statuses with timings, output file tree (`file_tree[].path` relative to the run workdir, forward slashes, usable directly with `GET /api/runs/{id}/files?path=`), failure data, and key findings. Zero AI; shared with `report/ask` and `report/visualize`.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/runs/{id}/report/ask",
        summary: "Ask a question about the run report",
        description: "Answers a natural-language question from the deterministic report (pattern matching over failed nodes, durations, and the file tree) — not an LLM call. Returns the answer string.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/runs/{id}/report/visualize",
        summary: "Get chart data for the run report",
        description: "Builds chart data from real sources: `files` maps the run file tree, and chart types such as `durations`, `volcano`, `heatmap`, `coverage`, `pathway`, `bar`, and `line` map per-rule durations. Unsupported types answer `400 INVALID_CHART_TYPE`.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/results",
        summary: "List a run's output files",
        description: "Returns the run's output file tree with sizes and types. Each entry's `path` is relative to the run workdir (forward slashes; `name` is the basename) and can be passed directly to `GET /api/runs/{id}/files?path=`.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/runs/{id}/resume",
        summary: "Resume a paused run",
        description: "Unfreezes a paused run's live process group and returns the row to `running` via compare-and-set. Answers `409 RUN_NOT_PAUSED`, `409 RUN_NOT_RESUMABLE`, or `409 RUN_STATE_CHANGED`; a `from_rule` field is rejected with `400 UNSUPPORTED_FIELD`.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/runs/{id}/resume-checkpoint",
        summary: "Resume an unfinished run from its checkpoint",
        description: "Resumes an unfinished run from its checkpoint via the CLI `resume`, recorded as a new run that continues in the predecessor's workdir. Pays the same limiter and quota admission as create and retry.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/runs/{id}/retry",
        summary: "Retry a failed run",
        description: "Spawns a new run that re-executes the predecessor in its workdir. `skip_succeeded` (default `true`) keeps completed rules and re-runs failed ones; `from_rule` re-runs a named rule and its downstream closure. Pays the same budgets as create.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/runs/{id}/status",
        summary: "Get real-time run status",
        description: "Returns `{status, phase, nodes, timeline, resources}` for a run. Pass `include=tails` to add bounded tail excerpts on failed nodes; an unreadable checkpoint answers `400 INVALID_CHECKPOINT`.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/templates",
        summary: "List pipeline templates",
        description: "Lists all pipeline templates (uncapped administrative list).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/templates",
        summary: "Create or update a template",
        description: "Saves a pipeline template (`name` and `toml_content` required). System templates may only be created or promoted by an admin.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/templates/{id}",
        summary: "Get a template",
        description: "Returns one template by UUID or by name (the lookup matches either).",
    },
    OperationDoc {
        method: "DELETE",
        path: "/api/templates/{id}",
        summary: "Delete a template",
        description: "Deletes a template; system templates are admin-only and user templates belong to their creator.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/pipelines",
        summary: "List saved pipelines",
        description: "Lists pipelines visible to the acting user, most recent first, up to 100.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines",
        summary: "Create a saved pipeline",
        description: "Creates a new pipeline from `toml_content` (required). The response carries `ETag: \"1\"`, the optimistic-concurrency token for the new pipeline.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/dag",
        summary: "Build a workflow DAG",
        description: "Builds the DAG for inline workflow TOML: `{nodes, edges, parallel_groups, critical_path, metrics}`. Reads `toml_content` only; a `pipeline_id` is not resolved.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/diff",
        summary: "Diff two workflows",
        description: "Returns structural differences between two workflows given inline TOML (`toml_a`/`toml_b`) or saved pipeline ids (`pipeline_a_id`/`pipeline_b_id`), resolved server-side with read permission.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/export",
        summary: "Export a workflow as a container definition",
        description: "Generates a Dockerfile or Singularity definition for a workflow. Prefers inline `toml_content`, falling back to a saved `pipeline_id` readable by the caller; `format` must be `docker` (default) or `singularity` (`400 INVALID_FORMAT` otherwise).",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/format",
        summary: "Format workflow TOML",
        description: "Returns canonical TOML formatting for the given `toml_content`.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/lint",
        summary: "Lint a workflow",
        description: "Returns the `ValidateResponse` envelope with `valid: true` and lint-level findings (`W*`) in `warnings`; `rules` and `dependencies` are 0 and `missing_inputs` is empty.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/parse",
        summary: "Parse a workflow",
        description: "Parses workflow TOML into a structured pipeline (`pipeline_id`, `name`, `version`, rules, DAG, stats). Pure function with zero side effects.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/prepare",
        summary: "Prepare a workflow with wildcard expansion",
        description: "Expands wildcards and resolves environments for the workflow, returning `pipeline_id` (a generated UUID identifying the prepared plan; not persisted), `expanded_rules_count`, `wildcard_combinations`, and `environment_setup_cmds`.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/search",
        summary: "Search pipelines and templates",
        description: "Searches saved pipelines (readable by the caller) and templates by name, tags, and content; returns results with match reason and relevance score.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/stats",
        summary: "Get workflow statistics",
        description: "Returns aggregate statistics for the workflow in `toml_content`.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/validate",
        summary: "Validate a workflow",
        description: "Validates inline workflow TOML (`toml_content`, optional workspace-relative `base_dir`) and returns the CLI-shaped validation envelope (`valid`, `errors`, `warnings`, `missing_inputs`, `rules`, `dependencies`). A `pipeline_id` is not resolved.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/pipelines/{id}",
        summary: "Get a saved pipeline",
        description: "Returns a saved pipeline with full TOML and the `ETag` carrying its revision; send it back in `If-Match` on PUT or rollback for a conditional write.",
    },
    OperationDoc {
        method: "PUT",
        path: "/api/pipelines/{id}",
        summary: "Update a saved pipeline",
        description: "Updates name, TOML, or visibility; omitted fields keep stored values. Optional `If-Match` guards the write: a stale token answers `409 PIPELINE_VERSION_CONFLICT` and nothing is written. The pre-update snapshot commits in the same transaction; the response `ETag` carries the new revision.",
    },
    OperationDoc {
        method: "DELETE",
        path: "/api/pipelines/{id}",
        summary: "Delete a saved pipeline",
        description: "Deletes a saved pipeline the caller may write; answers `404` when absent or not writable.",
    },
    OperationDoc {
        method: "GET",
        path: "/api/pipelines/{id}/revisions",
        summary: "List pipeline revisions",
        description: "Lists saved snapshots of a pipeline, newest first (capped at 50).",
    },
    OperationDoc {
        method: "GET",
        path: "/api/pipelines/{id}/revisions/{rev}",
        summary: "Get one pipeline revision",
        description: "Returns one snapshot's full TOML. `rev` is the snapshot's UUID (`id` in the revisions list), not an ordinal — `GET /revisions/1` is a 404.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/pipelines/{id}/rollback",
        summary: "Roll a pipeline back to a revision",
        description: "Restores a revision as the current pipeline, creating a new revision so nothing is lost. `revision_id` is the snapshot UUID and the restored TOML must parse. Shares the update endpoint's `If-Match` optimistic-concurrency contract and returns the new `ETag`.",
    },
    OperationDoc {
        method: "POST",
        path: "/api/plugins/validate",
        summary: "Validate a plugin manifest",
        description: "Validates a plugin manifest and optionally verifies its signature against supplied trusted keys.",
    },
];

/// Look up the curated documentation for `(method, path)`.
pub fn lookup(method: &str, path: &str) -> Option<&'static OperationDoc> {
    OPERATIONS
        .iter()
        .find(|doc| doc.method == method && doc.path == path)
}

/// Whether `text` contains an internal issue reference (`#` immediately before a digit).
pub fn has_issue_reference(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .windows(2)
        .any(|pair| pair[0] == b'#' && pair[1].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_docs_are_unique_and_well_formed() {
        let mut keys: Vec<(&str, &str)> = OPERATIONS
            .iter()
            .map(|doc| (doc.method, doc.path))
            .collect();
        let total = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), total, "duplicate (method, path) entries");

        for doc in OPERATIONS {
            let rendered = format!("{} {}", doc.method, doc.path);
            assert!(
                !doc.summary.trim().is_empty(),
                "empty summary for {rendered}"
            );
            assert!(
                !doc.summary.contains('\n'),
                "multi-line summary for {rendered}"
            );
            assert_ne!(doc.summary, rendered, "redundant summary for {rendered}");
            assert!(
                !doc.description.trim().is_empty(),
                "empty description for {rendered}"
            );
            assert!(
                !has_issue_reference(doc.summary) && !has_issue_reference(doc.description),
                "issue reference leaked in {rendered}"
            );
            assert!(
                lookup(doc.method, doc.path).is_some(),
                "lookup failed for {rendered}"
            );
        }
        assert!(
            lookup("GEET", "/api/health").is_none(),
            "unknown method must not match"
        );
        assert!(
            lookup("GET", "/api/nope").is_none(),
            "unknown path must not match"
        );
    }

    #[test]
    fn tag_metadata_is_unique_and_described() {
        let mut names: Vec<&str> = TAGS.iter().map(|(name, _)| *name).collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total, "duplicate tag names");
        for (name, description) in TAGS {
            assert!(!name.is_empty(), "empty tag name");
            assert!(
                !description.trim().is_empty(),
                "empty description for tag {name}"
            );
        }
    }
}
