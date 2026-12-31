import { useCallback, useEffect, useRef, useState } from 'react';
import { api, createEventSource, describeApiError } from '../api/client';
import type {
  DagStatus,
  Diagnostics,
  DryRunPreview,
  MonitorStatus,
  ReportData,
  RunDetail,
  RunInstance,
  RunItem,
} from '../api/types';
import { isAbortError } from '../utils/reportFormat';
import { isTerminalRunStatus } from '../utils/runStatus';

export type MonitorTab =
  | 'monitor'
  | 'report'
  | 'diagnostics'
  | 'dag'
  | 'logs'
  | 'instances'
  | 'verification';

/** The narrow slice of PipelineSession the monitor needs (issue #1490 P3). */
export interface ReportSessionBridge {
  state: { activeRunId: string | null };
  setActiveRunId: (id: string | null) => void;
  setChatContext: (context: 'monitor') => void;
}

interface UseReportDataOptions {
  /** Route id (`/runs/:id`) — the URL owns the selection. */
  runId: string | undefined;
  session: ReportSessionBridge;
  t: (key: string) => string;
  /** Active tab; the fallback poll runs at 5 s on the monitor tab and at a
   *  slower cadence elsewhere. */
  tab: MonitorTab;
  /** Reset per-run UI state (tab, collapsed alerts) when a selection starts. */
  onSelectionStart?: () => void;
  /** Scroll the freshly loaded run detail into view (after the fetch settles). */
  onDetailReady?: () => void;
  navigate: (path: string) => void;
}

export interface ReportDataResult {
  runs: RunItem[];
  nextCursor: string | null;
  selId: string | null;
  /**
   * Monotonic selection token (issue #1813): bumped on every selection so
   * consumers can bind async results (verification, Q&A, AI explain) to the
   * run they were produced for. Display-time check: `stored.token ===
   * selectionToken`; late-response check: `isCurrentSelection(token)`.
   */
  selectionToken: number;
  isCurrentSelection: (token: number) => boolean;
  monitorStatus: MonitorStatus | null;
  reportData: ReportData | null;
  dagStatus: DagStatus | null;
  diagnostics: Diagnostics | null;
  preview: DryRunPreview | null;
  /** The selected run row: from the loaded list, or from `GET /api/runs/:id`
   *  when the run is not in the loaded page (deep link to an older run). */
  selectedRun: RunItem | null;
  logs: string | null;
  setLogs: (logs: string | null) => void;
  logsError: string | null;
  reloadLogs: () => void;
  instances: RunInstance[] | null;
  instancesError: string | null;
  reloadInstances: () => void;
  actionError: string | null;
  setActionError: (message: string | null) => void;
  /** True while a "Load more" page request is in flight (#1815). */
  loadingMore: boolean;
  refreshRuns: () => Promise<void>;
  loadMoreRuns: () => Promise<void>;
  pause: () => Promise<void>;
  resume: () => Promise<void>;
  retry: () => Promise<void>;
  cancel: () => Promise<void>;
  resumeCheckpoint: () => Promise<void>;
  clean: () => Promise<void>;
}

// Run-list paging (issue #1815): the endpoint caps one response at 500 rows
// and defaults to 100. Refreshes request enough to cover what is loaded so a
// refresh never collapses the list back to page 1.
const RUNS_REFRESH_MIN_LIMIT = 100;
const RUNS_MAX_LIMIT = 500;
// SSE reconnect (issue #1825): capped exponential backoff with jitter; never
// gives up while the page is mounted (the poll covers a dead stream).
const SSE_BACKOFF_BASE_MS = 1000;
const SSE_BACKOFF_MAX_MS = 30000;
const SSE_BACKOFF_JITTER_MS = 500;
const SSE_BACKOFF_MAX_EXPONENT = 5;
// Fallback status poll: 5 s while the Monitor tab is visible, slower elsewhere
// so a dead SSE stream degrades to polling instead of silence.
const POLL_MS_MONITOR_TAB = 5000;
const POLL_MS_OTHER_TABS = 15000;

/** Merge a refreshed page with already-loaded rows (issue #1815): dedupe by
 *  id, refreshed rows first, any already-loaded tail the refreshed page did
 *  not cover appended after them. A null refresh cursor means the server's
 *  walk reached the end, so rows missing from the refreshed page are gone
 *  and the refreshed page IS the complete list. */
function mergeRefreshedRuns(
  loaded: RunItem[],
  refreshed: RunItem[],
  refreshedNextCursor: string | null,
): { runs: RunItem[]; nextCursor: string | null } {
  if (refreshedNextCursor === null) {
    return { runs: refreshed, nextCursor: null };
  }
  const seen = new Set(refreshed.map((r) => r.id));
  const tail = loaded.filter((r) => !seen.has(r.id));
  return {
    runs: tail.length > 0 ? [...refreshed, ...tail] : refreshed,
    nextCursor: refreshedNextCursor,
  };
}

/**
 * The monitor's report-fetch / refresh state machine: run list, URL-owned
 * selection, the five detail panes, the SSE stream with its fallback poll,
 * per-tab logs/instances loaders, and the run lifecycle actions. Extracted
 * verbatim from MonitorReport.tsx (issue #1490 P3) — every fetch, sequence
 * guard, abort and reconnect follows the original logic.
 */
export function useReportData(options: UseReportDataOptions): ReportDataResult {
  const { runId, session, t, tab, navigate, onSelectionStart, onDetailReady } = options;
  const { setActiveRunId, setChatContext } = session;

  const [runs, setRuns] = useState<RunItem[]>([]);
  // Cursor for the next page of /api/runs; null means the loaded list is
  // complete.
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [selId, setSelId] = useState<string | null>(null);
  const [selectionToken, setSelectionToken] = useState(0);
  const [monitorStatus, setMonitorStatus] = useState<MonitorStatus | null>(null);
  const [reportData, setReportData] = useState<ReportData | null>(null);
  const [dagStatus, setDagStatus] = useState<DagStatus | null>(null);
  const [diagnostics, setDiagnostics] = useState<Diagnostics | null>(null);
  const [preview, setPreview] = useState<DryRunPreview | null>(null);
  // Deep-link fallback for the selected run's list-row fields (#1815).
  const [selectedDetail, setSelectedDetail] = useState<{ id: string; detail: RunDetail | null } | null>(null);
  // Latest deep-link detail, readable from fetchDetail (issue #1895).
  const selectedDetailRef = useRef<{ id: string; detail: RunDetail | null } | null>(null);
  useEffect(() => { selectedDetailRef.current = selectedDetail; }, [selectedDetail]);
  // #549: destructive-action failures used to vanish — the user believed a
  // failed cancel/clean had succeeded.
  const [actionError, setActionError] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const [logs, setLogs] = useState<string | null>(null);
  const [logsError, setLogsError] = useState<string | null>(null);
  const [instances, setInstances] = useState<RunInstance[] | null>(null);
  const [instancesError, setInstancesError] = useState<string | null>(null);

  // The session object gets a new identity on every session-state update
  // (chat messages included). Callbacks and the SSE effect therefore read
  // the active-run setter/id through refs — depending on `session` directly
  // would re-subscribe the event stream on unrelated state changes.
  const activeRunIdRef = useRef(session.state.activeRunId);
  const setActiveRunIdRef = useRef(session.setActiveRunId);
  useEffect(() => {
    activeRunIdRef.current = session.state.activeRunId;
    setActiveRunIdRef.current = session.setActiveRunId;
  }, [session.state.activeRunId, session.setActiveRunId]);

  // The selected run's owner id — the value the SSE stream scopes events by
  // (sse.rs emits the canonical users.id, not the login name the client
  // stores). Read through a ref so resolving it does not re-subscribe the
  // stream on every run-list refresh.
  const runsRef = useRef<RunItem[]>([]);
  useEffect(() => { runsRef.current = runs; }, [runs]);

  // Current tab read through a ref: the SSE effect must not tear down and
  // re-subscribe on tab switches (issue #1825); the poll reads it per tick.
  const tabRef = useRef<MonitorTab>(tab);
  useEffect(() => { tabRef.current = tab; }, [tab]);

  // Latest translator, read by long-lived callbacks (SSE / poll / list).
  const tRef = useRef(t);
  useEffect(() => { tRef.current = t; }, [t]);

  // Monotonic selection sequence + abort: a slow response for run A must
  // never overwrite the state of run B (same pattern as the editor's
  // editSeq), and a new selection aborts the previous one in flight.
  const selectSeq = useRef(0);
  const selectAbort = useRef<AbortController | null>(null);
  const isCurrentSelection = useCallback((token: number) => token === selectSeq.current, []);
  // Selection token whose detail fetch already requested the dry-run preview
  // (issue #1895): the deferred preview load runs at most once per selection.
  const previewRequestedForSelectionRef = useRef<number | null>(null);

  // Single-flight guards for the run-list mutators (issue #1815).
  const refreshRunsRef = useRef<() => Promise<void>>(async () => {});
  const loadingMoreRef = useRef(false);

  // Whether the run is known to be a dry-run preview from data already loaded:
  // its run-list row or the deep-link GET /api/runs/:id detail. Unknown is
  // false — GET /api/runs/:id/preview is never fired as a probe (issue #1895).
  const isDryRunKnown = useCallback((id: string): boolean => {
    if (runsRef.current.find((r) => r.id === id)?.dry_run === true) return true;
    const detail = selectedDetailRef.current;
    return detail?.id === id && detail.detail?.dry_run === true;
  }, []);

  // The detail panes, fetched together: both the selection and the SSE
  // terminal-event refetch (#577) go through this loader, so a run that
  // finishes while watched updates every open pane instead of freezing the
  // at-selection snapshot. The dry-run preview joins the batch only when the
  // run is known to be a dry-run preview (issue #1895): every other run
  // answers 404 NO_PREVIEW, so requesting it unconditionally logged a failed
  // request on each detail load. A response landing under a newer selection
  // is dropped (same monotonic-seq pattern as the editor's editSeq).
  const fetchDetail = useCallback(async (id: string, signal: AbortSignal) => {
    const seq = selectSeq.current;
    const withPreview = isDryRunKnown(id);
    if (withPreview) previewRequestedForSelectionRef.current = seq;
    const [status, report, dag, diag, prev] = await Promise.allSettled([
      api.aiStatus(id, signal),
      api.runReport(id, signal),
      api.getDagStatus(id, signal),
      api.getDiagnostics(id, signal),
      withPreview ? api.getRunPreview(id, signal) : Promise.resolve(null),
    ]);
    if (seq !== selectSeq.current) return; // superseded by a newer selection
    setMonitorStatus(status.status === 'fulfilled' ? status.value : null);
    setReportData(report.status === 'fulfilled' ? report.value : null);
    setDagStatus(dag.status === 'fulfilled' ? dag.value : null);
    setDiagnostics(diag.status === 'fulfilled' ? diag.value : null);
    setPreview(prev.status === 'fulfilled' ? prev.value : null);
    // Rejections used to collapse into the same set(null) as an empty pane —
    // an error was indistinguishable from "no data". Surface the first
    // failure on the shared banner; aborted requests (SSE refetch racing an
    // in-flight load) are not errors.
    const failure = [status, report, dag, diag, prev].find(
      (r) => r.status === 'rejected' && !isAbortError(r.reason),
    );
    if (failure) {
      setActionError(describeApiError((failure as PromiseRejectedResult).reason, tRef.current('monitor.detailLoadFailed')));
    }
  }, [isDryRunKnown]);

  // Preview-only load for a deep-linked dry-run run whose row arrives after
  // the selection fetch skipped the preview (issue #1895). Same selection
  // guard and failure surfacing as fetchDetail; NO_PREVIEW already maps to
  // null in api.getRunPreview.
  const fetchDeferredPreview = useCallback(async (id: string, signal: AbortSignal) => {
    const seq = selectSeq.current;
    try {
      const value = await api.getRunPreview(id, signal);
      if (seq === selectSeq.current) setPreview(value);
    } catch (err: unknown) {
      if (seq !== selectSeq.current || isAbortError(err)) return;
      setPreview(null);
      setActionError(describeApiError(err, tRef.current('monitor.detailLoadFailed')));
    }
  }, []);

  const reloadLogs = useCallback(() => {
    setLogsError(null);
    setLogs(null);
  }, []);

  const reloadInstances = useCallback(() => {
    setInstancesError(null);
    setInstances(null);
  }, []);

  const selectRun = useCallback(async (id: string) => {
    selectAbort.current?.abort();
    const ctrl = new AbortController();
    selectAbort.current = ctrl;
    selectSeq.current += 1;
    const token = selectSeq.current;
    setSelectionToken(token);
    setSelId(id);
    onSelectionStart?.();
    // Per-run data must not leak across selections: the null-guarded log and
    // instance loaders would otherwise keep showing run A's content for run B.
    setLogs(null);
    setLogsError(null);
    setInstances(null);
    setInstancesError(null);
    setSelectedDetail(null);
    // The preview belongs to the previous selection (issue #1895): clear it so
    // a non-dry-run run never shows run A's plan while its detail loads.
    setPreview(null);
    // Selecting a historical run must not light the sidebar's "active run"
    // dot: only a run the list still reports as live is the active one
    // (issue #1040 B5). An unknown id (deep link) is kept and re-validated
    // by the layout's status check.
    const known = runsRef.current.find((r) => r.id === id);
    setActiveRunId(known && isTerminalRunStatus(known.status) ? null : id);
    setChatContext('monitor');
    await fetchDetail(id, ctrl.signal);
    if (token === selectSeq.current) {
      // A row click means the user wants the detail — bring it into view
      // instead of leaving it below a long list (issue #79 P2).
      onDetailReady?.();
    }
  }, [fetchDetail, onSelectionStart, onDetailReady, setActiveRunId, setChatContext]);

  // Abort in-flight detail loads when the page unmounts.
  useEffect(() => () => selectAbort.current?.abort(), []);

  // The URL owns the selection: every in-page selection (row click, retry,
  // resume) navigates to /runs/:id and this effect loads it. Setting selId
  // directly would be reverted here on the next render.
  useEffect(() => {
    if (runId && runId !== selId) {
      // Defer to a macrotask: selectRun triggers several state updates and
      // must not run synchronously inside the effect body.
      const timer = setTimeout(() => selectRun(runId), 0);
      return () => clearTimeout(timer);
    }
  }, [runId, selectRun, selId]);

  const refreshRuns = useCallback(async () => {
    const loadedCount = runsRef.current.length;
    const limit = Math.min(RUNS_MAX_LIMIT, Math.max(RUNS_REFRESH_MIN_LIMIT, loadedCount));
    try {
      const page = await api.listRuns({ limit });
      // Merge rather than replace (issue #1815): rows loaded beyond the
      // refreshed page (e.g. past the 500 cap) stay in the list, deduped.
      const merged = mergeRefreshedRuns(runsRef.current, page.items, page.next_cursor);
      setRuns(merged.runs);
      setNextCursor(merged.nextCursor);
      // The list is the cheapest "is my run still going?" oracle: once the
      // tracked run reports a terminal status, the sidebar dot must drop —
      // including when the refreshed list contains no active runs at all
      // (issue #1040 B5).
      const active = activeRunIdRef.current;
      if (active && page.items.some((r) => r.id === active && isTerminalRunStatus(r.status))) {
        setActiveRunIdRef.current(null);
      }
    } catch (err: unknown) {
      // Keep the previous list on a failed refresh, but say so through the
      // shared action banner (issue #1815: a failed manual refresh used to
      // fail silently).
      setActionError(describeApiError(err, tRef.current('monitor.runsLoadFailed')));
    }
  }, []);
  useEffect(() => { refreshRunsRef.current = refreshRuns; }, [refreshRuns]);

  const loadMoreRuns = useCallback(async () => {
    if (!nextCursor || loadingMoreRef.current) return;
    loadingMoreRef.current = true;
    setLoadingMore(true);
    try {
      const page = await api.listRuns({ cursor: nextCursor, limit: RUNS_MAX_LIMIT });
      setRuns((prev) => {
        const seen = new Set(prev.map((r) => r.id));
        return [...prev, ...page.items.filter((r) => !seen.has(r.id))];
      });
      setNextCursor(page.next_cursor);
    } catch (err: unknown) {
      setActionError(describeApiError(err, tRef.current('monitor.loadMoreFailed')));
    } finally {
      loadingMoreRef.current = false;
      setLoadingMore(false);
    }
  }, [nextCursor]);

  useEffect(() => {
    // Initial page only; the refresh button and SSE handler call refreshRuns.
    api
      .listRuns()
      .then((page) => { setRuns(page.items); setNextCursor(page.next_cursor); })
      .catch((err: unknown) => {
        setActionError(describeApiError(err, tRef.current('monitor.runsLoadFailed')));
      });
  }, []);

  // Deep link to a run outside the loaded page (issue #1815): the header and
  // MonitorDashboard read the loaded detail instead of "unknown" / "-".
  useEffect(() => {
    if (!selId || runs.some((r) => r.id === selId)) return;
    const seq = selectSeq.current;
    let cancelled = false;
    api
      .getRun(selId)
      .then((detail) => {
        if (cancelled || seq !== selectSeq.current) return;
        setSelectedDetail({ id: selId, detail });
      })
      .catch(() => { /* the row fields stay unknown; other panes still load */ });
    return () => { cancelled = true; };
  }, [selId, runs]);

  // Update monitor status in real-time via SSE; the fallback poll (below)
  // runs on every tab — 5 s on the monitor tab, slower elsewhere — so a dead
  // stream degrades to polling instead of silence (issue #1825). The stream
  // authenticates with a one-time ticket minted per connection (#522): on
  // error (expired ticket, dropped socket) the stream is closed and recreated
  // with a FRESH ticket — an expired credential used to kill live updates
  // silently. Reconnection uses capped exponential backoff with jitter and
  // never gives up while the page is mounted.
  useEffect(() => {
    if (!selId) return;
    let closed = false;
    let es: EventSource | null = null;
    let reconnectTimer: number | undefined;
    let attempts = 0;

    const reconnectDelay = () =>
      Math.min(SSE_BACKOFF_MAX_MS, SSE_BACKOFF_BASE_MS * 2 ** Math.min(attempts, SSE_BACKOFF_MAX_EXPONENT))
      + Math.random() * SSE_BACKOFF_JITTER_MS;

    const connect = async () => {
      if (closed) return;
      try {
        es = await createEventSource();
      } catch {
        // Ticket minting failed (e.g. 401 with an expired session) — retry
        // with backoff while the poll keeps status fresh.
        attempts += 1;
        reconnectTimer = window.setTimeout(() => void connect(), reconnectDelay());
        return;
      }
      // Cleanup may have run while the ticket POST was in flight (closed
      // was false then, true now): the just-opened stream would be orphaned
      // forever — an EventSource nothing ever closes. HTTP/1.1 origins cap
      // ~6 concurrent connections, so a handful of orphans stall the whole
      // app (audit #644).
      if (closed) {
        es.close();
        return;
      }
      es.onopen = () => { attempts = 0; };
      es.onerror = () => {
        // EventSource auto-reconnects on network errors, but a 401
        // handshake failure needs a NEW ticket — close and re-mint.
        es?.close();
        es = null;
        if (closed) return;
        attempts += 1;
        reconnectTimer = window.setTimeout(() => void connect(), reconnectDelay());
      };
      es.onmessage = (evt) => {
        try {
          const event = JSON.parse(evt.data);
          // Broadcast overflow (sse.rs ships {type:"lagged", data:{missed}}):
          // any buffered event may have been dropped, so the selected run's
          // state can no longer be trusted — refetch unconditionally via the
          // same path terminal events use, instead of showing stale status
          // until the next manual action.
          if (event.type === 'lagged') {
            void refreshRunsRef.current();
            setLogs(null);
            setLogsError(null);
            setInstances(null);
            setInstancesError(null);
            selectAbort.current?.abort();
            const ctrl = new AbortController();
            selectAbort.current = ctrl;
            void fetchDetail(selId, ctrl.signal);
            return;
          }
          // Events are scoped to the run owner's canonical users.id (sse.rs),
          // which the login response never exposes — comparing it against the
          // stored login username dropped every live update. The loaded run row
          // carries the id the server actually sends; an owner we cannot
          // resolve yet is accepted (the stream is already ownership-filtered
          // server-side in team/hpc mode, and personal mode is single-user).
          const owner = runsRef.current.find((r) => r.id === selId)?.user_id;
          const mine = !event.user || !owner || event.user === owner;
          if (mine && event.data?.run_id === selId) {
            // Terminal events (run_cancelled included — it was previously
            // not handled at all) make the at-selection snapshot of every
            // pane stale (#577): refresh the list, then refetch the detail
            // panes in place — same tab, QA answer and scroll untouched.
            // Clearing logs/instances re-arms their null-guarded loaders so
            // an open tab refetches instead of showing the old content.
            // run_paused/run_resumed are non-terminal but change the run's
            // status/phase (backend emits them on pause/resume, #907 N3) —
            // without them the header badge and controls went stale until
            // the user manually reselected the run.
            if (
              event.type === 'run_completed' ||
              event.type === 'run_failed' ||
              event.type === 'run_cancelled' ||
              event.type === 'run_paused' ||
              event.type === 'run_resumed'
            ) {
              // Terminal event for the tracked run: drop the sidebar's
              // "active run" dot immediately — the list refresh below can
              // lag a beat and the run may already be gone from it
              // (issue #1040 B5).
              if (
                event.type === 'run_completed' ||
                event.type === 'run_failed' ||
                event.type === 'run_cancelled'
              ) {
                if (activeRunIdRef.current === selId) setActiveRunIdRef.current(null);
              }
              void refreshRunsRef.current();
              setLogs(null);
              setLogsError(null);
              setInstances(null);
              setInstancesError(null);
              selectAbort.current?.abort();
              const ctrl = new AbortController();
              selectAbort.current = ctrl;
              void fetchDetail(selId, ctrl.signal);
            }
          }
        } catch { /* ignore */ }
      };
    };
    void connect();

    return () => {
      closed = true;
      if (reconnectTimer) clearTimeout(reconnectTimer);
      es?.close();
    };
  }, [selId, fetchDetail]);

  // Fallback status poll (issue #1825): decoupled from the SSE subscription
  // and runs on every tab — 5 s while the monitor tab is visible, slower on
  // the other tabs — so a dead stream still refreshes the header.
  useEffect(() => {
    if (!selId) return;
    let timer: number | undefined;
    let cancelled = false;
    const tick = async () => {
      const seq = selectSeq.current;
      try {
        const status = await api.aiStatus(selId);
        if (!cancelled && seq === selectSeq.current) setMonitorStatus(status);
      } catch { /* keep the last status; the next tick retries */ }
      if (cancelled) return;
      const delay = tabRef.current === 'monitor' ? POLL_MS_MONITOR_TAB : POLL_MS_OTHER_TABS;
      timer = window.setTimeout(() => void tick(), delay);
    };
    timer = window.setTimeout(() => void tick(), tabRef.current === 'monitor' ? POLL_MS_MONITOR_TAB : POLL_MS_OTHER_TABS);
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [selId]);

  const pause = useCallback(async () => {
    if (!selId) return;
    try {
      await api.pauseRun(selId, 'user_request');
      setActionError(null);
      const s = await api.aiStatus(selId);
      setMonitorStatus(s);
    } catch (err: unknown) {
      // describeApiError keeps the backend's detail/suggestion hints visible.
      setActionError(describeApiError(err, t('common.unknownError')));
    }
  }, [selId, t]);

  const resume = useCallback(async () => {
    if (!selId) return;
    try {
      await api.resumeRun(selId);
      setActionError(null);
      const s = await api.aiStatus(selId);
      setMonitorStatus(s);
    } catch (err: unknown) {
      setActionError(describeApiError(err, t('common.unknownError')));
    }
  }, [selId, t]);

  const retry = useCallback(async () => {
    if (!selId) return;
    try {
      const plan = await api.retryRun(selId);
      setActionError(null);
      // The route is the selection source of truth; setSelId alone would be
      // reverted by the URL sync effect below.
      if (plan.new_run_id) navigate(`/runs/${plan.new_run_id}`);
    } catch (err: unknown) {
      setActionError(describeApiError(err, t('common.unknownError')));
    }
  }, [selId, t, navigate]);

  const cancel = useCallback(async () => {
    if (!selId) return;
    if (!window.confirm(t('monitor.cancelConfirm'))) return;
    try {
      await api.cancelRun(selId);
      setActionError(null);
      void refreshRunsRef.current();
      const s = await api.aiStatus(selId);
      setMonitorStatus(s);
    } catch (err: unknown) {
      // A 409 (process already exited) or any other failure must be
      // visible — silence read as success.
      setActionError(describeApiError(err, t('common.unknownError')));
    }
  }, [selId, t]);

  const resumeCheckpoint = useCallback(async () => {
    if (!selId) return;
    if (!window.confirm(t('monitor.resumeCheckpointConfirm'))) return;
    try {
      const res = await api.resumeCheckpoint(selId);
      setActionError(null);
      navigate(`/runs/${res.run_id}`);
    } catch (err: unknown) {
      setActionError(describeApiError(err, t('common.unknownError')));
    }
  }, [selId, t, navigate]);

  const clean = useCallback(async () => {
    if (!selId) return;
    if (!window.confirm(t('monitor.cleanWorkdirConfirm'))) return;
    try {
      await api.cleanRun(selId);
      setActionError(null);
      void refreshRunsRef.current();
    } catch (err: unknown) {
      setActionError(describeApiError(err, t('common.unknownError')));
    }
  }, [selId, t]);

  // ── Logs ── (issue #82 P0-7: the raw execution.log with search,
  // per-rule filtering, failure highlighting, and download)
  // #547: the multi-MB log response must not land under a newer
  // selection — check selectSeq before setState, exactly like the
  // Promise.allSettled loader above. #1825: a failure sets logsError and
  // leaves logs null (never the "" empty state).
  useEffect(() => {
    if (tab === 'logs' && selId && logs === null && !logsError) {
      const seq = selectSeq.current;
      api.getRunLogs(selId).then((text) => {
        if (seq === selectSeq.current) setLogs(text);
      }).catch((err: unknown) => {
        if (seq !== selectSeq.current) return;
        if (isAbortError(err)) return;
        setLogsError(describeApiError(err, t('monitor.logs.loadFailed')));
      });
    }
  }, [tab, selId, logs, logsError, t]);

  // ── Instances ── (issue #82 P1-1: the sample×rule table answering
  // "which sample under which rule failed")
  useEffect(() => {
    if (tab === 'instances' && selId && instances === null && !instancesError) {
      // #547: same seq guard as the logs loader.
      const seq = selectSeq.current;
      api.getRunInstances(selId).then((rows) => {
        if (seq === selectSeq.current) setInstances(rows);
      }).catch((err: unknown) => {
        if (seq !== selectSeq.current) return;
        if (isAbortError(err)) return;
        setInstancesError(describeApiError(err, t('monitor.instances.loadFailed')));
      });
    }
  }, [tab, selId, instances, instancesError, t]);

  const listingRun = runs.find((r) => r.id === selId) ?? null;
  const selectedRun: RunItem | null =
    listingRun ?? (selectedDetail && selectedDetail.id === selId ? selectedDetail.detail : null);
  const isSelectedDryRun = selectedRun?.dry_run === true;

  // Issue #1895: a deep link (or an initial list load racing the selection)
  // reaches selectRun before the run's `dry_run` flag is known, so the
  // selection fetch skipped the preview. Once the row arrives — from the list
  // or GET /api/runs/:id — load the preview for a dry-run run. The selection
  // token keeps this single-flight per selection; the signal is the
  // selection's abort controller, so a newer selection cancels it and the
  // sequence guard drops any late answer. A non-dry-run run (and an unknown
  // one) never requests the preview.
  useEffect(() => {
    if (!selId || !isSelectedDryRun) return;
    const token = selectSeq.current;
    if (previewRequestedForSelectionRef.current === token) return;
    previewRequestedForSelectionRef.current = token;
    const signal = selectAbort.current?.signal;
    if (signal) void fetchDeferredPreview(selId, signal);
  }, [selId, isSelectedDryRun, fetchDeferredPreview]);

  return {
    runs,
    nextCursor,
    selId,
    selectionToken,
    isCurrentSelection,
    monitorStatus,
    reportData,
    dagStatus,
    diagnostics,
    preview,
    selectedRun,
    logs,
    setLogs,
    logsError,
    reloadLogs,
    instances,
    instancesError,
    reloadInstances,
    actionError,
    setActionError,
    loadingMore,
    refreshRuns,
    loadMoreRuns,
    pause,
    resume,
    retry,
    cancel,
    resumeCheckpoint,
    clean,
  };
}
