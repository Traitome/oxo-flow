import { test, expect, type Page } from '@playwright/test';

// Wave 9b issues #1815 and #1825:
//  - run-list cursor walk: "Load older runs" is single-flight with a loading
//    label and drops duplicates; Refresh requests a limit covering the loaded
//    rows and merges instead of collapsing to page 1; failures surface on
//    the action banner; a deep-linked run outside page 1 reads its row from
//    GET /api/runs/:id instead of showing "unknown" (#1815);
//  - Logs / Instances fetch failures render an error with a working Retry
//    instead of the empty state (#1825).

const RUN_A = 'run1815aaaaaaaaaaaaaaaa';
const DEEP = 'run1815dddddddddddddddd';

function runItem(id: string, status = 'completed', minute = 0) {
  return {
    id,
    user_id: 'default',
    pipeline_id: null,
    workflow_name: `wf-${id.slice(-4)}`,
    dry_run: false,
    status,
    phase: status,
    workdir: `/tmp/oxo-flow-e2e/runs/${id}`,
    started_at: null,
    finished_at: null,
    created_at: new Date(Date.UTC(2026, 11, 28, 10, minute, 0)).toISOString(),
  };
}

const MONITOR_STATUS = {
  overall: 'normal',
  alerts: [],
  resource_forecast: {
    cpu_trend: 'normal',
    memory_trend: 'stable',
    disk_trend: 'normal',
    oom_risk: 0,
    timeout_risk: 0,
  },
  estimated_completion: 'Complete',
  eta_state: 'complete',
  eta_seconds: null,
};

const DAG_STATUS = {
  nodes: [
    { id: 'align', label: 'align', status: 'completed', color: '#0f0', started_at: null, duration_ms: 1, exit_code: 0, environment: 'system' },
  ],
  edges: [],
  parallel_groups: [],
  critical_path: [],
  metrics: {
    total_nodes: 1,
    completed_nodes: 1,
    failed_nodes: 0,
    running_nodes: 0,
    pending_nodes: 0,
    skipped_nodes: 0,
    cancelled_nodes: 0,
    eta_ms: null,
  },
};

const REPORT = {
  qc_summary: { total_files: 0, total_size_mb: 0, directories: 0 },
  key_findings: [],
  narrative_md: '',
  caveats: [],
  suggested_next: [],
  file_tree: [],
  charts: [],
};

function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  const promise = new Promise<T>((res) => { resolve = res; });
  return { promise, resolve };
}

async function stubCommon(page: Page) {
  await page.route('**/api/events/ticket', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ ticket: 't', expires_in_secs: 30 }) }),
  );
  await page.route('**/api/events?**', (route) => route.fulfill({ status: 204, body: '' }));
  await page.route('**/api/ai/config', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ provider: 'openai', model: 'm', api_url: 'http://x', is_configured: true }) }),
  );
  await page.route('**/api/ai/config/user', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ user_config: null, configured: true, effective_configured: true, disabled_by_env: false }) }),
  );
  for (const id of [RUN_A, DEEP]) {
    await page.route(`**/api/runs/${id}/ai-status`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(MONITOR_STATUS) }),
    );
    await page.route(`**/api/runs/${id}/report`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(REPORT) }),
    );
    await page.route(`**/api/runs/${id}/dag-status`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(DAG_STATUS) }),
    );
    await page.route(`**/api/runs/${id}/diagnostics`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ failed_nodes: [], warnings: [], resource_bottlenecks: [] }) }),
    );
    await page.route(`**/api/runs/${id}/preview`, (route) =>
      route.fulfill({ status: 404, contentType: 'application/json', body: JSON.stringify({ code: 'NO_PREVIEW', message: 'none' }) }),
    );
  }
}

test.describe('Monitor logs/instances error states (#1825)', () => {
  test('a failed logs fetch shows an alert with Retry instead of the empty state, and Retry recovers', async ({ page }) => {
    await stubCommon(page);
    let logCalls = 0;
    await page.route('**/api/runs', (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ items: [runItem(RUN_A)], next_cursor: null, total: 1 }) }),
    );
    await page.route(`**/api/runs/${RUN_A}`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(runItem(RUN_A)) }),
    );
    await page.route(`**/api/runs/${RUN_A}/logs`, (route) => {
      logCalls += 1;
      if (logCalls === 1) {
        // Network-level failure: the localized fallback ("Failed to load
        // logs") must be shown, not a bare "Failed to fetch".
        return route.abort('failed');
      }
      return route.fulfill({ status: 200, contentType: 'text/plain', body: 'Running: align\nall good\n' });
    });

    await page.goto(`/runs/${RUN_A}`);
    const logsTab = page.getByRole('tab', { name: 'Logs' });
    await expect(logsTab).toBeVisible({ timeout: 15_000 });
    await logsTab.click();

    const alert = page.locator('.tool-palette-hint.error[role="alert"]');
    await expect(alert).toBeVisible();
    await expect(alert).toContainText('Failed to load logs');
    await expect(alert).toContainText('Failed to fetch');
    await expect(page.getByText('No matching log output.')).toHaveCount(0);

    await alert.getByRole('button', { name: 'Retry' }).click();
    await expect(page.locator('.log-view')).toContainText('Running: align');
    await expect(alert).toHaveCount(0);
    expect(logCalls).toBe(2);
  });

  test('a failed instances fetch shows an alert with Retry instead of the empty state, and Retry recovers', async ({ page }) => {
    await stubCommon(page);
    let instanceCalls = 0;
    await page.route('**/api/runs', (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ items: [runItem(RUN_A)], next_cursor: null, total: 1 }) }),
    );
    await page.route(`**/api/runs/${RUN_A}`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(runItem(RUN_A)) }),
    );
    await page.route(`**/api/runs/${RUN_A}/instances`, (route) => {
      instanceCalls += 1;
      if (instanceCalls === 1) {
        return route.fulfill({
          status: 500,
          contentType: 'application/json',
          body: JSON.stringify({ code: 'INTERNAL_ERROR', message: 'instances unavailable' }),
        });
      }
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify([
          { instance: 'align-S1', rule: 'align', sample: 'S1', status: 'completed', duration_ms: 1500, exit_code: 0 },
        ]),
      });
    });

    await page.goto(`/runs/${RUN_A}`);
    const tab = page.getByRole('tab', { name: 'Instances' });
    await expect(tab).toBeVisible({ timeout: 15_000 });
    await tab.click();

    const alert = page.locator('.tool-palette-hint.error[role="alert"]');
    await expect(alert).toBeVisible();
    await expect(alert).toContainText('instances unavailable');
    await alert.getByRole('button', { name: 'Retry' }).click();
    await expect(page.getByText('align-S1')).toBeVisible();
    await expect(alert).toHaveCount(0);
    expect(instanceCalls).toBe(2);
  });
});

test.describe('Monitor run-list pagination (#1815)', () => {
  test('Load older runs is single-flight, deduped, and Refresh asks for the loaded depth and merges', async ({ page }) => {
    await stubCommon(page);
    const page1 = [runItem(RUN_A, 'completed', 10), runItem('run1815bbbbbbbbbbbbbbbb', 'completed', 9)];
    const page2 = [
      // The server repeats one row from page 1: the append must dedupe by id.
      runItem('run1815bbbbbbbbbbbbbbbb', 'completed', 9),
      runItem('run1815cccccccccccccccc', 'completed', 8),
    ];
    const listRequests: string[] = [];
    const loadMoreGate = deferred<void>();
    let gated = false;

    await page.route('**/api/runs?**', async (route) => {
      const url = new URL(route.request().url());
      listRequests.push(url.search);
      const cursor = url.searchParams.get('cursor');
      if (cursor === 'cur-page-2') {
        if (!gated) {
          gated = true;
          await loadMoreGate.promise;
        }
        return route.fulfill({
          status: 200,
          contentType: 'application/json',
          body: JSON.stringify({ items: page2, next_cursor: 'cur-page-3', total: 4 }),
        });
      }
      // Manual Refresh (limit present): returns the first page only, with a
      // non-null cursor so the merge keeps the already-loaded tail rows.
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: page1, next_cursor: 'cur-page-2', total: 4 }),
      });
    });
    await page.route('**/api/runs', (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: page1, next_cursor: 'cur-page-2', total: 4 }),
      }),
    );

    await page.goto('/monitor');
    await expect(page.getByText('Run History')).toBeVisible({ timeout: 15_000 });
    const loadMoreBtn = page.getByRole('button', { name: 'Load older runs' });
    await expect(loadMoreBtn).toBeVisible();
    const listTable = page.locator('.section .run-table');
    await expect(listTable.locator('tbody tr')).toHaveCount(2);

    await loadMoreBtn.click();
    // While the page request is in flight the button is disabled and shows
    // the loading label; a second click cannot send another request.
    const loadingBtn = page.getByRole('button', { name: 'Loading older runs…' });
    await expect(loadingBtn).toBeDisabled();
    expect(listRequests.filter((q) => q.includes('cur-page-2'))).toHaveLength(1);
    await loadingBtn.click({ force: true }).catch(() => { /* disabled: no click dispatched */ });

    loadMoreGate.resolve();
    await expect(page.getByRole('button', { name: 'Load older runs' })).toBeEnabled();
    // 2 + 2 with one duplicated id => 3 unique rows.
    await expect(listTable.locator('tbody tr')).toHaveCount(3);
    expect(listRequests.filter((q) => q.includes('cur-page-2'))).toHaveLength(1);

    // Manual Refresh: requests a limit covering the 3 loaded rows and keeps
    // the second-page row in the list (merge, not replace).
    await page.getByRole('button', { name: 'Refresh' }).click();
    await expect.poll(() => listRequests.some((q) => q.includes('limit='))).toBe(true);
    const refreshQuery = listRequests.find((q) => q.includes('limit=')) ?? '';
    const limit = Number(new URLSearchParams(refreshQuery).get('limit'));
    expect(limit).toBeGreaterThanOrEqual(100);
    await expect(listTable.locator('tbody tr')).toHaveCount(3);
    await expect(listTable).toContainText('run1815c');
  });

  test('a failed Refresh surfaces on the action banner', async ({ page }) => {
    await stubCommon(page);
    let mode: 'empty' | 'init' | 'refresh-fail' = 'empty';
    let directCalls = 0;
    await page.route('**/api/runs?**', (route) => {
      const url = new URL(route.request().url());
      // Initial list is the bare `/api/runs` (no query) -> falls through to
      // the handler below; any explicit limit is the manual Refresh.
      if (url.searchParams.get('limit')) {
        directCalls += 1;
        if (mode === 'refresh-fail') {
          return route.fulfill({
            status: 500,
            contentType: 'application/json',
            body: JSON.stringify({ code: 'INTERNAL_ERROR', message: 'db locked' }),
          });
        }
      }
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: [runItem(RUN_A)], next_cursor: null, total: 1 }),
      });
    });
    await page.route('**/api/runs', (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: [runItem(RUN_A)], next_cursor: null, total: 1 }),
      }),
    );

    await page.goto('/monitor');
    await expect(page.getByText('Run History')).toBeVisible({ timeout: 15_000 });
    await expect(page.locator('.run-table tbody tr')).toHaveCount(1);
    mode = 'refresh-fail';
    await page.getByRole('button', { name: 'Refresh' }).click();
    const banner = page.locator('.tool-palette-hint.error[role="alert"]');
    await expect(banner).toContainText('db locked');
    // The previous list stays visible on a failed refresh.
    await expect(page.locator('.run-table tbody tr')).toHaveCount(1);
    expect(directCalls).toBeGreaterThanOrEqual(1);
  });

  test('a failed Load more page surfaces on the action banner', async ({ page }) => {
    await stubCommon(page);
    await page.route('**/api/runs?**', (route) => {
      const url = new URL(route.request().url());
      if (url.searchParams.get('cursor')) {
        return route.fulfill({
          status: 500,
          contentType: 'application/json',
          body: JSON.stringify({ code: 'INTERNAL_ERROR', message: 'cursor expired' }),
        });
      }
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: [runItem(RUN_A)], next_cursor: 'cur-page-2', total: 2 }),
      });
    });
    await page.route('**/api/runs', (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: [runItem(RUN_A)], next_cursor: 'cur-page-2', total: 2 }),
      }),
    );

    await page.goto('/monitor');
    const loadMore = page.getByRole('button', { name: 'Load older runs' });
    await expect(loadMore).toBeVisible({ timeout: 15_000 });
    await loadMore.click();
    const banner = page.locator('.tool-palette-hint.error[role="alert"]');
    await expect(banner).toContainText('cursor expired');
    // The list and cursor are unchanged, so the button can be retried.
    await expect(page.locator('.run-table tbody tr')).toHaveCount(1);
    await expect(page.getByRole('button', { name: 'Load older runs' })).toBeEnabled();
  });

  test('a deep link to a run outside the loaded page reads its header row from GET /api/runs/:id', async ({ page }) => {
    await stubCommon(page);
    await page.route('**/api/runs', (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: [runItem(RUN_A)], next_cursor: null, total: 1 }),
      }),
    );
    await page.route(`**/api/runs/${DEEP}`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(runItem(DEEP, 'failed')) }),
    );
    await page.goto(`/runs/${DEEP}`);
    await expect(page.locator('h3', { hasText: DEEP.slice(0, 8) })).toBeVisible({ timeout: 15_000 });
    // Header status comes from the loaded detail, not "unknown".
    const detailCard = page.locator('.dash-card', { has: page.locator('h3', { hasText: DEEP.slice(0, 8) }) });
    await expect(detailCard).toContainText('Status:');
    await expect(detailCard.locator('.status-badge').first()).toHaveText('failed');
    await expect(detailCard).toContainText('Phase: failed');
  });
});
