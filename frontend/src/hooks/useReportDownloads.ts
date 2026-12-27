import { useCallback, useRef, useState } from 'react';
import { api, ApiError, describeApiError } from '../api/client';
import type { RunFilePreview } from '../api/types';

export interface ReportDownloadsResult {
  /** Path currently being downloaded (spinner + per-download disable). */
  downloading: string | null;
  filePreview: RunFilePreview | null;
  setFilePreview: (preview: RunFilePreview | null) => void;
  downloadLogs: (logs: string | null) => void;
  downloadArtifact: (relPath: string, fallbackName: string) => Promise<void>;
  previewFile: (relPath: string) => Promise<void>;
}

/**
 * Workdir artifact download/preview state for the monitor's report tab.
 * Moved verbatim from MonitorReport.tsx (issue #1490 P3): downloads fetch a
 * Blob with the typed client (a bare <a href> carried no Authorization
 * header and 401'd in team/hpc mode) and report failures on the shared
 * action banner.
 */
export function useReportDownloads(
  selId: string | null,
  t: (key: string) => string,
  setActionError: (message: string | null) => void,
): ReportDownloadsResult {
  const [downloading, setDownloading] = useState<string | null>(null);
  const [filePreview, setFilePreviewState] = useState<RunFilePreview | null>(null);
  // Every image preview creates an object URL; revoke the outgoing one when
  // a new preview replaces it or the modal closes (issue #1761).
  const previewUrlRef = useRef<string | null>(null);

  const setFilePreview = useCallback((preview: RunFilePreview | null) => {
    const previous = previewUrlRef.current;
    previewUrlRef.current = preview?.kind === 'image' ? preview.objectUrl : null;
    if (previous && previous !== previewUrlRef.current) URL.revokeObjectURL(previous);
    setFilePreviewState(preview);
  }, []);

  const downloadLogs = useCallback((logs: string | null) => {
    const blob = new Blob([logs ?? ''], { type: 'text/plain' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url; a.download = `execution-${(selId ?? 'run').slice(0, 8)}.log`; a.click();
    URL.revokeObjectURL(url);
  }, [selId]);

  // Workdir artifact download: fetch + Blob instead of a bare <a href> —
  // the link carried no Authorization header, so team/hpc mode answered 401
  // for every download. Filename comes from Content-Disposition when the
  // server sends one, else the caller's fallback (file name / zip label).
  const downloadArtifact = useCallback(async (relPath: string, fallbackName: string) => {
    if (!selId) return;
    setDownloading(relPath);
    try {
      const res = await api.downloadRunFile(selId, relPath);
      const blob = await res.blob();
      const cd = res.headers.get('content-disposition') ?? '';
      const m = cd.match(/filename\*?=(?:UTF-8'')?"?([^";]+)"?/i);
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = m ? decodeURIComponent(m[1]) : fallbackName;
      a.click();
      URL.revokeObjectURL(url);
    } catch (err: unknown) {
      setActionError(describeApiError(err, t('monitor.downloadFailed')));
    } finally {
      setDownloading(null);
    }
  }, [selId, t, setActionError]);

  const previewFile = useCallback(async (relPath: string) => {
    if (!selId) return;
    const name = relPath.split('/').pop() || relPath;
    try {
      const preview = await api.previewRunFile(selId, relPath);
      setFilePreview(preview);
    } catch (err: unknown) {
      // A 415 NO_PREVIEW is an explicit "this type has no preview", not a
      // failure: render the unsupported note instead of the error banner.
      // Other errors (PREVIEW_TOO_LARGE, 500, …) still surface in the banner.
      if (err instanceof ApiError && err.code === 'NO_PREVIEW') {
        setFilePreview({ kind: 'unsupported', name });
        return;
      }
      setActionError(describeApiError(err, t('monitor.previewFailed')));
    }
  }, [selId, t, setActionError, setFilePreview]);

  return { downloading, filePreview, setFilePreview, downloadLogs, downloadArtifact, previewFile };
}
