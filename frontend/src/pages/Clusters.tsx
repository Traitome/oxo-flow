import { useEffect, useState } from 'react';
import { Trash2, Server, Activity } from 'lucide-react';
import { api, describeApiError } from '../api/client';
import type { ClusterInfo } from '../api/types';
import { useI18n } from '../context/I18n';

// Defensive sanitizer for probe errors: if the backend leaks a hostname or
// IP address in an error message, replace it with a generic token before
// displaying it in the UI.
const HOST_OR_IP_RE = /\b(?:\d{1,3}\.){3}\d{1,3}\b|(?:[a-zA-Z0-9-]+\.)+[a-zA-Z]{2,}\b/g;
function sanitizeClusterError(text: string): string {
  return text.replace(HOST_OR_IP_RE, '[redacted]');
}

// Cluster connections (SSH endpoints) — the "app anywhere, cluster
// elsewhere" configuration surface: define remote servers/clusters,
// probe them over SSH (connectivity + scheduler detection), and remove
// them. Definitions can also be seeded from the platform config file
// (oxo-flow.web.toml [[clusters]]), imported idempotently at startup.
export default function Clusters() {
  const { t } = useI18n();
  // Role-aware cluster management (#1756): mirrors Settings.tsx — the
  // personal-mode operator and a team admin may manage connections; a team
  // user only reads the list (GET /api/clusters is intentionally open). The
  // resolved flag keeps admin-only controls from flashing before the role is
  // known.
  const [isAdmin, setIsAdmin] = useState(false);
  const [roleResolved, setRoleResolved] = useState(false);
  const [clusters, setClusters] = useState<ClusterInfo[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [probeResults, setProbeResults] = useState<Record<string, { ok: boolean; text: string }>>({});
  // Per-cluster probe in flight (issue #1829): keeps the Probe button (now
  // always rendered for admins so a probe can be repeated) disabled while
  // its request runs and guards against double clicks.
  const [probing, setProbing] = useState<Record<string, boolean>>({});
  const [saving, setSaving] = useState(false);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [form, setForm] = useState({
    id: '', name: '', ssh_host: '', ssh_port: '22', ssh_user: '',
    ssh_key: '', scheduler: 'auto', remote_dir: '',
  });

  const reload = () => {
    api
      .listClusters()
      .then((list) => {
        // A reload invalidates every probe result: a cluster may have been
        // edited or removed since the probe ran (issue #1829).
        setProbeResults({});
        setClusters(list);
      })
      .catch((e: unknown) => setError(describeApiError(e, t('clusters.loadFailed'))));
  };
  useEffect(reload, [t]);

  useEffect(() => {
    let cancelled = false;
    const resolveRole = async () => {
      const [healthResult, meResult] = await Promise.allSettled([api.health(), api.authMe()]);
      if (cancelled) return;
      const personalMode = healthResult.status === 'fulfilled' && healthResult.value.mode === 'personal';
      const teamAdmin = meResult.status === 'fulfilled' && meResult.value.role === 'admin';
      setIsAdmin(personalMode || teamAdmin);
      setRoleResolved(true);
    };
    void resolveRole();
    return () => { cancelled = true; };
  }, []);

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (saving) return;
    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      const savedId = form.id.trim();
      await api.upsertCluster({
        id: savedId,
        name: form.name.trim(),
        ssh_host: form.ssh_host.trim(),
        ssh_port: Number(form.ssh_port) || 22,
        ssh_user: form.ssh_user.trim() || undefined,
        ssh_key: form.ssh_key.trim() || undefined,
        scheduler: form.scheduler || 'auto',
        remote_dir: form.remote_dir.trim() || undefined,
        enabled: true,
      });
      // The connection details may have changed (host, user, key): a probe
      // result from before the save describes the old definition.
      setProbeResults((prev) => {
        const next = { ...prev };
        delete next[savedId];
        return next;
      });
      setNotice(t('clusters.saved').replace('{{name}}', form.name.trim()));
      setForm({ ...form, id: '', name: '', ssh_host: '', ssh_user: '', ssh_key: '', remote_dir: '' });
      reload();
    } catch (err: unknown) {
      setError(describeApiError(err, t('clusters.saveFailed')));
    } finally {
      setSaving(false);
    }
  };

  const handleProbe = async (id: string) => {
    if (probing[id]) return;
    setProbing((prev) => ({ ...prev, [id]: true }));
    setProbeResults((prev) => ({ ...prev, [id]: { ok: false, text: t('clusters.probing') } }));
    try {
      const r = await api.probeCluster(id);
      const text = r.ok
        ? t('clusters.probeResult')
            .replace('{{hostname}}', r.hostname ?? '')
            .replace('{{scheduler}}', r.scheduler ?? 'none')
            .replace('{{version}}', r.version ? ` · ${r.version}` : '')
            .replace('{{duration}}', String(r.duration_ms))
        : sanitizeClusterError(t('clusters.probeFailed').replace('{{error}}', r.error ?? t('common.unknownError')));
      setProbeResults((prev) => ({ ...prev, [id]: { ok: r.ok, text } }));
    } catch (err: unknown) {
      setProbeResults((prev) => ({
        ...prev,
        [id]: {
          ok: false,
          text: sanitizeClusterError(
            t('clusters.probeFailed').replace(
              '{{error}}',
              describeApiError(err, t('common.unknownError')),
            ),
          ),
        },
      }));
    } finally {
      setProbing((prev) => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
    }
  };

  const clearProbe = (id: string) => {
    setProbeResults((prev) => {
      const next = { ...prev };
      delete next[id];
      return next;
    });
  };

  const handleDelete = async (id: string, name: string) => {
    if (deletingId) return;
    if (!window.confirm(t('clusters.removeConfirm').replace('{{name}}', name))) return;
    setDeletingId(id);
    try {
      await api.deleteCluster(id);
      setNotice(t('clusters.removed').replace('{{name}}', name));
      setProbeResults((prev) => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
      reload();
    } catch (err: unknown) {
      setError(describeApiError(err, t('clusters.removeFailed')));
    } finally {
      setDeletingId(null);
    }
  };

  const field = (label: string, value: string, onChange: (v: string) => void, placeholder?: string, type = 'text') => (
    <label className="inspector-field" style={{ flex: 1, minWidth: 150 }}>
      <span>{label}</span>
      <input type={type} value={value} placeholder={placeholder} autoComplete="off" onChange={(e) => onChange(e.target.value)} />
    </label>
  );

  return (
    <div className="page">
      <h1 className="page-title">{t('clusters.title')}</h1>
      <p className="page-subtitle">{t('clusters.subtitle')}</p>

      {notice && <div className="tool-palette-hint" role="status">{notice}</div>}
      {error && <div className="tool-palette-hint error" role="alert">{error}</div>}

      {roleResolved && !isAdmin && (
        <p className="page-subtitle" data-testid="clusters-admin-only">{t('clusters.adminOnly')}</p>
      )}

      {roleResolved && isAdmin && (
      <form onSubmit={handleSave} className="login-form" style={{ maxWidth: 860, margin: '0 0 1.5rem' }}>
        <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
          {field(t('clusters.id'), form.id, (v) => setForm({ ...form, id: v }), 'lab-slurm')}
          {field(t('clusters.name'), form.name, (v) => setForm({ ...form, name: v }), 'Lab SLURM cluster')}
          {field(t('clusters.sshHost'), form.ssh_host, (v) => setForm({ ...form, ssh_host: v }), 'login.lab.example.edu')}
          {field(t('clusters.sshPort'), form.ssh_port, (v) => setForm({ ...form, ssh_port: v }), '22')}
          {field(t('clusters.sshUser'), form.ssh_user, (v) => setForm({ ...form, ssh_user: v }), 'bioinf')}
          {field(t('clusters.sshKey'), form.ssh_key, (v) => setForm({ ...form, ssh_key: v }), '~/.ssh/id_ed25519')}
          <label className="inspector-field" style={{ flex: 1, minWidth: 130 }}>
            <span>{t('clusters.scheduler')}</span>
            <select value={form.scheduler} onChange={(e) => setForm({ ...form, scheduler: e.target.value })}>
              {['auto', 'slurm', 'pbs', 'lsf', 'sge'].map((s) => (
                <option key={s} value={s}>{s}</option>
              ))}
            </select>
          </label>
          {field(t('clusters.remoteDir'), form.remote_dir, (v) => setForm({ ...form, remote_dir: v }), '~/oxo-flow-jobs')}
        </div>
        <button className="btn-run" type="submit" disabled={saving || !form.id.trim() || !form.name.trim() || !form.ssh_host.trim()} aria-busy={saving}>
          <Server size={14} /> {t('clusters.save')}
        </button>
      </form>
      )}

      <div className="overflow-x">
        <table className="data-table">
          <thead>
            <tr>
              <th>{t('clusters.table.cluster')}</th>
              <th>{t('clusters.table.endpoint')}</th>
              <th>{t('clusters.table.scheduler')}</th>
              {isAdmin && <th>{t('clusters.table.probe')}</th>}
              {isAdmin && <th></th>}
            </tr>
          </thead>
          <tbody>
            {clusters.map((c) => (
              <tr key={c.id}>
                <td>
                  <strong>{c.name}</strong>
                  <div style={{ fontSize: '0.72rem', opacity: 0.65 }}>{c.id}</div>
                </td>
                <td>
                  {c.ssh_user ? `${c.ssh_user}@` : ''}
                  {c.ssh_host}:{c.ssh_port}
                  {c.remote_dir && <div style={{ fontSize: '0.72rem', opacity: 0.65 }}>{t('common.remote')}: {c.remote_dir}</div>}
                </td>
                <td>{c.scheduler ?? t('clusters.schedulerAuto')}</td>
                {isAdmin && (
                  <td>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                      <button className="btn-sm" disabled={!!probing[c.id]} aria-busy={!!probing[c.id]} onClick={() => handleProbe(c.id)}>
                        <Activity size={13} /> {t('clusters.probe')}
                      </button>
                      {probeResults[c.id] && (
                        <>
                          <span
                            role={probeResults[c.id].ok ? 'status' : 'alert'}
                            aria-live="polite"
                            style={{ fontSize: '0.78rem', color: probeResults[c.id].ok ? 'var(--color-success)' : 'var(--color-error)' }}
                          >
                            {probeResults[c.id].text}
                          </span>
                          {!probing[c.id] && (
                            <button type="button" className="btn-sm" onClick={() => clearProbe(c.id)}>{t('clusters.clearProbe')}</button>
                          )}
                        </>
                      )}
                    </div>
                  </td>
                )}
                {isAdmin && (
                  <td>
                    <button className="icon-btn danger" title={t('clusters.removeConfirm').replace('{{name}}', c.name)} aria-label={t('clusters.removeConfirm').replace('{{name}}', c.name)} disabled={deletingId === c.id} onClick={() => handleDelete(c.id, c.name)}>
                      <Trash2 size={14} />
                    </button>
                  </td>
                )}
              </tr>
            ))}
            {clusters.length === 0 && (
              <tr>
                <td colSpan={isAdmin ? 5 : 3} style={{ textAlign: 'center', opacity: 0.6 }}>
                  {t('clusters.empty')}
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
