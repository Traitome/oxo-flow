import { test, expect, type Page } from '@playwright/test';

// Issue #1895 (frontend polish):
//  - a 401 with no stored token is a first visit, not a broken session:
//    the login page must say "Sign in to continue" (reason=auth-required),
//    while an expired stored token keeps its own notice and an explicit
//    `reason=invalid` deep link stays accepted;
//  - GET /api/runs/:id/preview is requested ONLY when the selected run is a
//    dry-run preview — decided from the run-list row or GET /api/runs/:id
//    detail already loaded, never by probing the preview endpoint;
//  - status and dry badges render as separate words ("completed dry"), with
//    a real gap between them and no table layout regression.

const DRY_RUN = 'run1895dryrunaaaaaaaaaa';
const NORMAL_RUN = 'run1895normalbbbbbbbbbb';
const DEEP_DRY = 'run1895deepdrycccccccccc';

function runItem(id: string, status = 'completed', dryRun = false) {
  return {
    id,
    user_id: 'default',
    pipeline_id: null,
    workflow_name: 'wf-1895',
    dry_run: dryRun,
    status,
    phase: status,
    workdir: `/tmp/oxo-flow-e2e/runs/${id}`,
    started_at: null,
    finished_at: null,
    created_at: new Date().toISOString(),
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

const REPORT = {
  qc_summary: {},
  key_findings: [],
  narrative_md: '',
  caveats: [],
  suggested_next: [],
  file_tree: [],
  charts: [],
};

const DAG_STATUS = {
  nodes: [],
  edges: [],
  parallel_groups: [],
  critical_path: [],
  metrics: {
    total_nodes: 0,
    completed_nodes: 0,
    failed_nodes: 0,
    running_nodes: 0,
    pending_nodes: 0,
    skipped_nodes: 0,
    cancelled_nodes: 0,
    eta_ms: null,
  },
};

const PREVIEW = {
  checkpoint_preview: {
    summary: { will_run: 2, will_skip: 1, protected_outside: 0 },
    plan: [{ name: 'qc', status: 'will-run' }, { name: 'align', status: 'will-skip' }],
    cascade_chains: [],
  },
  execution_order: ['qc'],
};

/** Stub the four always-fetched detail panes plus the reports list. */
async function stubDetailPanes(page: Page) {
  await page.route('**/api/events?**', (route) => route.fulfill({ status: 204, body: '' }));
  for (const id of [DRY_RUN, NORMAL_RUN, DEEP_DRY]) {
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
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ failed_nodes: [], warnings: [], resource_bottlenecks: [] }),
      }),
    );
  }
}

/** Record every preview request (GET /api/runs/<id>/preview) and answer it. */
async function trackPreview(page: Page): Promise<string[]> {
  const previewRequests: string[] = [];
  await page.route('**/api/runs/*/preview', (route) => {
    const url = new URL(route.request().url());
    previewRequests.push(url.pathname);
    return route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(PREVIEW),
    });
  });
  return previewRequests;
}

test.describe('Issue #1895: first-visit login copy', () => {
  test('a 401 with no stored token lands on sign-in-to-continue, not an invalid-session notice', async ({ page }) => {
    // Any 401 on the run list behaves like the team/hpc require_auth gate
    // answering an unauthenticated request (AUTH_REQUIRED: no token sent).
    await page.route('**/api/runs', (route) =>
      route.fulfill({
        status: 401,
        contentType: 'application/json',
        body: JSON.stringify({
          code: 'AUTH_REQUIRED',
          message: 'Authentication required in team/hpc mode',
          detail: null,
          suggestion: 'Login at POST /api/auth/login to obtain a session token',
        }),
      }),
    );

    await page.goto('/runs');
    await expect(page).toHaveURL(/\/login\?reason=auth-required/, { timeout: 15_000 });
    await expect(page.getByText('Sign in to continue')).toBeVisible();
    await expect(page.getByText('Sign-in is no longer valid — sign in again.')).toHaveCount(0);
    await expect(page.getByText('Session expired — sign in again.')).toHaveCount(0);
  });

  test('an expired stored token keeps the expiry notice', async ({ page }) => {
    await page.route('**/api/runs', (route) =>
      route.fulfill({
        status: 401,
        contentType: 'application/json',
        body: JSON.stringify({
          code: 'INVALID_TOKEN',
          message: 'Invalid or expired session token',
          detail: null,
          suggestion: 'Login again at POST /api/auth/login to obtain a fresh token',
        }),
      }),
    );
    // Seed a token after load (addInitScript would re-seed it after the
    // redirect cleared it), so the 401 is the rejected-stored-token case.
    await page.goto('/');
    await page.evaluate(() => localStorage.setItem('oxo_token', 'stale-session-token'));
    await page.goto('/runs');

    await expect(page).toHaveURL(/\/login\?reason=expired/, { timeout: 15_000 });
    await expect(page.getByText('Session expired — sign in again.')).toBeVisible();
    await expect(page.getByText('Sign in to continue')).toHaveCount(0);
  });

  test('the legacy reason=invalid link is still accepted for compatibility', async ({ page }) => {
    await page.goto('/login?reason=invalid');
    await expect(page.getByText('Sign-in is no longer valid — sign in again.')).toBeVisible();
  });

  test('the zh locale has a natural twin for the first-visit notice', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('oxo_lang', 'zh'));
    await page.goto('/login?reason=auth-required');
    await expect(page.getByText('请登录以继续')).toBeVisible();
    await expect(page.getByText('登录状态已失效')).toHaveCount(0);
  });
});

test.describe('Issue #1895: dry-run-only preview fetch', () => {
  test('a dry-run list row loads the preview; selecting a non-dry run never requests /preview', async ({ page }) => {
    await stubDetailPanes(page);
    const previewRequests = await trackPreview(page);
    await page.route('**/api/runs', (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          items: [runItem(DRY_RUN, 'completed', true), runItem(NORMAL_RUN, 'completed', false)],
          next_cursor: null,
          total: 2,
        }),
      }),
    );
    await page.goto('/runs');
    // Selecting the dry-run row (in-page navigation to /runs/:id) fires the
    // preview once and renders the preview card.
    await page.locator('tr', { hasText: DRY_RUN.slice(0, 8) }).getByRole('button').click();
    await expect(page.getByText('Dry-run preview')).toBeVisible({ timeout: 15_000 });
    await expect(page.getByText('2 will run')).toBeVisible();
    expect(previewRequests).toEqual([`/api/runs/${DRY_RUN}/preview`]);

    // Switch to the non-dry run: no new preview request, and the preview card
    // disappears (never shows run A's plan for run B).
    await page.locator('tr', { hasText: NORMAL_RUN.slice(0, 8) }).getByRole('button').click();
    await expect(page).toHaveURL(new RegExp(`/runs/${NORMAL_RUN}`));
    await expect(page.getByText('2 will run')).toHaveCount(0);
    await page.waitForTimeout(300);
    expect(previewRequests).toEqual([`/api/runs/${DRY_RUN}/preview`]);
  });

  test('a deep link to a dry-run run outside the loaded list loads the preview once dry_run is known', async ({ page }) => {
    await stubDetailPanes(page);
    const previewRequests = await trackPreview(page);
    await page.route('**/api/runs', (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: [runItem(NORMAL_RUN)], next_cursor: null, total: 1 }),
      }),
    );
    await page.route(`**/api/runs/${DEEP_DRY}`, (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(runItem(DEEP_DRY, 'completed', true)),
      }),
    );

    // The preview endpoint is requested only after GET /api/runs/:id names
    // the run a dry-run preview.
    await page.goto(`/runs/${DEEP_DRY}`);
    await expect(page.getByText('2 will run')).toBeVisible({ timeout: 15_000 });
    expect(previewRequests).toEqual([`/api/runs/${DEEP_DRY}/preview`]);
  });

  test('a deep link to a non-dry run outside the loaded list never requests /preview', async ({ page }) => {
    await stubDetailPanes(page);
    const previewRequests = await trackPreview(page);
    await page.route('**/api/runs', (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: [runItem(DRY_RUN, 'completed', true)], next_cursor: null, total: 1 }),
      }),
    );
    await page.route(`**/api/runs/${DEEP_DRY}`, (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(runItem(DEEP_DRY, 'completed', false)),
      }),
    );

    await page.goto(`/runs/${DEEP_DRY}`);
    await expect(page.getByText('Dry-run preview')).toHaveCount(0);
    // Let the detail row arrive (the header reads the fetched workflow name).
    await page.waitForTimeout(500);
    expect(previewRequests).toEqual([]);
  });
});

test.describe('Issue #1895: separated status and dry badges', () => {
  test('the dry-run row renders "completed dry" as separate words with a visible gap', async ({ page }) => {
    await stubDetailPanes(page);
    await trackPreview(page);
    await page.route('**/api/runs', (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          items: [runItem(DRY_RUN, 'completed', true), runItem(NORMAL_RUN, 'completed', false)],
          next_cursor: null,
          total: 2,
        }),
      }),
    );

    await page.goto('/runs');
    const dryRow = page.locator('tr', { hasText: DRY_RUN.slice(0, 8) });
    const statusCell = dryRow.locator('td').nth(1);
    const statusBadge = statusCell.locator('.status-badge.completed');
    const dryBadge = statusCell.locator('.status-badge.skipped');
    await expect(statusBadge).toHaveText('completed');
    await expect(dryBadge).toHaveText('dry');

    // Text content is a space-separated phrase, not "completeddry".
    expect((await statusCell.textContent())?.replace(/\s+/g, ' ').trim()).toBe('completed dry');
    expect(await statusCell.textContent()).not.toContain('completeddry');
    await expect(statusCell.getByText('completed dry')).toHaveCount(1);

    // The two badges sit side by side with a real gap (>= 3px) and share a row.
    const a = await statusBadge.boundingBox();
    const b = await dryBadge.boundingBox();
    expect(a).not.toBeNull();
    expect(b).not.toBeNull();
    if (a && b) {
      expect(b.x - (a.x + a.width)).toBeGreaterThanOrEqual(3);
      expect(Math.abs((a.y + a.height / 2) - (b.y + b.height / 2))).toBeLessThan(2);
    }

    // No table layout regression: the non-dry row keeps a single badge and
    // both rows stay inside the table frame.
    const normalRow = page.locator('tr', { hasText: NORMAL_RUN.slice(0, 8) });
    await expect(normalRow.locator('.status-badge')).toHaveCount(1);
    const tableBox = await page.locator('table.run-table').boundingBox();
    const cellBox = await statusCell.boundingBox();
    expect(tableBox).not.toBeNull();
    expect(cellBox).not.toBeNull();
    if (tableBox && cellBox) {
      expect(cellBox.x).toBeGreaterThanOrEqual(tableBox.x - 1);
      expect(cellBox.x + cellBox.width).toBeLessThanOrEqual(tableBox.x + tableBox.width + 1);
    }
  });
});
