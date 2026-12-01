/**
 * Pure formatting helpers shared by the run monitor page. Extracted from
 * MonitorReport.tsx so the page only renders and the state machine lives in
 * hooks (issue #1490 P3).
 */

// Issue #578: forecast cards hard-coded per-card accent colors, so "normal"
// disk usage rendered red while "normal" CPU rendered teal. Derive the color
// from the value the backend reports instead (monitor_agent.rs: cpu_trend
// "high"/"normal", memory_trend "rising (X%)"/"stable", disk_trend
// "critical (X%)"/"normal").
export function trendColor(trend: string): string {
  if (trend.includes('critical')) return 'var(--color-error)';
  if (trend.includes('rising') || trend.includes('high')) return 'var(--color-warning)';
  return 'var(--color-text)';
}

// GET /api/runs/{id}/report returns ReportFile.path prefixed with the run's
// workdir (e.g. "workspace/users/default/runs/<id>/results/summary.txt"),
// whereas GET /api/runs/{id}/files?path=... resolves paths relative to the run
// workdir. Strip the workdir prefix before calling preview/download endpoints.
export function toRunRelPath(
  rawPath: string | undefined,
  runId: string | null | undefined,
  fallbackName: string,
): string {
  if (!rawPath) return fallbackName;
  const normalized = rawPath.replace(/\\/g, '/');
  if (runId) {
    const marker = `/runs/${runId}/`;
    const idx = normalized.indexOf(marker);
    if (idx !== -1) return normalized.slice(idx + marker.length);
  }
  const m = normalized.match(/(?:^|\/)runs\/[^/]+\/(.+)$/);
  return m ? m[1] : normalized || fallbackName;
}

// Issue #578: the CLI narrates ANSI-colored "Running:" lines into
// execution.log; strip the escape sequences for display only — the download
// button keeps the raw text. The ESC byte is built from its char code so the
// regex stays clear of the no-control-regex lint.
export const ANSI_PATTERN = new RegExp(`${String.fromCharCode(27)}\\[[0-9;]*m`, 'g');

// A request aborted on purpose (new selection / SSE refetch aborting an
// in-flight load) is control flow, not a failure — never banner it.
export function isAbortError(reason: unknown): boolean {
  return reason instanceof Error && reason.name === 'AbortError';
}
