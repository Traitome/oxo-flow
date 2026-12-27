import { useCallback, useMemo, useRef, useState } from 'react';
import { useParams, useNavigate } from 'react-router-dom';
import { api, describeApiError } from '../api/client';
import type { ProtectedDriftResponse, ProvenanceVerifyResponse } from '../api/types';
import { RotateCcw, Loader2, Bot, Download, Folder, File, CircleX, TriangleAlert, ShieldCheck, Eye, X } from 'lucide-react';
import WorkflowCanvas from '../components/WorkflowCanvas';
import StatCard from '../components/monitor/StatCard';
import ReportMarkdown from '../components/monitor/ReportMarkdown';
import MonitorDashboard from '../components/monitor/MonitorDashboard';
import InstancesPanel from '../components/monitor/InstancesPanel';
import { usePipelineSession } from '../context/PipelineSession';
import { useI18n, getLocale } from '../context/I18n';
import { useReportData } from '../hooks/useReportData';
import { RUN_PAGE_SIZE, useReportFilters } from '../hooks/useReportFilters';
import { useReportDownloads } from '../hooks/useReportDownloads';
import { useDiagnosticsExplain } from '../hooks/useDiagnosticsExplain';
import { ANSI_PATTERN, toRunRelPath } from '../utils/reportFormat';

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
  // loading state so a slow answer cannot look like a dead click.
  const [asking, setAsking] = useState(false);
  const [provResult, setProvResult] = useState<ProvenanceVerifyResponse | null>(null);
  const [driftResult, setDriftResult] = useState<ProtectedDriftResponse | null>(null);

  const onSelectionStart = useCallback(() => {
    resetForSelection();
    setQaAnswer(null);
  }, [resetForSelection]);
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
  const { explainState, explain } = useDiagnosticsExplain(report.selId, lang, t);

  const {
    runs, nextCursor, selId, monitorStatus, reportData, dagStatus, diagnostics, preview,
    logs, setLogs, instances, actionError, setActionError,
    refreshRuns, loadMoreRuns, pause, resume, retry, cancel, resumeCheckpoint, clean,
  } = report;
  const {
    tab, setTab, logQuery, setLogQuery, logRule, setLogRule, onlyFailed, setOnlyFailed,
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

  const handleAsk = async () => {
    if (!qaInput.trim() || !selId) return;
    setAsking(true);
    try {
      const answer = await api.askReport(selId, qaInput);
      setQaAnswer(answer);
    } catch {
      setQaAnswer(t('monitor.askError'));
    } finally {
      setAsking(false);
    }
  };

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
        <button className="btn-sm" onClick={() => setLogs(null)} title={t('monitor.logs.reloadLabel')} aria-label={t('monitor.logs.reloadLabel')}>
          <RotateCcw size={13} />
        </button>
      </div>
      {logs === null ? (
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
              onKeyDown={e => e.key === 'Enter' && handleAsk()}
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
    return (
      <div>
        {diagnostics.failed_nodes.map((fn, i) => {
          const exp = explainState[fn.rule];
          return (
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
              {/* AI explanation grounded in the deterministic diagnosis
                  (issue #82 P1-10: the explain endpoint existed but the
                  UI never called it). */}
              <button className="btn-sm" style={{ marginTop: '6px' }}
                disabled={exp?.loading}
                onClick={() => void explain(fn.rule)}>
                {exp?.loading ? t('run.explaining') : <><Bot size={13} /> {t('run.aiExplain')}</>}
              </button>
              {exp?.text && (
                <div style={{ marginTop: '6px', fontSize: '0.82rem', background: 'var(--color-bg-tertiary)', padding: '8px', borderRadius: 'var(--radius-sm)' }}>
                  {exp.text}
                </div>
              )}
            </div>
          );
        })}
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
        environment: n.environment ?? 'unknown',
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
  }, [dagStatus]);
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

  const selectedRun = runs.find(r => r.id === selId);

  const renderVerification = () => {
    if (!selId) return null;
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
              onClick={async () => {
                try {
                  const res = await api.verifyRunProvenance(selId);
                  setProvResult(res);
                  setActionError(null);
                } catch (err: unknown) {
                  setActionError(describeApiError(err, t('monitor.provFailed')));
                }
              }}
            >
              <ShieldCheck size={14} /> {t('monitor.verifyProvenance')}
            </button>
          </div>
          <p className="muted">
            {t('monitor.provHintPre')} <code>.oxo-flow/checkpoint.json</code> {t('monitor.provHintPost')}
          </p>
          {provResult && (
            <div>
              <div className="row" style={{ gap: 8, marginBottom: 8 }}>
                <span className={`status-badge ${provResult.ok ? 'success' : 'failed'}`}>
                  {provResult.ok ? t('monitor.provOk') : t('monitor.provDrift')}
                </span>
                <span className="status-badge success">{t('editor.data.matched')}: {provResult.matched}</span>
                <span className={`status-badge ${provResult.mismatched > 0 ? 'failed' : 'skipped'}`}>{t('editor.data.mismatched')}: {provResult.mismatched}</span>
                <span className={`status-badge ${provResult.missing > 0 ? 'failed' : 'skipped'}`}>{t('editor.data.missing')}: {provResult.missing}</span>
                <span className="status-badge">{t('monitor.cleaned')}: {provResult.cleaned}</span>
              </div>
              {provResult.note && <div className="muted" style={{ marginBottom: 6 }}>{provResult.note}</div>}
              {provResult.entries.length > 0 && (
                <div className="overflow-x" style={{ maxHeight: 200 }}>
                  <table className="data-table">
                    <thead><tr><th>{t('monitor.file')}</th><th>{t('monitor.status')}</th></tr></thead>
                    <tbody>
                      {provResult.entries.map((e, i) => (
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
              onClick={async () => {
                try {
                  const res = await api.getRunProtectedDrift(selId);
                  setDriftResult(res);
                  setActionError(null);
                } catch (err: unknown) {
                  setActionError(describeApiError(err, t('monitor.driftFailed')));
                }
              }}
            >
              {t('monitor.checkProtectedDrift')}
            </button>
          </div>
          <p className="muted">
            {t('monitor.driftHintPre')} <code>[engine] protected_data_trees</code> {t('monitor.driftHintPost')}
          </p>
          {driftResult && (
            <div>
              <div className="row" style={{ gap: 8, marginBottom: 8 }}>
                <span className={`status-badge ${driftResult.drifted_files.length === 0 ? 'success' : 'failed'}`}>
                  {t('monitor.driftFilesCount').replace('{{count}}', String(driftResult.drifted_files.length))}
                </span>
                <span className="status-badge">{t('monitor.driftNewTrees').replace('{{count}}', String(driftResult.new_trees))}</span>
              </div>
              {driftResult.drifted_files.length > 0 && (
                <pre className="log-view" style={{ maxHeight: 160 }}>
                  {driftResult.drifted_files.join('\n')}
                </pre>
              )}
            </div>
          )}
        </div>
      </div>
    );
  };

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
                  onClick={() => navigate(`/runs/${r.id}`)}
                  style={selId === r.id ? { background: 'var(--color-primary-light)', cursor: 'pointer' } : { cursor: 'pointer' }}
                >
                  <td className="mono">{r.id.slice(0, 8)}</td>
                  <td>
                    <span className={`status-badge ${r.status}`}>{r.status}</span>
                    {r.dry_run && (
                      <span className="status-badge skipped" style={{ marginLeft: 4 }} title={t('monitor.dryRunPreview')}>
                        {t('monitor.dry')}
                      </span>
                    )}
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
                the only way past that page (audit #16). */}
            {nextCursor && (
              <button className="btn-sm" onClick={() => void loadMoreRuns()}>
                {t('monitor.loadMore')}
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
            <div
              className="row"
              role="tablist"
              style={{ gap: '4px', position: 'sticky', top: 0, zIndex: 5, background: 'var(--color-bg)', paddingBottom: '6px' }}
            >
              {(['monitor', 'report', 'diagnostics', 'dag', 'logs', 'instances', 'verification'] as const).map((tabKey) => (
                <button
                  key={tabKey}
                  role="tab"
                  aria-selected={tab === tabKey}
                  onClick={() => { setTab(tabKey); setQaAnswer(null); }}
                  className={tab === tabKey ? 'btn-run' : 'btn-sm'}
                >
                  {t(`monitor.tabs.${tabKey}` as const)}
                </button>
              ))}
            </div>
          </div>

          {tab === 'monitor' && (
            <MonitorDashboard
              monitorStatus={monitorStatus}
              runs={runs}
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
          {tab === 'instances' && <InstancesPanel instances={instances} onlyFailed={onlyFailed} setOnlyFailed={setOnlyFailed} t={t} />}
          {tab === 'verification' && renderVerification()}
        </div>
      )}

      {filePreview && (() => {
        // Content-type discriminated preview (#1761): text envelope, inline
        // image from an object URL, or an explicit unsupported note.
        const previewName = filePreview.kind === 'text' ? filePreview.preview.name : filePreview.name;
        const sizeLabel = filePreview.kind === 'text'
          ? ` (${(filePreview.preview.size_bytes / 1024).toFixed(1)} KB)`
          : '';
        return (
          <div className="modal-overlay" onClick={() => setFilePreview(null)}>
            <div className="modal-dialog" style={{ maxWidth: 680 }} onClick={(e) => e.stopPropagation()} role="dialog" aria-modal="true" aria-label={previewName}>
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
            </div>
          </div>
        );
      })()}
    </div>
  );
}
