import { Play, Pause, RotateCcw, BarChart3, Ban, Trash2, StepForward, Lightbulb, FileText, CircleDot, ChevronDown, TriangleAlert } from 'lucide-react';
import type { DagStatus, MonitorStatus, RunItem } from '../../api/types';
import RunTimeline from '../RunTimeline';
import StatCard from './StatCard';
import { trendColor } from '../../utils/reportFormat';
import { isTerminalRunStatus } from '../../utils/runStatus';

interface MonitorDashboardProps {
  monitorStatus: MonitorStatus | null;
  /** The selected run row — from the loaded list or the fetched detail when
   *  the run is outside the loaded page (issue #1815). */
  selectedRun: RunItem | null;
  dagStatus: DagStatus | null;
  selId: string | null;
  t: (key: string) => string;
  locale: string;
  collapsedAlerts: Set<string>;
  toggleAlert: (alertKey: string) => void;
  eventsOpen: boolean;
  toggleEvents: () => void;
  pause: () => Promise<void>;
  resume: () => Promise<void>;
  retry: () => Promise<void>;
  cancel: () => Promise<void>;
  resumeCheckpoint: () => Promise<void>;
  clean: () => Promise<void>;
  editSnapshot: (runId: string) => Promise<void>;
}

// The monitor tab's dashboard (overall status, alert cards, resource
// forecast, recent events). Extracted from MonitorReport.tsx (issue #1490
// P3) so the page stays a rendering shell over the state hooks.
export default function MonitorDashboard({
  monitorStatus,
  selectedRun,
  dagStatus,
  selId,
  t,
  locale,
  collapsedAlerts,
  toggleAlert,
  eventsOpen,
  toggleEvents,
  pause,
  resume,
  retry,
  cancel,
  resumeCheckpoint,
  clean,
  editSnapshot,
}: MonitorDashboardProps) {
    if (!monitorStatus) return <div className="empty-state">{t('monitor.noMonitorData')}</div>;

    const hasAlerts = monitorStatus.alerts.length > 0;
    // RB-05 (issue #1112): a terminal run whose remote result pull failed
    // cannot be told apart from a complete one by `status` alone — surface
    // the artifacts-incomplete marker the list endpoint carries.
    const artifactsIncomplete = selectedRun?.artifacts_incomplete === true;
    const isTerminal = isTerminalRunStatus(selectedRun?.status ?? monitorStatus.overall);

    return (
      <div>
        {artifactsIncomplete && (
          <div className="dash-card" style={{ marginBottom: '1rem', background: 'var(--color-warning-bg)', border: '1px solid var(--color-warning)' }}>
            <div style={{ fontSize: '0.85rem', display: 'flex', alignItems: 'flex-start', gap: 6, color: 'var(--color-warning)' }}>
              <TriangleAlert size={14} style={{ flexShrink: 0, marginTop: 2 }} />
              <span>{t('monitor.artifactsIncomplete')}</span>
            </div>
          </div>
        )}
        {/* Overall Status */}
        <div style={{ display: 'flex', gap: '1rem', marginBottom: '1rem', alignItems: 'center', flexWrap: 'wrap' }}>
          <span className={`status-badge ${monitorStatus.overall}`} style={{ fontSize: '0.85rem', padding: '4px 12px' }}>
            {/* SVG dot instead of emoji (#907 D2): theme-aware via currentColor. */}
            <CircleDot size={12} style={{ verticalAlign: '-2px', marginRight: 5 }} />
            {monitorStatus.overall.toUpperCase()}
          </span>
          {(() => {
            // Render from the structured eta_state/eta_seconds fields (#1760)
            // so the label and numbers localize; fall back to the legacy
            // English prose only when an older server omits eta_state.
            const etaState = monitorStatus.eta_state;
            const etaSecs = monitorStatus.eta_seconds;
            let etaText: string | null = null;
            if (etaState === 'complete') {
              etaText = t('monitor.etaComplete');
            } else if (etaState === 'estimating' && typeof etaSecs === 'number') {
              const m = Math.floor(etaSecs / 60);
              const sec = etaSecs % 60;
              etaText = m === 0
                ? t('monitor.etaRemainingSeconds').replace('{{s}}', String(sec))
                : t('monitor.etaRemaining').replace('{{m}}', String(m)).replace('{{s}}', String(sec));
            } else if (etaState == null && monitorStatus.estimated_completion) {
              etaText = t('monitor.eta').replace('{{eta}}', monitorStatus.estimated_completion);
            }
            return etaText ? (
              <span style={{ fontSize: '0.82rem', color: 'var(--color-text-secondary)' }}>
                {etaText}
              </span>
            ) : null;
          })()}
          {/* Pause/Resume/Retry buttons */}
          <div style={{ marginLeft: 'auto', display: 'flex', gap: '4px' }}>
            <button className="btn-sm" disabled={isTerminal} onClick={pause} title={t('monitor.pause')} aria-label={t('monitor.pause')}><Pause size={14} /></button>
            <button className="btn-sm" disabled={isTerminal} onClick={resume} title={t('monitor.resume')} aria-label={t('monitor.resume')}><Play size={14} /></button>
            <button className="btn-sm" onClick={retry} title={t('monitor.retry')} aria-label={t('monitor.retry')}><RotateCcw size={14} /></button>
            <button className="btn-sm" disabled={isTerminal} style={{ color: 'var(--color-error)', borderColor: 'var(--color-error)' }}
              onClick={cancel} title={t('monitor.cancel')} aria-label={t('monitor.cancel')}><Ban size={14} /></button>
            <button className="btn-sm" title={t('monitor.resumeCheckpoint')}
              aria-label={t('monitor.resumeCheckpoint')}
              onClick={resumeCheckpoint}>
              <StepForward size={14} />
            </button>
            <button className="btn-sm" title={t('monitor.cleanWorkdir')}
              aria-label={t('monitor.cleanWorkdir')}
              onClick={clean}>
              <Trash2 size={14} />
            </button>
          </div>
        </div>

        {/* AI Alert Cards */}
        {hasAlerts && (
          <div style={{ marginBottom: '1rem' }}>
            {monitorStatus.alerts.map((alert) => {
              const levelColors: Record<string, string> = {
                info: 'var(--color-info)',
                warn: 'var(--color-warning)',
                alert: 'var(--color-warning)',
                critical: 'var(--color-error)',
              };
              const levelNames: Record<string, string> = {
                info: t('monitor.alerts.levelInfo'),
                warn: t('monitor.alerts.levelWarn'),
                alert: t('monitor.alerts.levelAlert'),
                critical: t('monitor.alerts.levelCritical'),
              };
              return (
                // Key on the alert's stable id, not the array index — the
                // ai-status endpoint is polled every 5s and re-emits the same
                // alerts; index keys made React remount (and flicker) every
                // poll (issue #907 P1-8).
                (() => {
                  const alertKey = alert.alert_id || `${alert.rule_name}-${alert.prediction}`;
                  const collapsed = collapsedAlerts.has(alertKey);
                  return (
                    <div key={alertKey} style={{
                      border: `1px solid ${levelColors[alert.level] || 'var(--color-text-tertiary)'}`,
                      background: `${levelColors[alert.level] || 'var(--color-text-tertiary)'}08`,
                      borderRadius: 'var(--radius-md)', padding: '12px', marginBottom: '8px',
                    }}>
                      {/* One-line summary row — click toggles the body
                          (#907 P3-16): a burst of alerts buries the monitor
                          when every card renders full detail by default. */}
                      <div
                        role="button"
                        tabIndex={0}
                        aria-expanded={!collapsed}
                        onClick={() => toggleAlert(alertKey)}
                        onKeyDown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); toggleAlert(alertKey); } }}
                        style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', cursor: 'pointer', userSelect: 'none', gap: '8px' }}
                      >
                        <div style={{ fontWeight: 600, fontSize: '0.85rem', display: 'flex', alignItems: 'center', gap: '6px' }}>
                          <ChevronDown size={13} style={{ transition: 'transform 0.15s', transform: collapsed ? 'rotate(-90deg)' : 'none', flexShrink: 0 }} />
                          {levelNames[alert.level] || alert.level}: {alert.rule_name || t('chat.system')}
                        </div>
                        <div style={{ fontSize: '0.75rem', color: 'var(--color-text-tertiary)' }}>
                          {new Date(alert.timestamp).toLocaleTimeString(locale)}
                        </div>
                      </div>
                      {!collapsed && (
                        <div style={{ fontSize: '0.82rem', marginTop: '6px' }}>
                          <div><strong>{t('monitor.prediction')}:</strong> {alert.prediction}</div>
                          <div style={{ marginTop: '4px', display: 'flex', alignItems: 'flex-start', gap: 6 }}>
                            <Lightbulb size={13} style={{ flexShrink: 0, marginTop: 2 }} />
                            <span>{alert.suggestion}</span>
                          </div>
                        </div>
                      )}
                      {!collapsed && alert.auto_fixable && (
                        <div style={{ marginTop: '8px', display: 'flex', gap: '6px' }}>
                          {/* issue #82 P1-4: these were dead buttons — retry is
                              now a real run, manual edit opens the snapshot in
                              the editor. The retry is labelled "unchanged"
                              (issue #1146): the alert's suggestion is advisory
                              prose and no endpoint applies it, so an "Fix &
                              Retry" label claimed a mutation that never
                              happened. */}
                          <button className="btn-sm" style={{ background: 'var(--color-success)', color: '#fff' }}
                            title={t('monitor.retryUnchangedHint')}
                            onClick={() => void retry()}><RotateCcw size={13} /> {t('monitor.alerts.retryUnchanged')}</button>
                          <button className="btn-sm" onClick={() => { if (selId) void editSnapshot(selId); }}><FileText size={13} /> {t('monitor.alerts.manualEdit')}</button>
                        </div>
                      )}
                    </div>
                  );
                })()
              );
            })}
          </div>
        )}

        {/* Run timeline — the terminal-native signature element */}
        {dagStatus && dagStatus.nodes.length > 0 && (
          <div style={{ marginBottom: '1rem' }}>
            <h4 style={{ fontSize: '0.85rem', marginBottom: '8px', color: 'var(--color-text)' }}>
              {t('monitor.ruleTimeline')}
            </h4>
            <RunTimeline dag={dagStatus} />
          </div>
        )}

        {/* Resource Forecast */}
        <div className="dash-card" style={{ marginBottom: '1rem' }}>
          <h4 style={{ fontSize: '0.85rem', marginBottom: '8px', display: 'flex', alignItems: 'center', gap: '6px' }}>
            <BarChart3 size={14} /> {t('monitor.resourceForecast')}
          </h4>
          <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(120px, 1fr))', gap: '0.5rem' }}>
            <StatCard value={monitorStatus.resource_forecast.cpu_trend} label={t('monitor.cpuTrend')} color={trendColor(monitorStatus.resource_forecast.cpu_trend)} />
            <StatCard value={monitorStatus.resource_forecast.memory_trend} label={t('monitor.memoryTrend')} color={trendColor(monitorStatus.resource_forecast.memory_trend)} />
            <StatCard value={monitorStatus.resource_forecast.disk_trend} label={t('monitor.diskTrend')} color={trendColor(monitorStatus.resource_forecast.disk_trend)} />
            <StatCard value={`${(monitorStatus.resource_forecast.oom_risk * 100).toFixed(0)}%`} label={t('monitor.oomRisk')} color={monitorStatus.resource_forecast.oom_risk > 0.5  ? 'var(--color-error)' : 'var(--color-success)'} />
            <StatCard value={`${(monitorStatus.resource_forecast.timeout_risk * 100).toFixed(0)}%`} label={t('monitor.timeoutRisk')} color={monitorStatus.resource_forecast.timeout_risk > 0.5 ? 'var(--color-warning)' : 'var(--color-success)'} />
          </div>
        </div>

        {/* Node status table */}
        {monitorStatus.alerts.length > 0 && (
          <div style={{ marginTop: '0.5rem', fontSize: '0.82rem' }}>
            {/* Default-collapsed (#907 P3-16): on a finished run these rows
                duplicate the alert cards above — one click opens them. */}
            <h4
              role="button"
              tabIndex={0}
              aria-expanded={eventsOpen}
              onClick={toggleEvents}
              onKeyDown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); toggleEvents(); } }}
              style={{ marginBottom: '6px', cursor: 'pointer', userSelect: 'none', display: 'flex', alignItems: 'center', gap: '6px' }}
            >
              <ChevronDown size={13} style={{ transition: 'transform 0.15s', transform: eventsOpen ? 'none' : 'rotate(-90deg)' }} />
              {t('monitor.recentEvents')}
            </h4>
            {eventsOpen && (
              <table className="run-table">
                <thead><tr><th>{t('monitor.time')}</th><th>{t('monitor.rule')}</th><th>{t('monitor.level')}</th><th>{t('monitor.prediction')}</th></tr></thead>
                <tbody>
                  {monitorStatus.alerts.slice(0, 10).map((a) => (
                    // Stable identity key (issue #907 P1-8) — see the alert
                    // cards above; index keys remounted the table every poll.
                    <tr key={a.alert_id || `${a.rule_name}-${a.prediction}`}>
                      <td style={{ fontSize: '0.75rem' }}>{new Date(a.timestamp).toLocaleTimeString(locale)}</td>
                      <td style={{ fontFamily: 'var(--font-mono)', fontSize: '0.75rem' }}>{a.rule_name || '-'}</td>
                      <td><span className={`status-badge ${a.level}`}>{a.level}</span></td>
                      <td style={{ fontSize: '0.78rem', maxWidth: '300px', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{a.prediction}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        )}
      </div>
    );
}
