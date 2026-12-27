import { test, expect, type Page, type Route } from '@playwright/test';

// Issue #1761: run file Preview is content-type discriminated. Text files
// arrive as a JSON envelope, images as raw image/* bytes (rendered in an
// <img> from an object URL), and other types answer 415 NO_PREVIEW, which
// renders the unsupported note instead of the failure banner.

const RUN_ID = 'run1761aaaaaaaaaaaaaaaa';

const RUN_ITEM = {
  id: RUN_ID,
  user_id: 'default',
  pipeline_id: null,
  workflow_name: 'preview-demo',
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
  qc_summary: { total_files: 3, total_size_mb: 0.1, directories: 0 },
  key_findings: [],
  narrative_md: '',
  caveats: [],
  suggested_next: [],
  file_tree: [
    { path: `${RUN_ID}/plot.png`, name: 'plot.png', size_bytes: 68, is_dir: false },
    { path: `${RUN_ID}/summary.txt`, name: 'summary.txt', size_bytes: 24, is_dir: false },
    { path: `${RUN_ID}/reads.bam.bai`, name: 'reads.bam.bai', size_bytes: 1200, is_dir: false },
  ],
  charts: [],
};

const DIAGNOSTICS = { failed_nodes: [], warnings: [], resource_bottlenecks: [] };

// Minimal valid 1x1 PNG (transparent pixel).
const PNG_BYTES = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=',
  'base64',
);

async function stubRun(page: Page) {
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
    const preview = url.searchParams.get('preview') === 'true';
    const relPath = url.searchParams.get('path') ?? '';
    const name = relPath.split('/').pop() ?? relPath;
    if (preview) {
      if (name === 'plot.png') {
        return route.fulfill({ status: 200, contentType: 'image/png', body: PNG_BYTES });
      }
      if (name === 'summary.txt') {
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
      return route.fulfill({
        status: 415,
        contentType: 'application/json',
        body: JSON.stringify({
          code: 'NO_PREVIEW',
          message: `No preview for ${name} — download the file instead`,
        }),
      });
    }
    return route.fulfill({ status: 200, contentType: 'text/plain', body: 'raw' });
  });
}

async function openReportFiles(page: Page) {
  await page.goto(`/runs/${RUN_ID}`);
  const reportTab = page.getByRole('tab', { name: /^Report$/ });
  await expect(reportTab).toBeVisible({ timeout: 15_000 });
  await reportTab.click();
  await expect(page.getByText('plot.png')).toBeVisible({ timeout: 15_000 });
}

test.describe('Run file preview (issue #1761)', () => {
  test('image preview renders an <img>; text renders <pre>; binary shows the unsupported note', async ({ page }) => {
    await stubRun(page);
    await openReportFiles(page);

    // Image row: object URL → <img alt="plot.png">.
    await page.locator('tr', { hasText: 'plot.png' }).getByRole('button', { name: /Preview/ }).click();
    const img = page.locator('.modal-dialog img');
    await expect(img).toBeVisible();
    await expect(img).toHaveAttribute('alt', 'plot.png');
    expect(await img.getAttribute('src')).toMatch(/^blob:/);
    // Close the modal.
    await page.locator('.modal-dialog').getByRole('button', { name: 'Close' }).click();
    await expect(page.locator('.modal-dialog')).toHaveCount(0);

    // Text row: JSON envelope → <pre>.
    await page.locator('tr', { hasText: 'summary.txt' }).getByRole('button', { name: /Preview/ }).click();
    await expect(page.locator('.modal-dialog pre')).toContainText('e2e preview text line');
    await page.locator('.modal-dialog').getByRole('button', { name: 'Close' }).click();
    await expect(page.locator('.modal-dialog')).toHaveCount(0);

    // Binary row: 415 NO_PREVIEW → the unsupported note, not the error banner.
    await page.locator('tr', { hasText: 'reads.bam.bai' }).getByRole('button', { name: /Preview/ }).click();
    await expect(page.getByTestId('preview-unsupported')).toBeVisible();
    await expect(page.getByTestId('preview-unsupported')).toContainText('No preview for this file type');
    await expect(page.locator('.tool-palette-hint.error')).toHaveCount(0);
  });
});
