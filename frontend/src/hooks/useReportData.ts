import { useCallback, useEffect, useRef, useState } from 'react';
import { api, createEventSource, describeApiError } from '../api/client';
import type {
  DagStatus,
  Diagnostics,
  DryRunPreview,
  MonitorStatus,
  ReportData,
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
  /** Active tab; only the monitor tab keeps the 5s fallback poll running. */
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
  monitorStatus: MonitorStatus | null;
  reportData: ReportData | null;
  dagStatus: DagStatus | null;
  diagnostics: Diagnostics | null;
  preview: DryRunPreview | null;
  logs: string | null;
  setLogs: (logs: string | null) => void;
  instances: RunInstance[] | null;
  actionError: string | null;
  setActionError: (message: string | null) => void;
  refreshRuns: () => Promise<void>;
  loadMoreRuns: () => Promise<void>;
  pause: () => Promise<void>;
  resume: () => Promise<void>;
  retry: () => Promise<void>;
  cancel: () => Promise<void>;
  resumeCheckpoint: () => Promise<void>;
  clean: () => Promise<void>;
}

/**
 * The monitor's report-fetch / refresh state machine: run list, URL-owned
 * selection, the five detail panes, the SSE stream with its 5s fallback poll,
 * per-tab logs/instances loaders, and the run lifecycle actions. Extracted
 * verbatim from MonitorReport.tsx (issue #1490 P3) — every fetch, sequence
 * guard, abort and reconnect follows the original logic.
 */
export function useReportData(options: UseReportDataOptions): ReportDataResult {
  const { runId, session, t, tab, navigate, onSelectionStart, onDetailReady } = options;
  const { setActiveRunId, setChatContext } = session;

  const [runs, setRuns] = useState<RunItem[]>([]);
  // Cursor for the next page of /api/runs (the endpoint caps one response at
  // 100 rows); null means the loaded list is complete.
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [selId, setSelId] = useState<string | null>(null);
  const [monitorStatus, setMonitorStatus] = useState<MonitorStatus | null>(null);
  const [reportData, setReportData] = useState<ReportData | null>(null);
  const [dagStatus, setDagStatus] = useState<DagStatus | null>(null);
  const [diagnostics, setDiagnostics] = useState<Diagnostics | null>(null);
  const [preview, setPreview] = useState<DryRunPreview | null>(null);
  // #549: destructive-action failures used to vanish — the user believed a
  // failed cancel/clean had succeeded.
  const [actionError, setActionError] = useState<string | null>(null);
  const [logs, setLogs] = useState<string | null>(null);
  const [instances, setInstances] = useState<RunInstance[] | null>(null);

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

  // Monotonic selection sequence + abort: a slow response for run A must
  // never overwrite the state of run B (same pattern as the editor's
  // editSeq), and a new selection aborts the previous one in flight.
  const selectSeq = useRef(0);
  const selectAbort = useRef<AbortController | null>(null);

  // The five detail panes, fetched together: both the selection and the SSE
  // terminal-event refetch (#577) go through this loader, so a run that
  // finishes while watched updates every open pane instead of freezing the
  // at-selection snapshot. A response landing under a newer selection is
  // dropped (same monotonic-seq pattern as the editor's editSeq).
  const fetchDetail = useCallback(async (id: string, signal: AbortSignal) => {
    const seq = selectSeq.current;
    const [status, report, dag, diag, prev] = await Promise.allSettled([
      api.aiStatus(id, signal),
      api.runReport(id, signal),
      api.getDagStatus(id, signal),
      api.getDiagnostics(id, signal),
      api.getRunPreview(id, signal),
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
      setActionError(describeApiError((failure as PromiseRejectedResult).reason, t('monitor.detailLoadFailed')));
    }
  }, [t]);

  const selectRun = useCallback(async (id: string) => {
    selectAbort.current?.abort();
    const ctrl = new AbortController();
    selectAbort.current = ctrl;
    selectSeq.current += 1;
    setSelId(id);
    onSelectionStart?.();
    // Per-run data must not leak across selections: the null-guarded log and
    // instance loaders would otherwise keep showing run A's content for run B.
    setLogs(null);
    setInstances(null);
    // Selecting a historical run must not light the sidebar's "active run"
    // dot: only a run the list still reports as live is the active one
    // (issue #1040 B5). An unknown id (deep link) is kept and re-validated
    // by the layout's status check.
    const known = runsRef.current.find((r) => r.id === id);
    setActiveRunId(known && isTerminalRunStatus(known.status) ? null : id);
    setChatContext('monitor');
    await fetchDetail(id, ctrl.signal);
    // A row click means the user wants the detail — bring it into view
    // instead of leaving it below a long list (issue #79 P2).
    onDetailReady?.();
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
    try {
      const page = await api.listRuns();
      setRuns(page.items);
      setNextCursor(page.next_cursor);
      // The list is the cheapest "is my run still going?" oracle: once the
      // tracked run reports a terminal status, the sidebar dot must drop —
      // including when the refreshed list contains no active runs at all
      // (issue #1040 B5).
      const active = activeRunIdRef.current;
      if (active && page.items.some((r) => r.id === active && isTerminalRunStatus(r.status))) {
        setActiveRunIdRef.current(null);
      }
    } catch { /* keep the previous list on a failed refresh */ }
  }, []);

  const loadMoreRuns = async () => {
    if (!nextCursor) return;
    try {
      const page = await api.listRuns({ cursor: nextCursor });
      setRuns((prev) => [...prev, ...page.items]);
      setNextCursor(page.next_cursor);
    } catch { /* keep the loaded pages */ }
  };

  useEffect(() => {
    // Initial page only; the refresh button and SSE handler call refreshRuns.
    api
      .listRuns()
      .then((page) => { setRuns(page.items); setNextCursor(page.next_cursor); })
      .catch(() => { /* leave the list empty */ });
  }, []);

  // Update monitor status in real-time via SSE; the 5s fallback poll only
  // runs while the monitor tab is actually visible. The stream authenticates
  // with a one-time ticket minted per connection (#522): on error (expired
  // ticket, dropped socket) the stream is closed and recreated with a FRESH
  // ticket — an expired credential used to kill live updates silently.
  useEffect(() => {
    if (!selId) return;
    let closed = false;
    let es: EventSource | null = null;
    let reconnectTimer: number | undefined;
    let attempts = 0;
    const MAX_RECONNECTS = 5;

    const connect = async () => {
      if (closed) return;
      try {
        es = await createEventSource();
      } catch {
        // Ticket minting failed (e.g. 401 with an expired session) — leave
        // the 5s poll as the fallback instead of spinning.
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
        if (attempts > MAX_RECONNECTS) return;
        reconnectTimer = window.setTimeout(() => void connect(), 2000 * attempts);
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
            void refreshRuns();
            setLogs(null);
            setInstances(null);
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
              void refreshRuns();
              setLogs(null);
              setInstances(null);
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

    const interval = tab === 'monitor'
      ? setInterval(async () => {
          // Same seq guard as fetchDetail: a slow poll for run A must not
          // overwrite the state of a newer selection (issue #547 pattern).
          const seq = selectSeq.current;
          try {
            const status = await api.aiStatus(selId);
            if (seq === selectSeq.current) setMonitorStatus(status);
          } catch { /* ignore */ }
        }, 5000)
      : null;

    return () => {
      closed = true;
      if (reconnectTimer) clearTimeout(reconnectTimer);
      if (interval) clearInterval(interval);
      es?.close();
    };
  }, [selId, tab, refreshRuns, fetchDetail]);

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
      void refreshRuns();
      const s = await api.aiStatus(selId);
      setMonitorStatus(s);
    } catch (err: unknown) {
      // A 409 (process already exited) or any other failure must be
      // visible — silence read as success.
      setActionError(describeApiError(err, t('common.unknownError')));
    }
  }, [selId, t, refreshRuns]);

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
      void refreshRuns();
    } catch (err: unknown) {
      setActionError(describeApiError(err, t('common.unknownError')));
    }
  }, [selId, t, refreshRuns]);

  // ── Logs ── (issue #82 P0-7: the raw execution.log with search,
  // per-rule filtering, failure highlighting, and download)
  // #547: the multi-MB log response must not land under a newer
  // selection — check selectSeq before setState, exactly like the
  // Promise.allSettled loader above.
  useEffect(() => {
    if (tab === 'logs' && selId && logs === null) {
      const seq = selectSeq.current;
      api.getRunLogs(selId).then((text) => {
        if (seq === selectSeq.current) setLogs(text);
      }).catch(() => {
        if (seq === selectSeq.current) setLogs('');
      });
    }
  }, [tab, selId, logs]);

  // ── Instances ── (issue #82 P1-1: the sample×rule table answering
  // "which sample under which rule failed")
  useEffect(() => {
    if (tab === 'instances' && selId && instances === null) {
      // #547: same seq guard as the logs loader.
      const seq = selectSeq.current;
      api.getRunInstances(selId).then((rows) => {
        if (seq === selectSeq.current) setInstances(rows);
      }).catch(() => {
        if (seq === selectSeq.current) setInstances([]);
      });
    }
  }, [tab, selId, instances]);

  return {
    runs,
    nextCursor,
    selId,
    monitorStatus,
    reportData,
    dagStatus,
    diagnostics,
    preview,
    logs,
    setLogs,
    instances,
    actionError,
    setActionError,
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
