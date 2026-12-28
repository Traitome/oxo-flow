import { test, expect, type Page } from '@playwright/test';

// Issue #1827: import and diff failures render INSIDE the still-open modal
// (a `.result-bar.error[role="alert"]`), never in the page banner hidden
// behind the overlay; both modals have a single-flight guard (disabled +
// aria-busy while the request is in flight); the import URL input has an
// accessible name; and the diff modal shows the "identical" success state.

function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  const promise = new Promise<T>((res) => { resolve = res; });
  return { promise, resolve };
}

const PIPELINES = [
  {
    id: 'pl-1827-alpha',
    user_id: 'default',
    name: 'alpha-pipeline',
    version: '1.0.0',
    toml_content: '[workflow]\nname = "alpha-pipeline"\nversion = "1.0.0"\n',
    rules_count: 1,
    visibility: 'private',
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-02T00:00:00Z',
  },
  {
    id: 'pl-1827-beta',
    user_id: 'default',
    name: 'beta-pipeline',
    version: '2.0.0',
    toml_content: '[workflow]\nname = "beta-pipeline"\nversion = "2.0.0"\n',
    rules_count: 2,
    visibility: 'private',
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-03T00:00:00Z',
  },
];

interface PipelinesStub {
  importCalls: number;
  diffCalls: Array<Record<string, unknown>>;
  importGate: ReturnType<typeof deferred<void>>;
  diffGate: ReturnType<typeof deferred<void>>;
  setImportResponse: (status: number, body: Record<string, unknown>) => void;
  setDiffResponse: (status: number, body: Record<string, unknown>) => void;
}

async function stubPipelines(page: Page): Promise<PipelinesStub> {
  const importGate = deferred<void>();
  const diffGate = deferred<void>();
  let importResponse: { status: number; body: Record<string, unknown> } = {
    status: 500,
    body: { code: 'INTERNAL', message: 'unset' },
  };
  let diffResponse: { status: number; body: Record<string, unknown> } = {
    status: 500,
    body: { code: 'INTERNAL', message: 'unset' },
  };
  const stub: PipelinesStub = {
    importCalls: 0,
    diffCalls: [],
    importGate,
    diffGate,
    setImportResponse: (status, body) => { importResponse = { status, body }; },
    setDiffResponse: (status, body) => { diffResponse = { status, body }; },
  };

  await page.route('**/api/templates', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([]) }),
  );
  await page.route('**/api/pipelines', (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(PIPELINES) });
  });
  await page.route('**/api/pipelines/import', async (route) => {
    stub.importCalls += 1;
    await stub.importGate.promise;
    return route.fulfill({
      status: importResponse.status,
      contentType: 'application/json',
      body: JSON.stringify(importResponse.body),
    });
  });
  await page.route('**/api/pipelines/diff', async (route) => {
    stub.diffCalls.push(route.request().postDataJSON() as Record<string, unknown>);
    await stub.diffGate.promise;
    return route.fulfill({
      status: diffResponse.status,
      contentType: 'application/json',
      body: JSON.stringify(diffResponse.body),
    });
  });
  return stub;
}

async function openMineTab(page: Page) {
  await page.goto('/pipelines');
  await expect(page.getByRole('tab', { name: 'My Pipelines' })).toBeVisible({ timeout: 15_000 });
  await page.getByRole('tab', { name: 'My Pipelines' }).click();
  await expect(page.locator('.pipeline-table tbody tr')).toHaveCount(2, { timeout: 15_000 });
}

test.describe('Pipelines import modal errors and single-flight (#1827)', () => {
  test('a failed import shows the structured error inside the open modal, not the page behind it', async ({ page }) => {
    const stub = await stubPipelines(page);
    stub.setImportResponse(400, {
      code: 'SHARE_EXPIRED',
      message: 'Share link expired',
      detail: 'token expired 2026-01-01',
      suggestion: 'Ask the owner for a new link.',
    });
    await page.goto('/pipelines');
    await page.getByRole('button', { name: 'Import Share URL' }).click();

    const dialog = page.getByRole('dialog', { name: /Import Shared Pipeline/i });
    await expect(dialog).toBeVisible();
    // The input is labelled (getByLabel + the legacy dialog.locator('input') both resolve it).
    const input = dialog.getByLabel('Share URL');
    await expect(input).toBeVisible();
    await expect(dialog.locator('input')).toHaveCount(1);
    await input.fill('oxo+https://host/share/expired-token');

    stub.importGate.resolve();
    await dialog.getByRole('button', { name: 'Import Share URL' }).click();

    const alert = dialog.locator('.result-bar.error[role="alert"]');
    await expect(alert).toBeVisible();
    await expect(alert).toContainText('Share link expired');
    await expect(alert).toContainText('token expired 2026-01-01');
    await expect(alert).toContainText('→ Ask the owner for a new link.');
    // The dialog stays open; the page-level banner was NOT used for the modal failure.
    await expect(dialog).toBeVisible();
    await expect(page.locator('.tool-palette-hint.error')).toHaveCount(0);
    expect(stub.importCalls).toBe(1);

    // Editing the URL clears the stale error.
    await input.fill('oxo+https://host/share/fresh-token');
    await expect(alert).toHaveCount(0);
  });

  test('the import button is single-flight (disabled + aria-busy; a programmatic second click sends nothing)', async ({ page }) => {
    const stub = await stubPipelines(page);
    stub.setImportResponse(200, { pipeline_id: 'pl-imported', name: 'imported' });
    await page.goto('/pipelines');
    await page.getByRole('button', { name: 'Import Share URL' }).click();

    const dialog = page.getByRole('dialog', { name: /Import Shared Pipeline/i });
    await dialog.getByLabel('Share URL').fill('oxo+https://host/share/abc');
    const submit = dialog.getByRole('button', { name: 'Import Share URL' });
    await submit.click();

    await expect(submit).toBeDisabled();
    await expect(submit).toHaveAttribute('aria-busy', 'true');
    await expect(submit).toContainText('Import Share URL');
    expect(stub.importCalls).toBe(1);

    // A second click while in flight is ignored even if it bypasses `disabled`.
    await submit.evaluate((el) => (el as HTMLButtonElement).click());
    await page.waitForTimeout(100);
    expect(stub.importCalls).toBe(1);

    stub.importGate.resolve();
    await expect(page).toHaveURL(/\/editor\?pipeline=pl-imported/);
  });

  test('closing and reopening the import dialog starts with a clean error state', async ({ page }) => {
    const stub = await stubPipelines(page);
    stub.setImportResponse(404, { code: 'SHARE_NOT_FOUND', message: 'Share link not found' });
    await page.goto('/pipelines');
    await page.getByRole('button', { name: 'Import Share URL' }).click();
    const dialog = page.getByRole('dialog', { name: /Import Shared Pipeline/i });
    await dialog.getByLabel('Share URL').fill('oxo+https://host/share/missing');
    stub.importGate.resolve();
    await dialog.getByRole('button', { name: 'Import Share URL' }).click();
    await expect(dialog.locator('.result-bar.error[role="alert"]')).toContainText('Share link not found');

    await dialog.getByRole('button', { name: 'Cancel' }).click();
    await expect(dialog).toHaveCount(0);
    await page.getByRole('button', { name: 'Import Share URL' }).click();
    const reopened = page.getByRole('dialog', { name: /Import Shared Pipeline/i });
    await expect(reopened).toBeVisible();
    await expect(reopened.locator('.result-bar.error')).toHaveCount(0);
  });
});

test.describe('Pipelines diff modal errors and single-flight (#1827)', () => {
  test('a failed diff shows the error inside the modal; a later identical diff shows the success bar', async ({ page }) => {
    const stub = await stubPipelines(page);
    await openMineTab(page);

    await page.locator('.pipeline-table tbody tr', { hasText: 'alpha-pipeline' })
      .getByRole('button', { name: 'Compare / Diff' })
      .click();
    const dialog = page.getByRole('dialog', { name: /Compare \/ Diff/i });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByLabel('Compare against pipeline')).toHaveValue('pl-1827-beta');

    // Failure: 500 with a suggestion.
    stub.setDiffResponse(500, { code: 'DIFF_FAILED', message: 'Diff failed hard', suggestion: 'Retry later' });
    stub.diffGate.resolve();
    const runDiff = dialog.getByRole('button', { name: 'Run Diff' });
    await runDiff.click();

    const alert = dialog.locator('.result-bar.error[role="alert"]');
    await expect(alert).toContainText('Diff failed hard');
    await expect(alert).toContainText('→ Retry later');
    await expect(page.locator('.tool-palette-hint.error')).toHaveCount(0);
    expect(stub.diffCalls).toHaveLength(1);
    expect(stub.diffCalls[0]).toEqual({ pipeline_a_id: 'pl-1827-alpha', pipeline_b_id: 'pl-1827-beta' });

    // Success with zero structural differences: the success bar replaces the error.
    stub.setDiffResponse(200, { diffs: [] });
    await runDiff.click();
    await expect(dialog.locator('.result-bar.error')).toHaveCount(0);
    await expect(dialog.locator('.result-bar.success')).toContainText('Identical pipeline definitions — 0 structural differences.');
    expect(stub.diffCalls).toHaveLength(2);

    // Closing the dialog clears the result state for the next open.
    await dialog.getByRole('button', { name: 'Close' }).click();
    await expect(dialog).toHaveCount(0);
    await page.locator('.pipeline-table tbody tr', { hasText: 'beta-pipeline' })
      .getByRole('button', { name: 'Compare / Diff' })
      .click();
    const reopened = page.getByRole('dialog', { name: /Compare \/ Diff/i });
    await expect(reopened).toBeVisible();
    await expect(reopened.locator('.result-bar')).toHaveCount(0);
  });

  test('the diff button is single-flight while the request is in flight', async ({ page }) => {
    const stub = await stubPipelines(page);
    stub.setDiffResponse(200, { diffs: [] });
    await openMineTab(page);

    await page.locator('.pipeline-table tbody tr', { hasText: 'alpha-pipeline' })
      .getByRole('button', { name: 'Compare / Diff' })
      .click();
    const dialog = page.getByRole('dialog', { name: /Compare \/ Diff/i });
    const runDiff = dialog.getByRole('button', { name: 'Run Diff' });
    await runDiff.click();

    await expect(runDiff).toBeDisabled();
    await expect(runDiff).toHaveAttribute('aria-busy', 'true');
    await runDiff.evaluate((el) => (el as HTMLButtonElement).click());
    await page.waitForTimeout(100);
    expect(stub.diffCalls).toHaveLength(1);

    stub.diffGate.resolve();
    await expect(dialog.locator('.result-bar.success')).toContainText('Identical pipeline definitions');
    await expect(runDiff).toBeEnabled();
    await expect(runDiff).toHaveAttribute('aria-busy', 'false');
  });
});
