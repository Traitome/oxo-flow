import { useCallback, useMemo, useRef, useState } from 'react';
import { useParams, useNavigate } from 'react-router-dom';
import { api, describeApiError } from '../api/client';
import type { ProtectedDriftResponse, ProvenanceVerifyResponse } from '../api/types';
import { RotateCcw, Loader2, Bot, Download, Folder, File, CircleX, TriangleAlert, ShieldCheck, Eye, X } from 'lucide-react';
import Modal from '../components/Modal';
import Tabs from '../components/Tabs';
import { tabPanelProps } from '../components/tabIds';
import WorkflowCanvas from '../components/WorkflowCanvas';
import StatCard from '../components/monitor/StatCard';
import ReportMarkdown from '../components/monitor/ReportMarkdown';
import MonitorDashboard from '../components/monitor/MonitorDashboard';
import InstancesPanel from '../components/monitor/InstancesPanel';
import { usePipelineSession } from '../context/PipelineSession';
import { useI18n, getLocale } from '../context/I18n';
import { useReportData } from '../hooks/useReportData';
import type { MonitorTab } from '../hooks/useReportData';
import { RUN_PAGE_SIZE, useReportFilters } from '../hooks/useReportFilters';
import { useReportDownloads } from '../hooks/useReportDownloads';
import { useRunExplain } from '../hooks/useDiagnosticsExplain';
import { ANSI_PATTERN, toRunRelPath } from '../utils/reportFormat';

const MONITOR_TAB_KEYS: MonitorTab[] = [
  'monitor', 'report', 'diagnostics', 'dag', 'logs', 'instances', 'verification',
];

/** A verification result stamped with the selection token it was produced
 *  for (issue #1813): async responses for an earlier run are dropped before
 *  setState and never rendered under a newer run. */
interface TokenResult<T> {
  token: number;
  value: T;
}

export default function MonitorReport() {
  const session = usePipelineSession();
  const { setPipelineToml } = session;
  const { t, lang } = useI18n();
  const locale = getLocale(lang);
  const { id: routeId } = useParams();
  const navigate = useNavigate();
  const detailRef = useRef<HTMLDivElement>(null);
  const filters = useReportFilters();
  const { resetForSelection } = filters;
  const [qaInput, setQaInput] = useState('');
  const [qaAnswer, setQaAnswer] = useState<string | null>(null);
  // Ask round-trips through the AI surface — keep the button in a visible
  // loading state so a slow answer cannot look like a dead click, and a
  // synchronous ref so the keyboard Enter path shares the button's
  // single-flight guard (issue #1814). qaSeq invalidates an in-flight
  // answer on selection/tab change so a late response from another run (or
  // a tab the answer does not belong to) is never rendered.
  const [asking, setAsking] = useState(false);
  const askingRef = useRef(false);
  const qaSeqRef = useRef(0);
  const [provResult, setProvResult] = useState<TokenResult<ProvenanceVerifyResponse> | null>(null);
  const [driftResult, setDriftResult] = useState<TokenResult<ProtectedDriftResponse> | null>(null);
  const [verifyingProv, setVerifyingProv] = useState(false);
  const [verifyingDrift, setVerifyingDrift] = useState(false);
  // Selection token of the in-flight verify/drift request (null when idle):
  // single-flight for the same selection, while a new selection starts its
  // own request — the old response is dropped by the token check (#1813).
  const provBusyRef = useRef<number | null>(null);
  const driftBusyRef = useRef<number | null>(null);

  const onSelectionStart = useCallback(() => {
    resetForSelection();
    qaSeqRef.current += 1;
    askingRef.current = false;
    setAsking(false);
    setQaAnswer(null);
    setQaInput('');
    setProvResult(null);
    setDriftResult(null);
    provBusyRef.current = null;
    driftBusyRef.current = null;
    setVerifyingProv(false);
    setVerifyingDrift(false);
  }, [resetForSelection]);

  const handleTabChange = useCallback((key: string) => {
    // Switching tabs invalidates an in-flight answer and clears the card
    // (issue #1814); the answer belongs to the report tab it was asked on.
    qaSeqRef.current += 1;
    askingRef.current = false;
    setAsking(false);
    setQaAnswer(null);
    filters.setTab(key as MonitorTab);
  }, [filters]);
  const onDetailReady = useCallback(() => {
    requestAnimationFrame(() => detailRef.current?.scrollIntoView({ behavior: 'smooth', block: 'start' }));
  }, []);

  const report = useReportData({
    runId: routeId,
    session,
    t,
    tab: filters.tab,
    navigate,
    onSelectionStart,
    onDetailReady,
  });
  const downloads = useReportDownloads(report.selId, t, report.setActionError);
  const { entry: explainEntry, explain } = useRunExplain(
    report.selId, report.selectionToken, report.isCurrentSelection, lang, t,
  );

  const {
    runs, nextCursor, selId, selectionToken, isCurrentSelection, monitorStatus, reportData, dagStatus,
    diagnostics, preview, selectedRun, logs, logsError, reloadLogs, instances, instancesError,
    reloadInstances, actionError, setActionError, loadingMore,
    refreshRuns, loadMoreRuns, pause, resume, retry, cancel, resumeCheckpoint, clean,
  } = report;
  const {
    tab, logQuery, setLogQuery, logRule, setLogRule, onlyFailed, setOnlyFailed,
    visibleCount, showMore, collapsedAlerts, toggleAlert, eventsOpen, toggleEvents,
  } = filters;
  const {
    downloading, filePreview, setFilePreview, downloadLogs, downloadArtifact, previewFile,
  } = downloads;

  const handleEditSnapshot = useCallback(async (runId: string) => {
    try {
      const run = await api.getRun(runId);
      setPipelineToml(run.pipeline_snapshot ?? '');
      navigate('/editor');
    } catch (err: unknown) {
      setActionError(describeApiError(err, t('monitor.alerts.manualEditFailed')));
    }
  }, [setPipelineToml, navigate, setActionError, t]);

  // Q&A (issue #1814): the answer is only applied if the selection (and
  // therefore the run) is still the one it was asked for — a late answer
  // from run A used to render under run B.
  const handleAsk = useCallback(async () => {
    const question = qaInput.trim();
    if (!question || !selId || askingRef.current) return;
    const reqSeq = ++qaSeqRef.current;
    askingRef.current = true;
    setAsking(true);
    const token = selectionToken;
    try {
      const answer = await api.askReport(selId, question);
      if (reqSeq === qaSeqRef.current && isCurrentSelection(token)) setQaAnswer(answer);
    } catch {
      if (reqSeq === qaSeqRef.current && isCurrentSelection(token)) setQaAnswer(t('monitor.askError'));
    } finally {
      if (reqSeq === qaSeqRef.current) {
        askingRef.current = false;
        setAsking(false);
      }
    }
  }, [qaInput, selId, selectionToken, isCurrentSelection, t]);

  // ── Logs ── (issue #82 P0-7: the raw execution.log with search,
  // per-rule filtering, failure highlighting, and download)
  const ruleNames = (dagStatus?.nodes ?? []).map(n => n.label);
  // Splitting and lowercasing a multi-MB log on every render made the 5s
  // poll janky while the tab was hidden; both passes are pure functions of
  // logs/filters.
  const logSections = useMemo(() => (logs ?? '').split(/(?=Running: )/), [logs]);
  const filteredSections = useMemo(
    () =>
      logSections.filter(sec => {
        const head = sec.split('\n')[0];
        const matchesRule = !logRule || head.includes(logRule);
        const matchesQuery = !logQuery || sec.toLowerCase().includes(logQuery.toLowerCase());
        return matchesRule && matchesQuery;
      }),
    [logSections, logRule, logQuery],
  );

  const renderLogs = () => (
    <div>
      <div className="row" style={{ marginBottom: '0.75rem' }}>
        <input className="search-input" placeholder={t('monitor.logs.searchPlaceholder')} value={logQuery}
          onChange={e => setLogQuery(e.target.value)} style={{ flex: 1, minWidth: 180 }} />
        <select value={logRule} onChange={e => setLogRule(e.target.value)}
          className="search-input" style={{ minWidth: 140 }} aria-label={t('monitor.logs.filterByRule')}>
          <option value="">{t('monitor.logs.allRules')}</option>
          {ruleNames.map(r => <option key={r} value={r}>{r}</option>)}
        </select>
        <button className="btn-sm" onClick={() => downloadLogs(logs)} title={t('monitor.logs.download')}>
          <Download size={13} /> {t('monitor.logs.download')}
        </button>
        <button className="btn-sm" onClick={reloadLogs} title={t('monitor.logs.reloadLabel')} aria-label={t('monitor.logs.reloadLabel')}>
          <RotateCcw size={13} />
        </button>
      </div>
      {logsError ? (
        <div className="tool-palette-hint error" role="alert">
          {logsError}
          <button type="button" className="btn-sm" onClick={reloadLogs} style={{ marginLeft: '0.5rem' }}>
            {t('common.retry')}
          </button>
        </div>
      ) : logs === null ? (
        <div className="empty-state">{t('monitor.logs.loading')}</div>
      ) : logs === '' || filteredSections.length === 0 ? (
        <div className="empty-state">{t('monitor.logs.empty')}</div>
      ) : (
        <pre className="log-view">
          {filteredSections.map((sec, i) => {
            const failed = /✗|failed|Error:/.test(sec);
            // #578: the CLI narrates ANSI-colored "Running:" lines into
            // execution.log; strip the escape sequences for display only —
            // the download button keeps the raw text.
            const text = sec.trimEnd().replace(ANSI_PATTERN, '');
            return (
              <div key={i} className={failed ? 'log-line-failed' : undefined}>{text}</div>
            );
          })}
        </pre>
      )}
    </div>
  );

  // ── Report Viewer ──
  const renderReport = () => {
    if (!reportData) return <div className="empty-state">{t('monitor.noReportData')}</div>;

    return (
      <div>
        {/* QC Stats */}
        <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(120px, 1fr))', gap: '0.5rem', marginBottom: '1rem' }}>
          <StatCard value={`${reportData.qc_summary?.total_files || 0}`} label={t('monitor.outputFiles')} color="var(--color-success)" />
          <StatCard value={String(reportData.qc_summary?.total_size_mb || '0')} label={t('monitor.totalSize')} />
          <StatCard value={`${reportData.qc_summary?.directories || 0}`} label={t('monitor.directories')} />
          <StatCard value={reportData.key_findings.length > 0 ? `${reportData.key_findings.length}` : '0'} label={t('monitor.findings')} color={reportData.key_findings.length > 0 ? 'var(--color-warning)' : 'var(--color-success)'} />
        </div>

        {/* AI Narrative */}
        <div className="dash-card" style={{ marginBottom: '1rem' }}>
          <div style={{ fontWeight: 600, marginBottom: '8px', display: 'flex', alignItems: 'center', gap: '6px' }}>
            <Bot size={16} /> {t('monitor.aiNarrative')}
          </div>
          <div style={{ fontSize: '0.85rem', lineHeight: 1.7 }}>
            {/* P1-7 (#907): the deterministic report emits a small markdown
                subset (h1/h2, bold, bullets, hr) — render it instead of
                showing raw `##` / `**` glyphs. */}
            <ReportMarkdown text={reportData.narrative_md || ''} />
            {!reportData.narrative_md && <span style={{ whiteSpace: 'pre-wrap' }}>{t('monitor.noNarrative')}</span>}
          </div>
        </div>

        {/* Key Findings */}
        {reportData.key_findings.length > 0 && (
          <div className="dash-card" style={{ marginBottom: '1rem' }}>
            <h4 style={{ fontSize: '0.85rem', marginBottom: '6px' }}>{t('monitor.keyFindings')}</h4>
            {reportData.key_findings.map((f, i) => (
              <div key={i} style={{ padding: '6px 0', borderBottom: '1px solid var(--color-border-light)', fontSize: '0.82rem' }}>
                <div><strong>{f.finding}</strong> <span className="status-badge">{f.significance}</span></div>
                <div style={{ color: 'var(--color-text-secondary)', marginTop: '2px' }}>{f.evidence}</div>
              </div>
            ))}
          </div>
        )}

        {/* Suggested Next Steps */}
        {reportData.suggested_next.length > 0 && (
          <div className="dash-card" style={{ marginBottom: '1rem' }}>
            <h4 style={{ fontSize: '0.85rem', marginBottom: '6px' }}>{t('monitor.suggestedNext')}</h4>
            <ul style={{ margin: 0, paddingLeft: '1.2rem', fontSize: '0.82rem' }}>
              {reportData.suggested_next.map((s, i) => (
                <li key={i} style={{ marginBottom: '4px' }}>{s}</li>
              ))}
            </ul>
          </div>
        )}

        {/* Caveats */}
        {reportData.caveats.length > 0 && (
          <div className="dash-card" style={{ marginBottom: '1rem', background: 'var(--color-warning-bg)', border: '1px solid var(--color-warning)' }}>
            <h4 style={{ fontSize: '0.85rem', marginBottom: '6px', color: 'var(--color-warning)' }}>{t('monitor.caveats')}</h4>
            <ul style={{ margin: 0, paddingLeft: '1.2rem', fontSize: '0.82rem' }}>
              {reportData.caveats.map((c, i) => (
                <li key={i} style={{ marginBottom: '2px' }}>{c}</li>
              ))}
            </ul>
          </div>
        )}

        {/* File Tree */}
        {reportData.file_tree.length > 0 && (
          <div className="dash-card" style={{ marginBottom: '1rem' }}>
            <div className="row" style={{ justifyContent: 'space-between', marginBottom: '6px' }}>
              <h4 style={{ fontSize: '0.85rem', margin: 0 }}>{t('monitor.outputFiles')}</h4>
              {selId && (
                <button
                  type="button"
                  className="btn-sm"
                  disabled={downloading !== null}
                  onClick={() => void downloadArtifact('.', `${selId.slice(0, 8)}-results.zip`)}
                >
                  {downloading === '.' ? <Loader2 size={13} className="spin" /> : <Download size={13} />} {t('monitor.downloadZip')}
                </button>
              )}
            </div>
            <div style={{ maxHeight: '240px', overflow: 'auto', fontSize: '0.78rem' }}>
              <table className="run-table">
                <thead><tr><th>{t('monitor.rule')}</th><th>{t('monitor.totalSize')}</th><th>{t('monitor.status')}</th><th></th></tr></thead>
                <tbody>
                  {reportData.file_tree.map((f, i) => {
                    const relPath = toRunRelPath(f.path, selId, f.name);
                    return (
                    <tr key={i}>
                      <td style={{ fontFamily: 'var(--font-mono)', display: 'flex', alignItems: 'center', gap: 5 }}>
                        {f.is_dir ? <Folder size={12} /> : <File size={12} />} {f.name}
                      </td>
                      <td>{f.size_bytes > 1024 ? `${(f.size_bytes / 1024).toFixed(1)} KB` : `${f.size_bytes} B`}</td>
                      <td>{f.is_dir ? t('monitor.directory') : t('monitor.file')}</td>
                      <td>
                        {selId && (
                          <div className="row" style={{ gap: 4 }}>
                            {!f.is_dir && (
                              <button
                                type="button"
                                className="btn-sm"
                                onClick={() => void previewFile(relPath)}
                              >
                                <Eye size={12} /> {t('monitor.previewFile')}
                              </button>
                            )}
                            <button
                              type="button"
                              className="btn-sm"
                              disabled={downloading !== null}
                              onClick={() => void downloadArtifact(relPath, f.name)}
                            >
                              {downloading === relPath ? <Loader2 size={12} className="spin" /> : <Download size={12} />} {t('monitor.downloadFile')}
                            </button>
                          </div>
                        )}
                      </td>
                    </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </div>
        )}

        {/* Q&A Input */}
        <div className="dash-card">
          <h4 style={{ fontSize: '0.85rem', marginBottom: '6px', display: 'flex', alignItems: 'center', gap: '6px' }}>
            <Bot size={14} /> {t('monitor.askAi')}
          </h4>
          <div className="row" style={{ flexWrap: 'nowrap' }}>
            <input
              type="text"
              value={qaInput}
              onChange={e => setQaInput(e.target.value)}
              onKeyDown={e => {
                // IME composition Enter commits the candidate, not the ask;
                // otherwise Enter shares the button's single-flight guard
                // (issue #1814).
                if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                  e.preventDefault();
                  void handleAsk();
                }
              }}
              placeholder={t('monitor.askPlaceholder')}
              className="search-input"
              style={{ flex: 1, minWidth: 0 }}
            />
            <button onClick={() => void handleAsk()} className="btn-run" disabled={!qaInput.trim() || asking}>
              {asking ? <Loader2 size={14} className="spin" /> : <Bot size={14} />} {t('monitor.ask')}
            </button>
          </div>
          {qaAnswer && (
            <div style={{ marginTop: '8px', padding: '8px 12px', background: 'var(--color-bg-tertiary)', borderRadius: 'var(--radius-sm)', fontSize: '0.85rem', lineHeight: 1.6 }}>
              {qaAnswer}
            </div>
          )}
        </div>
      </div>
    );
  };

  // ── Diagnostics ──
  const renderDiagnostics = () => {
    if (!diagnostics) return <div className="empty-state">{t('monitor.noDiagnostics')}</div>;
    const hasIssues = diagnostics.failed_nodes.length > 0 || diagnostics.warnings.length > 0;
    if (!hasIssues) return <div className="empty-state">{t('monitor.noIssues')}</div>;
    // Run-level AI explanation (issue #1831): `/api/ai/explain` is scoped to
    // the run (no rule field), so ONE explanation per run covers every
    // failed node — a per-rule button paid for the same provider call again
    // for each card. Only an entry produced for the current selection
    // renders (issue #1813).
    const exp = explainEntry && explainEntry.token === selectionToken ? explainEntry : null;
    return (
      <div>
        <div className="dash-card" data-testid="run-ai-explain">
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
            <button
              type="button"
              className="btn-sm"
              disabled={exp?.loading === true}
              onClick={() => void explain()}
            >
              {exp?.loading ? t('run.explaining') : <><Bot size={13} /> {t('run.aiExplain')}</>}
            </button>
            <span className="muted" style={{ fontSize: '0.78rem' }}>{t('monitor.aiExplainRunHint')}</span>
          </div>
          {exp?.text && (
            <div style={{ marginTop: '8px', fontSize: '0.82rem', background: 'var(--color-bg-tertiary)', padding: '8px', borderRadius: 'var(--radius-sm)', whiteSpace: 'pre-wrap' }}>
              {exp.text}
            </div>
          )}
        </div>
        {diagnostics.failed_nodes.map((fn, i) => (
          <div key={i} className="dash-card" style={{ background: 'var(--color-error-bg)', border: '1px solid var(--color-error)', marginBottom: '8px' }}>
            <div style={{ fontWeight: 600, color: 'var(--color-error)', display: 'flex', alignItems: 'center', gap: 6 }}>
              <CircleX size={14} /> {fn.rule}
              <a
                href={`vscode://traitome.oxo-flow/open?rule=${encodeURIComponent(fn.rule)}`}
                style={{ marginLeft: 'auto', fontSize: '0.75rem', color: 'var(--color-accent)', textDecoration: 'none', display: 'flex', alignItems: 'center', gap: 4 }}
                title={t('monitor.vscodeOpen')}
              >
                {t('monitor.vscodeLink')}
              </a>
            </div>
            <div style={{ fontSize: '0.85rem' }}>{fn.likely_cause}</div>
            {fn.suggestions.length > 0 && (
              <ul style={{ margin: '4px 0', paddingLeft: '1.2rem', fontSize: '0.82rem' }}>
                {fn.suggestions.map((s, j) => <li key={j}>{s}</li>)}
              </ul>
            )}
            {/* The engine's fix_action is ADVISORY (issue #1146): the
                diagnostics layer never reads the live config, so
                `config_change` carries placeholder values ("current" →
                "increase") and no server endpoint applies it — the retry
                endpoint accepts only `from_rule`/`skip_succeeded`. Render
                the suggestion as something the user applies, never as a
                one-click mutation that did not happen. */}
            {fn.fix_action && (
              <div data-testid="fix-suggestion" style={{ marginTop: '6px', padding: '6px 8px', background: 'var(--color-bg-secondary)', borderRadius: 'var(--radius-sm)', border: '1px solid var(--color-border)' }}>
                <div style={{ fontSize: '0.8rem', color: 'var(--color-text)' }}>
                  <span style={{ color: 'var(--color-warning)', fontWeight: 600, marginRight: 6 }}>{t('monitor.suggestedFix')}</span>
                  {fn.fix_action.description}
                </div>
                {fn.fix_action.config_change && (
                  <div className="mono" style={{ fontSize: '0.75rem', color: 'var(--color-text-secondary)', marginTop: 2 }}>
                    {`${fn.fix_action.config_change.path}: ${fn.fix_action.config_change.old_value} → ${fn.fix_action.config_change.new_value}`}
                  </div>
                )}
                {fn.fix_action.command && (
                  <pre className="log-view" style={{ maxHeight: 120, marginTop: 4 }}>{fn.fix_action.command}</pre>
                )}
              </div>
            )}
            <button
              className="btn-sm"
              data-testid="retry-unchanged"
              style={{ marginTop: '6px', marginRight: '6px' }}
              title={t('monitor.retryUnchangedHint')}
              onClick={() => {
                // Route through retry so the RetryPlan is honored
                // (new_run_id navigation) and failures surface in the
                // shared actionError banner — a fire-and-forget call
                // would leave the user staring at a silent no-op.
                if (selId) void retry();
              }}
            >
              <RotateCcw size={13} /> {t('monitor.retryUnchanged')}
            </button>
          </div>
        ))}
        {diagnostics.warnings.map((w, i) => (
          <div key={i} className="dash-card" style={{ background: 'var(--color-warning-bg)', border: '1px solid var(--color-warning)', marginBottom: '6px', fontSize: '0.85rem' }}>
            <TriangleAlert size={14} style={{ verticalAlign: '-3px', marginRight: 5 }} /><strong>{w.rule}</strong>: {w.pattern} — {w.suggestion}
          </div>
        ))}
      </div>
    );
  };

  // ── DAG Status ──
  // Memoized so the 5s poll / SSE re-renders don't hand WorkflowCanvas a
  // fresh dag/statusById identity every time (its rebuild effect lists both
  // in its deps and would tear down all nodes/edges).
  const dagCanvasData = useMemo(() => {
    if (!dagStatus) return null;
    const unknownEnv = t('monitor.environmentUnknown');
    return {
      nodes: dagStatus.nodes.map(n => ({
        id: n.id,
        label: n.label,
        color: n.color,
        // Issue #1149 (audit UX-07): the canvas used to hard-code
        // `environment: 'system'`, so every conda/docker/singularity rule
        // was drawn as a system rule. The engine-reported kind comes from
        // the run's own snapshot; an orphaned instance (no matching rule
        // any more) is honestly "unknown", never a guessed "system".
        environment: n.environment ?? unknownEnv,
        rule: {},
      })),
      edges: dagStatus.edges.map(e => ({ from: e.source, to: e.target, kind: 'declared' as const })),
      // The status payload carries progress counters, not shape metrics; the
      // canvas reads only nodes/edges — the rest stays at zero.
      metrics: {
        node_count: dagStatus.nodes.length,
        edge_count: dagStatus.edges.length,
        max_depth: 0,
        max_width: 0,
        critical_path_length: 0,
        parallel_group_count: 0,
      },
    };
  }, [dagStatus, t]);
  const statusById = useMemo(
    () => Object.fromEntries((dagStatus?.nodes ?? []).map(n => [n.id, n.status])),
    [dagStatus],
  );

  const renderDag = () => {
    if (!dagStatus || dagStatus.nodes.length === 0 || !dagCanvasData) return <div className="empty-state">{t('monitor.noDagStatus')}</div>;
    return (
      <div>
        <div className="row" style={{ gap: '1rem', marginBottom: '0.75rem', fontSize: '0.82rem' }}>
          {/* issue #907 P1-2: counters partition the total (completed is
              success-only, skipped listed separately); each chip renders the
              label once — the previous `{{n}}` replace + <strong> pattern
              showed every number twice. */}
          <span>{t('monitor.total').replace('{{n}}', String(dagStatus.metrics.total_nodes))}</span>
          <span style={{ color: 'var(--color-success)' }}>{t('monitor.done').replace('{{n}}', String(dagStatus.metrics.completed_nodes))}</span>
          <span style={{ color: 'var(--color-info)' }}>{t('monitor.running').replace('{{n}}', String(dagStatus.metrics.running_nodes))}</span>
          <span style={{ color: 'var(--color-error)' }}>{t('monitor.failed').replace('{{n}}', String(dagStatus.metrics.failed_nodes))}</span>
          {dagStatus.metrics.cancelled_nodes > 0 && (
            <span style={{ color: 'var(--color-text-tertiary)' }}>{t('monitor.cancelled').replace('{{n}}', String(dagStatus.metrics.cancelled_nodes))}</span>
          )}
          <span style={{ color: 'var(--color-text-tertiary)' }}>{t('monitor.skipped').replace('{{n}}', String(dagStatus.metrics.skipped_nodes))}</span>
          <span>{t('monitor.pending').replace('{{n}}', String(dagStatus.metrics.pending_nodes))}</span>
          {dagStatus.metrics.eta_ms != null && dagStatus.metrics.eta_ms > 0 && (
            <span style={{ color: 'var(--color-text-secondary)' }}>{t('monitor.eta').replace('{{eta}}', `${(dagStatus.metrics.eta_ms / 60000).toFixed(0)}min`)}</span>
          )}
        </div>
        <div style={{ height: '480px', border: '1px solid var(--color-border)', borderRadius: 'var(--radius-sm)' }}>
          <WorkflowCanvas
            dag={dagCanvasData}
            editable={false}
            scopeKey={`monitor-${routeId}`}
            statusById={statusById}
            context="monitor"
          />
        </div>
      </div>
    );
  };

  const handleVerifyProvenance = useCallback(async () => {
    if (!selId || provBusyRef.current === selectionToken) return;
    provBusyRef.current = selectionToken;
    setVerifyingProv(true);
    const token = selectionToken;
    try {
      const res = await api.verifyRunProvenance(selId);
      if (!isCurrentSelection(token)) return;
      setProvResult({ token, value: res });
      setActionError(null);
    } catch (err: unknown) {
      if (!isCurrentSelection(token)) return;
      setActionError(describeApiError(err, t('monitor.provFailed')));
    } finally {
      if (provBusyRef.current === token) {
        provBusyRef.current = null;
        setVerifyingProv(false);
      }
    }
  }, [selId, selectionToken, isCurrentSelection, setActionError, t]);

  const handleCheckDrift = useCallback(async () => {
    if (!selId || driftBusyRef.current === selectionToken) return;
    driftBusyRef.current = selectionToken;
    setVerifyingDrift(true);
    const token = selectionToken;
    try {
      const res = await api.getRunProtectedDrift(selId);
      if (!isCurrentSelection(token)) return;
      setDriftResult({ token, value: res });
      setActionError(null);
    } catch (err: unknown) {
      if (!isCurrentSelection(token)) return;
      setActionError(describeApiError(err, t('monitor.driftFailed')));
    } finally {
      if (driftBusyRef.current === token) {
        driftBusyRef.current = null;
        setVerifyingDrift(false);
      }
    }
  }, [selId, selectionToken, isCurrentSelection, setActionError, t]);

  const renderVerification = () => {
    if (!selId) return null;
    // Results are only rendered for the selection they were produced for
    // (issue #1813): a stale run-A result never renders under run B.
    const prov = provResult && provResult.token === selectionToken ? provResult.value : null;
    const drift = driftResult && driftResult.token === selectionToken ? driftResult.value : null;
    return (
      <div className="verify-grid">
        <div className="verify-card">
          <div className="row" style={{ justifyContent: 'space-between' }}>
            <h4 style={{ fontSize: '0.9rem', display: 'flex', alignItems: 'center', gap: 6 }}>
              <ShieldCheck size={16} color="var(--color-success)" /> {t('monitor.verifyProvenance')}
            </h4>
            <button
              type="button"
              className="btn-run"
              disabled={verifyingProv}
              aria-busy={verifyingProv}
              onClick={() => void handleVerifyProvenance()}
            >
              {verifyingProv ? <Loader2 size={14} className="spin" /> : <ShieldCheck size={14} />} {t('monitor.verifyProvenance')}
            </button>
          </div>
          <p className="muted">
            {t('monitor.provHintPre')} <code>.oxo-flow/checkpoint.json</code> {t('monitor.provHintPost')}
          </p>
          {prov && (
            <div>
              <div className="row" style={{ gap: 8, marginBottom: 8 }}>
                <span className={`status-badge ${prov.ok ? 'success' : 'failed'}`}>
                  {prov.ok ? t('monitor.provOk') : t('monitor.provDrift')}
                </span>
                <span className="status-badge success">{t('editor.data.matched')}: {prov.matched}</span>
                <span className={`status-badge ${prov.mismatched > 0 ? 'failed' : 'skipped'}`}>{t('editor.data.mismatched')}: {prov.mismatched}</span>
                <span className={`status-badge ${prov.missing > 0 ? 'failed' : 'skipped'}`}>{t('editor.data.missing')}: {prov.missing}</span>
                <span className="status-badge">{t('monitor.cleaned')}: {prov.cleaned}</span>
              </div>
              {prov.note && <div className="muted" style={{ marginBottom: 6 }}>{prov.note}</div>}
              {prov.entries.length > 0 && (
                <div className="overflow-x" style={{ maxHeight: 200 }}>
                  <table className="data-table">
                    <thead><tr><th>{t('monitor.file')}</th><th>{t('monitor.status')}</th></tr></thead>
                    <tbody>
                      {prov.entries.map((e, i) => (
                        <tr key={i}>
                          <td className="mono">{e.file}</td>
                          <td><span className={`status-badge ${e.status === 'matched' ? 'success' : e.status === 'cleaned' ? 'skipped' : 'failed'}`}>{e.status}</span></td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          )}
        </div>

        <div className="verify-card">
          <div className="row" style={{ justifyContent: 'space-between' }}>
            <h4 style={{ fontSize: '0.9rem', display: 'flex', alignItems: 'center', gap: 6 }}>
              <ShieldCheck size={16} color="var(--color-primary)" /> {t('monitor.checkProtectedDrift')}
            </h4>
            <button
              type="button"
              className="btn-sm"
              disabled={verifyingDrift}
              aria-busy={verifyingDrift}
              onClick={() => void handleCheckDrift()}
            >
              {verifyingDrift ? <Loader2 size={13} className="spin" /> : null} {t('monitor.checkProtectedDrift')}
            </button>
          </div>
          <p className="muted">
            {t('monitor.driftHintPre')} <code>[engine] protected_data_trees</code> {t('monitor.driftHintPost')}
          </p>
          {drift && (
            <div>
              <div className="row" style={{ gap: 8, marginBottom: 8 }}>
                <span className={`status-badge ${drift.drifted_files.length === 0 ? 'success' : 'failed'}`}>
                  {t('monitor.driftFilesCount').replace('{{count}}', String(drift.drifted_files.length))}
                </span>
                <span className="status-badge">{t('monitor.driftNewTrees').replace('{{count}}', String(drift.new_trees))}</span>
              </div>
              {drift.drifted_files.length > 0 && (
                <pre className="log-view" style={{ maxHeight: 160 }}>
                  {drift.drifted_files.join('\n')}
                </pre>
              )}
            </div>
          )}
        </div>
      </div>
    );
  };

  const tabItems = MONITOR_TAB_KEYS.map((key) => ({
    key,
    label: t(`monitor.tabs.${key}`),
  }));

  return (
    <div className="page">
      <h1 className="page-title">{t('monitor.title')}</h1>
      <p className="page-subtitle">{t('monitor.subtitle')}</p>

      {actionError && (
        <div className="tool-palette-hint error" role="alert">
          {actionError}
          <button
            className="icon-btn"
            aria-label={t('common.close')}
            onClick={() => setActionError(null)}
          >
            ×
          </button>
        </div>
      )}

      {/* Run selector */}
      <div className="section">
        <div className="section-head">
          <h2 className="section-title">{t('monitor.runHistory')}</h2>
          <button className="btn-sm" onClick={() => void refreshRuns()}>{t('monitor.refresh')}</button>
        </div>
        {runs.length === 0 ? (
          <div className="empty-state">{t('monitor.noRuns')}</div>
        ) : (
          <table className="run-table">
            <thead><tr><th>{t('monitor.id')}</th><th>{t('monitor.status')}</th><th>{t('monitor.phase')}</th><th>{t('monitor.created')}</th><th>{t('monitor.monitor')}</th></tr></thead>
            <tbody>
              {runs.slice(0, visibleCount).map((r) => (
                <tr
                  key={r.id}
                  style={selId === r.id ? { background: 'var(--color-primary-light)' } : undefined}
                >
                  <td className="mono">{r.id.slice(0, 8)}</td>
                  <td>
                    {/* The badges share one inline-flex row with a 4px gap and
                        an explicit space text node so they read as
                        "completed dry", never "completeddry" (issue #1895). */}
                    <span style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }}>
                      <span className={`status-badge ${r.status}`}>{r.status}</span>
                      {r.dry_run && (
                        <>
                          {' '}
                          <span className="status-badge skipped" title={t('monitor.dryRunPreview')}>
                            {t('monitor.dry')}
                          </span>
                        </>
                      )}
                    </span>
                  </td>
                  <td>{r.phase || '-'}</td>
                  <td style={{ fontSize: '0.8rem' }}>{r.created_at ? new Date(r.created_at).toLocaleString(locale) : '-'}</td>
                  <td>
                    <button className="btn-sm" onClick={() => navigate(`/runs/${r.id}`)}>
                      {r.status === 'running' ? <Loader2 size={12} className="spin" style={{ marginRight: 4 }} /> : null}
                      {r.status === 'completed' ? t('monitor.report') : r.status === 'failed' ? t('monitor.diagnose') : t('monitor.monitor')}
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {(runs.length > visibleCount || nextCursor) && (
          <div className="row" style={{ marginTop: '0.5rem', gap: '0.5rem' }}>
            {runs.length > visibleCount && (
              <button className="btn-sm" onClick={showMore}>
                {t('monitor.showMore').replace('{{n}}', String(Math.min(RUN_PAGE_SIZE, runs.length - visibleCount))).replace('{{total}}', String(runs.length))}
              </button>
            )}
            {/* The API returns at most 100 runs per response; the cursor is
                the only way past that page (audit #16). Single-flight with a
                disabled + loading state (issue #1815). */}
            {nextCursor && (
              <button className="btn-sm" disabled={loadingMore} onClick={() => void loadMoreRuns()}>
                {loadingMore ? t('monitor.loadMoreLoading') : t('monitor.loadMore')}
              </button>
            )}
          </div>
        )}
      </div>

      {/* Dry-run preview: instance-level plan from the CLI's --json output
          (issue #79 P2 — the preview used to show unexpanded rules). */}
      {preview && (
        <div className="dash-card">
          <h3 style={{ fontSize: '1rem', fontFamily: 'var(--font-mono)', marginBottom: '0.5rem' }}>
            {t('monitor.dryRunPreview')}
          </h3>
          <div style={{ display: 'flex', gap: '0.75rem', marginBottom: '0.75rem', flexWrap: 'wrap' }}>
            <span className={`status-badge ${preview.checkpoint_preview.summary.will_run > 0 ? 'running' : 'skipped'}`}>
              {t('monitor.willRun').replace('{{n}}', String(preview.checkpoint_preview.summary.will_run))}
            </span>
            <span className="status-badge skipped">
              {t('monitor.willSkip').replace('{{n}}', String(preview.checkpoint_preview.summary.will_skip))}
            </span>
            <span style={{ fontSize: '0.8rem', color: 'var(--color-text-secondary)' }}>
              {t('monitor.protectedOutside').replace('{{n}}', String(preview.checkpoint_preview.summary.protected_outside))}
            </span>
          </div>
          <div className="overflow-x">
            <table className="data-table">
              <thead><tr><th>{t('monitor.instance')}</th><th>{t('monitor.status')}</th></tr></thead>
              <tbody>
                {preview.checkpoint_preview.plan.map((p) => (
                  <tr key={p.name}>
                    <td className="mono">{p.name}</td>
                    <td>
                      <span className={`status-badge ${p.status.includes('skip') ? 'skipped' : p.status.includes('rerun') ? 'running' : 'queued'}`}>
                        {p.status.replace(/-/g, ' ')}
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* Run Detail — the scroll target for selectRun; the dry-run preview
          card above must not steal this ref. */}
      {(selId) && (
        <div className="dash-card" ref={detailRef}>
          <div className="row" style={{ justifyContent: 'space-between', marginBottom: '0.75rem' }}>
            <div>
              <h3 style={{ fontSize: '1rem', fontFamily: 'var(--font-mono)' }}>{t('monitor.runTitle').replace('{{id}}', selId.slice(0, 8))}</h3>
              <div className="muted">
                {t('monitor.statusLabel')} <span className={`status-badge ${selectedRun?.status || 'unknown'}`}>{selectedRun?.status || 'unknown'}</span>
                · {t('monitor.phaseLabel')} {selectedRun?.phase || '-'}
              </div>
            </div>
            <Tabs
              tabs={tabItems}
              active={tab}
              onChange={handleTabChange}
              ariaLabel={t('monitor.tabs.label')}
              idPrefix="monitor"
              className="row"
              style={{ gap: '4px', position: 'sticky', top: 0, zIndex: 5, background: 'var(--color-bg)', paddingBottom: '6px' }}
              tabClassName={(isActive) => (isActive ? 'btn-run' : 'btn-sm')}
            />
          </div>

          <div {...tabPanelProps('monitor', tab)}>
            {tab === 'monitor' && (
              <MonitorDashboard
                monitorStatus={monitorStatus}
                selectedRun={selectedRun}
                dagStatus={dagStatus}
                selId={selId}
                t={t}
                locale={locale}
                collapsedAlerts={collapsedAlerts}
                toggleAlert={toggleAlert}
                eventsOpen={eventsOpen}
                toggleEvents={toggleEvents}
                pause={pause}
                resume={resume}
                retry={retry}
                cancel={cancel}
                resumeCheckpoint={resumeCheckpoint}
                clean={clean}
                editSnapshot={handleEditSnapshot}
              />
            )}
            {tab === 'report' && renderReport()}
            {tab === 'diagnostics' && renderDiagnostics()}
            {tab === 'dag' && renderDag()}
            {tab === 'logs' && renderLogs()}
            {tab === 'instances' && (
              <InstancesPanel
                instances={instances}
                error={instancesError}
                onRetry={reloadInstances}
                onlyFailed={onlyFailed}
                setOnlyFailed={setOnlyFailed}
                t={t}
              />
            )}
            {tab === 'verification' && renderVerification()}
          </div>
        </div>
      )}

      {filePreview && (() => {
        // Content-type discriminated preview (#1761): text envelope, inline
        // image from an object URL, or an explicit unsupported note. Uses
        // the shared Modal for Escape-close, focus trap and focus restore.
        const previewName = filePreview.kind === 'text' ? filePreview.preview.name : filePreview.name;
        const sizeLabel = filePreview.kind === 'text'
          ? ` (${(filePreview.preview.size_bytes / 1024).toFixed(1)} KB)`
          : '';
        return (
          <Modal onClose={() => setFilePreview(null)} label={previewName} maxWidth={680}>
            <div className="inspector-header" style={{ padding: '0 0 10px 0', marginBottom: 10 }}>
              <h3 className="mono" style={{ margin: 0 }}>{previewName}{sizeLabel}</h3>
              <button className="btn-sm" onClick={() => setFilePreview(null)} aria-label={t('common.close')}><X size={14} /></button>
            </div>
            {filePreview.kind === 'text' && (
              <>
                <pre className="log-view" style={{ maxHeight: 420 }}>{filePreview.preview.content}</pre>
                {filePreview.preview.truncated && <div className="muted" style={{ marginTop: 6 }}>{t('monitor.previewTruncated')}</div>}
              </>
            )}
            {filePreview.kind === 'image' && (
              <img
                src={filePreview.objectUrl}
                alt={previewName}
                style={{ maxWidth: '100%', maxHeight: 420, display: 'block', margin: '0 auto' }}
              />
            )}
            {filePreview.kind === 'unsupported' && (
              <p className="muted" data-testid="preview-unsupported">{t('monitor.previewUnsupported')}</p>
            )}
          </Modal>
        );
      })()}
    </div>
  );
}
