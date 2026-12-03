import { usePipelineSession } from '../context/PipelineSession';
import { X, ExternalLink } from 'lucide-react';
import { useLocation, useNavigate } from 'react-router-dom';
import { useI18n } from '../context/I18n';

export default function ResultNotification() {
  const session = usePipelineSession();
  const navigate = useNavigate();
  const location = useLocation();
  const { t } = useI18n();
  const result = session.state.lastRunResult;
  // PipelineEditor renders its own inline `.result-bar` for `lastRunResult`;
  // skip the global top banner on `/editor` so the same notice is never
  // displayed twice.
  if (!result || location.pathname === '/editor') return null;

  const bg = result.type === 'success' ? 'var(--color-success-bg)'
    : result.type === 'error' ? 'var(--color-error-bg)'
    : 'var(--color-info-bg)';
  const border = result.type === 'success' ? 'var(--color-success)'
    : result.type === 'error' ? 'var(--color-error)'
    : 'var(--color-info)';
  const color = result.type === 'success' ? 'var(--color-success)'
    : result.type === 'error' ? 'var(--color-error)'
    : 'var(--color-info)';

  return (
    <div role="status" aria-live="polite" style={{
      background: bg, border: `1px solid ${border}`, color,
      borderRadius: 'var(--radius-sm)', padding: '0.5rem 0.75rem',
      margin: '0 0 0.75rem', fontSize: '0.85rem',
      display: 'flex', alignItems: 'center', gap: '0.5rem',
    }}>
      <span style={{ flex: 1 }}>{result.message}</span>
      {result.runId && (
        <button className="btn-sm" style={{ background: 'transparent', border: `1px solid ${border}`, color }}
          onClick={() => navigate(`/runs/${result.runId}`)}>
          <ExternalLink size={12} /> {t('result.view')}
        </button>
      )}
      <button className="btn-sm" style={{ background: 'transparent', border: 'none', color, padding: '2px 4px', cursor: 'pointer' }}
        onClick={() => session.setRunResult(null)} title={t('result.dismiss')} aria-label={t('result.dismiss')}>
        <X size={14} />
      </button>
    </div>
  );
}
