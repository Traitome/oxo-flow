import { test, expect, type Page, type Route } from '@playwright/test';

// Issue #1818: the three dialogs that used to hand-roll `.modal-overlay`
// (editor Data & Sample Sheet Workbench, editor Engine & Data Safety, run
// file preview) now use the shared Modal: initial focus moves inside the
// dialog, Tab cycles within it, Escape and backdrop click close it, and
// focus returns to the opener on close.

const RUN_ID = 'run1818aaaaaaaaaaaaaaaa';

const RUN_ITEM = {
  id: RUN_ID,
  user_id: 'default',
  pipeline_id: null,
  workflow_name: 'modal-demo',
  dry_run: false,
  status: 'completed',
  phase: 'completed',
  workdir: `/tmp/oxo-flow-e2e/runs/${RUN_ID}`,
  started_at: null,
  finished_at: null,
  created_at: new Date().toISOString(),
};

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

const REPORT = {
  qc_summary: { total_files: 1, total_size_mb: 0.1, directories: 0 },
  key_findings: [],
  narrative_md: '',
  caveats: [],
  suggested_next: [],
  file_tree: [{ path: `${RUN_ID}/summary.txt`, name: 'summary.txt', size_bytes: 24, is_dir: false }],
  charts: [],
};

const DIAGNOSTICS = { failed_nodes: [], warnings: [], resource_bottlenecks: [] };

async function stubRunForPreview(page: Page) {
  await page.route('**/api/runs', (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ items: [RUN_ITEM], next_cursor: null, total: 1 }),
    }),
  );
  await page.route(`**/api/runs/${RUN_ID}`, (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(RUN_ITEM) }),
  );
  await page.route(`**/api/runs/${RUN_ID}/ai-status`, (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(MONITOR_STATUS) }),
  );
  await page.route(`**/api/runs/${RUN_ID}/report`, (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(REPORT) }),
  );
  await page.route(`**/api/runs/${RUN_ID}/dag-status`, (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(DAG_STATUS) }),
  );
  await page.route(`**/api/runs/${RUN_ID}/diagnostics`, (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(DIAGNOSTICS) }),
  );
  await page.route(`**/api/runs/${RUN_ID}/preview`, (route) =>
    route.fulfill({ status: 404, contentType: 'application/json', body: JSON.stringify({ code: 'NO_PREVIEW', message: 'none' }) }),
  );
  await page.route(`**/api/runs/${RUN_ID}/files?**`, (route: Route) => {
    const url = new URL(route.request().url());
    if (url.searchParams.get('preview') === 'true') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          name: 'summary.txt',
          size_bytes: 24,
          mime: 'text/plain',
          truncated: false,
          content: 'e2e preview text line',
        }),
      });
    }
    return route.fulfill({ status: 200, contentType: 'text/plain', body: 'raw' });
  });
}

/** The dialog holds focus; `Tab` from the last focusable wraps to the first. */
async function expectFocusTrapped(page: Page, dialogSelector: string) {
  const inside = await page.evaluate((sel) => {
    const dialog = document.querySelector(sel);
    return Boolean(dialog && dialog.contains(document.activeElement));
  }, dialogSelector);
  expect(inside).toBe(true);

  for (let i = 0; i < 6; i++) {
    await page.keyboard.press('Tab');
    const stillInside = await page.evaluate((sel) => {
      const dialog = document.querySelector(sel);
      return Boolean(dialog && dialog.contains(document.activeElement));
    }, dialogSelector);
    expect(stillInside).toBe(true);
  }
  await page.keyboard.press('Shift+Tab');
  const afterShiftTab = await page.evaluate((sel) => {
    const dialog = document.querySelector(sel);
    return Boolean(dialog && dialog.contains(document.activeElement));
  }, dialogSelector);
  expect(afterShiftTab).toBe(true);
}

test.describe('Editor dialogs use the shared Modal (#1818)', () => {
  test.beforeEach(async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('oxo_editor_mode', 'canvas'));
  });

  test('Data & Sample Sheet Workbench: focus moves in, Tab traps, Escape closes and restores focus', async ({ page }) => {
    await page.goto('/editor');
    const opener = page.getByRole('button', { name: 'Data & Samples' });
    await expect(opener).toBeVisible({ timeout: 15_000 });
    await opener.click();

    const dialog = page.getByRole('dialog', { name: /Data & Sample Sheet Workbench/i });
    await expect(dialog).toBeVisible();
    await expect(dialog).toHaveAttribute('aria-modal', 'true');
    await expect(dialog).toHaveAttribute('aria-labelledby', 'data-modal-title');
    await expect(page.locator('.modal-dialog#data-modal-title, #data-modal-title')).toHaveCount(1);
    await expect(page.locator('#data-modal-title')).toHaveText('Data & Sample Sheet Workbench');

    // Initial focus goes inside the dialog (the close button, first focusable).
    await expect(dialog.getByRole('button', { name: 'Close' })).toBeFocused();
    await expectFocusTrapped(page, '.modal-dialog');

    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(opener).toBeFocused();
  });

  test('Engine & Data Safety: focus moves in, Tab traps, Escape closes and restores focus', async ({ page }) => {
    await page.goto('/editor');
    const opener = page.getByRole('button', { name: 'Engine & Safety' });
    await expect(opener).toBeVisible({ timeout: 15_000 });
    await opener.click();

    const dialog = page.getByRole('dialog', { name: /Engine & Data Safety/i });
    await expect(dialog).toBeVisible();
    await expect(dialog).toHaveAttribute('aria-modal', 'true');
    await expect(dialog).toHaveAttribute('aria-labelledby', 'engine-modal-title');
    await expect(page.locator('#engine-modal-title')).toHaveText('Engine & Data Safety ([engine])');
    await expect(dialog.locator('pre.code-block')).toBeVisible();
    await expect(dialog.getByRole('button', { name: 'Close' })).toBeFocused();
    await expectFocusTrapped(page, '.modal-dialog');

    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(opener).toBeFocused();
  });

  test('Backdrop click and the Close button both close the dialog and restore focus', async ({ page }) => {
    await page.goto('/editor');
    const opener = page.getByRole('button', { name: 'Data & Samples' });
    await expect(opener).toBeVisible({ timeout: 15_000 });
    await opener.click();
    const dialog = page.getByRole('dialog', { name: /Data & Sample Sheet Workbench/i });
    await expect(dialog).toBeVisible();

    // Click the overlay outside the dialog panel (top-left corner).
    await page.locator('.modal-overlay').click({ position: { x: 4, y: 4 } });
    await expect(dialog).toHaveCount(0);
    await expect(opener).toBeFocused();

    // Re-open via the Close button.
    await opener.click();
    await expect(dialog).toBeVisible();
    await dialog.getByRole('button', { name: 'Close' }).click();
    await expect(dialog).toHaveCount(0);
    await expect(opener).toBeFocused();
  });
});

test.describe('Monitor file preview dialog uses the shared Modal (#1818)', () => {
  test('focus moves in, Tab traps, Escape closes and restores focus to Preview', async ({ page }) => {
    await stubRunForPreview(page);
    await page.goto(`/runs/${RUN_ID}`);
    const reportTab = page.getByRole('tab', { name: /^Report$/ });
    await expect(reportTab).toBeVisible({ timeout: 15_000 });
    await reportTab.click();

    const previewBtn = page.locator('tr', { hasText: 'summary.txt' }).getByRole('button', { name: /Preview/ });
    await expect(previewBtn).toBeVisible({ timeout: 15_000 });
    await previewBtn.click();

    const dialog = page.getByRole('dialog', { name: 'summary.txt' });
    await expect(dialog).toBeVisible();
    await expect(dialog).toHaveAttribute('aria-modal', 'true');
    await expect(dialog.locator('pre')).toContainText('e2e preview text line');
    await expect(dialog.getByRole('button', { name: 'Close' })).toBeFocused();
    await expectFocusTrapped(page, '.modal-dialog');

    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(previewBtn).toBeFocused();

    // Backdrop click closes it as well, and Close restores focus too.
    await previewBtn.click();
    await expect(dialog).toBeVisible();
    await page.locator('.modal-overlay').click({ position: { x: 4, y: 4 } });
    await expect(dialog).toHaveCount(0);
    await expect(previewBtn).toBeFocused();

    await previewBtn.click();
    await expect(dialog).toBeVisible();
    await dialog.getByRole('button', { name: 'Close' }).click();
    await expect(dialog).toHaveCount(0);
    await expect(previewBtn).toBeFocused();
  });
});
