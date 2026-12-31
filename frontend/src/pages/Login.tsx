import { useState } from 'react';
import { useLocation, useNavigate } from 'react-router-dom';
import { KeyRound } from 'lucide-react';
import { api, describeApiError, sanitizeNextPath } from '../api/client';
import { useI18n } from '../context/I18n';
import { AUTH_CHANGED_EVENT, AUTH_TOKEN_KEY, writeIdentityHint } from '../utils/identityStorage';

export default function Login() {
  const location = useLocation();
  const { t } = useI18n();
  // A redirect here can carry the reason (e.g. a share import that needs a
  // session) — show it instead of landing on a blank form. The #549
  // expired-session redirect arrives as ?reason=…: a full page reload
  // discards location.state, so the reason must also be read from the URL
  // (audit #654, #907 T3: expired vs signed-out vs no-token are distinct).
  const [error, setError] = useState<string | null>(() => {
    const notice = (location.state as { notice?: string } | null)?.notice;
    if (notice) return notice;
    const params = new URLSearchParams(window.location.search);
    const reason = params.get('reason');
    if (reason === 'expired') return t('login.expired');
    if (reason === 'signed-out') return t('login.signedOut');
    // #1895: a 401 with no stored token is a first visit, not a broken
    // session. `invalid` stays accepted for compatibility with older links.
    if (reason === 'auth-required') return t('login.authRequired');
    if (reason === 'invalid') return t('login.invalidToken');
    if (reason === 'share-import') return t('share.importFailed');
    return null;
  });
  const [username, setUsername] = useState('');
  const [password, setPassword] = useState('');
  const [loading, setLoading] = useState(false);
  const navigate = useNavigate();

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);
    setLoading(true);
    try {
      const res = await api.login(username.trim(), password);
      localStorage.setItem(AUTH_TOKEN_KEY, res.token);
      // #1144: cache the server-stated identity BEFORE announcing the
      // change, so listeners that re-key identity-scoped storage read the
      // new owner, never the previous session's bucket.
      writeIdentityHint(res.username);
      // #907 T1: Layout stays mounted across this client-side navigate(), so
      // its mount-time authMe would leave the identity chip stale. Notify it.
      window.dispatchEvent(new Event(AUTH_CHANGED_EVENT));
      // Issue #1828: resume a same-origin path the 401 redirect carried
      // (e.g. the share landing page after a signed-out import attempt).
      // Only a validated app path is honored — anything else lands on `/`.
      const next = sanitizeNextPath(new URLSearchParams(window.location.search).get('next'));
      if (next) navigate(next, { replace: true });
      else navigate('/');
    } catch (err: unknown) {
      setError(describeApiError(err, t('login.failed')));
    } finally {
      setLoading(false);
    }
  };

  return (
    <div className="page login-wrap">
      <div className="dash-card login-card">
        <h1 className="page-title">{t('login.title')}</h1>
        <form onSubmit={handleSubmit} className="login-form">
          <label className="inspector-field">
            <span>{t('login.username')}</span>
            <input
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              autoFocus
              autoComplete="username"
            />
          </label>
          <label className="inspector-field">
            <span>{t('login.password')}</span>
            <input
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              autoComplete="current-password"
            />
          </label>
          {error && <div className="tool-palette-hint error" role="alert">{error}</div>}
          <button className="btn-run" type="submit" disabled={loading || !username.trim() || !password}>
            <KeyRound size={14} /> {loading ? t('login.signingIn') : t('login.submit')}
          </button>
          <p className="run-dialog-hint">
            {t('login.hint')}
          </p>
        </form>
      </div>
    </div>
  );
}
