import { useEffect, useState } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import { Download, GitFork, Pencil, Share2, Trash2, Upload, GitCompare, BookmarkPlus, Search } from 'lucide-react';
import { api, describeApiError } from '../api/client';
import type { Pipeline, Template, DiffEntry } from '../api/types';
import { useI18n } from '../context/I18n';
import Modal from '../components/Modal';
import Tabs from '../components/Tabs';
import { tabPanelProps } from '../components/tabIds';

type Tab = 'templates' | 'mine';

export default function Pipelines() {
  const { t } = useI18n();
  const navigate = useNavigate();
  const [tab, setTab] = useState<Tab>('templates');
  const [templates, setTemplates] = useState<Template[]>([]);
  const [pipelines, setPipelines] = useState<Pipeline[]>([]);
  const [notice, setNotice] = useState<{ text: string; error?: boolean } | null>(null);
  // A failed load used to render as an empty list — indistinguishable from
  // "you have no templates/pipelines".
  const [error, setError] = useState<string | null>(null);
  // #907 D2: the styled delete confirm replaces window.confirm (which no
  // dialog can style and which block event loops in embedded webviews).
  const [deleteTarget, setDeleteTarget] = useState<Pipeline | null>(null);
  const [query, setQuery] = useState('');
  const [activeCat, setActiveCat] = useState('');
  const [showImportModal, setShowImportModal] = useState(false);
  const [importUrl, setImportUrl] = useState('');
  // Modal-local failure + in-flight state (issue #1827): a failed import or
  // diff used to write the page-level banner hidden behind the modal overlay,
  // and neither action had an in-flight guard (double clicks sent duplicate
  // imports / diffs).
  const [importError, setImportError] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const [diffSource, setDiffSource] = useState<Pipeline | null>(null);
  const [diffTargetId, setDiffTargetId] = useState('');
  const [diffEntries, setDiffEntries] = useState<DiffEntry[] | null>(null);
  const [diffError, setDiffError] = useState<string | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);

  useEffect(() => {
    api
      .listTemplates()
      .then((tpl) => { setTemplates(tpl); setError(null); })
      .catch((err: unknown) => setError(t('common.loadFailed').replace('{{error}}', describeApiError(err, t('common.unknownError')))));
  }, [t]);

  useEffect(() => {
    if (tab !== 'mine') return;
    api
      .listPipelines()
      .then((pl) => { setPipelines(pl); setError(null); })
      .catch((err: unknown) => {
        setPipelines([]);
        setError(t('common.loadFailed').replace('{{error}}', describeApiError(err, t('common.unknownError'))));
      });
  }, [tab, t]);

  const categories = [...new Set(templates.map((t) => t.category))];
  const filteredTemplates = templates.filter(
    (tpl) =>
      (!activeCat || tpl.category === activeCat) &&
      (!query.trim() ||
        tpl.name.toLowerCase().includes(query.toLowerCase()) ||
        tpl.description.toLowerCase().includes(query.toLowerCase()) ||
        tpl.tags.some((tg) => tg.toLowerCase().includes(query.toLowerCase()))),
  );
  const visibleCategories = [...new Set(filteredTemplates.map((t) => t.category))];
  const filteredPipelines = pipelines.filter(
    (p) => !query.trim() || p.name.toLowerCase().includes(query.toLowerCase()),
  );

  const handleDelete = async (id: string, name: string) => {
    try {
      await api.deletePipeline(id);
      setPipelines((prev) => prev.filter((p) => p.id !== id));
      setNotice({ text: t('pipelines.deleted').replace('{{name}}', name) });
    } catch (err: unknown) {
      const msg = describeApiError(err, t('common.unknownError'));
      setNotice({ text: t('pipelines.deleteFailed').replace('{{error}}', msg), error: true });
    }
  };

  const handleShare = async (id: string) => {
    // The share API call and the clipboard write are separate failure
    // domains: the token IS created server-side even when the clipboard
    // write fails (plain-HTTP LAN deployments have no navigator.clipboard),
    // and reporting that as "share failed" made users retry and mint
    // duplicate tokens (audit #654).
    let httpsUrl: string;
    try {
      const res = await api.sharePipeline(id, 'link', 30);
      // The API returns an oxo+http:// or oxo+https:// URL (scheme follows
      // the actual serving transport, #907 R16); surface a clickable
      // http(s):// link — stripping `oxo+` leaves the browser URL intact.
      httpsUrl = res.share_url.replace('oxo+', '');
    } catch (err: unknown) {
      setNotice({ text: t('pipelines.shareFailed') + `: ${describeApiError(err, t('common.unknownError'))}`, error: true });
      return;
    }
    try {
      await navigator.clipboard.writeText(httpsUrl);
    } catch {
      // Clipboard unavailable (plain-HTTP deployment) — the URL is shown
      // in the notice either way.
    }
    setNotice({ text: t('pipelines.shareCopied').replace('{{days}}', '30') + `: ${httpsUrl}` });
  };

  const handleFork = async (id: string) => {
    try {
      const res = await api.forkPipeline(id);
      setNotice({ text: t('pipelines.forked').replace('{{name}}', res.name) });
      navigate(`/editor?pipeline=${res.forked_id}`);
    } catch (err: unknown) {
      const msg = describeApiError(err, t('common.unknownError'));
      setNotice({ text: t('pipelines.forkFailed').replace('{{error}}', msg), error: true });
    }
  };

  const handleExport = async (id: string, format: 'dockerfile' | 'singularity') => {
    try {
      const res = await api.exportPipeline(id, format);
      const blob = new Blob([res.content], { type: 'text/plain' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = format === 'dockerfile' ? 'Dockerfile' : 'Singularity.def';
      a.click();
      URL.revokeObjectURL(url);
      setNotice({ text: t('pipelines.exported').replace('{{format}}', format) });
    } catch (err: unknown) {
      const msg = describeApiError(err, t('common.unknownError'));
      setNotice({ text: t('pipelines.exportFailed').replace('{{error}}', msg), error: true });
    }
  };

  return (
    <div className="page">
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '0.75rem', flexWrap: 'wrap', marginBottom: '0.75rem' }}>
        <h1 className="page-title" style={{ margin: 0 }}>{t('pipelines.title')}</h1>
        <div className="row">
          <button className="btn-sm" onClick={() => { setImportError(null); setShowImportModal(true); }}>
            <Upload size={14} /> {t('pipelines.importUrl')}
          </button>
        </div>
      </div>

      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '0.75rem', flexWrap: 'wrap', marginBottom: 16 }}>
        <Tabs
          tabs={[
            { key: 'templates', label: `${t('pipelines.templates')} (${templates.length})` },
            { key: 'mine', label: t('pipelines.mine') },
          ]}
          active={tab}
          onChange={(key) => setTab(key as Tab)}
          ariaLabel={t('pipelines.tabs.label')}
          idPrefix="pipelines"
          className="left-rail-tabs"
          style={{ maxWidth: 320, flex: '1 1 260px' }}
          tabClassName={(isActive) => `left-rail-tab ${isActive ? 'active' : ''}`}
        />
        <div style={{ display: 'flex', alignItems: 'center', gap: 6, flex: '1 1 260px', maxWidth: 420 }}>
          <Search size={15} color="var(--color-text-tertiary)" />
          <input
            className="search-input"
            style={{ flex: 1 }}
            placeholder={t('pipelines.searchPlaceholder')}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
      </div>

      {tab === 'templates' && categories.length > 1 && (
        <div className="pill-bar">
          <button type="button" className={`pill-chip ${activeCat === '' ? 'active' : ''}`} onClick={() => setActiveCat('')}>
            {t('pipelines.allCount').replace('{{count}}', String(templates.length))}
          </button>
          {categories.map((cat) => (
            <button key={cat} type="button" className={`pill-chip ${activeCat === cat ? 'active' : ''}`} onClick={() => setActiveCat(cat)}>
              {cat}
            </button>
          ))}
        </div>
      )}

      {notice && (
        <button
          type="button"
          className={`result-bar ${notice.error ? 'error' : 'success'}`}
          role={notice.error ? 'alert' : 'status'}
          onClick={() => setNotice(null)}
        >
          <span style={{ whiteSpace: 'pre-line', flex: 1, textAlign: 'left' }}>{notice.text}</span>
          <span style={{ marginLeft: 'auto', fontSize: '0.7rem', opacity: 0.7 }}>{t('common.dismiss')}</span>
        </button>
      )}

      {error && (
        <button type="button" className="tool-palette-hint error" role="alert" onClick={() => setError(null)}>
          {error}
        </button>
      )}

      <div {...tabPanelProps('pipelines', tab)}>
      {tab === 'templates' &&
        (visibleCategories.length === 0 ? (
          <div className="empty-state">{t('pipelines.emptyTemplates')}</div>
        ) : (
          visibleCategories.map((cat) => (
            <div key={cat} className="section">
              <h2 className="section-title">{cat}</h2>
              <div className="template-grid">
                {filteredTemplates
                  .filter((tpl) => tpl.category === cat)
                  .map((tpl) => (
                    <div key={tpl.id} className="template-card">
                      <h3>{tpl.name}</h3>
                      <p>{tpl.description}</p>
                      {tpl.tags.length > 0 && (
                        <div className="template-meta">
                          {tpl.tags.map((tag) => <span key={tag} className="tag">{tag}</span>)}
                        </div>
                      )}
                      <Link to={`/editor?template=${tpl.id}`} className="template-use">
                        {t('pipelines.useTemplate')}
                      </Link>
                    </div>
                  ))}
              </div>
            </div>
          ))
        ))}

      {tab === 'mine' && (
        <>
          {pipelines.length === 0 ? (
            <div className="empty-state">
              {t('pipelines.emptyMine').split(t('pipelines.emptyMineLink'))[0]}
              <Link to="/editor">{t('pipelines.emptyMineLink')}</Link>
              {t('pipelines.emptyMine').split(t('pipelines.emptyMineLink'))[1]}
            </div>
          ) : filteredPipelines.length === 0 ? (
            <div className="empty-state">{t('pipelines.noMatch')}</div>
          ) : (
            <table className="pipeline-table">
              <thead>
                <tr>
                  <th>{t('pipelines.name')}</th>
                  <th>{t('pipelines.version')}</th>
                  <th>{t('pipelines.rules')}</th>
                  <th>{t('pipelines.updated')}</th>
                  <th>{t('pipelines.actions')}</th>
                </tr>
              </thead>
              <tbody>
                {filteredPipelines.map((p) => (
                  <tr key={p.id}>
                    <td>{p.name}</td>
                    <td>{p.version}</td>
                    <td>{p.rules_count}</td>
                    <td>{p.updated_at.slice(0, 10)}</td>
                    <td>
                      <span className="pipeline-actions">
                        <Link to={`/editor?pipeline=${p.id}`} className="btn-sm" title={t('pipelines.open')}>
                          <Pencil size={13} /> {t('pipelines.open')}
                        </Link>
                        <button className="btn-sm" onClick={() => handleFork(p.id)} title={t('pipelines.fork')}>
                          <GitFork size={13} /> {t('pipelines.fork')}
                        </button>
                        <button
                          className="btn-sm"
                          title={t('pipelines.saveAsTemplate')}
                          onClick={async () => {
                            try {
                              const full = await api.getPipeline(p.id);
                              await api.saveTemplate({
                                name: full.name,
                                category: t('pipelines.customCategory'),
                                description: t('pipelines.savedFromTemplate')
                                  .replace('{{name}}', full.name)
                                  .replace('{{version}}', full.version),
                                tags: ['custom'],
                                toml_content: full.toml_content,
                              });
                              const tpl = await api.listTemplates();
                              setTemplates(tpl);
                              setNotice({ text: t('pipelines.savedAsTemplate').replace('{{name}}', full.name) });
                            } catch (err: unknown) {
                              setNotice({ text: describeApiError(err, t('pipelines.saveTemplateFailed')), error: true });
                            }
                          }}
                        >
                          <BookmarkPlus size={13} /> {t('pipelines.saveAsTemplate')}
                        </button>
                        {pipelines.length > 1 && (
                          <button
                            className="btn-sm"
                            title={t('pipelines.diffWith')}
                            onClick={() => {
                              setDiffSource(p);
                              const other = pipelines.find((x) => x.id !== p.id);
                              setDiffTargetId(other?.id ?? '');
                              setDiffEntries(null);
                              setDiffError(null);
                            }}
                          >
                            <GitCompare size={13} /> {t('pipelines.diffWith')}
                          </button>
                        )}
                        <button className="btn-sm" onClick={() => handleExport(p.id, 'dockerfile')} title={t('pipelines.exportDocker')}>
                          <Download size={13} /> {t('pipelines.exportDocker')}
                        </button>
                        <button className="btn-sm" onClick={() => handleExport(p.id, 'singularity')} title={t('pipelines.exportSingularity')}>
                          <Download size={13} /> {t('pipelines.exportSingularity')}
                        </button>
                        <button className="btn-sm" onClick={() => handleShare(p.id)} title={t('pipelines.share')} aria-label={t('pipelines.share')}>
                          <Share2 size={13} />
                        </button>
                        <button className="btn-sm btn-error" onClick={() => setDeleteTarget(p)} title={t('pipelines.delete')} aria-label={t('pipelines.delete')}>
                          <Trash2 size={13} />
                        </button>
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </>
      )}
      </div>

      {deleteTarget && (
        <Modal onClose={() => setDeleteTarget(null)} labelledBy="delete-confirm-title">
          <h3 id="delete-confirm-title" style={{ marginTop: 0 }}>{t('pipelines.delete')}</h3>
          <p>{t('pipelines.deleteConfirm').replace('{{name}}', deleteTarget.name)}</p>
          <div className="modal-actions">
            <button className="btn-sm" onClick={() => setDeleteTarget(null)}>
              {t('inspector.cancel')}
            </button>
            <button
              className="btn-sm btn-error"
              onClick={() => {
                void handleDelete(deleteTarget.id, deleteTarget.name);
                setDeleteTarget(null);
              }}
            >
              <Trash2 size={13} /> {t('pipelines.delete')}
            </button>
          </div>
        </Modal>
      )}

      {showImportModal && (
        <Modal onClose={() => { setShowImportModal(false); setImportError(null); }} labelledBy="import-share-title">
          <h3 id="import-share-title" style={{ marginTop: 0 }}>{t('pipelines.importModalTitle')}</h3>
          <input
            className="mono"
            aria-label={t('pipelines.importLabel')}
            placeholder={t('pipelines.importPlaceholder')}
            value={importUrl}
            onChange={(e) => { setImportUrl(e.target.value); setImportError(null); }}
          />
          {importError && (
            <div className="result-bar error" role="alert" style={{ whiteSpace: 'pre-line' }}>{importError}</div>
          )}
          <div className="modal-actions">
            <button className="btn-sm" onClick={() => { setShowImportModal(false); setImportError(null); }}>{t('inspector.cancel')}</button>
            <button
              className="btn-run"
              disabled={!importUrl.trim() || importing}
              aria-busy={importing}
              onClick={async () => {
                if (importing) return;
                setImporting(true);
                setImportError(null);
                try {
                  const raw = importUrl.trim();
                  const normalized = raw.startsWith('http://') || raw.startsWith('https://') ? `oxo+${raw}` : raw;
                  const res = await api.importPipeline(normalized);
                  setShowImportModal(false);
                  setImportUrl('');
                  setNotice({ text: t('share.imported') });
                  navigate(`/editor?pipeline=${res.pipeline_id}`);
                } catch (err: unknown) {
                  setImportError(describeApiError(err, t('share.importFailed')));
                } finally {
                  setImporting(false);
                }
              }}
            >
              <Upload size={14} /> {t('pipelines.importUrl')}
            </button>
          </div>
        </Modal>
      )}

      {diffSource && (
        <Modal onClose={() => { setDiffSource(null); setDiffError(null); }} labelledBy="diff-modal-title">
          <h3 id="diff-modal-title" style={{ marginTop: 0 }}>{t('pipelines.diffWith')}: {diffSource.name}</h3>
          <label className="inspector-field" style={{ marginBottom: 10 }}>
            <span>{t('pipelines.diffCompareTarget')}</span>
            <select value={diffTargetId} onChange={(e) => { setDiffTargetId(e.target.value); setDiffError(null); }}>
              {pipelines.filter((x) => x.id !== diffSource.id).map((x) => (
                <option key={x.id} value={x.id}>{x.name} (v{x.version})</option>
              ))}
            </select>
          </label>
          <div className="row" style={{ marginBottom: 10 }}>
            <button
              className="btn-run"
              disabled={!diffTargetId || diffLoading}
              aria-busy={diffLoading}
              onClick={async () => {
                if (diffLoading) return;
                setDiffLoading(true);
                setDiffError(null);
                try {
                  const res = await api.diffPipelines({ pipeline_a_id: diffSource.id, pipeline_b_id: diffTargetId });
                  setDiffEntries(res.diffs);
                } catch (err: unknown) {
                  setDiffError(describeApiError(err, t('pipelines.diffFailed')));
                } finally {
                  setDiffLoading(false);
                }
              }}
            >
              <GitCompare size={14} /> {t('pipelines.diffRun')}
            </button>
          </div>
          {diffError && (
            <div className="result-bar error" role="alert" style={{ whiteSpace: 'pre-line' }}>{diffError}</div>
          )}
          {diffEntries && (
            diffEntries.length === 0 ? (
              <div className="result-bar success">{t('pipelines.diffIdentical')}</div>
            ) : (
              <div className="overflow-x" style={{ maxHeight: 220 }}>
                <table className="data-table">
                  <thead><tr><th>{t('pipelines.diffPath')}</th><th>{t('pipelines.diffCategory')}</th><th>{t('pipelines.diffChange')}</th></tr></thead>
                  <tbody>
                    {diffEntries.map((d, i) => (
                      <tr key={i}>
                        <td className="mono">{d.path}</td>
                        <td><span className="tag">{d.category}</span></td>
                        <td>{d.description}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )
          )}
          <div className="modal-actions" style={{ marginTop: 12 }}>
            <button className="btn-sm" onClick={() => { setDiffSource(null); setDiffError(null); }}>{t('common.close')}</button>
          </div>
        </Modal>
      )}
    </div>
  );
}
