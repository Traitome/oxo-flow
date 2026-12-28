import type { RunInstance } from '../../api/types';

interface InstancesPanelProps {
  instances: RunInstance[] | null;
  /** Fetch failure (issue #1825) — rendered with a retry instead of the
   *  empty state, which used to be indistinguishable from a backend error. */
  error: string | null;
  onRetry: () => void;
  onlyFailed: boolean;
  setOnlyFailed: (onlyFailed: boolean) => void;
  t: (key: string) => string;
}

// The sample×rule table answering "which sample under which rule failed"
// (issue #82 P1-1). Extracted from MonitorReport.tsx (issue #1490 P3).
export default function InstancesPanel({
  instances,
  error,
  onRetry,
  onlyFailed,
  setOnlyFailed,
  t,
}: InstancesPanelProps) {
    const rows = (instances ?? []).filter(r => !onlyFailed || r.status === 'failed');
    return (
      <div>
        <div className="row" style={{ marginBottom: '0.75rem' }}>
          <label className="check-label">
            <input type="checkbox" checked={onlyFailed} onChange={e => setOnlyFailed(e.target.checked)} />
            {t('monitor.instances.showFailed')}
          </label>
          <span className="muted">
            {instances === null
              ? t('monitor.instances.loading')
              : t('monitor.instances.count').replace('{{count}}', String(rows.length))}
          </span>
        </div>
        {error ? (
          <div className="tool-palette-hint error" role="alert">
            {error}
            <button type="button" className="btn-sm" onClick={onRetry} style={{ marginLeft: '0.5rem' }}>
              {t('common.retry')}
            </button>
          </div>
        ) : instances === null ? (
          <div className="empty-state">{t('monitor.instances.loading')}</div>
        ) : rows.length === 0 ? (
          <div className="empty-state">{t('monitor.instances.empty')}</div>
        ) : (
          <table className="run-table">
            <thead>
              <tr><th>{t('monitor.instances.instance')}</th><th>{t('monitor.rule')}</th><th>{t('monitor.instances.sample')}</th><th>{t('monitor.status')}</th><th>{t('monitor.instances.duration')}</th><th>{t('monitor.instances.exit')}</th></tr>
            </thead>
            <tbody>
              {rows.map(r => (
                <tr key={r.instance}>
                  <td className="mono">{r.instance}</td>
                  <td className="mono">{r.rule}</td>
                  <td>{r.sample ?? '-'}</td>
                  <td><span className={`status-badge ${r.status}`}>{r.status}</span></td>
                  <td>{r.duration_ms != null ? `${(r.duration_ms / 1000).toFixed(1)}s` : '-'}</td>
                  <td>{r.exit_code ?? '-'}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    );
}
