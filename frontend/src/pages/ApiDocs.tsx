import { useEffect, useState } from 'react';
import { api, apiUrl, describeApiError } from '../api/client';
import { useI18n } from '../context/I18n';

interface Endpoint {
  method: string; path: string; summary: string; description: string; tags: string[];
}

export default function ApiDocs() {
  const { t } = useI18n();
  const [spec, setSpec] = useState<Record<string, unknown> | null>(null);
  const [endpoints, setEndpoints] = useState<Endpoint[]>([]);
  const [search, setSearch] = useState('');
  const [selectedTag, setSelectedTag] = useState('');
  const [tagDescriptions, setTagDescriptions] = useState<Record<string, string>>({});
  // Every tag declared in the top-level `tags` array, in declared order
  // (including tags without a description). Used to order the tag filter
  // while still appending used-but-undeclared tags.
  const [declaredTags, setDeclaredTags] = useState<string[]>([]);
  // A failed spec fetch used to render as "no endpoints match" — the page
  // looked empty rather than broken.
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api.openApiSpec()
      .then((data) => {
        setSpec(data);
        const eps: Endpoint[] = [];
        const descriptions: Record<string, string> = {};
        const declared: string[] = [];
        if (Array.isArray(data.tags)) {
          for (const tag of data.tags as Array<Record<string, unknown>>) {
            const name = typeof tag?.name === 'string' ? tag.name : '';
            const description = typeof tag?.description === 'string' ? tag.description : '';
            if (!name) continue;
            declared.push(name);
            if (description) descriptions[name] = description;
          }
        }
        if (data.paths) {
          for (const [path, methods] of Object.entries(data.paths as Record<string, Record<string, unknown>>)) {
            for (const [method, detail] of Object.entries(methods)) {
              if (method === 'parameters') continue;
              eps.push({
                method: method.toUpperCase(),
                path,
                summary: (detail as Record<string, unknown>)?.summary as string || '',
                description: (detail as Record<string, unknown>)?.description as string || '',
                tags: ((detail as Record<string, unknown>)?.tags as string[]) || [],
              });
            }
          }
        }
        setEndpoints(eps);
        setTagDescriptions(descriptions);
        setDeclaredTags(declared);
        setError(null);
      })
      .catch((err: unknown) =>
        setError(
          t('common.loadFailed').replace(
            '{{error}}',
            describeApiError(err, t('common.unknownError')),
          ),
        ),
      );
  }, [t]);

  const usedTags = [...new Set(endpoints.flatMap((e) => e.tags))];
  // Tag filter = declared used tags (in declared order), then any
  // used-but-undeclared tags, so an operation tag missing from the top-level
  // `tags` array (or declared without a description) never vanishes.
  const tags = declaredTags.length > 0
    ? [
        ...declaredTags.filter((tag) => usedTags.includes(tag)),
        ...usedTags.filter((tag) => !declaredTags.includes(tag)),
      ]
    : usedTags;
  const selectedTagDescription = selectedTag ? tagDescriptions[selectedTag] : '';
  const openApiUrl = apiUrl('/api/openapi.json');
  const filtered = endpoints.filter(
    (e) =>
      (!search || e.path.toLowerCase().includes(search.toLowerCase()) || e.summary.toLowerCase().includes(search.toLowerCase())) &&
      (!selectedTag || e.tags.includes(selectedTag))
  );

  const methodColor = (m: string) => m === 'GET' ? 'var(--color-success)' : m === 'POST' ? 'var(--color-primary)' : m === 'PUT' ? 'var(--color-warning)' : m === 'DELETE' ? 'var(--color-error)' : 'var(--color-text-secondary)';

  return (
    <div className="page">
      <h1 className="page-title">{t('apiDocs.title')}</h1>
      <p className="page-subtitle" style={{ marginBottom: '1rem' }}>
        {endpoints.length > 0
          ? `${t('apiDocs.endpointsCount').replace('{{count}}', String(endpoints.length)).replace('{{domains}}', String(tags.length))} `
          : `${t('apiDocs.subtitle')} `}
        {t('apiDocs.specLink')}{' '}
        <a href={openApiUrl} target="_blank" rel="noreferrer" style={{ color: 'var(--color-primary)' }}>{openApiUrl}</a>.
      </p>

      <div style={{ display: 'flex', gap: '0.5rem', marginBottom: '1rem', flexWrap: 'wrap' }}>
        <input
          type="text" placeholder={t('apiDocs.searchPlaceholder')} value={search}
          onChange={(e) => setSearch(e.target.value)}
          style={{ flex: 1, minWidth: '200px', padding: '0.5rem 0.75rem', border: '1px solid var(--color-border)', borderRadius: 'var(--radius-sm)', fontSize: '0.9rem', background: 'var(--color-bg)', color: 'var(--color-text)' }}
        />
        <select value={selectedTag} onChange={(e) => setSelectedTag(e.target.value)}
          aria-label={t('apiDocs.domainFilter')}
          title={selectedTagDescription || undefined}
          style={{ padding: '0.5rem', border: '1px solid var(--color-border)', borderRadius: 'var(--radius-sm)', fontSize: '0.9rem', background: 'var(--color-bg)', color: 'var(--color-text)' }}>
          <option value="">{t('apiDocs.allDomains')}</option>
          {tags.map((tag) => (<option key={tag} value={tag} title={tagDescriptions[tag] || undefined}>{tag}</option>))}
        </select>
      </div>

      {selectedTagDescription && (
        <p style={{ fontSize: '0.82rem', color: 'var(--color-text-secondary)', marginBottom: '0.75rem' }}>
          {selectedTagDescription}
        </p>
      )}

      <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
        {filtered.map((ep, i) => (
          <details key={i} style={{ border: '1px solid var(--color-border-light)', borderRadius: 'var(--radius-sm)', background: 'var(--color-bg)' }}>
            <summary style={{ display: 'flex', alignItems: 'center', gap: '0.75rem', padding: '0.5rem 0.75rem', cursor: 'pointer', listStyle: 'none' }}>
              <span style={{ fontWeight: 700, fontSize: '0.75rem', color: methodColor(ep.method), minWidth: '52px', fontFamily: 'var(--font-mono)' }}>{ep.method}</span>
              <code style={{ fontSize: '0.82rem', fontFamily: 'var(--font-mono)', flex: 1 }}>{ep.path}</code>
              <span style={{ fontSize: '0.8rem', color: 'var(--color-text-secondary)', minWidth: '80px', textAlign: 'right' }}>{ep.tags.join(', ')}</span>
              <span style={{ fontSize: '0.78rem', color: 'var(--color-text-tertiary)', minWidth: '140px', textAlign: 'right' }}>{ep.summary}</span>
            </summary>
            {ep.description && (
              <p style={{ margin: '0 0.75rem 0.6rem', fontSize: '0.8rem', color: 'var(--color-text-secondary)' }}>{ep.description}</p>
            )}
          </details>
        ))}
      </div>

      {error && <div className="tool-palette-hint error">{error}</div>}

      {!error && filtered.length === 0 && <div className="empty-state">{t('apiDocs.empty')}</div>}

      {spec && (
        <details style={{ marginTop: '2rem' }}>
          <summary style={{ cursor: 'pointer', fontSize: '0.85rem', color: 'var(--color-text-secondary)' }}>{t('apiDocs.rawSpec')}</summary>
          <pre style={{ background: 'var(--color-bg-tertiary)', padding: '1rem', borderRadius: 'var(--radius-sm)', fontSize: '0.75rem', fontFamily: 'var(--font-mono)', maxHeight: '400px', overflow: 'auto', marginTop: '0.5rem' }}>
            {JSON.stringify(spec, null, 2)}
          </pre>
        </details>
      )}
    </div>
  );
}
