// Task-oriented homepage (issue #82 P1-7): the first screen answers
// "what do you want to do?" with three big entry cards, an onboarding
// strip for first-time users, and the recent-run stream. System resources
// moved to a compact footer strip — the AI chat is one click away, not
// the entire first screen.

import { useEffect, useState, useCallback } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import { Bot, FileCode2, PlayCircle, Sparkles, Database, ShieldCheck, CheckCircle2, Cpu, FileSpreadsheet } from 'lucide-react';
import { api, describeApiError, fetchCallerAiConfigured } from '../api/client';
import type { HealthResponse, SystemInfo, RunItem, Template, RuntimeMetrics } from '../api/types';
import { usePipelineSession } from '../context/PipelineSession';
import { useI18n, getLocale } from '../context/I18n';
import Glossary from '../components/Glossary';
import StatCard from '../components/StatCard';

const ONBOARDING_KEY = 'oxo_onboarded';

export default function Dashboard() {
  const navigate = useNavigate();
  const session = usePipelineSession();
  const { t, lang } = useI18n();
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [sys, setSys] = useState<SystemInfo | null>(null);
  // Host memory comes from /api/metrics: health.resources.memory_used_pct is
  // a hardcoded 0.0 server-side, so the tile used to read a fake 0%.
  const [metrics, setMetrics] = useState<RuntimeMetrics | null>(null);
  const [runs, setRuns] = useState<RunItem[]>([]);
  // Server-side count of matching runs: `runs` is one capped page, so
  // runs.length is not a total (audit #16).
  const [runTotal, setRunTotal] = useState<number | null>(null);
  // Server-side active count (running + queued) from the filtered totals
  // (issue #1830): the first page of listRuns capped at 100 used to undercount
  // when many runs existed. null while loading or when the filtered query
  // failed (falls back to the visible list).
  const [activeTotal, setActiveTotal] = useState<number | null>(null);
  const [templates, setTemplates] = useState<Template[]>([]);
  const [aiConfigured, setAiConfigured] = useState(true);
  const [showOnboarding, setShowOnboarding] = useState(
    () => localStorage.getItem(ONBOARDING_KEY) !== '1',
  );

  // A failed load used to render as an authoritative page of zeros —
  // indistinguishable from "nothing is running". Surface it with a retry.
  const [loadError, setLoadError] = useState<string | null>(null);

  const loadDashboard = useCallback(() => {
    const fail = (key: string) => (err: unknown) => {
      setLoadError(describeApiError(err, t(key)));
    };
    // A successful health probe clears the banner asynchronously (sync
    // setState inside the effect trips the cascading-render rule).
    api.health()
      .then(setHealth)
      .then(() => setLoadError(null))
      .catch(fail('dashboard.loadFailed.health'));
    api.system().then(setSys).catch(fail('dashboard.loadFailed.system'));
    api.metrics().then(setMetrics).catch(fail('dashboard.loadFailed.metrics'));
    api.listRuns().then((r) => { setRuns(r.items); setRunTotal(r.total); }).catch(fail('dashboard.loadFailed.runs'));
    // The run-list status filter is single-value, so the active total is the
    // sum of the running and queued totals (limit=1 keeps the payload tiny).
    // A failed count leaves activeTotal null and the visible list is counted.
    Promise.allSettled([
      api.listRuns({ status: 'running', limit: 1 }),
      api.listRuns({ status: 'queued', limit: 1 }),
    ]).then(([running, queued]) => {
      if (running.status === 'fulfilled' && queued.status === 'fulfilled') {
        setActiveTotal(running.value.total + queued.value.total);
      } else {
        setActiveTotal(null);
      }
    });
    api.listTemplates().then(setTemplates).catch(fail('dashboard.loadFailed.templates'));
    // Caller-effective AI availability (issue #1751): a team non-admin's own
    // key counts even when the shared runtime reports is_configured: false.
    fetchCallerAiConfigured().then(setAiConfigured).catch(() => { /* keep enabled default */ });
  }, [t]);

  useEffect(() => {
    void loadDashboard();
  }, [loadDashboard]);

  const dismissOnboarding = () => {
    localStorage.setItem(ONBOARDING_KEY, '1');
    setShowOnboarding(false);
  };

  const visibleActiveRuns = runs.filter((r) => r.status === 'running' || r.status === 'queued').length;
  const activeRuns = activeTotal ?? visibleActiveRuns;
  // Derived: once the user has real runs, the onboarding strip steps aside
  // even if it was never explicitly dismissed.
  const showOnboardingNow = showOnboarding && runs.length === 0;
  const quickTemplates = templates.slice(0, 4);
  const steps = t('dashboard.onboarding.steps').split('|');

  return (
    <div className="page">
      {loadError && (
        <button
          type="button"
          className="tool-palette-hint error"
          role="alert"
          onClick={() => void loadDashboard()}
          title={t('common.retryHint')}
        >
          {loadError}
        </button>
      )}
      <h1 className="page-title">{t('dashboard.title')}</h1>
      <p className="page-subtitle">{t('dashboard.subtitle')}</p>

      {/* Onboarding strip for first-time users */}
      {showOnboardingNow && (
        <div className="dash-card" style={{ marginBottom: '1rem', borderLeft: '3px solid var(--color-primary)' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: '0.5rem' }}>
            <h3 style={{ fontSize: '0.95rem' }}>{t('dashboard.onboarding')}</h3>
            <button className="btn-sm" onClick={dismissOnboarding}>{t('dashboard.onboarding.dismiss')}</button>
          </div>
          <ol style={{ margin: '8px 0 0 1.2rem', fontSize: '0.85rem', lineHeight: 1.7 }}>
            {steps.map((step) => <li key={step}>{step}</li>)}
          </ol>
        </div>
      )}

      {/* Three entry cards: AI / templates / editor */}
      <div className="dashboard-grid" style={{ gridTemplateColumns: 'repeat(auto-fit, minmax(240px, 1fr))', marginBottom: '1rem' }}>
        {aiConfigured ? (
          <button className="dash-card entry-card" onClick={() => navigate('/chat')}>
            <Sparkles size={22} style={{ color: 'var(--color-primary)' }} />
            <h3>{t('dashboard.ai')}</h3>
            <p>{t('dashboard.ai.desc')}</p>
          </button>
        ) : (
          <div className="dash-card entry-card" style={{ borderStyle: 'dashed', cursor: 'not-allowed' }}>
            {/* Disabled styling is the dashed border + neutral icon: opacity
                here dropped the card's text below WCAG AA (issue #1151). */}
            <Sparkles size={22} style={{ color: 'var(--color-text-tertiary)' }} />
            <h3>{t('dashboard.ai')}</h3>
            <p>{t('dashboard.ai.disabledDesc')}</p>
            <div style={{ marginTop: '0.75rem' }}>
              <Link to="/settings" className="btn-run" style={{ textDecoration: 'none' }}>
                {t('dashboard.ai.disabledCta')}
              </Link>
            </div>
            <div style={{ marginTop: '0.5rem', fontSize: '0.75rem', color: 'var(--color-text-tertiary)' }}>
              {t('dashboard.ai.disabledNote')}
            </div>
          </div>
        )}
        <button className="dash-card entry-card" onClick={() => navigate('/pipelines')}>
          <FileCode2 size={22} style={{ color: 'var(--color-primary)' }} />
          <h3>{t('dashboard.templates')}</h3>
          <p>{t('dashboard.templates.desc')}</p>
        </button>
        <button
          className="dash-card entry-card"
          onClick={() => {
            session.setPipelineToml('');
            navigate('/editor');
          }}
        >
          <PlayCircle size={22} style={{ color: 'var(--color-primary)' }} />
          <h3>{t('dashboard.create')}</h3>
          <p>
            {lang === 'zh' ? (
              <>从零开始设计 <Glossary term="rule">规则</Glossary> 与 <Glossary term="pipeline">流程</Glossary>。</>
            ) : (
              <>Design <Glossary term="rule">rules</Glossary> and a <Glossary term="pipeline">pipeline</Glossary> from scratch.</>
            )}
          </p>
        </button>
      </div>

      {/* 5-Stage End-to-End Workflow Lifecycle Architecture */}
      <div className="lifecycle-grid" role="region" aria-label={t('dashboard.lifecycleRegion')}>
        <button
          type="button"
          className="lifecycle-stage-card"
          onClick={() => navigate('/editor?modal=data')}
        >
          <div className="lifecycle-stage-title">
            <span>{t('lifecycle.stage1')}</span>
            <FileSpreadsheet size={15} color="var(--color-primary)" />
          </div>
          <div className="lifecycle-stage-sub">{t('lifecycle.stage1.sub')}</div>
        </button>
        <button
          type="button"
          className="lifecycle-stage-card"
          onClick={() => navigate(aiConfigured ? '/chat' : '/editor')}
        >
          <div className="lifecycle-stage-title">
            <span>{t('lifecycle.stage2')}</span>
            <Sparkles size={15} color="var(--color-accent)" />
          </div>
          <div className="lifecycle-stage-sub">{t('lifecycle.stage2.sub')}</div>
        </button>
        <button
          type="button"
          className="lifecycle-stage-card"
          onClick={() => navigate('/editor')}
        >
          <div className="lifecycle-stage-title">
            <span>{t('lifecycle.stage3')}</span>
            <CheckCircle2 size={15} color="var(--color-info)" />
          </div>
          <div className="lifecycle-stage-sub">{t('lifecycle.stage3.sub')}</div>
        </button>
        <button
          type="button"
          className="lifecycle-stage-card"
          onClick={() => navigate('/editor?modal=engine')}
        >
          <div className="lifecycle-stage-title">
            <span>{t('lifecycle.stage4')}</span>
            <Cpu size={15} color="var(--color-warning)" />
          </div>
          <div className="lifecycle-stage-sub">{t('lifecycle.stage4.sub')}</div>
        </button>
        <button
          type="button"
          className="lifecycle-stage-card"
          onClick={() => navigate('/runs')}
        >
          <div className="lifecycle-stage-title">
            <span>{t('lifecycle.stage5')}</span>
            <ShieldCheck size={15} color="var(--color-success)" />
          </div>
          <div className="lifecycle-stage-sub">{t('lifecycle.stage5.sub')}</div>
        </button>
      </div>

      {/* Quick templates + recent runs */}
      <div className="dashboard-grid">
        <div className="dash-card">
          <h3 className="dash-card-title">{t('dashboard.templatesCard')}</h3>
          <div className="quick-templates">
            {quickTemplates.map((tpl) => (
              <button key={tpl.id} className="qt-btn" onClick={() => navigate(`/editor?template=${tpl.id}`)}>
                <span className="qt-name">{tpl.name}</span>
                <span className="qt-cat">{tpl.category}</span>
              </button>
            ))}
            <Link to="/pipelines" className="qt-btn qt-more">{t('dashboard.viewAllTemplates')}</Link>
          </div>
        </div>
        <div className="dash-card">
          <h3 className="dash-card-title">{t('dashboard.runs')}</h3>
          {runs.length === 0 ? (
            <div className="empty-state">{t('dashboard.noRuns')}</div>
          ) : (
            <table className="run-table">
              <thead><tr><th>{t('dashboard.workflow')}</th><th>{t('dashboard.status')}</th><th>{t('dashboard.started')}</th><th></th></tr></thead>
              <tbody>
                {runs.slice(0, 5).map((r) => (
                  <tr key={r.id}>
                    <td>{r.workflow_name ?? r.id.slice(0, 8)}</td>
                    <td>
                      {/* Same inline-flex + space pattern as MonitorReport
                          (issue #1895): status and dry badges must not
                          concatenate in text or accessible name. */}
                      <span style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }}>
                        <span className={`status-badge ${r.status}`}>{r.status}</span>
                        {r.dry_run && (
                          <>
                            {' '}
                            <span className="status-badge skipped">{t('monitor.dry')}</span>
                          </>
                        )}
                      </span>
                    </td>
                    <td>{r.started_at ? new Date(r.started_at).toLocaleString(getLocale(lang)) : '-'}</td>
                    <td><Link to={`/runs/${r.id}`} className="view-link">{t('dashboard.view')}</Link></td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </div>

      {/* Compact system strip — data kept, prominence reduced */}
      <div className="stat-grid" style={{ marginTop: '1rem', gridTemplateColumns: 'repeat(auto-fit, minmax(120px, 1fr))' }}>
        <StatCard value={health?.version || '-'} label={t('dashboard.version')} />
        <StatCard value={runTotal ?? runs.length} label={t('dashboard.totalRuns')} />
        <StatCard value={activeRuns} label={t('dashboard.active')} valueStyle={{ color: activeRuns > 0 ? 'var(--color-warning)' : 'var(--color-success)' }} />
        <StatCard value={sys ? `${sys.os}/${sys.arch}` : '-'} label={t('dashboard.platform')} />
        {metrics && metrics.host.total_memory_mb > 0 && (
          <StatCard
            value={`${Math.round((metrics.host.used_memory_mb / metrics.host.total_memory_mb) * 100)}%`}
            label={t('dashboard.memory')}
          />
        )}
      </div>

      {/* Quick access to the AI chat stays one click away */}
      <div style={{ marginTop: '1rem', fontSize: '0.8rem', color: 'var(--color-text-tertiary)', display: 'flex', gap: '1rem', flexWrap: 'wrap', alignItems: 'center' }}>
        <span><Bot size={13} style={{ verticalAlign: '-2px' }} /> {t('dashboard.ai')} — <Link to="/chat" style={{ color: 'var(--color-primary)' }}>{t('dashboard.openAiChat')}</Link></span>
        <span><Database size={13} style={{ verticalAlign: '-2px' }} /> <Link to="/settings" style={{ color: 'var(--color-primary)' }}>{t('settings.refs.title')}</Link></span>
      </div>
    </div>
  );
}
