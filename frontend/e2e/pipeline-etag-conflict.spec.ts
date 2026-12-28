import { test, expect, type Page } from '@playwright/test';

// Wave 9b issue #1824 (+ the save single-flight guard of #1823): the editor
// captures the pipeline ETag from GET/PUT and sends it as `If-Match` on the
// next save; a 409 PIPELINE_VERSION_CONFLICT surfaces the structured error
// with a "Reload latest" recovery action that re-fetches the server content
// and the fresh ETag; a double-click while a save is in flight sends one PUT.

const PIPELINE_ID = 'pl-etag-1';

const TOML_V1 = [
  '[workflow]',
  'name = "etag-demo"',
  'version = "1.0.0"',
  '',
  '[[rules]]',
  'name = "align"',
  'input = ["{sample}.fq"]',
  'output = ["bam/{sample}.bam"]',
  'shell = "bwa mem ref.fa {input} > {output}"',
  'threads = 2',
  '',
].join('\n');

const TOML_V2 = TOML_V1.replace('threads = 2', 'threads = 8');

const VALIDATE_OK = {
  valid: true,
  errors: [],
  warnings: [],
  rules: 1,
  dependencies: 0,
  missing_inputs: [],
};

const EMPTY_DAG = {
  nodes: [],
  edges: [],
  parallel_groups: [],
  critical_path: [],
  metrics: {
    node_count: 0,
    edge_count: 0,
    max_depth: 0,
    max_width: 0,
    critical_path_length: 0,
    parallel_group_count: 0,
  },
};

function pipelineBody(toml: string) {
  return {
    id: PIPELINE_ID,
    user_id: 'default',
    name: 'etag-demo',
    version: '1.0.0',
    toml_content: toml,
    rules_count: 1,
    forked_from: null,
    visibility: 'private',
    created_at: '2026-12-28T00:00:00Z',
    updated_at: '2026-12-28T00:00:00Z',
  };
}

function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  const promise = new Promise<T>((res) => { resolve = res; });
  return { promise, resolve };
}

interface EtagStub {
  getCalls: number;
  putHeaders: Array<string | undefined>;
  putBodies: Array<{ name?: string; toml_content?: string }>;
  /** Serve the next GET with this TOML (defaults to TOML_V1). */
  getToml: string;
  getEtag: string;
  putGate: ReturnType<typeof deferred<void>> | null;
  putStatus: number;
  putEtag: string;
  putBody: Record<string, unknown> | null;
}

async function stubEditor(page: Page): Promise<EtagStub> {
  const stub: EtagStub = {
    getCalls: 0,
    putHeaders: [],
    putBodies: [],
    getToml: TOML_V1,
    getEtag: '3',
    putGate: null,
    putStatus: 200,
    putEtag: '4',
    putBody: null,
  };

  await page.addInitScript(() => localStorage.setItem('oxo_editor_mode', 'canvas'));

  await page.route('**/api/health', (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        status: 'ok', version: 'test', mode: 'personal', uptime_secs: 1,
        components: { database: { status: 'ok', latency_ms: null }, filesystem: { status: 'ok', latency_ms: null }, scheduler: null, ai_provider: { status: 'disabled', latency_ms: null } },
        resources: { cpu_pct: 0, memory_used_pct: 0, disk_used_pct: 0 },
        license: { license_type: 'academic', valid: true, commercial_use: 'no', contact: '', message: '' },
      }),
    }),
  );
  await page.route('**/api/auth/me', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ authenticated: true, username: 'e2e-admin', role: 'admin' }) }),
  );
  await page.route('**/api/ai/config', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ provider: 'openai', model: 'm', api_url: 'http://x', is_configured: true }) }),
  );
  await page.route('**/api/ai/config/user', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ user_config: null, configured: true, effective_configured: true, disabled_by_env: false }) }),
  );
  await page.route('**/api/pipelines/validate', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(VALIDATE_OK) }),
  );
  await page.route('**/api/pipelines/dag', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(EMPTY_DAG) }),
  );

  await page.route(`**/api/pipelines/${PIPELINE_ID}`, async (route) => {
    const method = route.request().method();
    if (method === 'GET') {
      stub.getCalls += 1;
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        headers: { ETag: `"${stub.getEtag}"` },
        body: JSON.stringify(pipelineBody(stub.getToml)),
      });
    }
    if (method === 'PUT') {
      stub.putHeaders.push(route.request().headers()['if-match']);
      stub.putBodies.push(route.request().postDataJSON() as { name?: string; toml_content?: string });
      if (stub.putGate) await stub.putGate.promise;
      if (stub.putStatus === 409) {
        return route.fulfill({
          status: 409,
          contentType: 'application/json',
          body: JSON.stringify(stub.putBody ?? {
            code: 'PIPELINE_VERSION_CONFLICT',
            message: `Pipeline ${PIPELINE_ID} was modified by another writer`,
            detail: 'expected revision 3 but the stored revision is 4',
            suggestion: `Re-read GET /api/pipelines/${PIPELINE_ID} for its current ETag and retry with If-Match: "4".`,
          }),
        });
      }
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        headers: { ETag: `"${stub.putEtag}"` },
        body: JSON.stringify(pipelineBody(stub.putBodies[stub.putBodies.length - 1]?.toml_content ?? TOML_V1)),
      });
    }
    return route.continue();
  });

  return stub;
}

async function openEditor(page: Page, stub: EtagStub) {
  await page.goto(`/editor?pipeline=${PIPELINE_ID}`);
  // The loader must have fetched the saved pipeline and its ETag.
  await expect.poll(() => stub.getCalls).toBeGreaterThanOrEqual(1);
  await expect(page.locator('.cm-content')).toContainText('etag-demo', { timeout: 15_000 });
  // Initial debounced validation resolves.
  await expect(page.locator('.val-badge')).toContainText('Valid', { timeout: 15_000 });
}

function saveButton(page: Page) {
  return page.locator('.panel-actions').getByRole('button', { name: 'Save', exact: true });
}

test.describe('Pipeline ETag / If-Match and conflict recovery (#1824)', () => {
  test('save sends If-Match from GET and the following save sends the ETag returned by PUT', async ({ page }) => {
    const stub = await stubEditor(page);
    await openEditor(page, stub);

    await saveButton(page).click();
    await expect(page.locator('.result-bar.success')).toContainText('Pipeline "etag-demo" updated');
    expect(stub.putHeaders).toEqual(['"3"']);

    // Second save: the ETag captured from the PUT response is used.
    stub.putEtag = '5';
    await saveButton(page).click();
    await expect.poll(() => stub.putHeaders.length).toBe(2);
    expect(stub.putHeaders[1]).toBe('"4"');
  });

  test('a 409 conflict shows the structured error and Reload latest restores the server content and ETag', async ({ page }) => {
    const stub = await stubEditor(page);
    await openEditor(page, stub);
    stub.putStatus = 409;

    await saveButton(page).click();

    const errorBar = page.locator('.result-bar.error');
    await expect(errorBar).toBeVisible();
    await expect(errorBar).toContainText('Save conflict — the pipeline changed on the server');
    await expect(errorBar).toContainText(`Pipeline ${PIPELINE_ID} was modified by another writer`);
    await expect(errorBar).toContainText('expected revision 3 but the stored revision is 4');
    await expect(errorBar).toContainText(`→ Re-read GET /api/pipelines/${PIPELINE_ID} for its current ETag and retry with If-Match: "4".`);

    const reloadBtn = page.getByTestId('editor-reload-latest');
    await expect(reloadBtn).toBeVisible();

    // The server now has TOML_V2 at revision 5.
    stub.putStatus = 200;
    stub.getToml = TOML_V2;
    stub.getEtag = '5';
    stub.putEtag = '6';
    const getsBefore = stub.getCalls;
    await reloadBtn.click();

    await expect(page.locator('.result-bar.success')).toContainText('Reloaded the latest pipeline content from the server');
    expect(stub.getCalls).toBe(getsBefore + 1);
    await expect(page.locator('.cm-content')).toContainText('threads = 8');
    await expect(page.getByTestId('editor-reload-latest')).toHaveCount(0);

    // Saving after the reload is conditional on the fresh revision.
    await saveButton(page).click();
    await expect.poll(() => stub.putHeaders.length).toBe(2);
    expect(stub.putHeaders[1]).toBe('"5"');
  });

  test('double-clicking Save while a save is in flight sends only one PUT', async ({ page }) => {
    const stub = await stubEditor(page);
    await openEditor(page, stub);
    stub.putGate = deferred<void>();

    const btn = saveButton(page);
    await btn.click();
    // While the validate + PUT round trip is in flight the button is disabled.
    await expect(btn).toBeDisabled();

    // A programmatic second click on the disabled control cannot dispatch;
    // a second click on the enabled state via direct dispatch is also
    // blocked by the synchronous single-flight ref.
    await page.evaluate(() => {
      document.querySelectorAll('.panel-actions button').forEach((b) => {
        if (b.textContent?.includes('Save')) b.dispatchEvent(new MouseEvent('click', { bubbles: true }));
      });
    });
    await page.waitForTimeout(100);
    expect(stub.putBodies).toHaveLength(1);

    stub.putGate.resolve();
    await expect(page.locator('.result-bar.success')).toContainText('Pipeline "etag-demo" updated');
    expect(stub.putBodies).toHaveLength(1);
    await expect(btn).toBeEnabled();
  });
});
