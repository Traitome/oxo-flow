import { test, expect, type Page } from '@playwright/test';

// Issue #1830:
//  - the Dashboard "Active" StatCard comes from the server's filtered totals
//    (GET /api/runs?status=running&limit=1 + status=queued&limit=1), not from
//    the first capped page of the unfiltered list (which undercounted once a
//    deployment had more than 100 runs);
//  - when either filtered total fails, the card degrades to the visible list
//    instead of showing a wrong 0;
//  - a failed health load shows a real retry button (`role="alert"`) that
//    re-runs the dashboard load and clears the banner on success.

const HEALTH_OK = {
  status: 'ok',
  version: '9.9.9-test',
  mode: 'personal',
  uptime_secs: 12,
  components: {
    database: { status: 'ok', latency_ms: null },
    filesystem: { status: 'ok', latency_ms: null },
    scheduler: null,
    ai_provider: { status: 'disabled', latency_ms: null },
  },
  resources: { cpu_pct: 0, memory_used_pct: 0, disk_used_pct: 0 },
  license: { license_type: 'academic', valid: true, commercial_use: 'no', contact: '', message: '' },
};

const SYSTEM = { version: '9.9.9-test', rust_version: '1.90', os: 'linux', arch: 'x86_64', pid: 1, uptime_secs: 12 };

const METRICS = {
  uptime_secs: 12,
  version: '9.9.9-test',
  pid: 1,
  os: 'linux',
  arch: 'x86_64',
  cpu_count: 4,
  total_requests: 0,
  active_workflows: 0,
  host: { cpu_usage_percent: 1, total_memory_mb: 8192, used_memory_mb: 2048, total_swap_mb: 0, used_swap_mb: 0 },
};

function runItem(id: string, status: string, workflowName: string) {
  return {
    id,
    user_id: 'default',
    pipeline_id: null,
    workflow_name: workflowName,
    dry_run: false,
    status,
    phase: status,
    workdir: `/tmp/oxo-flow-e2e/runs/${id}`,
    started_at: null,
    finished_at: null,
    created_at: new Date().toISOString(),
  };
}

async function stubCommon(page: Page) {
  await page.route('**/api/auth/me', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ authenticated: false }) }),
  );
  await page.route('**/api/license', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ valid: true, license_type: 'academic', commercial_use: 'no' }) }),
  );
  await page.route('**/api/system', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(SYSTEM) }),
  );
  await page.route('**/api/metrics', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(METRICS) }),
  );
  await page.route('**/api/templates', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([]) }),
  );
  await page.route('**/api/ai/config', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ provider: 'openai', model: 'm', api_url: '', is_configured: false }) }),
  );
  await page.route('**/api/ai/config/user', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ user_config: null, configured: false, effective_configured: false, disabled_by_env: false }) }),
  );
}

interface RunsStub {
  requests: string[];
  runningTotal?: number | null;
  queuedTotal?: number | null;
  bareTotal?: number;
}

async function stubRuns(page: Page, options: RunsStub) {
  const state: Required<RunsStub> = {
    requests: options.requests,
    runningTotal: options.runningTotal === undefined ? 5 : options.runningTotal,
    queuedTotal: options.queuedTotal === undefined ? 3 : options.queuedTotal,
    bareTotal: options.bareTotal ?? 250,
  };
  await page.route('**/api/runs?**', (route) => {
    const url = new URL(route.request().url());
    state.requests.push(url.search);
    const status = url.searchParams.get('status');
    if (status === 'running') {
      if (state.runningTotal === null) {
        return route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ code: 'DB_ERROR', message: 'running count unavailable' }) });
      }
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: [runItem('run1830running0000000001', 'running', 'active-one')], next_cursor: null, total: state.runningTotal }),
      });
    }
    if (status === 'queued') {
      if (state.queuedTotal === null) {
        return route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ code: 'DB_ERROR', message: 'queued count unavailable' }) });
      }
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: [], next_cursor: null, total: state.queuedTotal }),
      });
    }
    return route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ items: [], next_cursor: null, total: 0 }),
    });
  });
  await page.route('**/api/runs', (route) => {
    state.requests.push('');
    return route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        items: [runItem('run1830running0000000001', 'running', 'active-one')],
        next_cursor: null,
        total: state.bareTotal,
      }),
    });
  });
  return state;
}

function statValue(page: Page, label: string) {
  return page.locator('.stat-card').filter({ has: page.locator('.stat-label', { hasText: label }) }).locator('.stat-value');
}

test.describe('Dashboard Active count and retry (#1830)', () => {
  test.beforeEach(async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('oxo_onboarded', '1'));
  });

  test('Active adds the server running + queued totals, independent of the first page', async ({ page }) => {
    await stubCommon(page);
    const stub = await stubRuns(page, { requests: [], runningTotal: 5, queuedTotal: 3, bareTotal: 250 });
    await page.route('**/api/health', (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(HEALTH_OK) }),
    );
    await page.goto('/');

    await expect(statValue(page, 'Active')).toHaveText('8', { timeout: 15_000 });
    // Total Runs still comes from the unfiltered server total.
    await expect(statValue(page, 'Total Runs')).toHaveText('250');

    // The filtered totals were requested with limit=1 (a cheap count).
    expect(stub.requests).toContain('?limit=1&status=running');
    expect(stub.requests).toContain('?limit=1&status=queued');
    // The visible first page only carries one running run — the old
    // client-side count would have shown 1.
    await expect(page.locator('.run-table tbody tr')).toHaveCount(1);
  });

  test('a failed filtered count falls back to the visible list instead of a wrong 0', async ({ page }) => {
    await stubCommon(page);
    await stubRuns(page, { requests: [], runningTotal: null, queuedTotal: 7, bareTotal: 250 });
    await page.route('**/api/health', (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(HEALTH_OK) }),
    );
    await page.goto('/');

    // Visible list has one running run; the queued total is discarded because
    // the running one failed (a partial sum would be its own wrong number).
    await expect(statValue(page, 'Active')).toHaveText('1', { timeout: 15_000 });
    await expect(statValue(page, 'Total Runs')).toHaveText('250');
  });

  test('health failure shows an alert retry button that reloads and clears the banner', async ({ page }) => {
    await stubCommon(page);
    await stubRuns(page, { requests: [] });
    let healthOk = false;
    await page.route('**/api/health', (route) => {
      if (!healthOk) return route.abort('failed');
      return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(HEALTH_OK) });
    });
    await page.goto('/');

    const banner = page.locator('.tool-palette-hint.error[role="alert"]');
    await expect(banner).toBeVisible({ timeout: 15_000 });
    await expect(banner).toContainText('Failed to load server health');
    await expect(banner).toHaveAttribute('title', 'Click to retry');
    // It is a real button, not a clickable div.
    expect(await banner.evaluate((el) => el.tagName)).toBe('BUTTON');
    await expect(statValue(page, 'Version')).toHaveText('-');

    // Recovery: clicking the alert re-runs the load and clears the banner.
    healthOk = true;
    await banner.click();
    await expect(banner).toHaveCount(0);
    await expect(statValue(page, 'Version')).toHaveText('9.9.9-test');
    await expect(statValue(page, 'Active')).toHaveText('8');
  });

  test('the health retry button is keyboard-activatable', async ({ page }) => {
    await stubCommon(page);
    await stubRuns(page, { requests: [] });
    let healthOk = false;
    await page.route('**/api/health', (route) => {
      if (!healthOk) return route.abort('failed');
      return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(HEALTH_OK) });
    });
    await page.goto('/');
    const banner = page.locator('.tool-palette-hint.error[role="alert"]');
    await expect(banner).toBeVisible({ timeout: 15_000 });
    healthOk = true;
    await banner.focus();
    await page.keyboard.press('Enter');
    await expect(banner).toHaveCount(0);
    await expect(statValue(page, 'Version')).toHaveText('9.9.9-test');
  });
});
