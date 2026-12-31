import { AUTH_TOKEN_KEY, forgetSessionIdentity } from '../utils/identityStorage';
import type {
  HealthResponse, SystemInfo, RuntimeMetrics, LoginResponse, UserInfo,
  ClusterInfo, ClusterUpsert, ClusterProbeResult, DryRunPreview,
  ValidateResponse, ParseResponse, Pipeline, DagJson, DagStatus,
  RunList, RunDetail, Diagnostics, RetryPlan, RunResponse,
  AiConfig, AiConfigEffective, AiExplainResponse, AiConfigPersistResponse,
  Template, ForkResponse, ShareResponse, ImportResponse, ShareLanding,
  ReferenceStatus, AuditLogResponse,
  DagEditResponse, MonitorStatus, RunInstance,
  ReportData, UserAiConfig, AiConfigUpdate,
  KnowledgeToolsResponse,
  QuotaInfo, ProtectedDriftResponse, ProvenanceVerifyResponse,
  VerifyDataResponse, DiffResponse, UploadedFileEntry, FilePreviewResponse,
  RunFilePreview,
  SamplesheetParseResponse,
} from './types';


export class ApiError extends Error {
  code: string; detail?: string; suggestion?: string;
  constructor(code: string, message: string, detail?: string, suggestion?: string) {
    super(message); this.code = code; this.detail = detail; this.suggestion = suggestion; this.name = 'ApiError';
  }
}

/**
 * Human-facing rendering of a failed API call: the backend's structured
 * `{code, message, detail, suggestion}` contract carries remediation hints
 * that were parsed but never shown anywhere (audit #653). Returns the
 * message plus any detail/suggestion on their own lines.
 */
export function describeApiError(err: unknown, fallback: string): string {
  if (!(err instanceof ApiError)) {
    return err instanceof Error && err.message ? `${fallback}: ${err.message}` : fallback;
  }
  const parts = [err.message];
  if (err.detail) parts.push(err.detail);
  if (err.suggestion) parts.push(`→ ${err.suggestion}`);
  return parts.filter((p) => p.trim() !== '').join('\n');
}

// The server injects a `<meta name="oxo-base">` tag (and a matching
// `<base href>`) when serving under a sub-path (--base-path); every API
// URL must be prefixed or the request misses the mount point. Dev mode
// (vite on :5173) has no injection, so absence means root: ''.
export function oxoBase(): string {
  return document.querySelector('meta[name="oxo-base"]')?.getAttribute('content') ?? '';
}

export function apiUrl(url: string): string {
  return `${oxoBase()}${url}`;
}

function authHeaders(extra?: Record<string, string>): Record<string, string> {
  const token = localStorage.getItem(AUTH_TOKEN_KEY);
  const headers: Record<string, string> = { ...extra };
  if (token) headers['Authorization'] = `Bearer ${token}`;
  return headers;
}

async function toApiError(res: Response): Promise<ApiError> {
  const body = await res.json().catch(() => ({}));
  return new ApiError(body.code || 'UNKNOWN', body.message || res.statusText, body.detail, body.suggestion);
}

// #549/#907 T3: a rejected session lands the user on the login page. The
// reason distinguishes "had a token, now rejected" (expired) from "called a
// protected endpoint with no token at all" (auth-required — the visitor has
// not signed in yet, so the login page invites sign-in instead of claiming
// an expired session, #1895). A caller may supply a phase-specific reason
// (e.g. `share-import`, #1759) so the login page can explain what the
// visitor was trying to do.
//
// #1144: the cached identity goes with the token — a hint that outlives its
// session would name an owner the server no longer vouches for. The
// identity-scoped draft buckets stay put so the same user's unsaved work
// survives a session expiry and is restored when they sign in again.
function redirectToLoginOn401(loginReason?: string, nextPath?: string): never {
  const hadToken = !!localStorage.getItem(AUTH_TOKEN_KEY);
  forgetSessionIdentity();
  const reason = hadToken ? 'expired' : (loginReason ?? 'auth-required');
  // Issue #1828: a caller that knows where the visitor was can hand the
  // login page a same-origin path to resume. Only a validated app path is
  // appended — an arbitrary value must never become an open redirect.
  const safeNext = sanitizeNextPath(nextPath);
  const nextParam = safeNext ? `&next=${encodeURIComponent(safeNext)}` : '';
  window.location.assign(`${oxoBase()}/login?reason=${reason}${nextParam}`);
  throw new ApiError('SESSION_EXPIRED', 'Session expired — sign in again');
}

/**
 * Validate a post-login `next` path (issue #1828): same-origin absolute path
 * only (`/…`, never `//…` or `/\…`, no control chars, no scheme). Anything
 * else answers null so callers fall back to `/`. Exported for Login.tsx so
 * the guard is shared, never retyped.
 */
export function sanitizeNextPath(raw: string | null | undefined): string | null {
  if (!raw) return null;
  if (!raw.startsWith('/') || raw.startsWith('//')) return null;
  if (raw.includes('\\') || raw.includes('://')) return null;
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) return null;
  }
  return raw;
}

/**
 * Reduce an import URL to its SPA landing path (`/share/<token>`) so a 401
 * during import can return the visitor to the share page (issue #1828).
 * Accepts `oxo+http(s)://…/share/<token>` and bare `/share/<token>`; anything
 * else answers undefined (no `next`).
 */
function sharePathForImport(url: string): string | undefined {
  const raw = url.trim();
  const shareMatch = raw.match(/^\/share\/([^/?#]+)/);
  if (shareMatch) return `/share/${shareMatch[1]}`;
  try {
    const parsed = new URL(raw.replace(/^oxo\+/, ''));
    const match = parsed.pathname.match(/\/share\/([^/]+)$/);
    return match ? `/share/${match[1]}` : undefined;
  } catch {
    return undefined;
  }
}

/** Strip weak/quote wrappers from an ETag header value (`W/"3"` → `3`). */
function normalizeEtag(header: string | null): string | null {
  if (!header) return null;
  const stripped = header.trim().replace(/^W\//, '').replace(/^"|"$/g, '');
  return stripped || null;
}

interface ResponseMeta<T> {
  data: T;
  etag: string | null;
}

async function requestWithMeta<T>(
  url: string,
  options?: RequestInit,
  loginReason?: string,
  loginNext?: string,
): Promise<ResponseMeta<T>> {
  const headers = authHeaders({ 'Content-Type': 'application/json', ...(options?.headers as Record<string, string> || {}) });

  const res = await fetch(apiUrl(url), { ...options, headers });
  if (res.status === 401 && !url.startsWith('/api/auth/')) {
    redirectToLoginOn401(loginReason, loginNext);
  }
  if (!res.ok) throw await toApiError(res);
  return { data: await res.json(), etag: normalizeEtag(res.headers.get('ETag')) };
}

async function request<T>(url: string, options?: RequestInit, loginReason?: string, loginNext?: string): Promise<T> {
  return (await requestWithMeta<T>(url, options, loginReason, loginNext)).data;
}

// Streaming POST: same base-path/auth handling as request(), but returns the
// raw Response so callers can read SSE chunks incrementally from res.body.
async function postStream(url: string, body: unknown, signal?: AbortSignal): Promise<Response> {
  const res = await fetch(apiUrl(url), {
    method: 'POST',
    headers: authHeaders({ 'Content-Type': 'application/json' }),
    body: JSON.stringify(body),
    signal,
  });
  // Same session handling as request() (#549, #907 T3): streaming chat kept
  // appending a raw "Unauthorized" to the transcript instead of redirecting
  // (audit #654).
  if (res.status === 401 && !url.startsWith('/api/auth/')) {
    redirectToLoginOn401();
  }
  if (!res.ok) throw await toApiError(res);
  return res;
}

// Text endpoint helper: accepts a JSON-encoded string (what the logs
// handler returns today) or raw text/plain, so either serialization works.
// Only a JSON result that is actually a string is unwrapped — a log body
// that happens to parse as a JSON number/object used to crash the logs tab
// renderer downstream (audit #654).
async function getText(url: string, signal?: AbortSignal): Promise<string> {
  const res = await fetch(apiUrl(url), { headers: authHeaders(), signal });
  // Same session handling as request() (#907 T3): the logs tab used to show
  // a raw error instead of landing on the login page.
  if (res.status === 401 && !url.startsWith('/api/auth/')) {
    redirectToLoginOn401();
  }
  if (!res.ok) throw await toApiError(res);
  const text = await res.text();
  try {
    const parsed: unknown = JSON.parse(text);
    if (typeof parsed === 'string') return parsed;
    return text;
  } catch {
    return text;
  }
}

// Same auth/base-path/401 contract as request(), but for binary bodies the
// caller consumes itself (blobs, Content-Disposition filenames).
async function download(url: string, signal?: AbortSignal): Promise<Response> {
  const res = await fetch(apiUrl(url), { headers: authHeaders(), signal });
  if (res.status === 401 && !url.startsWith('/api/auth/')) {
    redirectToLoginOn401();
  }
  if (!res.ok) throw await toApiError(res);
  return res;
}

function get<T>(url: string, signal?: AbortSignal) { return request<T>(url, signal ? { signal } : undefined); }
function post<T>(url: string, body: unknown, signal?: AbortSignal) { return request<T>(url, { method: 'POST', body: JSON.stringify(body), signal }); }
function postWithMeta<T>(url: string, body: unknown) { return requestWithMeta<T>(url, { method: 'POST', body: JSON.stringify(body) }); }
function put<T>(url: string, body: unknown, signal?: AbortSignal) { return request<T>(url, { method: 'PUT', body: JSON.stringify(body), signal }); }
function del<T>(url: string, signal?: AbortSignal) { return request<T>(url, { method: 'DELETE', signal }); }

export const api = {
  // ── Observability ──
  health: () => get<HealthResponse>('/api/health'),
  system: () => get<SystemInfo>('/api/system'),
  metrics: () => get<RuntimeMetrics>('/api/metrics'),
  // Generated OpenAPI document — untyped by nature, so it rides the same
  // private get() wrapper instead of a hand-rolled fetch in the page.
  openApiSpec: () => get<Record<string, unknown>>('/api/openapi.json'),
  quota: () => get<QuotaInfo>('/api/quota'),
  audit: (days = 7, page = 1, perPage = 50, signal?: AbortSignal) =>
    get<AuditLogResponse>(`/api/audit?days=${days}&page=${page}&per_page=${perPage}`, signal),
  updateQuota: (config: { max_concurrent_runs: number; max_total_threads: number; max_total_memory_mb: number; max_runs_per_day: number }) =>
    put<{ updated: boolean; limits: typeof config }>('/api/quota', config),
  listClusters: () => get<ClusterInfo[]>('/api/clusters'),
  upsertCluster: (cluster: ClusterUpsert) => post<ClusterInfo>('/api/clusters', cluster),
  deleteCluster: (id: string) => del<{ deleted: string }>(`/api/clusters/${id}`),
  probeCluster: (id: string) => post<ClusterProbeResult>(`/api/clusters/${id}/probe`, {}),
  // A run without a dry-run preview is the normal case (only --dry-run runs
  // persist one), not a load failure: `NO_PREVIEW` maps to null so the run
  // page and list stop surfacing "No dry-run preview for this run" as a
  // warning banner on every regular run (issue #1040 B6).
  getRunPreview: async (id: string, signal?: AbortSignal): Promise<DryRunPreview | null> => {
    try {
      return await get<DryRunPreview>(`/api/runs/${id}/preview`, signal);
    } catch (err) {
      if (err instanceof ApiError && err.code === 'NO_PREVIEW') return null;
      throw err;
    }
  },

  // ── Auth & License ──
  login: (username: string, password: string) => post<LoginResponse>('/api/auth/login', { username, password }),
  authMe: () => get<{ authenticated: boolean; username?: string; role?: string }>('/api/auth/me'),
  logout: () => post<{ logged_out: boolean }>('/api/auth/logout', {}),
  listUsers: () => get<UserInfo[]>('/api/users'),
  createUser: (username: string, role: string, password?: string) => post<UserInfo>('/api/users', { username, role, password }),
  deleteUser: (id: string) => del<{ deleted: string }>(`/api/users/${id}`),
  licenseStatus: () => get<{ valid: boolean; license_type: string | null; commercial_use: string }>('/api/license'),
  uploadLicense: (licenseData: string) => post<{ valid: boolean }>('/api/license/upload', { license_data: licenseData }),

  // ── Pipeline Lifecycle ──
  parse: (toml_content: string) => post<ParseResponse>('/api/pipelines/parse', { toml_content }),
  validate: (toml_content: string) => post<ValidateResponse>('/api/pipelines/validate', { toml_content }),
  buildDag: (toml_content: string) => post<DagJson>('/api/pipelines/dag', { toml_content }),
  format: (toml_content: string) => post<{ formatted: string }>('/api/pipelines/format', { toml_content }),
  lint: (toml_content: string) => post<ValidateResponse>('/api/pipelines/lint', { toml_content }),
  diffPipelines: (data: { toml_a?: string; toml_b?: string; pipeline_a_id?: string; pipeline_b_id?: string }) =>
    post<DiffResponse>('/api/pipelines/diff', data),
  exportPipeline: (id: string, format?: string) => post<{ content: string }>('/api/pipelines/export', { pipeline_id: id, format }),

  // ── Pipeline CRUD ──
  // Optimistic concurrency (issue #1824): the pipeline endpoints answer an
  // `ETag: "<revision>"`; the `*WithEtag` variants surface it alongside the
  // body and `updatePipeline` sends `If-Match: "<etag>"` when one is known
  // (without an ETag the request stays unconditional — last-write-wins).
  createPipeline: (data: { name: string; toml_content: string; version?: string; visibility?: string }) =>
    post<Pipeline>('/api/pipelines', data),
  createPipelineWithEtag: (data: { name: string; toml_content: string; version?: string; visibility?: string }) =>
    postWithMeta<Pipeline>('/api/pipelines', data),
  listPipelines: () => get<Pipeline[]>('/api/pipelines'),
  getPipeline: (id: string) => get<Pipeline>(`/api/pipelines/${id}`),
  getPipelineWithEtag: (id: string, signal?: AbortSignal) =>
    requestWithMeta<Pipeline>(`/api/pipelines/${id}`, signal ? { signal } : undefined),
  updatePipeline: async (id: string, data: Record<string, unknown>, ifMatch?: string | null): Promise<Pipeline> =>
    (await api.updatePipelineWithEtag(id, data, ifMatch)).data,
  updatePipelineWithEtag: (id: string, data: Record<string, unknown>, ifMatch?: string | null) =>
    requestWithMeta<Pipeline>(`/api/pipelines/${id}`, {
      method: 'PUT',
      body: JSON.stringify(data),
      ...(ifMatch ? { headers: { 'If-Match': `"${ifMatch.replace(/^"|"$/g, '')}"` } } : {}),
    }),
  deletePipeline: (id: string) => del<{ deleted: string }>(`/api/pipelines/${id}`),

  // ── DAG Editor ──
  dagCommand: (id: string, toml_content: string, operation: string, payload: Record<string, unknown>) =>
    post<DagEditResponse>(`/api/pipeline/${id}/command`, { toml_content, source: 'dag_editor', operation, payload }),
  dagUndo: (id: string, toml_content: string) => post<{ toml_content: string }>(`/api/pipeline/${id}/undo`, { toml_content }),
  dagRedo: (id: string, toml_content: string) => post<{ toml_content: string }>(`/api/pipeline/${id}/redo`, { toml_content }),

  // ── Knowledge (editor palette) ──
  knowledgeTools: (q: string, limit = 20) =>
    get<KnowledgeToolsResponse>(`/api/knowledge/tools?q=${encodeURIComponent(q)}&limit=${limit}`),

  // ── Data Perception ──
  parseSamplesheet: (content: string) => post<SamplesheetParseResponse>('/api/data/samplesheet/parse', { content }),
  verifyData: (tree: string, md5_content: string) => post<VerifyDataResponse>('/api/data/verify', { tree, md5_content }),
  listUploadedFiles: () => get<UploadedFileEntry[]>('/api/files'),
  uploadFiles: async (files: FileList | File[], subdir?: string): Promise<{ files: UploadedFileEntry[] }> => {
    const fd = new FormData();
    if (subdir && subdir.trim()) {
      fd.append('path', subdir.trim());
    }
    Array.from(files).forEach((f) => fd.append('file', f));
    const res = await fetch(apiUrl('/api/files'), {
      method: 'POST',
      headers: authHeaders(),
      body: fd,
    });
    if (res.status === 401) {
      redirectToLoginOn401();
    }
    if (!res.ok) throw await toApiError(res);
    return res.json() as Promise<{ files: UploadedFileEntry[] }>;
  },
  referenceStatus: () => get<ReferenceStatus>('/api/data/reference/status'),

  // ── Execution ──
  createRun: (
    toml_content: string,
    options: {
      max_jobs?: number;
      dry_run?: boolean;
      keep_going?: boolean;
      samples?: string[];
      targets?: string[];
      pipeline_id?: string;
      cluster_id?: string;
      include_files?: Record<string, string>;
      config_overrides?: string[];
      allow_protected_drift?: boolean;
      provenance?: boolean;
    } = {},
  ) =>
    post<RunResponse>('/api/runs', {
      toml_content,
      max_jobs: options.max_jobs ?? 4,
      dry_run: options.dry_run ?? false,
      keep_going: options.keep_going ?? false,
      samples: options.samples ?? [],
      targets: options.targets ?? [],
      pipeline_id: options.pipeline_id ?? null,
      cluster_id: options.cluster_id ?? null,
      ...(options.include_files ? { include_files: options.include_files } : {}),
      ...(options.config_overrides ? { config_overrides: options.config_overrides } : {}),
      ...(options.allow_protected_drift ? { allow_protected_drift: true } : {}),
      ...(options.provenance ? { provenance: true } : {}),
    }),
  listRuns: (params: { limit?: number; cursor?: string; status?: string; q?: string } = {}) => {
    const qs = new URLSearchParams();
    if (params.limit) qs.set('limit', String(params.limit));
    if (params.cursor) qs.set('cursor', params.cursor);
    if (params.status) qs.set('status', params.status);
    if (params.q) qs.set('q', params.q);
    const suffix = qs.toString() ? `?${qs.toString()}` : '';
    return get<RunList>(`/api/runs${suffix}`);
  },
  getRun: (id: string) => get<RunDetail>(`/api/runs/${id}`),
  getDagStatus: (id: string, signal?: AbortSignal) => get<DagStatus>(`/api/runs/${id}/dag-status`, signal),
  getDiagnostics: (id: string, signal?: AbortSignal) => get<Diagnostics>(`/api/runs/${id}/diagnostics`, signal),
  getRunLogs: (id: string, signal?: AbortSignal) => getText(`/api/runs/${id}/logs`, signal),
  getRunInstances: (id: string) => get<RunInstance[]>(`/api/runs/${id}/instances`),
  retryRun: (id: string, skipSucceeded = true) => post<RetryPlan>(`/api/runs/${id}/retry`, { skip_succeeded: skipSucceeded }),
  cancelRun: (id: string) => post<{ run_id: string; status: string }>(`/api/runs/${id}/cancel`, {}),
  pauseRun: (id: string, reason = 'user_request') => post<{ run_id: string; status: string }>(`/api/runs/${id}/pause`, { reason }),
  resumeRun: (id: string) => post<{ run_id: string; status: string }>(`/api/runs/${id}/resume`, {}),
  cleanRun: (id: string) => post<{ run_id: string; exit_code: number | null; stdout: string; stderr: string }>(`/api/runs/${id}/clean`, {}),
  resumeCheckpoint: (id: string, maxJobs = 1) => post<{ run_id: string; resumed_from: string; max_jobs: number }>(`/api/runs/${id}/resume-checkpoint`, { max_jobs: maxJobs }),
  getRunProtectedDrift: (id: string, signal?: AbortSignal) => get<ProtectedDriftResponse>(`/api/runs/${id}/protected-drift`, signal),
  verifyRunProvenance: (id: string, signal?: AbortSignal) => get<ProvenanceVerifyResponse>(`/api/runs/${id}/provenance-verify`, signal),
  // Preview is content-type discriminated (issue #1761): text-ish files
  // answer a JSON envelope, images answer raw bytes (`image/*`), and other
  // types answer 415 NO_PREVIEW (thrown as ApiError for the caller). Reuses
  // download() for auth/base-path/401 handling.
  previewRunFile: async (id: string, path: string, signal?: AbortSignal): Promise<RunFilePreview> => {
    const res = await download(`/api/runs/${id}/files?path=${encodeURIComponent(path)}&preview=true`, signal);
    const contentType = (res.headers.get('content-type') ?? '').toLowerCase().split(';')[0].trim();
    const name = path.split('/').pop() || path;
    if (contentType.startsWith('application/json')) {
      const preview = (await res.json()) as FilePreviewResponse;
      return { kind: 'text', preview };
    }
    if (contentType.startsWith('image/')) {
      const objectUrl = URL.createObjectURL(await res.blob());
      return { kind: 'image', objectUrl, mime: contentType, name };
    }
    // An unexpected 2xx media type: surface it as unsupported rather than
    // trying to parse the body as text.
    return { kind: 'unsupported', name, mime: contentType || undefined };
  },
  // Binary artifact download with the session's auth/base-path handling —
  // the bare <a href> links this replaced carried no Authorization header,
  // so team/hpc mode answered 401 for every workdir download. Returns the
  // raw Response so callers can read Content-Disposition for the filename.
  downloadRunFile: (id: string, path: string, signal?: AbortSignal) =>
    download(`/api/runs/${id}/files?path=${encodeURIComponent(path)}`, signal),
  aiStatus: (id: string, signal?: AbortSignal) => get<MonitorStatus>(`/api/runs/${id}/ai-status`, signal),

  // ── Report ──
  runReport: (id: string, signal?: AbortSignal) => get<ReportData>(`/api/runs/${id}/report`, signal),
  askReport: (id: string, question: string) => post<string>(`/api/runs/${id}/report/ask`, { question }),

  // ── AI Companion ──
  aiConfig: () => get<AiConfig>('/api/ai/config'),
  aiConfigEffective: () => get<AiConfigEffective>('/api/ai/config/effective'),
  aiConfigUser: () => get<UserAiConfig>('/api/ai/config/user'),
  aiUpdateConfig: (provider: string, apiKey?: string, apiUrl?: string, model?: string) =>
    post<AiConfig>('/api/ai/config', { provider, api_key: apiKey, api_url: apiUrl, model }),
  // Durable shared tier (admin-only outside personal mode). The server
  // applies it to the runtime itself unless the provider is pinned
  // disabled, which the response reports as applied_to_runtime:false.
  aiUpdateConfigServer: (cfg: AiConfigUpdate) =>
    put<AiConfigPersistResponse>('/api/ai/config/server', cfg),
  aiUpdateConfigUser: (cfg: AiConfigUpdate) => put<AiConfigPersistResponse>('/api/ai/config/user', cfg),
  aiTest: () => post<{ success: boolean; message: string; provider: string; model: string | null }>('/api/ai/test', {}),
  aiExplain: (run_id: string, language = 'en') => post<AiExplainResponse>('/api/ai/explain', { run_id, language }),

  // ── Chat ──
  // SSE-over-fetch stream; callers read res.body chunk by chunk.
  chatSendStream: (message: string, context?: Record<string, unknown>, opts?: { signal?: AbortSignal }) =>
    postStream('/api/chat/send', { message, context }, opts?.signal),

  // ── Templates ──
  listTemplates: () => get<Template[]>('/api/templates'),
  getTemplate: (id: string) => get<Template>(`/api/templates/${id}`),
  saveTemplate: (data: { name: string; category: string; description: string; tags: string[]; toml_content: string }) =>
    post<Template>('/api/templates', data),

  // ── Collaboration ──
  // Ownership comes from the session server-side (issue #82 P0-4); the
  // client never sends user ids.
  forkPipeline: (id: string) => post<ForkResponse>(`/api/pipelines/${id}/fork`, {}),
  sharePipeline: (id: string, visibility: string, expiresInDays?: number) =>
    post<ShareResponse>(`/api/pipelines/${id}/share`, { visibility, expires_in_days: expiresInDays }),
  // A signed-out visitor importing from a share link is sent to
  // /login?reason=share-import so the login page shows the share-phase
  // notice rather than blaming an invalid token (#1759).
  importPipeline: (url: string) =>
    request<ImportResponse>(
      '/api/pipelines/import',
      { method: 'POST', body: JSON.stringify({ url }) },
      'share-import',
      sharePathForImport(url),
    ),
  shareLanding: (token: string) => get<ShareLanding>(`/api/share/${token}`),
  listRevisions: (id: string) => get<Array<{ id: string; version: string; actor: string; created_at: string }>>(`/api/pipelines/${id}/revisions`),
  getRevision: (id: string, rev: string) => get<{ id: string; version: string; actor: string; toml_content: string }>(`/api/pipelines/${id}/revisions/${rev}`),
  rollbackPipeline: (id: string, revision_id: string) => post<Pipeline>(`/api/pipelines/${id}/rollback`, { revision_id }),
  rollbackPipelineWithEtag: (id: string, revision_id: string) =>
    postWithMeta<Pipeline>(`/api/pipelines/${id}/rollback`, { revision_id }),

  // ── Webhooks (issue #82 P1-12) ──
  webhookConfig: () => get<{ enabled: boolean; url: string; secret_set: boolean; events: string[]; signature_scheme: string }>('/api/webhook'),
  webhookUpdate: (config: { enabled: boolean; url: string; secret?: string; events?: string[]; signature_scheme?: string }) =>
    put<{ status: string; enabled: boolean; events: string[]; signature_scheme: string }>('/api/webhook', config),

  // ── API keys (issue #82 P1-13) ──
  listApiKeys: () => get<Array<{ id: string; name: string; created_at: string; last_used_at: string | null }>>('/api/auth/keys'),
  createApiKey: (name: string) => post<{ id: string; name: string; key: string }>('/api/auth/keys', { name }),
  revokeApiKey: (id: string) => del<{ revoked: string }>(`/api/auth/keys/${id}`),
};

/**
 * Whether the acting caller has a usable AI provider right now.
 *
 * `GET /api/ai/config` reports the SHARED runtime snapshot, which is not the
 * caller-effective state: a team non-admin's own saved key never changes the
 * shared runtime (`is_configured: false` there), and a fail-closed per-user
 * row stays unusable even when the shared runtime is configured.
 * `GET /api/ai/config/user` carries `effective_configured` — the same
 * per-user resolution `POST /api/chat/send` uses — so prefer it when the
 * call fulfilled (falling back to `configured` for servers without the
 * field); otherwise use the shared `is_configured`. Both calls failing
 * answers `false` (fail closed).
 */
export async function fetchCallerAiConfigured(): Promise<boolean> {
  const [sharedResult, userResult] = await Promise.allSettled([api.aiConfig(), api.aiConfigUser()]);
  if (userResult.status === 'fulfilled') {
    const user = userResult.value;
    return typeof user.effective_configured === 'boolean' ? user.effective_configured : user.configured;
  }
  if (sharedResult.status === 'fulfilled') return sharedResult.value.is_configured;
  return false;
}

/**
 * Mint a one-time SSE connection ticket (#522). EventSource cannot set an
 * Authorization header, so the handshake needs a URL credential — the
 * short-lived single-use ticket replaces the session token that used to
 * travel as ?token= and leak into proxy logs.
 */
// Internal: the SSE handshake is the only consumer — the ticket must
// never be persisted or logged, so it is not part of the public client API.
async function fetchEventTicket(): Promise<string> {
  const { ticket } = await post<{ ticket: string; expires_in_secs: number }>('/api/events/ticket', {});
  return ticket;
}

/** Open the SSE stream with a fresh one-time ticket (async — the ticket is
 * fetched right before connecting so it cannot expire in between). */
export async function createEventSource(): Promise<EventSource> {
  const query = await fetchEventTicket()
    .then((ticket) => `?ticket=${encodeURIComponent(ticket)}`)
    .catch(() => '');
  return new EventSource(apiUrl(`/api/events${query}`));
}

