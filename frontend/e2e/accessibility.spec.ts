import { test, expect, type Page } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';

// WCAG scan (ledger UX-09, issue #1151; route coverage expanded by #1817/#1830).
//
// Scope: every primary SPA route in BOTH color themes:
//   - the six routes covered since #1151: `/`, `/pipelines`, `/editor`,
//     `/runs`, `/monitor` (redirects to `/runs`), `/settings`;
//   - the standalone and secondary routes added by #1830: `/login`,
//     `/share/:token` (mocked ready landing), `/chat` (the AI-not-configured
//     state the CI harness serves AND the configured prompt-chip state),
//     `/clusters`, `/audit`, `/docs`, `/users`;
//   - the AI-enabled `/settings` state (#1817): key/model/URL populated, the
//     admin webhook section, and the configured status badge;
//   - the canvas editor mode (rule cards + TOML pane) in both themes;
//   - the mobile shell at 390x844 (drawer closed and open) — the drawer's
//     ARIA association only exists at phone widths.
//
// Not scanned separately: the redirect aliases (`/templates`, `/monitor/:id`)
// resolve to routes scanned above, and the per-run detail view (`/runs/:id`)
// needs persisted run rows — the Monitor list route is the deterministic
// personal-mode surface (its panels are exercised by the monitor specs).
//
// The app follows `prefers-color-scheme` when the user has not pinned a
// theme, so `page.emulateMedia` selects the theme under test without touching
// localStorage.
//
// Rule set: axe's WCAG 2.0 + 2.1 A/AA tags. NO rule is disabled — every
// finding this scan surfaced was fixed in the product instead: unlabeled
// quota inputs and select names on Settings (label/select htmlFor), the
// Command Palette's accessible-name/visible-text mismatch, light/dark
// contrast (success/error badges, tertiary text, nav, filter chips), the
// disabled-AI Dashboard card's opacity, and the mobile drawer's stale
// aria-controls. The expanded route set (#1830) added real labels for the
// Settings AI/webhook fields and the API-key name input (#1817), plus the
// route-level findings listed in the commits. If a future rule must be
// excluded, list it here with the reason; a blanket disable is not
// acceptable.
//
// The CI e2e job provides no AI provider env, so the unmocked scans exercise
// the AI-disabled Dashboard/Settings/chat states (the disabled-AI card, the
// "Not Configured" badge, and the not-configured chat fallback are exactly
// what the contrast fixes target). The AI-configured variants are scanned
// below with the AI config endpoints mocked so both states stay AA in both
// themes regardless of the host's provider env.
//
// The Canvas + TOML editor surface (`oxo_editor_mode=canvas`) is scanned below
// too. Two product fixes landed with it (issue #1223): the React Flow rule
// cards previously exposed a role="button" whose visible text (rule,
// environment, shell) was wider than its bare "Edit rule <name>" aria-label —
// label-content-name-mismatch — now composed with aria-labelledby over the
// rendered name/meta/shell nodes; and CodeMirror's built-in light-only syntax
// palette was below AA on the dark editor background — replaced with a
// theme-aware AA palette. The Guided editor scanned above is what a new user
// gets by default; the canvas scans exercise the other editor mode.

const WCAG_TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'];

type RouteSpec = {
  path: string;
  /** Optional API stubs so the route renders a populated, deterministic state
   *  in both the CI harness (fresh DB, no AI provider env) and a developer's
   *  server (possibly configured with providers/accounts). */
  setup?: (page: Page) => Promise<void>;
  ready: (page: Page) => Promise<void>;
};

const HEALTH_PERSONAL = {
  status: 'ok',
  version: 'test',
  mode: 'personal',
  uptime_secs: 1,
  components: {
    database: { status: 'ok', latency_ms: null },
    filesystem: { status: 'ok', latency_ms: null },
    scheduler: null,
    ai_provider: { status: 'disabled', latency_ms: null },
  },
  resources: { cpu_pct: 0, memory_used_pct: 0, disk_used_pct: 0 },
  license: { license_type: 'academic', valid: true, commercial_use: 'no', contact: '', message: '' },
};

const AI_CONFIGURED = {
  provider: 'deepseek',
  model: 'deepseek-chat',
  api_url: '',
  is_configured: true,
};

const USER_AI_CONFIGURED = {
  user_config: null,
  configured: true,
  effective_configured: true,
  disabled_by_env: false,
};

const AI_UNCONFIGURED = { provider: '', model: null, api_url: null, is_configured: false };
const USER_AI_UNCONFIGURED = {
  user_config: null,
  configured: false,
  effective_configured: false,
  disabled_by_env: false,
};

const SHARE_LANDING = {
  pipeline: { name: 'shared-demo', version: '1.0.0', rules_count: 2, visibility: 'public' },
  dag: ['fastp', 'fastqc'],
  toml_content: '[workflow]\nname = "shared-demo"\n',
  owner: 'alice',
  created_at: '2026-01-02T03:04:05Z',
  expires_at: null,
  recent_run: { status: 'completed', finished_at: '2026-01-02T04:00:00Z' },
};

const CLUSTER_LIST = [
  {
    id: 'lab-slurm',
    name: 'Lab SLURM cluster',
    ssh_host: 'login.lab.example.edu',
    ssh_port: 22,
    ssh_user: 'bioinf',
    ssh_key_set: true,
    scheduler: 'slurm',
    remote_dir: '~/oxo-flow-jobs',
    enabled: true,
    created_at: '2026-01-01T00:00:00Z',
  },
];

const AUDIT_PAGE = {
  entries: [
    { timestamp: '2026-01-02T03:04:05Z', user: 'alice', action: 'POST /api/runs', resource: '/api/runs', result: 'success' },
    { timestamp: '2026-01-02T03:05:05Z', user: 'bob', action: 'DELETE /api/pipelines/p1', resource: '/api/pipelines/p1', result: 'failed' },
    { timestamp: '2026-01-02T03:06:05Z', user: 'alice', action: 'PUT /api/ai/config/server', resource: '/api/ai/config/server', result: 'pending' },
  ],
  days: 7,
  page: 1,
  per_page: 50,
  total: 3,
};

const USERS = [
  { id: 'u-1', username: 'alice', role: 'admin', auth_type: 'password', created_at: '2026-01-01T00:00:00Z' },
  { id: 'u-2', username: 'bob', role: 'viewer', auth_type: 'password', created_at: '2026-01-02T00:00:00Z' },
];

async function json(route: import('@playwright/test').Route, body: unknown) {
  await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) });
}

async function stubAiConfig(page: Page, shared: unknown, user: unknown) {
  await page.route('**/api/ai/config/user', (route) => json(route, user));
  await page.route('**/api/ai/config', (route) => json(route, shared));
}

const ROUTES: RouteSpec[] = [
  {
    path: '/',
    ready: async (page) => {
      await expect(page.locator('.entry-card').first()).toBeVisible({ timeout: 15_000 });
    },
  },
  {
    path: '/pipelines',
    ready: async (page) => {
      await expect(page.locator('main h1')).toBeVisible({ timeout: 15_000 });
      await expect(page.locator('.pill-chip').first()).toBeVisible({ timeout: 15_000 });
    },
  },
  {
    path: '/editor',
    ready: async (page) => {
      // Guided mode renders the Run button only once the server returned a
      // validation verdict for the default workflow.
      await expect(
        page.locator('.action-row').getByRole('button', { name: 'Run', exact: true }),
      ).toBeEnabled({ timeout: 15_000 });
    },
  },
  {
    path: '/runs',
    ready: async (page) => {
      await expect(page.locator('main h1')).toBeVisible({ timeout: 15_000 });
    },
  },
  {
    path: '/monitor',
    ready: async (page) => {
      await expect(page.getByText('Run History')).toBeVisible({ timeout: 15_000 });
    },
  },
  {
    path: '/settings',
    ready: async (page) => {
      await expect(page.getByText('AI Provider Configuration')).toBeVisible({ timeout: 15_000 });
      // The status badges are populated by an async config fetch; scanning
      // before they render would let a contrast regression slip through.
      await expect(page.locator('.status-badge').first()).toBeVisible({ timeout: 15_000 });
    },
  },
  {
    path: '/login',
    ready: async (page) => {
      await expect(page.locator('.login-card h1')).toBeVisible({ timeout: 15_000 });
      await expect(page.locator('form.login-form')).toBeVisible({ timeout: 15_000 });
    },
  },
  {
    path: '/share/sometoken',
    setup: async (page) => {
      await page.route('**/api/share/**', (route) => json(route, SHARE_LANDING));
    },
    ready: async (page) => {
      await expect(page.getByRole('heading', { name: 'shared-demo' })).toBeVisible({ timeout: 15_000 });
    },
  },
  {
    path: '/chat (configured)',
    setup: async (page) => {
      await stubAiConfig(page, AI_CONFIGURED, USER_AI_CONFIGURED);
    },
    ready: async (page) => {
      await expect(page.locator('.chat-empty .pill-chip').first()).toBeVisible({ timeout: 15_000 });
      await expect(page.locator('textarea.intent-input')).toBeEnabled({ timeout: 15_000 });
    },
  },
  {
    path: '/chat (not configured)',
    setup: async (page) => {
      await stubAiConfig(page, AI_UNCONFIGURED, USER_AI_UNCONFIGURED);
    },
    ready: async (page) => {
      await expect(page.locator('.chat-empty')).toContainText('AI assistant is not set up', { timeout: 15_000 });
      await expect(page.locator('textarea.intent-input')).toBeDisabled();
    },
  },
  {
    path: '/clusters',
    setup: async (page) => {
      await page.route('**/api/health', (route) => json(route, HEALTH_PERSONAL));
      await page.route('**/api/auth/me', (route) =>
        json(route, { authenticated: false, username: null, role: null }),
      );
      await page.route('**/api/clusters', (route) => {
        if (route.request().method() !== 'GET') return route.fallback();
        return json(route, CLUSTER_LIST);
      });
    },
    ready: async (page) => {
      await expect(page.getByRole('button', { name: 'Save cluster' })).toBeVisible({ timeout: 15_000 });
      await expect(page.getByRole('button', { name: 'Probe' })).toBeVisible({ timeout: 15_000 });
      await expect(page.getByText('Lab SLURM cluster')).toBeVisible({ timeout: 15_000 });
    },
  },
  {
    path: '/audit',
    setup: async (page) => {
      await page.route('**/api/audit?**', (route) => json(route, AUDIT_PAGE));
    },
    ready: async (page) => {
      await expect(page.locator('table.data-table tbody tr').first()).toBeVisible({ timeout: 15_000 });
      await expect(page.getByText('POST /api/runs')).toBeVisible({ timeout: 15_000 });
    },
  },
  {
    path: '/docs',
    ready: async (page) => {
      await expect(page.locator('main h1')).toHaveText('API Reference', { timeout: 15_000 });
      // Endpoints render only after /api/openapi.json resolves.
      await expect(page.locator('.page-subtitle')).toContainText(/All \d+ endpoints/, { timeout: 15_000 });
      await expect(page.locator('main details').first()).toBeVisible({ timeout: 15_000 });
    },
  },
  {
    path: '/users',
    setup: async (page) => {
      await page.route('**/api/users', (route) => {
        if (route.request().method() !== 'GET') return route.fallback();
        return json(route, USERS);
      });
    },
    ready: async (page) => {
      await expect(page.getByText('alice', { exact: true })).toBeVisible({ timeout: 15_000 });
      await expect(page.getByRole('button', { name: 'Create user' })).toBeVisible({ timeout: 15_000 });
    },
  },
];

async function expectNoAxeViolations(page: Page, label: string) {
  const results = await new AxeBuilder({ page }).withTags(WCAG_TAGS).analyze();
  const report = results.violations.map((v) => ({
    id: v.id,
    impact: v.impact,
    help: v.help,
    targets: v.nodes.map((n) => n.target.join(' ')).slice(0, 6),
  }));
  expect(report, `axe violations on ${label}: ${JSON.stringify(report, null, 2)}`).toEqual([]);
}

for (const colorScheme of ['light', 'dark'] as const) {
  test.describe(`WCAG 2.1 A/AA — ${colorScheme} theme`, () => {
    test.use({ colorScheme });

    for (const route of ROUTES) {
      test(`${route.path} has no axe violations`, async ({ page }) => {
        await route.setup?.(page);
        await page.goto(route.path.replace(/ \(.*\)$/, ''));
        await route.ready(page);
        await expectNoAxeViolations(page, `${route.path} (${colorScheme})`);
      });
    }
  });
}

// #1817 / #1830: the AI-enabled Settings state. The default scan above lands
// on the AI-disabled auto-detected state in CI; this exercises the populated
// form (key/model/url values, the configured status badge, the admin webhook
// fields, API keys, quota and reference tables) with every loader mocked.
const AI_ENABLED_SHARED = {
  provider: 'openai',
  model: 'gpt-4o-mini',
  api_url: 'https://api.example.test/v1/chat/completions',
  is_configured: true,
};
const AI_ENABLED_USER = {
  user_config: {
    provider: 'openai',
    api_url: 'https://api.example.test/v1/chat/completions',
    model: 'gpt-4o-mini',
    api_key_set: true,
    is_configured: true,
    search_enabled: true,
    monitor_enabled: true,
    auto_retry_enabled: false,
    max_correction_rounds: 3,
  },
  configured: true,
  effective_configured: true,
  disabled_by_env: false,
};
const AI_ENABLED_EFFECTIVE = {
  effective: AI_ENABLED_SHARED,
  disabled_by_env: false,
  tiers: {
    env_provider: null,
    env_model: null,
    env_url: null,
    server_provider: 'openai',
    server_model: 'gpt-4o-mini',
    server_api_url: 'https://api.example.test/v1/chat/completions',
    user_provider: 'openai',
    user_model: 'gpt-4o-mini',
    user_api_url: 'https://api.example.test/v1/chat/completions',
  },
  resolution_order: ['user_settings', 'server_config', 'environment', 'defaults'],
};

async function stubAiEnabledSettings(page: Page) {
  await page.route('**/api/health', (route) => json(route, HEALTH_PERSONAL));
  await page.route('**/api/auth/me', (route) =>
    json(route, { authenticated: false, username: null, role: null }),
  );
  await page.route('**/api/ai/config/effective', (route) => json(route, AI_ENABLED_EFFECTIVE));
  await stubAiConfig(page, AI_ENABLED_SHARED, AI_ENABLED_USER);
  await page.route('**/api/quota', (route) =>
    json(route, {
      enabled: true,
      limits: { max_concurrent_runs: 10, max_total_threads: 64, max_total_memory_mb: 262144, max_runs_per_day: 100 },
      usage: { active_runs: 1, used_threads: 8, used_memory_mb: 2048, runs_today: 2 },
    }),
  );
  await page.route('**/api/data/reference/status', (route) =>
    json(route, {
      installed: [{ genome: 'hg38', components: ['genome.fa', 'STAR'], found: ['genome.fa', 'STAR'], missing_components: [] }],
      missing_genomes: ['mm10'],
      missing: [],
      download_commands: ['# stage hg38 under /data/references/hg38'],
    }),
  );
  await page.route('**/api/auth/keys', (route) =>
    json(route, [{ id: 'k-1', name: 'ci-bot', created_at: '2026-01-02T03:04:05Z', last_used_at: null }]),
  );
  await page.route('**/api/webhook', (route) =>
    json(route, {
      enabled: true,
      url: 'https://hooks.example.test/oxo',
      secret_set: true,
      events: ['run.completed'],
      signature_scheme: 'hmac-sha256',
    }),
  );
}

for (const colorScheme of ['light', 'dark'] as const) {
  test.describe(`WCAG 2.1 A/AA — AI-enabled Settings, ${colorScheme} theme`, () => {
    test.use({ colorScheme });

    test('/settings (AI configured) has no axe violations', async ({ page }) => {
      await stubAiEnabledSettings(page);
      await page.goto('/settings');
      await expect(page.getByText('AI Provider Configuration')).toBeVisible({ timeout: 15_000 });
      await expect(page.locator('#settings-ai-key')).toBeVisible({ timeout: 15_000 });
      await expect(page.locator('#settings-ai-model')).toHaveValue('gpt-4o-mini', { timeout: 15_000 });
      await expect(page.locator('.settings-side .status-badge')).toContainText('Configured', { timeout: 15_000 });
      await expect(page.locator('#settings-webhook-url')).toHaveValue('https://hooks.example.test/oxo', { timeout: 15_000 });
      await expect(page.getByRole('cell', { name: 'ci-bot' })).toBeVisible({ timeout: 15_000 });
      await expect(page.getByText('hg38', { exact: true })).toBeVisible({ timeout: 15_000 });
      await expectNoAxeViolations(page, `/settings AI-enabled (${colorScheme})`);
    });
  });
}

// Canvas mode (issue #1223): the same /editor route in the other editor
// mode. This mode adds two surfaces the Guided scans never mount — the React
// Flow rule cards (role=button) and the CodeMirror TOML pane — both scanned
// in BOTH themes. editMode pins the same localStorage key editor-canvas.spec.ts
// uses.
for (const colorScheme of ['light', 'dark'] as const) {
  test.describe(`WCAG 2.1 A/AA — canvas editor, ${colorScheme} theme`, () => {
    test.use({ colorScheme });

    test('/editor (canvas) has no axe violations', async ({ page }) => {
      await page.addInitScript(() => localStorage.setItem('oxo_editor_mode', 'canvas'));
      await page.goto('/editor');
      // Both surfaces must have rendered; the rule cards mount once the
      // server returned a verdict for the default workflow.
      await expect(page.locator('.rf-rule-node').first()).toBeVisible({ timeout: 15_000 });
      await expect(page.locator('.cm-content')).toBeVisible({ timeout: 15_000 });
      await expectNoAxeViolations(page, `/editor canvas (${colorScheme})`);
    });
  });
}

// The desktop scans above never render the phone shell. Below 1024px the
// sidebar becomes a drawer that is mounted only while open; a stale
// aria-controls pointed at the absent drawer id is an
// aria-valid-attr-value violation that only the mobile viewport exposes.
test.describe('WCAG 2.1 A/AA — mobile viewport (390x844)', () => {
  test.use({ viewport: { width: 390, height: 844 } });

  for (const colorScheme of ['light', 'dark'] as const) {
    test(`${colorScheme} theme: dashboard with the drawer closed`, async ({ page }) => {
      await page.emulateMedia({ colorScheme });
      await page.goto('/');
      await expect(page.locator('.entry-card').first()).toBeVisible({ timeout: 15_000 });
      // The drawer toggle must not reference a drawer that is not mounted.
      await expect(page.getByRole('button', { name: 'Open navigation menu' })).not.toHaveAttribute(
        'aria-controls',
        /app-sidebar/,
      );
      await expectNoAxeViolations(page, `/ mobile, drawer closed (${colorScheme})`);
    });
  }

  test('drawer open: aria-controls resolves to the mounted dialog', async ({ page }) => {
    await page.goto('/');
    const toggle = page.getByRole('button', { name: 'Open navigation menu' });
    await toggle.click();
    await expect(page.locator('.sidebar.drawer')).toBeVisible();
    await expect(toggle).toHaveAttribute('aria-expanded', 'true');
    await expect(toggle).toHaveAttribute('aria-controls', 'app-sidebar');
    await expectNoAxeViolations(page, '/ mobile, drawer open');
  });
});
