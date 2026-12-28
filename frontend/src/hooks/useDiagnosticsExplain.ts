import { useCallback, useRef, useState } from 'react';
import { api } from '../api/client';
import type { Lang } from '../context/I18n';

/** One run-level AI explanation, bound to a selection token (issue #1813). */
export interface ExplainEntry {
  /** Selection token the response belongs to (display only if current). */
  token: number;
  loading: boolean;
  text: string;
}

export interface RunExplainResult {
  /** null until "AI Explain" is clicked for the current run. */
  entry: ExplainEntry | null;
  /** Fetch the single run-level explanation (one provider call per run). */
  explain: () => Promise<void>;
}

/**
 * Run-level AI explanation for the diagnostics tab (issues #1813, #1831).
 *
 * The backend's `/api/ai/explain` is run-scoped (`{run_id, language}` — no
 * rule field), so the UI exposes ONE explanation per run instead of a
 * per-rule button that paid for the same run-level summary again. The entry
 * is stamped with the selection token it was requested under: a late response
 * for a previous run is dropped before `setState` via `isCurrentSelection`,
 * and the caller renders the entry only when its token matches the current
 * selection.
 */
export function useRunExplain(
  selId: string | null,
  selectionToken: number,
  isCurrentSelection: (token: number) => boolean,
  lang: Lang,
  t: (key: string) => string,
): RunExplainResult {
  const [stored, setStored] = useState<ExplainEntry | null>(null);
  // Selection token of the request currently in flight — a synchronous
  // single-flight guard so a same-tick double click/Enter sends one request,
  // while a click under a NEW selection starts its own request (the old
  // response is dropped by the token check instead of blocking the new run).
  const inFlightRef = useRef<number | null>(null);

  const explain = useCallback(async () => {
    if (!selId || inFlightRef.current === selectionToken) return;
    inFlightRef.current = selectionToken;
    setStored({ token: selectionToken, loading: true, text: '' });
    try {
      const result = await api.aiExplain(selId, lang);
      if (!isCurrentSelection(selectionToken)) return;
      const text = `${result.summary}${result.fix_suggestion ? `\n→ ${result.fix_suggestion.action}` : ''}`;
      setStored({ token: selectionToken, loading: false, text });
    } catch {
      if (!isCurrentSelection(selectionToken)) return;
      setStored({ token: selectionToken, loading: false, text: t('monitor.aiExplainUnavailable') });
    } finally {
      if (inFlightRef.current === selectionToken) inFlightRef.current = null;
    }
  }, [selId, selectionToken, isCurrentSelection, lang, t]);

  return { entry: stored, explain };
}
