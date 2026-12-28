import { test, expect, type Page } from '@playwright/test';

// Wave 9b issue #1825 (polling + SSE reconnect):
//  - the fallback status poll runs on EVERY tab (5 s on Monitor, 15 s
//    elsewhere), so a dead SSE stream degrades to polling instead of silence;
//  - SSE reconnect uses capped exponential backoff and never gives up while
//    the page is mounted (the old loop stopped after 5 reconnects).
//
// Timers are driven by Playwright's clock so the test is deterministic and
// fast; network routes stay real.

const RUN_A = 'run1825aaaaaaaaaaaaaaaa';

function runItem(id: string) {
  return {
    id,
    user_id: 'default',
    pipeline_id: null,
    workflow_name: 'poll-demo',
    dry_run: false,
    status: 'running',
    phase: 'running',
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
  estimated_completion: null,
  eta_state: 'unknown',
  eta_seconds: null,
};

const EMPTY_DAG = {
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
  qc_summary: { total_files: 0, total_size_mb: 0, directories: 0 },
  key_findings: [],
  narrative_md: '',
  caveats: [],
  suggested_next: [],
  file_tree: [],
  charts: [],
};

interface Counters {
  statusCalls: number;
  ticketCalls: number;
}

async function stubMonitor(page: Page): Promise<Counters> {
  const counters: Counters = { statusCalls: 0, ticketCalls: 0 };
  await page.route('**/api/events/ticket', (route) => {
    counters.ticketCalls += 1;
    return route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ ticket: `t-${counters.ticketCalls}`, expires_in_secs: 30 }),
    });
  });
  // The SSE stream answers 204 (no stream): EventSource fires an error and
  // the hook schedules a reconnect with backoff.
  await page.route('**/api/events?**', (route) => route.fulfill({ status: 204, body: '' }));
  await page.route('**/api/ai/config', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ provider: 'openai', model: 'm', api_url: 'http://x', is_configured: true }) }),
  );
  await page.route('**/api/ai/config/user', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ user_config: null, configured: true, effective_configured: true, disabled_by_env: false }) }),
  );
  await page.route('**/api/runs', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ items: [runItem(RUN_A)], next_cursor: null, total: 1 }) }),
  );
  await page.route(`**/api/runs/${RUN_A}`, (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(runItem(RUN_A)) }),
  );
  await page.route(`**/api/runs/${RUN_A}/ai-status`, (route) => {
    counters.statusCalls += 1;
    return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(MONITOR_STATUS) });
  });
  await page.route(`**/api/runs/${RUN_A}/report`, (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(REPORT) }),
  );
  await page.route(`**/api/runs/${RUN_A}/dag-status`, (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(EMPTY_DAG) }),
  );
  await page.route(`**/api/runs/${RUN_A}/diagnostics`, (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ failed_nodes: [], warnings: [], resource_bottlenecks: [] }) }),
  );
  await page.route(`**/api/runs/${RUN_A}/preview`, (route) =>
    route.fulfill({ status: 404, contentType: 'application/json', body: JSON.stringify({ code: 'NO_PREVIEW', message: 'none' }) }),
  );
  return counters;
}

test.describe('Monitor polling and SSE reconnect (#1825)', () => {
  test('the status poll runs on the monitor tab (5 s) and keeps running on other tabs', async ({ page }) => {
    const counters = await stubMonitor(page);
    await page.clock.install();
    await page.goto(`/runs/${RUN_A}`);
    await expect(page.getByRole('tab', { name: 'Report' })).toBeVisible({ timeout: 15_000 });
    // Wait for the selection's initial detail fetch to settle.
    await expect.poll(() => counters.statusCalls).toBeGreaterThanOrEqual(1);
    const afterInitial = counters.statusCalls;

    // 5 s on the Monitor tab: one poll tick.
    await page.clock.runFor(5_000);
    await expect.poll(() => counters.statusCalls).toBeGreaterThanOrEqual(afterInitial + 1);
    const afterMonitorTick = counters.statusCalls;

    // Switch to the Report tab: the poll must NOT be torn down or silenced.
    await page.getByRole('tab', { name: 'Report' }).click();
    await expect(page.getByRole('tab', { name: 'Report' })).toHaveAttribute('aria-selected', 'true');
    await page.clock.runFor(15_000);
    await expect.poll(() => counters.statusCalls).toBeGreaterThanOrEqual(afterMonitorTick + 1);
  });

  test('SSE reconnects with capped backoff and never gives up while mounted', async ({ page }) => {
    const counters = await stubMonitor(page);
    await page.clock.install();
    await page.goto(`/runs/${RUN_A}`);
    await expect(page.getByRole('tab', { name: 'Report' })).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => counters.ticketCalls).toBeGreaterThanOrEqual(1);

    // Step fake time while letting the real ticket/EventSource callbacks
    // settle between steps. 200 s of fake time is far past the old
    // 5-reconnect cap (~40 s); the capped exponential backoff (max 30 s +
    // jitter) yields roughly 9 reconnects, so >= 8 proves "never gives up".
    for (let i = 0; i < 80 && counters.ticketCalls < 8; i += 1) {
      await page.clock.runFor(2_500);
      await page.waitForTimeout(25);
    }
    expect(counters.ticketCalls).toBeGreaterThanOrEqual(8);
  });

  test('switching tabs does not tear down or re-create the SSE stream', async ({ page }) => {
    const counters = await stubMonitor(page);
    await page.clock.install();
    await page.goto(`/runs/${RUN_A}`);
    await expect(page.getByRole('tab', { name: 'Report' })).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => counters.ticketCalls).toBeGreaterThanOrEqual(1);
    // Let the first stream's error settle (no time advanced yet: the
    // reconnect timer cannot have fired).
    await page.waitForTimeout(150);
    const before = counters.ticketCalls;
    await page.getByRole('tab', { name: 'Report' }).click();
    await page.getByRole('tab', { name: 'Diagnostics' }).click();
    await page.getByRole('tab', { name: 'Logs' }).click();
    await page.waitForTimeout(150);
    // Clicking tabs must not mint a fresh ticket (the stream effect depends
    // on the selection only, not the active tab).
    expect(counters.ticketCalls).toBe(before);
  });
});
