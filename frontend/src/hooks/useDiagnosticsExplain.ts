import { useCallback, useState } from 'react';
import { api } from '../api/client';
import type { Lang } from '../context/I18n';

export interface ExplainEntry {
  loading?: boolean;
  text?: string;
}

export interface DiagnosticsExplainResult {
  explainState: Record<string, ExplainEntry>;
  /** Run-scoped AI explanation grounded in the deterministic diagnosis. */
  explain: (ruleName: string) => Promise<void>;
}

/**
 * Per-rule AI explanation state for the diagnostics tab (issue #82 P1-10:
 * the explain endpoint existed but the UI never called it). Extracted from
 * MonitorReport.tsx (issue #1490 P3).
 */
export function useDiagnosticsExplain(
  selId: string | null,
  lang: Lang,
  t: (key: string) => string,
): DiagnosticsExplainResult {
  const [explainState, setExplainState] = useState<Record<string, ExplainEntry>>({});

  const explain = useCallback(async (ruleName: string) => {
    setExplainState((prev) => ({ ...prev, [ruleName]: { loading: true } }));
    try {
      // Run-scoped explain: deterministic grounding + LLM prose, following
      // the UI language instead of assuming Chinese.
      const result = selId ? await api.aiExplain(selId, lang) : null;
      const text = result
        ? `${result.summary}${result.fix_suggestion ? `\n→ ${result.fix_suggestion.action}` : ''}`
        : t('monitor.aiExplainUnavailable');
      setExplainState((prev) => ({ ...prev, [ruleName]: { text } }));
    } catch {
      setExplainState((prev) => ({ ...prev, [ruleName]: { text: t('monitor.aiExplainUnavailable') } }));
    }
  }, [selId, lang, t]);

  return { explainState, explain };
}
