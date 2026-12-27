import { test, expect, type Page, type Route } from '@playwright/test';

/**
 * Task 7b / I1 + M8: the Settings primary Save is role/state-aware.
 *
 * The tests intercept the AI-config writes (and the identity/mode reads) so
 * the assertions are about the SPA's request choice and messaging, not about
 * mutating the shared e2e server's real settings. Mode/role are mocked for
 * every test so the spec also runs against a team server (review Minor 5).
 */

interface CapturedWrites {
  server: string[];
  user: string[];
  runtime: string[];
  userBodies: Array<Record<string, unknown>>;
}

function captureWrites(page: Page, options: {
  serverResponse?: Record<string, unknown>;
  userResponse?: Record<string, unknown>;
  /** Optional GET payloads for the same paths; GET and PUT are distinguished
   *  by method so a test can model a masked/team server for reads while
   *  still capturing the writes. */
  sharedGet?: Record<string, unknown>;
  userGet?: Record<string, unknown>;
  userPutError?: { status: number; body: Record<string, unknown> };
}): CapturedWrites {
  const captured: CapturedWrites = { server: [], user: [], runtime: [], userBodies: [] };

  page.route('**/api/ai/config/server', async (route: Route) => {
    if (route.request().method() !== 'PUT') return route.continue();
    captured.server.push(route.request().url());
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(options.serverResponse ?? {
        status: 'updated', provider: 'openai', applied_to_runtime: true, disabled_by_env: false,
      }),
    });
  });

  page.route('**/api/ai/config/user', async (route: Route) => {
    const method = route.request().method();
    if (method === 'GET' && options.userGet) {
      return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(options.userGet) });
    }
    if (method !== 'PUT') return route.continue();
    captured.user.push(route.request().url());
    captured.userBodies.push(route.request().postDataJSON() as Record<string, unknown>);
    if (options.userPutError) {
      return route.fulfill({
        status: options.userPutError.status,
        contentType: 'application/json',
        body: JSON.stringify(options.userPutError.body),
      });
    }
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(options.userResponse ?? {
        status: 'updated', provider: 'openai', applied_to_runtime: false, disabled_by_env: false,
      }),
    });
  });

  // The runtime-only route (POST /api/ai/config) must never be called by the
  // primary Save: it is admin-only and refuses under the provider pin.
  page.route('**/api/ai/config', async (route: Route) => {
    const method = route.request().method();
    if (method === 'GET' && options.sharedGet) {
      return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(options.sharedGet) });
    }
    if (method !== 'POST') return route.continue();
    captured.runtime.push(route.request().url());
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ provider: 'openai', model: null, api_url: null, is_configured: true }),
    });
  });

  return captured;
}

/** The masked payload a team non-admin receives from GET /api/ai/config. */
const MASKED_SHARED_CONFIG = { provider: '', model: null, api_url: null, is_configured: false };

/** The caller's own row as GET /api/ai/config/user returns it. */
const USER_CLAUDE_CONFIG = {
  user_config: {
    provider: 'claude',
    api_url: 'https://api.anthropic.example/v1/messages',
    model: 'claude-sonnet-4-20250514',
    api_key_set: true,
    is_configured: true,
    search_enabled: true,
    monitor_enabled: true,
    auto_retry_enabled: false,
    max_correction_rounds: 3,
  },
  configured: true,
  disabled_by_env: false,
};

async function mockMode(page: Page, mode: 'personal' | 'team') {
  await page.route('**/api/health', (route) => route.fulfill({
    status: 200,
    contentType: 'application/json',
    body: JSON.stringify({
      status: 'ok', version: 'test', mode, uptime_secs: 1,
      components: {
        database: { status: 'ok', latency_ms: null },
        filesystem: { status: 'ok', latency_ms: null },
        scheduler: null,
        ai_provider: { status: 'disabled', latency_ms: null },
      },
      resources: { cpu_pct: 0, memory_used_pct: 0, disk_used_pct: 0 },
      license: { license_type: 'academic', valid: true, commercial_use: 'no', contact: '', message: '' },
    }),
  }));
}

async function mockRole(page: Page, role: 'admin' | 'user') {
  await page.route('**/api/auth/me', (route) => route.fulfill({
    status: 200,
    contentType: 'application/json',
    body: JSON.stringify({ authenticated: true, username: `e2e-${role}`, role }),
  }));
}

async function chooseProvider(page: Page) {
  const provider = page.getByLabel('Provider').first();
  await provider.selectOption('openai');
  await page.getByPlaceholder('deepseek-v4-pro').fill('settings-save-model');
}

test('personal-mode Save persists the server tier and the personal pseudo-user row', async ({ page }) => {
  await mockMode(page, 'personal');
  const writes = captureWrites(page, {});
  await page.goto('/settings');
  await expect(page.getByRole('button', { name: 'AI Provider Configuration' })).toBeVisible();
  await chooseProvider(page);

  await page.getByRole('button', { name: 'Save', exact: true }).click();

  await expect(page.getByText(/Saved & persisted/)).toBeVisible();
  expect(writes.server, 'primary Save must PUT /api/ai/config/server').toHaveLength(1);
  // The historical Settings row (personal pseudo-user "default") takes
  // precedence over the server tier in provider_for()/restart restore, so the
  // admin/personal Save keeps both tiers in sync (review C1).
  expect(writes.user, 'admin Save must also sync the private row').toHaveLength(1);
  expect(writes.runtime, 'the admin-only runtime POST must not be used').toHaveLength(0);
});

test('team admin Save persists both the shared and private tiers', async ({ page }) => {
  await mockMode(page, 'team');
  await mockRole(page, 'admin');
  const writes = captureWrites(page, {});
  await page.goto('/settings');
  await expect(page.getByRole('button', { name: 'AI Provider Configuration' })).toBeVisible();
  await chooseProvider(page);

  await page.getByRole('button', { name: 'Save', exact: true }).click();

  await expect(page.getByText(/Saved & persisted/)).toBeVisible();
  expect(writes.server).toHaveLength(1);
  expect(writes.user, 'a team admin private row must not stay stale').toHaveLength(1);
  expect(writes.runtime).toHaveLength(0);
});

test('team user Save persists the user tier without the admin-only runtime POST', async ({ page }) => {
  await mockMode(page, 'team');
  await mockRole(page, 'user');
  const writes = captureWrites(page, {
    userResponse: { status: 'updated', provider: 'openai', applied_to_runtime: false, disabled_by_env: false },
  });

  await page.goto('/settings');
  await expect(page.getByRole('button', { name: 'AI Provider Configuration' })).toBeVisible();
  await chooseProvider(page);

  await page.getByRole('button', { name: 'Save', exact: true }).click();

  await expect(page.getByText(/Saved for your account/)).toBeVisible();
  expect(writes.user, 'non-admin Save must PUT /api/ai/config/user').toHaveLength(1);
  expect(writes.server).toHaveLength(0);
  expect(writes.runtime, 'the admin-only runtime POST must be skipped').toHaveLength(0);

  // M8/Minor 6: admin-only webhook section and AI Test control are not
  // rendered for a regular user, so no "Admin role required" banner appears.
  await expect(page.getByText(/Admin role required/)).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Run Notifications (Webhook)' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Test Connection' })).toHaveCount(0);
});

test('pinned-disabled Save persists and reports applied_to_runtime:false', async ({ page }) => {
  await mockMode(page, 'personal');
  const writes = captureWrites(page, {
    serverResponse: { status: 'updated', provider: 'openai', applied_to_runtime: false, disabled_by_env: true },
  });
  await page.goto('/settings');
  await expect(page.getByRole('button', { name: 'AI Provider Configuration' })).toBeVisible();
  await chooseProvider(page);

  await page.getByRole('button', { name: 'Save', exact: true }).click();

  await expect(page.getByText(/OXO_FLOW_AI_PROVIDER=disabled/)).toBeVisible();
  expect(writes.server).toHaveLength(1);
  expect(writes.user).toHaveLength(1);
  expect(writes.runtime).toHaveLength(0);
});

test('team non-admin sees the stored provider from /api/ai/config/user and saves it', async ({ page }) => {
  await mockMode(page, 'team');
  await mockRole(page, 'user');
  // GET /api/ai/config is masked for team non-admins; the caller's own row
  // from /api/ai/config/user still carries provider, url, and model.
  const writes = captureWrites(page, {
    sharedGet: MASKED_SHARED_CONFIG,
    userGet: USER_CLAUDE_CONFIG,
    userResponse: { status: 'updated', provider: 'claude', applied_to_runtime: false, disabled_by_env: false },
  });

  await page.goto('/settings');
  const provider = page.getByLabel('Provider').first();
  await expect(provider).toHaveValue('claude');
  await expect(page.getByPlaceholder('deepseek-v4-pro')).toHaveValue('claude-sonnet-4-20250514');
  await expect(page.getByPlaceholder('https://api.deepseek.com/v1/chat/completions'))
    .toHaveValue('https://api.anthropic.example/v1/messages');

  await page.getByRole('button', { name: 'Save', exact: true }).click();

  await expect(page.getByText(/Saved for your account\. Provider: claude/)).toBeVisible();
  expect(writes.user, 'non-admin Save must PUT /api/ai/config/user').toHaveLength(1);
  expect(writes.server).toHaveLength(0);
  expect(writes.runtime).toHaveLength(0);
  expect(writes.userBodies[0].provider).toBe('claude');
});

test('advanced save shows the structured server error on rejection', async ({ page }) => {
  await mockMode(page, 'team');
  await mockRole(page, 'user');
  const writes = captureWrites(page, {
    sharedGet: MASKED_SHARED_CONFIG,
    userGet: USER_CLAUDE_CONFIG,
    userPutError: {
      status: 400,
      body: {
        code: 'AI_KEY_REQUIRED',
        message: 'An API key is required for provider claude',
        detail: 'The stored credential is missing or blank.',
        suggestion: 'Type your API key, then save again.',
      },
    },
  });

  await page.goto('/settings');
  await expect(page.getByLabel('Provider').first()).toHaveValue('claude');

  await page.getByRole('button', { name: 'Save advanced options' }).click();

  const errorBar = page.locator('.result-bar.error');
  await expect(errorBar).toBeVisible();
  await expect(errorBar).toContainText('An API key is required for provider claude');
  await expect(errorBar).toContainText('The stored credential is missing or blank.');
  await expect(errorBar).toContainText('Type your API key, then save again.');
  expect(writes.user).toHaveLength(1);
  expect(writes.userBodies[0].provider).toBe('claude');
});

test('successful advanced save shows a dedicated confirmation, not the button label', async ({ page }) => {
  await mockMode(page, 'team');
  await mockRole(page, 'user');
  captureWrites(page, {
    sharedGet: MASKED_SHARED_CONFIG,
    userGet: USER_CLAUDE_CONFIG,
    userResponse: { status: 'updated', provider: 'claude', applied_to_runtime: false, disabled_by_env: false },
  });

  await page.goto('/settings');
  await page.getByRole('button', { name: 'Save advanced options' }).click();

  const successBar = page.locator('.result-bar.success');
  await expect(successBar).toBeVisible();
  await expect(successBar).toContainText('Advanced options saved');
  await expect(successBar).not.toContainText('Save advanced options');
});

test('zh locale localizes the provider option labels while keeping their values', async ({ page }) => {
  await mockMode(page, 'team');
  await mockRole(page, 'user');
  captureWrites(page, {
    sharedGet: MASKED_SHARED_CONFIG,
    // Provider "disabled" so the selected option's zh text ("已禁用") is visible.
    userGet: { user_config: { ...USER_CLAUDE_CONFIG.user_config, provider: 'disabled' }, configured: true, disabled_by_env: false },
  });
  await page.addInitScript(() => localStorage.setItem('oxo_lang', 'zh'));

  await page.goto('/settings');
  const provider = page.locator('#settings-ai-provider');
  await expect(provider).toHaveValue('disabled');
  expect(await provider.locator('option').evaluateAll((options) => options.map((o) => (o as HTMLOptionElement).value)))
    .toEqual(['openai', 'deepseek', 'claude', 'ollama', 'disabled']);
  await expect(provider.locator('option:checked')).toHaveText('已禁用');
  await expect(page.locator('#settings-ai-provider').locator('option[value="ollama"]')).toHaveText('Ollama（本地）');
  await expect(page.getByRole('button', { name: '保存', exact: true })).toBeVisible();
});
