import { useCallback, useEffect, useRef, useState } from 'react';
import { api, describeApiError } from '../api/client';
import type { AiConfig, AiConfigEffective, HealthResponse, QuotaInfo, ReferenceStatus } from '../api/types';
import { ChevronDown, FlaskConical, Cpu, HardDrive, Database, Shield } from 'lucide-react';
import StatCard from '../components/StatCard';
import { useI18n, getLocale } from '../context/I18n';
import { ENV_BACKENDS } from '../utils/environmentBackends';

interface QuotaFormState {
  max_concurrent_runs: number;
  max_total_threads: number;
  max_total_memory_mb: number;
  max_runs_per_day: number;
}

const DEFAULT_QUOTA: QuotaFormState = {
  max_concurrent_runs: 10,
  max_total_threads: 64,
  max_total_memory_mb: 262144,
  max_runs_per_day: 100,
};

// Values the provider <select> can render; a loaded provider outside this
// set would leave the control blank for the caller.
const PROVIDER_OPTIONS = [
  { value: 'openai', labelKey: 'settings.ai.providerOption.openai' },
  { value: 'openai-responses', labelKey: 'settings.ai.providerOption.openaiResponses' },
  { value: 'deepseek', labelKey: 'settings.ai.providerOption.deepseek' },
  { value: 'claude', labelKey: 'settings.ai.providerOption.claude' },
  { value: 'ollama', labelKey: 'settings.ai.providerOption.ollama' },
  { value: 'disabled', labelKey: 'settings.ai.providerOption.disabled' },
] as const;

/** Map a provider name onto a `<select>` value; '' when it is not one. */
function selectableProviderKind(value: string | null | undefined): string {
  const normalized = value?.trim().toLowerCase() ?? '';
  if (normalized === 'open-ai') return 'openai';
  return PROVIDER_OPTIONS.some((option) => option.value === normalized) ? normalized : '';
}

// Module-level components — defined outside the render function so React
// preserves their identity across re-renders (prevents input focus loss).
// Collapsible (#907 P3-16): every section starts open; the toggle is
// title-row-wide. Form state lives in the parent component, so collapsing
// (which unmounts children) never loses draft input.
function Section({ title, icon, children }: { title: string; icon: React.ReactNode; children: React.ReactNode }) {
  const [open, setOpen] = useState(true);
  return (
    <div className="dash-card" style={{ marginBottom: '1rem' }}>
      <h3
        className="dash-card-title"
        onClick={() => setOpen(o => !o)}
        role="button"
        tabIndex={0}
        aria-expanded={open}
        onKeyDown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); setOpen(o => !o); } }}
        style={{ display: 'flex', alignItems: 'center', gap: '8px', cursor: 'pointer', userSelect: 'none' }}
      >
        <ChevronDown size={14} style={{ transition: 'transform 0.15s', transform: open ? 'none' : 'rotate(-90deg)', flexShrink: 0 }} />
        {icon} {title}
      </h3>
      {open && children}
    </div>
  );
}

function SettingLabel({ text, htmlFor }: { text: string; htmlFor?: string }) {
  return <label htmlFor={htmlFor} style={{ fontSize: '0.8rem', fontWeight: 500, color: 'var(--color-text-secondary)', display: 'block', marginBottom: '4px' }}>{text}</label>;
}

function SettingInput(props: React.InputHTMLAttributes<HTMLInputElement>) {
  return <input {...props} className="search-input" style={{ width: '100%', ...(props.style as object) }} />;
}

export default function Settings() {
  const { lang, t } = useI18n();
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [aiConfig, setAiConfig] = useState<AiConfig | null>(null);
  // The resolved chain (user → server → env), which is what actually runs.
  // The stored snapshot can legitimately lack the model (env-only setups),
  // so the status panel reads this first (issue #1040 B7).
  const [effectiveAiConfig, setEffectiveAiConfig] = useState<AiConfigEffective | null>(null);
  const [quota, setQuota] = useState<QuotaInfo | null>(null);
  const [quotaForm, setQuotaForm] = useState<QuotaFormState>(DEFAULT_QUOTA);
  const [quotaSaving, setQuotaSaving] = useState(false);
  const [provider, setProvider] = useState('openai');
  const [apiKey, setApiKey] = useState('');
  const [apiUrl, setApiUrl] = useState('');
  const [model, setModel] = useState('');
  const [testResult, setTestResult] = useState<{ ok: boolean; text: string } | null>(null);
  const [testing, setTesting] = useState(false);
  const [saving, setSaving] = useState(false);
  const [refs, setRefs] = useState<ReferenceStatus | null>(null);
  const [notice, setNotice] = useState<{ text: string; error?: boolean } | null>(null);
  const [savingAdvanced, setSavingAdvanced] = useState(false);
  const [adv, setAdv] = useState({ search_enabled: true, monitor_enabled: true, auto_retry_enabled: false, max_correction_rounds: 3 });
  const [webhook, setWebhook] = useState<{ enabled: boolean; url: string; secret_set: boolean; events: string[]; signature_scheme: string }>({ enabled: false, url: '', secret_set: false, events: [], signature_scheme: 'hmac-sha256' });
  const [webhookSecret, setWebhookSecret] = useState('');
  const [apiKeys, setApiKeys] = useState<Array<{ id: string; name: string; created_at: string; last_used_at: string | null }>>([]);
  const [newKeyName, setNewKeyName] = useState('');
  const [loadErrors, setLoadErrors] = useState<string[]>([]);
  // Role-aware Settings (Task 7b I1/M8): the primary Save writes the shared
  // server tier for an admin (personal mode's local operator is the admin)
  // and the caller's own user tier otherwise; admin-only sections (webhook)
  // are not fetched for roles the route would reject.
  const [isAdmin, setIsAdmin] = useState(false);
  // Until the role is known, Save must not guess a tier (review Minor 4).
  const [roleResolved, setRoleResolved] = useState(false);

  const loadApiKeys = async () => {
    try { setApiKeys(await api.listApiKeys()); } catch { setApiKeys([]); }
  };
  const licenseInputRef = useRef<HTMLInputElement>(null);


  useEffect(() => {
    // Load failures must not read as "loaded, and these are the values"
    // (M-5): the operator cannot otherwise tell "no webhook configured"
    // from "the webhook endpoint 500'd". Collect every failure and
    // surface the list once all loaders settle — the same treatment the
    // quota loader already gets via setNotice.
    let cancelled = false;
    const failures: string[] = [];
    const loadFailed = (key: string) => (err: unknown) => { failures.push(describeApiError(err, t(key))); };
    const load = async () => {
      // Identity and mode first: they decide whether the admin-only webhook
      // loader runs and which durable tier Save writes (I1/M8).
      const [healthResult, meResult] = await Promise.allSettled([api.health(), api.authMe()]);
      let admin = false;
      if (healthResult.status === 'fulfilled') {
        if (!cancelled) setHealth(healthResult.value);
        // Personal mode is loopback single-user; its operator is the admin.
        admin = healthResult.value.mode === 'personal';
      } else {
        failures.push(describeApiError(healthResult.reason, t('settings.loadFailed.health')));
      }
      if (meResult.status === 'fulfilled') {
        admin = admin || meResult.value.role === 'admin';
      }
      if (!cancelled) {
        setIsAdmin(admin);
        setRoleResolved(true);
      }

      // GET /api/ai/config masks provider metadata for team non-admins
      // (provider "", url/model null); GET /api/ai/config/user still answers
      // the caller's own row (or the shared provider name in the no-row
      // mirror). Combine both so the provider select can never load blank
      // and a masked url/model falls back to the user's stored values.
      const loadAiSettings = async () => {
        const [sharedResult, userResult] = await Promise.allSettled([api.aiConfig(), api.aiConfigUser()]);
        if (sharedResult.status === 'rejected') {
          failures.push(describeApiError(sharedResult.reason, t('settings.loadFailed.aiConfig')));
        }
        if (userResult.status === 'rejected') {
          failures.push(describeApiError(userResult.reason, t('settings.loadFailed.aiConfigUser')));
        }
        if (cancelled) return;
        const shared = sharedResult.status === 'fulfilled' ? sharedResult.value : null;
        const userConfig = userResult.status === 'fulfilled' ? userResult.value.user_config : null;
        if (shared) setAiConfig(shared);
        const loadedProvider = selectableProviderKind(shared?.provider)
          || selectableProviderKind(userConfig?.provider);
        if (loadedProvider) setProvider(loadedProvider);
        const loadedUrl = shared?.api_url?.trim() || userConfig?.api_url?.trim() || '';
        if (loadedUrl) setApiUrl(loadedUrl);
        const loadedModel = shared?.model?.trim() || userConfig?.model?.trim() || '';
        if (loadedModel) setModel(loadedModel);
        if (userConfig) setAdv({
          search_enabled: userConfig.search_enabled ?? true,
          monitor_enabled: userConfig.monitor_enabled ?? true,
          auto_retry_enabled: userConfig.auto_retry_enabled ?? false,
          max_correction_rounds: userConfig.max_correction_rounds ?? 3,
        });
      };

      const tasks: Array<Promise<unknown>> = [
        loadAiSettings(),
        api.aiConfigEffective().then(setEffectiveAiConfig).catch(loadFailed('settings.loadFailed.aiConfigEffective')),
        api.quota().then((q) => { setQuota(q); setQuotaForm(q.limits); }).catch(() => setNotice({ text: t('settings.quota.loadFailed'), error: true })),
        api.referenceStatus().then(setRefs).catch(loadFailed('settings.loadFailed.references')),
        api.listApiKeys().then(setApiKeys).catch(() => setApiKeys([])),
      ];
      // The webhook read is admin-only outside personal mode; requesting it
      // as a regular user only produced a misleading "admin role required"
      // banner on a page that is theirs (audit M8).
      if (admin) {
        tasks.push(api.webhookConfig().then(setWebhook).catch(loadFailed('settings.loadFailed.webhook')));
      }
      await Promise.allSettled(tasks);
      if (!cancelled) setLoadErrors(failures);
    };
    void load();
    return () => { cancelled = true; };
  }, [t]);

  // Re-read the stored snapshot and the resolved chain after either save
  // path (issue #1816) so the status panel reflects the saved configuration
  // without a reload. Both reads are best-effort: a failed refresh must not
  // report the save itself as failed.
  const refreshAiStatus = useCallback(async (): Promise<AiConfig | null> => {
    let config: AiConfig | null = null;
    try {
      config = await api.aiConfig();
      setAiConfig(config);
    } catch { /* keep the previous status */ }
    try {
      setEffectiveAiConfig(await api.aiConfigEffective());
    } catch { /* keep the previous resolved chain */ }
    return config;
  }, []);

  const handleSave = async () => {
    // The provider select only ever holds a valid kind after load; an empty
    // value would be rejected by the server as 400 INVALID_AI_PROVIDER.
    if (!provider || saving) return;
    setSaving(true); setTestResult(null);
    try {
      // Role/state-aware durable save (Task 7b I1):
      //  - admin (personal mode included): PUT /api/ai/config/server — the
      //    shared tier restored on restart, applied to the runtime by the
      //    server itself unless the provider is pinned disabled — AND the
      //    acting user's row, because provider_for() prefers a private row
      //    (the historical Settings row, or an admin's advanced-options row)
      //    for that caller's requests (review C1);
      //  - non-admin: PUT /api/ai/config/user — their own per-call provider,
      //    skipping the admin-only runtime POST that used to abort the save;
      //  - under OXO_FLOW_AI_PROVIDER=disabled both PUTs persist and report
      //    applied_to_runtime:false, which the UI surfaces instead of
      //    treating the pin as a failed save.
      const payload = {
        provider,
        api_key: apiKey || undefined,
        api_url: apiUrl || undefined,
        model: model || undefined,
        search_enabled: adv.search_enabled,
        monitor_enabled: adv.monitor_enabled,
        auto_retry_enabled: adv.auto_retry_enabled,
        max_correction_rounds: adv.max_correction_rounds,
      };
      let saved;
      if (isAdmin) {
        saved = await api.aiUpdateConfigServer(payload);
        // Keep the private row in sync with the shared tier so this admin's
        // (or personal mode's "default") per-call resolution and the startup
        // restore use the value the operator just saved.
        await api.aiUpdateConfigUser(payload);
      } else {
        saved = await api.aiUpdateConfigUser(payload);
      }
      const c = await refreshAiStatus();
      // A stored key must not stay in the field (issue #1816): switching the
      // provider afterwards would resend it as a non-blank key for the new
      // vendor, storing one vendor's credential against another vendor.
      setApiKey('');
      if (saved.disabled_by_env) {
        setTestResult({ ok: true, text: t('settings.ai.savePersistedNotApplied').replace('{{provider}}', saved.provider) });
      } else if (isAdmin) {
        setTestResult({ ok: true, text: t('settings.ai.saveSuccess').replace('{{provider}}', c?.provider || saved.provider) });
      } else {
        setTestResult({ ok: true, text: t('settings.ai.saveUserSuccess').replace('{{provider}}', saved.provider) });
      }
    } catch (err: unknown) {
      const msg = describeApiError(err, t('common.unknownError'));
      setTestResult({ ok: false, text: t('settings.ai.saveFailed').replace('{{error}}', msg) });
    } finally {
      setSaving(false);
    }
  };

  const handleSaveAdvanced = async () => {
    if (!provider || savingAdvanced) return;
    setSavingAdvanced(true);
    setTestResult(null);
    setNotice(null);
    try {
      // PUT /api/ai/config/user replaces the whole row: sending only the
      // toggles reset provider to "disabled" and blanked the stored config.
      // Carry the current provider/model/url over; the api_key is sent only
      // when the user typed a new one (the API never returns the stored key).
      await api.aiUpdateConfigUser({
        provider,
        model: model || undefined,
        api_url: apiUrl || undefined,
        ...(apiKey ? { api_key: apiKey } : {}),
        search_enabled: adv.search_enabled,
        monitor_enabled: adv.monitor_enabled,
        auto_retry_enabled: adv.auto_retry_enabled,
        max_correction_rounds: adv.max_correction_rounds,
      });
      setApiKey('');
      // The status panel reads the stored snapshot + resolved chain; refresh
      // both so an advanced save is visible without a page reload (#1816).
      await refreshAiStatus();
      setNotice({ text: t('settings.ai.saveAdvancedSuccess') });
    } catch (err: unknown) {
      // Surface the structured server error in the same result bar the
      // primary Save uses instead of a generic one-line notice.
      setTestResult({ ok: false, text: describeApiError(err, t('settings.ai.advancedSaveFailed')) });
    } finally {
      setSavingAdvanced(false);
    }
  };

  const handleTest = async () => {
    // One probe at a time: double-clicks and impatient re-clicks used to
    // fire concurrent paid provider calls (issue #1040 B3). The server also
    // single-flights them; this stops the storm at the source.
    if (testing) return;
    setTesting(true);
    setTestResult({ ok: false, text: t('settings.ai.testing') });
    try {
      const r = await api.aiTest();
      setTestResult(r.success
        ? { ok: true, text: t('settings.ai.testSuccess').replace('{{message}}', r.message) }
        : { ok: false, text: t('settings.ai.testFailed').replace('{{error}}', r.message) });
    } catch (err: unknown) {
      const msg = describeApiError(err, t('common.unknownError'));
      setTestResult({ ok: false, text: t('settings.ai.testFailed').replace('{{error}}', msg) });
    } finally {
      setTesting(false);
    }
  };

  const handleSaveQuota = async () => {
    setQuotaSaving(true);
    try {
      await api.updateQuota(quotaForm);
      const q = await api.quota();
      setQuota(q);
      setQuotaForm(q.limits);
      setNotice({ text: t('settings.quota.saved') });
    } catch (err: unknown) {
      const msg = describeApiError(err, t('common.unknownError'));
      setNotice({ text: t('settings.quota.saveFailed').replace('{{error}}', msg), error: true });
    } finally {
      setQuotaSaving(false);
    }
  };

  const formatMemory = (mb: number) => {
    if (mb >= 1024 * 1024) return `${(mb / 1024 / 1024).toFixed(1)} TB`;
    if (mb >= 1024) return `${(mb / 1024).toFixed(0)} GB`;
    return `${mb} MB`;
  };

  // Current Status shows what actually runs: the effective (resolved) chain,
  // falling back to the stored snapshot only when that call failed. "default"
  // appears only when neither tier reports a value (issue #1040 B7 — an
  // ANTHROPIC_MODEL override used to render as "Model: default").
  const statusConfig = effectiveAiConfig?.effective ?? aiConfig;

  return (
    <div className="page">
      <h1 className="page-title">{t('settings.title')}</h1>
      {notice && (
        <div className={`result-bar ${notice.error ? 'error' : 'success'}`} role={notice.error ? 'alert' : 'status'}>
          <span style={{ whiteSpace: 'pre-line', flex: 1 }}>{notice.text}</span>
          <button type="button" className="result-bar-dismiss" onClick={() => setNotice(null)}>{t('common.dismiss')}</button>
        </div>
      )}
      {loadErrors.length > 0 && (
        <div className="result-bar error" role="alert">
          <span style={{ whiteSpace: 'pre-line', flex: 1 }}>{loadErrors.join(' · ')}</span>
          <button type="button" className="result-bar-dismiss" onClick={() => setLoadErrors([])}>{t('common.dismiss')}</button>
        </div>
      )}
      <p className="page-subtitle">{t('settings.subtitle')}</p>

      {/* ── AI Provider ── */}
      <Section title={t('settings.ai.title')} icon={<Cpu size={16} color="var(--color-primary)" />}>
        <div className="settings-grid">
          <div>
            <div className="settings-note">
              {t('settings.ai.priority')}: <strong>{t('settings.ai.priorityNote')}</strong>
            </div>
            <div className="settings-form">
              <div>
                <SettingLabel text={t('settings.ai.provider')} htmlFor="settings-ai-provider" />
                <select id="settings-ai-provider" value={provider} onChange={(e) => { setProvider(e.target.value); setApiKey(''); }}
                  className="search-input" style={{ width: '100%' }}>
                  {PROVIDER_OPTIONS.map((option) => (
                    <option key={option.value} value={option.value}>{t(option.labelKey)}</option>
                  ))}
                </select>
              </div>
              <div><SettingLabel text={t('settings.ai.key')} htmlFor="settings-ai-key" /><SettingInput id="settings-ai-key" type="password" value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder="sk-..." /></div>
              <div><SettingLabel text={t('settings.ai.model')} htmlFor="settings-ai-model" /><SettingInput id="settings-ai-model" type="text" value={model} onChange={(e) => setModel(e.target.value)} placeholder="deepseek-v4-pro" /></div>
              <div><SettingLabel text={t('settings.ai.url')} htmlFor="settings-ai-url" /><SettingInput id="settings-ai-url" type="text" value={apiUrl} onChange={(e) => setApiUrl(e.target.value)} placeholder={provider === 'openai-responses' ? 'https://api.openai.com/v1/responses' : 'https://api.deepseek.com/v1/chat/completions'} /></div>
              <div className="row">
                <button onClick={handleSave} disabled={saving || !roleResolved || !provider} aria-busy={saving} className="btn-run">{saving ? t('settings.ai.saving') : t('settings.ai.save')}</button>
                {/* POST /api/ai/test is admin-only outside personal mode
                    (review Minor 6): a regular user saw an "Admin role
                    required" error on the page this change role-adapted. */}
                {isAdmin && <button onClick={handleTest} className="action-btn" disabled={testing}>{t('settings.ai.test')}</button>}
              </div>
              {testResult && <div className={`result-bar ${testResult.ok ? 'success' : 'error'}`} style={{ marginTop: 0 }}>{testResult.text}</div>}
            </div>
          </div>
          <div className="settings-side">
            <div style={{ fontWeight: 600, marginBottom: '0.5rem' }}>{t('settings.ai.status')}</div>
            <div>{t('settings.ai.providerLabel')}: <strong>{statusConfig?.provider || t('settings.ai.statusUnknown')}</strong></div>
            <div>{t('settings.ai.modelLabel')}: <strong>{statusConfig?.model || t('settings.ai.statusDefault')}</strong></div>
            <div>{t('settings.ai.urlLabel')}: <code style={{ fontSize: '0.7rem', overflowWrap: 'anywhere' }}>{statusConfig?.api_url || t('settings.ai.statusDefault')}</code></div>
            <div style={{ marginTop: '4px' }}>{t('settings.license.status')}: <span className={`status-badge ${statusConfig?.is_configured ? 'success' : 'failed'}`}>{statusConfig?.is_configured ? t('settings.ai.configured') : t('settings.ai.notConfigured')}</span></div>
            <div className="settings-note" style={{ marginTop: '1rem', marginBottom: 0 }}>
              <div style={{ fontWeight: 600, marginBottom: '4px' }}>{t('settings.ai.advanced')}</div>
              {/* issue #82 P1-4: these controls were display-only; now they
                  read and persist the per-user AI config. */}
              <label className="check-label">
                <input type="checkbox" checked={adv.search_enabled} onChange={(e) => setAdv({ ...adv, search_enabled: e.target.checked })} /> {t('settings.ai.search')}
              </label>
              <label className="check-label">
                <input type="checkbox" checked={adv.monitor_enabled} onChange={(e) => setAdv({ ...adv, monitor_enabled: e.target.checked })} /> {t('settings.ai.monitor')}
              </label>
              <label className="check-label">
                <input type="checkbox" checked={adv.auto_retry_enabled} onChange={(e) => setAdv({ ...adv, auto_retry_enabled: e.target.checked })} /> {t('settings.ai.autoRetry')}
              </label>
              <div style={{ marginTop: '6px' }}>
                <SettingLabel text={t('settings.ai.maxRounds')} htmlFor="settings-ai-max-rounds" />
                <select id="settings-ai-max-rounds" value={adv.max_correction_rounds} onChange={(e) => setAdv({ ...adv, max_correction_rounds: Number(e.target.value) })}
                  className="search-input">
                  {[1,2,3,4,5].map(n => <option key={n} value={n}>{n}</option>)}
                </select>
              </div>
              <div style={{ marginTop: '8px' }}>
                <button className="btn-sm" disabled={!provider || savingAdvanced} aria-busy={savingAdvanced} onClick={() => { void handleSaveAdvanced(); }}>
                  {t('settings.ai.saveAdvanced')}
                </button>
              </div>
            </div>
          </div>
        </div>
      </Section>

      {/* ── References ── */}
      <Section title={t('settings.refs.title')} icon={<Database size={16} color="var(--color-primary)" />}>
        <div style={{ fontSize: '0.85rem' }}>
          <div className="settings-note">
            {t('settings.refs.basePath')}: <code>/data/references</code>
          </div>
          <div style={{ display: 'grid', gap: '2px' }}>
            {refs?.installed?.map((ref, idx) => {
              // Badge derives from the row's own found/missing data — a
              // partial build must not inherit the "Complete" badge (#907
              // P1-4: the badge used to be hard-coded success). `installed`
              // entries always have non-empty `found` (the backend gates on
              // it), so "Partial" is the only non-complete state here.
              const missingCount = ref.missing_components?.length ?? 0;
              const badge = missingCount === 0
                ? { cls: 'status-badge success', key: 'settings.refs.complete' }
                : { cls: 'status-badge warning', key: 'settings.refs.partial' };
              return (
                <div key={idx} className="ref-row">
                  <div>
                    <strong>{ref.genome}</strong>
                    <span className="muted" style={{ marginLeft: '8px' }}>{ref.components?.join(', ')}</span>
                  </div>
                  <div className="row">
                    <span className={badge.cls}>{t(badge.key)}</span>
                  </div>
                </div>
              );
            })}
            {refs?.missing_genomes?.map((genomeName: string, idx: number) => (
              <div key={`missing-${idx}`} className="ref-row">
                <div>
                  <strong>{genomeName}</strong>
                </div>
                <div className="row">
                  <span className="status-badge warning">{t('settings.refs.missing')}</span>
                </div>
              </div>
            ))}
            {!refs && <div style={{ color: 'var(--color-text-secondary)' }}>{t('settings.refs.loading')}</div>}
          </div>
          {refs && refs.download_commands.length > 0 && (
            <div className="settings-note" style={{ marginTop: '0.5rem' }}>
              {t('settings.refs.stagingHint')}
            </div>
          )}
        </div>
      </Section>

      {/* ── Environments ── */}
      <Section title={t('settings.env.title')} icon={<FlaskConical size={16} color="var(--color-primary)" />}>
        <div style={{ fontSize: '0.85rem' }}>
          <div style={{ marginBottom: '0.5rem' }}>
            {t('settings.env.default')}: <strong>{t('settings.env.defaultValue')}</strong>
          </div>
          <div style={{ display: 'grid', gap: '6px' }}>
            {/* Backend availability is not reported by any API endpoint, so
                the rows list the supported backends without a fabricated
                per-backend status. */}
            {ENV_BACKENDS.map(envName => (
              <div key={envName} className="ref-row">
                <div>
                  <strong>{envName}</strong>
                </div>
              </div>
            ))}
          </div>
        </div>
      </Section>

      {/* ── Quota (Team) ── */}
      <Section title={t('settings.quota.title')} icon={<HardDrive size={16} color="var(--color-primary)" />}>
        <div style={{ fontSize: '0.85rem' }}>
          {quota?.enabled ? (
            <>
              <div className="stat-grid" style={{ marginBottom: '1rem' }}>
                <StatCard value={quota.usage.active_runs} label={t('settings.quota.activeRuns')} />
                <StatCard value={quota.usage.used_threads} label={t('settings.quota.usedThreads')} />
                <StatCard value={formatMemory(quota.usage.used_memory_mb)} label={t('settings.quota.usedMemory')} />
                <StatCard value={quota.usage.runs_today} label={t('settings.quota.runsToday')} />
              </div>
              <div style={{ color: 'var(--color-text-secondary)', fontWeight: 600, marginBottom: '0.5rem' }}>{t('settings.quota.usage')}</div>
              {isAdmin ? (
              <>
              <div className="settings-form" style={{ gridTemplateColumns: 'repeat(auto-fit, minmax(180px, 1fr))' }}>
                <div>
                  <SettingLabel text={t('settings.quota.maxConcurrent')} htmlFor="settings-quota-max-concurrent" />
                  <SettingInput id="settings-quota-max-concurrent" type="number" min={1} value={quotaForm.max_concurrent_runs}
                    onChange={(e) => setQuotaForm({ ...quotaForm, max_concurrent_runs: Math.max(1, Number(e.target.value)) })} />
                </div>
                <div>
                  <SettingLabel text={t('settings.quota.maxThreads')} htmlFor="settings-quota-max-threads" />
                  <SettingInput id="settings-quota-max-threads" type="number" min={1} value={quotaForm.max_total_threads}
                    onChange={(e) => setQuotaForm({ ...quotaForm, max_total_threads: Math.max(1, Number(e.target.value)) })} />
                </div>
                <div>
                  <SettingLabel text={t('settings.quota.maxMemory')} htmlFor="settings-quota-max-memory" />
                  <SettingInput id="settings-quota-max-memory" type="number" min={1} value={quotaForm.max_total_memory_mb}
                    onChange={(e) => setQuotaForm({ ...quotaForm, max_total_memory_mb: Math.max(1, Number(e.target.value)) })} />
                </div>
                <div>
                  <SettingLabel text={t('settings.quota.maxDaily')} htmlFor="settings-quota-max-daily" />
                  <SettingInput id="settings-quota-max-daily" type="number" min={1} value={quotaForm.max_runs_per_day}
                    onChange={(e) => setQuotaForm({ ...quotaForm, max_runs_per_day: Math.max(1, Number(e.target.value)) })} />
                </div>
              </div>
              <div style={{ marginTop: '0.75rem', display: 'flex', gap: '8px', alignItems: 'center' }}>
                <button className="btn-run" onClick={handleSaveQuota} disabled={quotaSaving}>
                  {quotaSaving ? t('settings.ai.saving') : t('settings.quota.save')}
                </button>
                <span style={{ fontSize: '0.75rem', color: 'var(--color-text-tertiary)' }}>{t('settings.quota.adminOnly')}</span>
              </div>
              </>
              ) : (
              <span style={{ color: 'var(--color-text-secondary)' }}>{t('settings.quota.adminOnly')}</span>
              )}
            </>
          ) : (
            <span style={{ color: 'var(--color-text-secondary)' }}>{t('settings.quota.disabled')}</span>
          )}
        </div>
      </Section>

      {/* ── API Keys (issue #82 P1-13) ── */}
      <Section title={t('settings.keys.title')} icon={<Shield size={16} color="var(--color-primary)" />}>
        <div style={{ fontSize: '0.85rem' }}>
          <p style={{ color: 'var(--color-text-secondary)', marginBottom: '0.5rem' }}>
            {t('settings.keys.hint')}
          </p>
          {apiKeys.length === 0 ? (
            <div style={{ color: 'var(--color-text-tertiary)' }}>{t('settings.keys.none')}</div>
          ) : (
            <table className="run-table">
              <thead><tr><th>{t('settings.keys.name')}</th><th>{t('settings.keys.createdAt')}</th><th>{t('settings.keys.lastUsed')}</th><th></th></tr></thead>
              <tbody>
                {apiKeys.map((k) => (
                  <tr key={k.id}>
                    <td>{k.name}</td>
                    <td>{new Date(k.created_at).toLocaleString(getLocale(lang))}</td>
                    <td>{k.last_used_at ? new Date(k.last_used_at).toLocaleString(getLocale(lang)) : t('settings.keys.never')}</td>
                    <td>
                      <button className="btn-sm btn-error" onClick={() => {
                        if (!window.confirm(t('settings.keys.revokeConfirm').replace('{{name}}', k.name))) return;
                        api.revokeApiKey(k.id).then(() => loadApiKeys()).catch(() => setNotice({ text: t('settings.keys.revokeFailed'), error: true }));
                      }}>{t('settings.keys.revoke')}</button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <div style={{ marginTop: '0.75rem', display: 'flex', gap: '8px' }}>
            <label htmlFor="settings-keys-name" className="visually-hidden">{t('settings.keys.name')}</label>
            <input id="settings-keys-name" className="search-input" placeholder={t('settings.keys.name')} value={newKeyName}
              onChange={(e) => setNewKeyName(e.target.value)} style={{ flex: 1, maxWidth: 240 }} />
            <button className="btn-sm" onClick={async () => {
              const name = newKeyName.trim() || 'unnamed';
              try {
                const created = await api.createApiKey(name);
                setNewKeyName('');
                setNotice({ text: t('settings.keys.created').replace('{{key}}', created.key) });
                await loadApiKeys();
              } catch { setNotice({ text: t('settings.keys.createFailed'), error: true }); }
            }}>{t('settings.keys.create')}</button>
          </div>
        </div>
      </Section>

      {/* ── Webhooks (issue #82 P1-12; admin-only, so hidden otherwise) ── */}
      {isAdmin && (
      <Section title={t('settings.webhook.title')} icon={<Shield size={16} color="var(--color-primary)" />}>
        <div style={{ fontSize: '0.85rem' }}>
          <p style={{ color: 'var(--color-text-secondary)', marginBottom: '0.5rem' }}>
            {t('settings.webhook.hint')}
          </p>
          <SettingLabel text={t('settings.webhook.url')} htmlFor="settings-webhook-url" />
          <SettingInput id="settings-webhook-url" placeholder="https://example.com/oxo-webhook" value={webhook.url}
            onChange={(e) => setWebhook({ ...webhook, url: e.target.value })} />
          <div style={{ marginTop: '0.5rem' }}>
            <SettingLabel text={t('settings.webhook.scheme')} htmlFor="settings-webhook-scheme" />
            <select id="settings-webhook-scheme" value={webhook.signature_scheme}
              onChange={(e) => setWebhook({ ...webhook, signature_scheme: e.target.value })}
              className="search-input" style={{ width: '100%' }}>
              <option value="hmac-sha256">{t('settings.webhook.schemeHmac')}</option>
              <option value="sha256-keyed">{t('settings.webhook.schemeLegacy')}</option>
            </select>
          </div>
          <div style={{ marginTop: '0.5rem' }}>
            <SettingLabel text={webhook.secret_set ? t('settings.webhook.secretSet') : t('settings.webhook.secret')} htmlFor="settings-webhook-secret" />
            <SettingInput id="settings-webhook-secret" type="password" placeholder={webhook.secret_set ? '••••••••' : 'secret'} value={webhookSecret}
              onChange={(e) => setWebhookSecret(e.target.value)} />
          </div>
          <label className="check-label" style={{ marginTop: '0.5rem' }}>
            <input type="checkbox" checked={webhook.enabled} onChange={(e) => setWebhook({ ...webhook, enabled: e.target.checked })} />
            {t('settings.webhook.enabled')}
          </label>
          <div style={{ marginTop: '0.75rem', display: 'flex', gap: '8px' }}>
            <button className="btn-sm" onClick={() => {
              api.webhookUpdate({
                enabled: webhook.enabled,
                url: webhook.url,
                secret: webhookSecret || undefined,
                signature_scheme: webhook.signature_scheme,
              })
                .then(() => { setWebhookSecret(''); api.webhookConfig().then(setWebhook); setNotice({ text: t('settings.webhook.saved') }); })
                .catch(() => setNotice({ text: t('settings.webhook.saveFailed'), error: true }));
            }}>{t('settings.webhook.save')}</button>
          </div>
        </div>
      </Section>
      )}

      {/* ── License ── */}
      <Section title={t('settings.license.title')} icon={<Shield size={16} color="var(--color-primary)" />}>
        <div style={{ fontSize: '0.85rem' }}>
          <div>{t('settings.license.type')}: <strong>{health?.license?.license_type || t('layout.academicLicense')}</strong></div>
          <div>
            {t('settings.license.status')}:{' '}
            {/* The badge was hardcoded "valid"; render what /api/health
                actually reports (nothing until it loads). */}
            {health ? (
              <span className={`status-badge ${health.license.valid ? 'success' : 'failed'}`}>
                {health.license.valid ? t('settings.license.valid') : t('settings.license.invalid')}
              </span>
            ) : null}
          </div>
          <div style={{ marginTop: '4px' }}>{t('settings.license.contact')}: <strong>{health?.license?.contact || t('settings.license.defaultContact')}</strong></div>
          <div style={{ marginTop: '4px', color: 'var(--color-text-secondary)' }}>{health?.license?.message || t('settings.license.defaultMessage')}</div>
          <div style={{ marginTop: '0.75rem', display: 'flex', gap: '8px', alignItems: 'center' }}>
            <button className="btn-sm" onClick={() => licenseInputRef.current?.click()}>{t('settings.license.upload')}</button>
            <input ref={licenseInputRef} type="file" accept=".key,.lic,.txt"
              style={{ display: 'none' }}
              onChange={(e) => {
                const file = e.target.files?.[0];
                if (!file) return;
                file.text().then((text) => api.uploadLicense(text))
                  .then(() => setNotice({ text: t('settings.license.submitted') }))
                  .catch(() => setNotice({ text: t('settings.license.uploadFailed'), error: true }));
              }} />
          </div>
        </div>
      </Section>
    </div>
  );
}
