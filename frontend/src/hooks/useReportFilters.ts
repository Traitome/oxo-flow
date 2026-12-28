import { useCallback, useState } from 'react';
import type { MonitorTab } from './useReportData';

/** Runs rendered per "Show more" page — the list card must not bury the
 *  run detail below thousands of pixels (issue #79 P2). */
export const RUN_PAGE_SIZE = 20;

export interface ReportFiltersResult {
  tab: MonitorTab;
  setTab: (tab: MonitorTab) => void;
  logQuery: string;
  setLogQuery: (query: string) => void;
  logRule: string;
  setLogRule: (rule: string) => void;
  onlyFailed: boolean;
  setOnlyFailed: (onlyFailed: boolean) => void;
  visibleCount: number;
  showMore: () => void;
  collapsedAlerts: Set<string>;
  toggleAlert: (alertKey: string) => void;
  eventsOpen: boolean;
  toggleEvents: () => void;
  /** Back to the monitor tab with every alert expanded, as a fresh
   *  selection must start (issue #907 NIT-4). */
  resetForSelection: () => void;
}

/**
 * Per-run filter and disclosure state for the monitor page: the active tab,
 * the log search/rule filters, the failed-instances-only filter, the run-list
 * page size, and the alert/event collapse state. Extracted from
 * MonitorReport.tsx (issue #1490 P3).
 */
export function useReportFilters(): ReportFiltersResult {
  const [tab, setTab] = useState<MonitorTab>('monitor');
  const [logQuery, setLogQuery] = useState('');
  const [logRule, setLogRule] = useState('');
  const [onlyFailed, setOnlyFailed] = useState(false);
  const [visibleCount, setVisibleCount] = useState(RUN_PAGE_SIZE);
  const [collapsedAlerts, setCollapsedAlerts] = useState<Set<string>>(new Set());
  const [eventsOpen, setEventsOpen] = useState(false);

  const toggleAlert = useCallback((alertKey: string) => {
    setCollapsedAlerts((prev) => {
      const next = new Set(prev);
      if (next.has(alertKey)) next.delete(alertKey); else next.add(alertKey);
      return next;
    });
  }, []);

  const toggleEvents = useCallback(() => setEventsOpen((open) => !open), []);

  const showMore = useCallback(() => setVisibleCount((n) => n + RUN_PAGE_SIZE), []);

  const resetForSelection = useCallback(() => {
    setTab('monitor');
    // Alert collapse state is per-run too — run B starts with every card
    // expanded to its one-line summary (issue #907 NIT-4).
    setCollapsedAlerts(new Set());
    setEventsOpen(false);
    // Per-run filters must not leak into the next run (issue #1822): a rule
    // filter from run A that does not exist in run B made B's logs look
    // empty, and "failed only" hid every row of B's instances table.
    setLogQuery('');
    setLogRule('');
    setOnlyFailed(false);
    setVisibleCount(RUN_PAGE_SIZE);
  }, []);

  return {
    tab,
    setTab,
    logQuery,
    setLogQuery,
    logRule,
    setLogRule,
    onlyFailed,
    setOnlyFailed,
    visibleCount,
    showMore,
    collapsedAlerts,
    toggleAlert,
    eventsOpen,
    toggleEvents,
    resetForSelection,
  };
}
