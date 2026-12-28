import { test, expect, type Page } from '@playwright/test';

// Issue #1822:
//  - one shared WAI-ARIA Tabs component drives every tab bar (Monitor run
//    sections, Editor left rail, Pipelines views): per-tab id, aria-controls,
//    roving tabindex, ArrowLeft/ArrowRight/Home/End activation, and a
//    tabpanel with aria-labelledby;
//  - the monitor run-list <tr> has no mouse-only click handler (its inner
//    button is the navigation path);
//  - per-run filters (log search, rule filter, "failed only", page size)
//    reset when a different run is selected.

const RUN_A = 'run1822aaaaaaaaaaaaaaaa';
const RUN_B = 'run1822bbbbbbbbbbbbbbbb';

function runItem(id: string, status: string) {
  return {
    id,
    user_id: 'default',
    pipeline_id: null,
    workflow_name: id === RUN_A ? 'run-a' : 'run-b',
    dry_run: false,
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

function dagStatus() {
  return {
    nodes: [
      { id: 'align', label: 'align', status: 'failed', color: '#f00', started_at: null, duration_ms: 1, exit_code: 1, environment: 'system' },
      { id: 'fastqc', label: 'fastqc', status: 'completed', color: '#0f0', started_at: null, duration_ms: 1, exit_code: 0, environment: 'system' },
    ],
    edges: [],
    parallel_groups: [],
    critical_path: [],
    metrics: {
      total_nodes: 2,
      completed_nodes: 1,
      failed_nodes: 1,
      running_nodes: 0,
      pending_nodes: 0,
      skipped_nodes: 0,
      cancelled_nodes: 0,
      eta_ms: null,
    },
  };
}

const REPORT = {
  qc_summary: { total_files: 0, total_size_mb: 0, directories: 0 },
  key_findings: [],
  narrative_md: '',
  caveats: [],
  suggested_next: [],
  file_tree: [],
  charts: [],
};

const DIAGNOSTICS = { failed_nodes: [], warnings: [], resource_bottlenecks: [] };

const LOGS_A = 'Running: align\nalign failed with exit code 1\nRunning: fastqc\nfastqc ok\n';
const LOGS_B = 'Running: align\nalign ok on run b\n';

function instances() {
  return [
    { instance: 'i-1', rule: 'align', sample: 's1', status: 'failed', duration_ms: 1500, exit_code: 1 },
    { instance: 'i-2', rule: 'fastqc', sample: 's1', status: 'completed', duration_ms: 800, exit_code: 0 },
  ];
}

async function stubMonitor(page: Page) {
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
  await page.route('**/api/runs', (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ items: [runItem(RUN_A, 'failed'), runItem(RUN_B, 'completed')], next_cursor: null, total: 2 }),
    }),
  );

  for (const id of [RUN_A, RUN_B]) {
    await page.route(`**/api/runs/${id}`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(runItem(id, id === RUN_A ? 'failed' : 'completed')) }),
    );
    await page.route(`**/api/runs/${id}/ai-status`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(MONITOR_STATUS) }),
    );
    await page.route(`**/api/runs/${id}/report`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(REPORT) }),
    );
    await page.route(`**/api/runs/${id}/dag-status`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(dagStatus()) }),
    );
    await page.route(`**/api/runs/${id}/diagnostics`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(DIAGNOSTICS) }),
    );
    await page.route(`**/api/runs/${id}/preview`, (route) =>
      route.fulfill({ status: 404, contentType: 'application/json', body: JSON.stringify({ code: 'NO_PREVIEW', message: 'none' }) }),
    );
    await page.route(`**/api/runs/${id}/logs`, (route) =>
      route.fulfill({ status: 200, contentType: 'text/plain', body: id === RUN_A ? LOGS_A : LOGS_B }),
    );
    await page.route(`**/api/runs/${id}/instances`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(instances()) }),
    );
  }
}

test.describe('Monitor run sections tabs (#1822)', () => {
  test('arrow keys, Home/End and roving tabindex follow the WAI-ARIA tabs pattern', async ({ page }) => {
    await stubMonitor(page);
    await page.goto(`/runs/${RUN_A}`);
    const tablist = page.getByRole('tablist', { name: 'Run sections' });
    await expect(tablist).toBeVisible({ timeout: 15_000 });

    const monitorTab = page.locator('#monitor-tab-monitor');
    const reportTab = page.locator('#monitor-tab-report');
    const verificationTab = page.locator('#monitor-tab-verification');
    const panel = page.locator('#monitor-panel');

    // Per-tab id / aria-controls / roving tabindex; panel points at the active tab.
    await expect(monitorTab).toHaveAttribute('aria-selected', 'true');
    await expect(monitorTab).toHaveAttribute('aria-controls', 'monitor-panel');
    await expect(monitorTab).toHaveAttribute('tabindex', '0');
    await expect(reportTab).toHaveAttribute('aria-selected', 'false');
    await expect(reportTab).toHaveAttribute('aria-controls', 'monitor-panel');
    await expect(reportTab).toHaveAttribute('tabindex', '-1');
    await expect(panel).toHaveAttribute('role', 'tabpanel');
    await expect(panel).toHaveAttribute('aria-labelledby', 'monitor-tab-monitor');

    // ArrowRight selects and focuses the next tab.
    await monitorTab.focus();
    await page.keyboard.press('ArrowRight');
    await expect(reportTab).toBeFocused();
    await expect(reportTab).toHaveAttribute('aria-selected', 'true');
    await expect(reportTab).toHaveAttribute('tabindex', '0');
    await expect(monitorTab).toHaveAttribute('tabindex', '-1');
    await expect(panel).toHaveAttribute('aria-labelledby', 'monitor-tab-report');

    // ArrowLeft goes back.
    await page.keyboard.press('ArrowLeft');
    await expect(monitorTab).toBeFocused();
    await expect(monitorTab).toHaveAttribute('aria-selected', 'true');

    // End / Home jump to the last / first tab.
    await page.keyboard.press('End');
    await expect(verificationTab).toBeFocused();
    await expect(verificationTab).toHaveAttribute('aria-selected', 'true');
    await expect(panel).toHaveAttribute('aria-labelledby', 'monitor-tab-verification');
    await page.keyboard.press('Home');
    await expect(monitorTab).toBeFocused();
    await expect(monitorTab).toHaveAttribute('aria-selected', 'true');

    // ArrowLeft from the first tab wraps to the last one.
    await page.keyboard.press('ArrowLeft');
    await expect(verificationTab).toBeFocused();
    await expect(verificationTab).toHaveAttribute('aria-selected', 'true');

    // Clicking a tab keeps the panel linked to it.
    await page.locator('#monitor-tab-logs').click();
    await expect(page.locator('#monitor-panel')).toHaveAttribute('aria-labelledby', 'monitor-tab-logs');
    await expect(page.locator('#monitor-tab-logs')).toHaveAttribute('aria-selected', 'true');
    await expect(page.locator('#monitor-tab-logs')).toHaveAttribute('tabindex', '0');
    await expect(page.locator('#monitor-tab-verification')).toHaveAttribute('tabindex', '-1');
  });

  test('clicking a run row cell does not navigate; the row button does', async ({ page }) => {
    await stubMonitor(page);
    await page.goto(`/runs/${RUN_A}`);
    await expect(page.getByRole('tablist', { name: 'Run sections' })).toBeVisible({ timeout: 15_000 });

    const rowB = page.locator('.section .run-table tbody tr', { hasText: RUN_B.slice(0, 8) });
    await expect(rowB).toBeVisible();
    // Mouse-only rows are gone: clicking the non-interactive cell keeps the route.
    await rowB.locator('td.mono').click();
    await page.waitForTimeout(200);
    await expect(page).toHaveURL(new RegExp(`/runs/${RUN_A}$`));

    // The inner button is the navigation path.
    await rowB.getByRole('button').click();
    await expect(page).toHaveURL(new RegExp(`/runs/${RUN_B}$`));
  });

  test('per-run filters reset when another run is selected', async ({ page }) => {
    await stubMonitor(page);
    await page.goto(`/runs/${RUN_A}`);
    const logsTab = page.locator('#monitor-tab-logs');
    await expect(logsTab).toBeVisible({ timeout: 15_000 });

    // On run A: filter logs by query + rule, then hide non-failed instances.
    await logsTab.click();
    const logSearch = page.locator('input.search-input[placeholder="Search logs…"]');
    const ruleSelect = page.getByLabel('Filter by rule');
    await expect(logSearch).toBeVisible({ timeout: 15_000 });
    await logSearch.fill('fastqc');
    await ruleSelect.selectOption('fastqc');
    await expect(page.locator('.log-view')).toContainText('fastqc ok');
    await expect(page.locator('.log-view')).not.toContainText('align failed');

    await page.locator('#monitor-tab-instances').click();
    const onlyFailed = page.getByLabel('Show failed only');
    await expect(onlyFailed).toBeVisible({ timeout: 15_000 });
    await onlyFailed.check();
    await expect(page.locator('#monitor-panel .run-table tbody tr')).toHaveCount(1);

    // Select run B via its row button.
    await page.locator('.section .run-table tbody tr', { hasText: RUN_B.slice(0, 8) }).getByRole('button').click();
    await expect(page).toHaveURL(new RegExp(`/runs/${RUN_B}$`));

    // The tab resets to Monitor, and the Logs tab starts with empty filters.
    await expect(page.locator('#monitor-tab-monitor')).toHaveAttribute('aria-selected', 'true');
    await page.locator('#monitor-tab-logs').click();
    await expect(logSearch).toHaveValue('');
    await expect(ruleSelect).toHaveValue('');

    // Instances starts with "Show failed only" unchecked and shows every row.
    await page.locator('#monitor-tab-instances').click();
    await expect(page.getByLabel('Show failed only')).not.toBeChecked();
    await expect(page.locator('#monitor-panel .run-table tbody tr')).toHaveCount(2);
  });
});

test.describe('Pipelines views tabs (#1822)', () => {
  test('arrow keys switch between Templates and My Pipelines and link the panel', async ({ page }) => {
    await page.route('**/api/templates', (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([]) }),
    );
    await page.route('**/api/pipelines', (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([]) }),
    );
    await page.goto('/pipelines');
    const tablist = page.getByRole('tablist', { name: 'Pipeline views' });
    await expect(tablist).toBeVisible({ timeout: 15_000 });

    const templatesTab = page.locator('#pipelines-tab-templates');
    const mineTab = page.locator('#pipelines-tab-mine');
    const panel = page.locator('#pipelines-panel');
    await expect(templatesTab).toHaveAttribute('aria-selected', 'true');
    await expect(templatesTab).toHaveAttribute('tabindex', '0');
    await expect(templatesTab).toHaveAttribute('aria-controls', 'pipelines-panel');
    await expect(mineTab).toHaveAttribute('tabindex', '-1');
    await expect(panel).toHaveAttribute('role', 'tabpanel');
    await expect(panel).toHaveAttribute('aria-labelledby', 'pipelines-tab-templates');

    await templatesTab.focus();
    await page.keyboard.press('ArrowRight');
    await expect(mineTab).toBeFocused();
    await expect(mineTab).toHaveAttribute('aria-selected', 'true');
    await expect(mineTab).toHaveAttribute('tabindex', '0');
    await expect(templatesTab).toHaveAttribute('tabindex', '-1');
    await expect(panel).toHaveAttribute('aria-labelledby', 'pipelines-tab-mine');

    await page.keyboard.press('ArrowLeft');
    await expect(templatesTab).toBeFocused();
    await expect(templatesTab).toHaveAttribute('aria-selected', 'true');
    await expect(panel).toHaveAttribute('aria-labelledby', 'pipelines-tab-templates');

    // Wrapping in both directions.
    await page.keyboard.press('ArrowLeft');
    await expect(mineTab).toBeFocused();
    await page.keyboard.press('ArrowRight');
    await expect(templatesTab).toBeFocused();
  });
});

test.describe('Editor left-rail tabs (#1822)', () => {
  test('Tools / Assistant / History tabs support arrow keys and expose the tabpanel', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('oxo_editor_mode', 'canvas'));
    await page.goto('/editor');
    const tablist = page.getByRole('tablist', { name: 'Editor panels' });
    await expect(tablist).toBeVisible({ timeout: 15_000 });

    const paletteTab = page.locator('#editor-left-tab-palette');
    const assistantTab = page.locator('#editor-left-tab-assistant');
    const historyTab = page.locator('#editor-left-tab-history');
    const panel = page.locator('#editor-left-panel');
    await expect(paletteTab).toHaveAttribute('aria-selected', 'true');
    await expect(paletteTab).toHaveAttribute('aria-controls', 'editor-left-panel');
    await expect(assistantTab).toHaveAttribute('tabindex', '-1');
    await expect(panel).toHaveAttribute('role', 'tabpanel');
    await expect(panel).toHaveAttribute('aria-labelledby', 'editor-left-tab-palette');

    await paletteTab.focus();
    await page.keyboard.press('ArrowRight');
    await expect(assistantTab).toBeFocused();
    await expect(assistantTab).toHaveAttribute('aria-selected', 'true');
    await expect(panel).toHaveAttribute('aria-labelledby', 'editor-left-tab-assistant');

    await page.keyboard.press('ArrowRight');
    await expect(historyTab).toBeFocused();
    await expect(historyTab).toHaveAttribute('aria-selected', 'true');
    await expect(panel).toHaveAttribute('aria-labelledby', 'editor-left-tab-history');

    // Wrap forward to the first tab, then back to the last.
    await page.keyboard.press('ArrowRight');
    await expect(paletteTab).toBeFocused();
    await expect(paletteTab).toHaveAttribute('aria-selected', 'true');
    await page.keyboard.press('End');
    await expect(historyTab).toBeFocused();
    await page.keyboard.press('Home');
    await expect(paletteTab).toBeFocused();
    await expect(paletteTab).toHaveAttribute('tabindex', '0');
    await expect(assistantTab).toHaveAttribute('tabindex', '-1');
    await expect(historyTab).toHaveAttribute('tabindex', '-1');
  });
});
