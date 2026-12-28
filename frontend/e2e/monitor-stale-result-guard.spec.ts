import { test, expect, type Page } from '@playwright/test';

// Wave 9b issues #1813, #1814, #1831:
//  - verification / protected-drift results are bound to the selected run;
//    a slow response for run A must never render under run B, and the
//    buttons show a busy/disabled state while in flight (#1813);
//  - the Q&A Enter path shares the single-flight guard and an answer that
//    resolves after the selection changed is dropped (#1814);
//  - the Diagnostics tab offers ONE run-level "AI Explain" action (the
//    backend endpoint is run-scoped), never a per-failed-rule button (#1831).

const RUN_A = 'run1813aaaaaaaaaaaaaaaa';
const RUN_B = 'run1813bbbbbbbbbbbbbbbb';

function runItem(id: string, status = 'failed') {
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

const DAG_STATUS = {
  nodes: [
    { id: 'align', label: 'align', status: 'failed', color: '#f00', started_at: null, duration_ms: 1, exit_code: 1, environment: 'system' },
    { id: 'fastqc', label: 'fastqc', status: 'failed', color: '#f00', started_at: null, duration_ms: 1, exit_code: 1, environment: 'system' },
  ],
  edges: [],
  parallel_groups: [],
  critical_path: [],
  metrics: {
    total_nodes: 2,
    completed_nodes: 0,
    failed_nodes: 2,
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

const DIAGNOSTICS_TWO_FAILED = {
  failed_nodes: [
    {
      rule: 'align',
      error_pattern: 'exit code 1',
      likely_cause: 'Alignment failed.',
      suggestions: ['Check the reference index.'],
      relevant_log_lines: [],
    },
    {
      rule: 'fastqc',
      error_pattern: 'exit code 1',
      likely_cause: 'FastQC failed.',
      suggestions: ['Check the input FASTQ.'],
      relevant_log_lines: [],
    },
  ],
  warnings: [],
  resource_bottlenecks: [],
};

function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  const promise = new Promise<T>((res) => { resolve = res; });
  return { promise, resolve };
}

interface RunStub {
  provRequests: string[];
  driftRequests: string[];
  askRequests: { runId: string; question: string }[];
  explainRequests: string[];
  provPromises: Record<string, ReturnType<typeof deferred<Record<string, unknown>>>>;
  driftPromises: Record<string, ReturnType<typeof deferred<Record<string, unknown>>>>;
  askPromises: Record<string, ReturnType<typeof deferred<string>>>;
  explainPromises: Record<string, ReturnType<typeof deferred<Record<string, unknown>>>>;
}

async function stubMonitor(page: Page, twoFailedNodes = false): Promise<RunStub> {
  const stub: RunStub = {
    provRequests: [],
    driftRequests: [],
    askRequests: [],
    explainRequests: [],
    provPromises: {},
    driftPromises: {},
    askPromises: {},
    explainPromises: {},
  };

  // SSE ticket + stream: keep the EventSource idle (a 204 closes it and the
  // hook retries with backoff, which is harmless for these assertions).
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
      body: JSON.stringify({ items: [runItem(RUN_A), runItem(RUN_B)], next_cursor: null, total: 2 }),
    }),
  );

  for (const id of [RUN_A, RUN_B]) {
    await page.route(`**/api/runs/${id}`, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(runItem(id)) }),
    );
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
        body: JSON.stringify(twoFailedNodes ? DIAGNOSTICS_TWO_FAILED : { failed_nodes: [], warnings: [], resource_bottlenecks: [] }),
      }),
    );
    await page.route(`**/api/runs/${id}/preview`, (route) =>
      route.fulfill({ status: 404, contentType: 'application/json', body: JSON.stringify({ code: 'NO_PREVIEW', message: 'none' }) }),
    );

    await page.route(`**/api/runs/${id}/provenance-verify`, async (route) => {
      stub.provRequests.push(id);
      const d = deferred<Record<string, unknown>>();
      stub.provPromises[id] = d;
      const body = await d.promise;
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) });
    });
    await page.route(`**/api/runs/${id}/protected-drift`, async (route) => {
      stub.driftRequests.push(id);
      const d = deferred<Record<string, unknown>>();
      stub.driftPromises[id] = d;
      const body = await d.promise;
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) });
    });
    await page.route(`**/api/runs/${id}/report/ask`, async (route) => {
      const body = route.request().postDataJSON() as { question: string };
      stub.askRequests.push({ runId: id, question: body.question });
      // Hold the first ask for each run until the test resolves it.
      const d = deferred<string>();
      stub.askPromises[id] = d;
      const answer = await d.promise;
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ answer }) });
    });
  }

  await page.route('**/api/ai/explain', async (route) => {
    const body = route.request().postDataJSON() as { run_id: string };
    stub.explainRequests.push(body.run_id);
    const d = deferred<Record<string, unknown>>();
    stub.explainPromises[body.run_id] = d;
    const result = await d.promise;
    await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(result) });
  });

  return stub;
}

async function openRunTab(page: Page, runId: string, tabName: string) {
  await page.goto(`/runs/${runId}`);
  const tab = page.getByRole('tab', { name: tabName });
  await expect(tab).toBeVisible({ timeout: 15_000 });
  await tab.click();
}

test.describe('Monitor stale result guards (#1813, #1814, #1831)', () => {
  test('a slow provenance response for run A does not render under run B', async ({ page }) => {
    const stub = await stubMonitor(page);
    await openRunTab(page, RUN_A, /Provenance & Drift/i);

    // The verify button is busy/disabled while the request is in flight.
    const verifyBtn = page.getByRole('button', { name: /Verify SHA-256 Provenance/i }).last();
    await expect(verifyBtn).toBeEnabled();
    await verifyBtn.click();
    await expect(verifyBtn).toBeDisabled();
    await expect(verifyBtn).toHaveAttribute('aria-busy', 'true');
    expect(stub.provRequests).toEqual([RUN_A]);

    // Select run B before A's answer lands. Selection happens via the
    // run-list row's button (the row itself is not clickable).
    await page.locator('tr', { hasText: RUN_B.slice(0, 8) }).getByRole('button').click();
    await expect(page).toHaveURL(new RegExp(`/runs/${RUN_B}`));
    // Wait for run B's detail to load (header status resolves).
    await expect(page.locator('h3', { hasText: RUN_B.slice(0, 8) })).toBeVisible();

    // A's late response must not paint under B.
    stub.provPromises[RUN_A].resolve({
      ok: true, matched: 1, mismatched: 0, missing: 0, cleaned: 0,
      entries: [{ file: 'results/a.txt', status: 'matched' }], note: 'runA-provenance-result',
    });
    await page.waitForTimeout(300);
    await expect(page.getByText('runA-provenance-result')).toHaveCount(0);
    await expect(page.getByText('VERIFIED OK')).toHaveCount(0);
  });

  test('selecting another run clears the previous verification result', async ({ page }) => {
    const stub = await stubMonitor(page);
    await openRunTab(page, RUN_A, /Provenance & Drift/i);
    const verifyBtn = page.getByRole('button', { name: /Verify SHA-256 Provenance/i }).last();
    await verifyBtn.click();
    await page.waitForTimeout(100);
    stub.provPromises[RUN_A].resolve({
      ok: true, matched: 2, mismatched: 0, missing: 0, cleaned: 0, entries: [], note: 'runA-provenance-result',
    });
    await expect(page.getByText('VERIFIED OK')).toBeVisible();
    await expect(page.getByText('runA-provenance-result')).toBeVisible();
    // The button is usable again after completion.
    await expect(verifyBtn).toBeEnabled();
    await expect(verifyBtn).not.toHaveAttribute('aria-busy', 'true');

    // Switch to run B: A's result must disappear and the tab is back to Monitor.
    await page.locator('tr', { hasText: RUN_B.slice(0, 8) }).getByRole('button').click();
    await expect(page).toHaveURL(new RegExp(`/runs/${RUN_B}`));
    await expect(page.getByText('runA-provenance-result')).toHaveCount(0);
    await expect(page.getByText('VERIFIED OK')).toHaveCount(0);
  });

  test('protected-drift busy state and late response guard', async ({ page }) => {
    const stub = await stubMonitor(page);
    await openRunTab(page, RUN_A, /Provenance & Drift/i);
    const driftBtn = page.getByRole('button', { name: /Audit Protected Data Trees/i }).last();
    await driftBtn.click();
    await expect(driftBtn).toBeDisabled();
    await expect(driftBtn).toHaveAttribute('aria-busy', 'true');
    expect(stub.driftRequests).toEqual([RUN_A]);
    // Switch to run B before A's drift response resolves: the late result
    // must be dropped and never painted under B.
    await page.locator('tr', { hasText: RUN_B.slice(0, 8) }).getByRole('button').click();
    await expect(page).toHaveURL(new RegExp(`/runs/${RUN_B}`));
    await expect(page.locator('h3', { hasText: RUN_B.slice(0, 8) })).toBeVisible();
    await page.getByRole('tab', { name: /Provenance & Drift/i }).click();
    await expect(page.getByRole('button', { name: /Audit Protected Data Trees/i }).last()).toBeEnabled();
    stub.driftPromises[RUN_A].resolve({ drifted_files: ['protected/a.fa'], new_trees: 1, warnings: ['runA-drift-note'] });
    await page.waitForTimeout(300);
    await expect(page.getByText('runA-drift-note')).toHaveCount(0);
    await expect(page.getByText('Drifted files: 1')).toHaveCount(0);
  });

  test('Q&A Enter is single-flight and a late answer is dropped after switching runs', async ({ page }) => {
    const stub = await stubMonitor(page);
    await page.goto(`/runs/${RUN_A}`);
    const reportTab = page.getByRole('tab', { name: /^Report$/ });
    await expect(reportTab).toBeVisible({ timeout: 15_000 });
    await reportTab.click();

    const input = page.getByPlaceholder('Ask a question about the results...');
    await expect(input).toBeVisible();
    await input.fill('What failed?');
    // Two Enters in the same tick must send ONE request (the KeyboardEvent
    // handler shares the synchronous ref guard with the button).
    await input.press('Enter');
    await page.evaluate(() => {
      const el = document.querySelector('input[placeholder="Ask a question about the results..."]') as HTMLInputElement | null;
      el?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
      el?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    await page.waitForTimeout(200);
    expect(stub.askRequests.filter((r) => r.runId === RUN_A), 'double Enter sends one ask').toHaveLength(1);

    // Switch to run B before A's answer resolves.
    await page.locator('tr', { hasText: RUN_B.slice(0, 8) }).getByRole('button').click();
    await expect(page).toHaveURL(new RegExp(`/runs/${RUN_B}`));
    await expect(page.locator('h3', { hasText: RUN_B.slice(0, 8) })).toBeVisible();

    stub.askPromises[RUN_A].resolve('ANSWER-FOR-RUN-A');
    await page.waitForTimeout(300);
    await expect(page.getByText('ANSWER-FOR-RUN-A')).toHaveCount(0);

    // Back on run A's report tab: the input was cleared on selection change.
    const reportTabAgain = page.getByRole('tab', { name: /^Report$/ });
    await reportTabAgain.click();
    await expect(page.getByPlaceholder('Ask a question about the results...')).toHaveValue('');
  });

  test('Diagnostics exposes one run-level AI Explain action for all failed rules', async ({ page }) => {
    const stub = await stubMonitor(page, true);
    await openRunTab(page, RUN_A, /Diagnostics/i);

    // Both deterministic failed-rule cards render...
    await expect(page.getByText('Alignment failed.')).toBeVisible();
    await expect(page.getByText('FastQC failed.')).toBeVisible();
    // ...but exactly ONE AI Explain button exists (run-level, issue #1831).
    const explainButtons = page.getByRole('button', { name: /AI Explain/i });
    await expect(explainButtons).toHaveCount(1);
    await expect(page.getByTestId('run-ai-explain')).toBeVisible();

    await explainButtons.click();
    await expect(page.getByRole('button', { name: /Explaining/i })).toBeDisabled();
    expect(stub.explainRequests).toEqual([RUN_A]);
    // A second click while in flight does not send a second provider call.
    await page.evaluate(() => {
      document.querySelector('[data-testid="run-ai-explain"] button')?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
    expect(stub.explainRequests).toHaveLength(1);

    stub.explainPromises[RUN_A].resolve({
      summary: 'Run-level explanation text',
      root_cause: null,
      fix_suggestion: { action: 'Increase threads for align.', automated: false, estimated_impact: 'faster' },
    });
    await expect(page.getByText('Run-level explanation text')).toBeVisible();
    await expect(page.getByText('Increase threads for align.')).toBeVisible();
    expect(stub.explainRequests).toHaveLength(1);

    // Switching runs clears the explanation.
    await page.locator('tr', { hasText: RUN_B.slice(0, 8) }).getByRole('button').click();
    await expect(page).toHaveURL(new RegExp(`/runs/${RUN_B}`));
    await page.getByRole('tab', { name: /Diagnostics/i }).click();
    await expect(page.getByText('Run-level explanation text')).toHaveCount(0);
  });

  test('an AI Explain response that resolves after switching runs is not shown on run B', async ({ page }) => {
    const stub = await stubMonitor(page, true);
    await openRunTab(page, RUN_A, /Diagnostics/i);
    await page.getByRole('button', { name: /AI Explain/i }).click();
    expect(stub.explainRequests).toEqual([RUN_A]);

    await page.locator('tr', { hasText: RUN_B.slice(0, 8) }).getByRole('button').click();
    await expect(page).toHaveURL(new RegExp(`/runs/${RUN_B}`));
    stub.explainPromises[RUN_A].resolve({ summary: 'EXPLANATION-ONLY-FOR-RUN-A', root_cause: null, fix_suggestion: null });
    await page.waitForTimeout(300);
    await page.getByRole('tab', { name: /Diagnostics/i }).click();
    await expect(page.getByText('EXPLANATION-ONLY-FOR-RUN-A')).toHaveCount(0);
  });
});
