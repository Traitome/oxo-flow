import { test, expect, type Page, type Route } from '@playwright/test';

// Issue #1829: Clusters page probe lifecycle, live regions, and single-flight
// save/delete.
//
//  - Probe stays rendered next to the result (re-probe without a reload).
//  - Probe results are cleared on save, delete, and reload.
//  - The probe outcome is announced (role=status / aria-live=polite on
//    success, role=alert on failure); the page notice/error banners carry
//    role=status / role=alert.
//  - handleSave / handleDelete are single-flight and the buttons report
//    aria-busy while in flight.

const CLUSTER = {
  id: 'lab-slurm',
  name: 'Lab SLURM cluster',
  ssh_host: 'login.lab.example.edu',
  ssh_port: 22,
  ssh_user: 'bioinf',
  ssh_key_set: true,
  scheduler: 'slurm',
  remote_dir: '~/oxo-flow-jobs',
  enabled: true,
  created_at: '2026-01-01T00:00:00Z',
};

interface Deferred<T = void> {
  promise: Promise<T>;
  resolve: (value: T) => void;
}

function deferred<T = void>(): Deferred<T> {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => { resolve = r; });
  return { promise, resolve };
}

function json(route: Route, status: number, body: unknown) {
  return route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
}

async function mockMode(page: Page, mode: 'personal' | 'team') {
  await page.route('**/api/health', (route) =>
    json(route, 200, {
      status: 'ok', version: 'test', mode, uptime_secs: 1,
      components: {
        database: { status: 'ok', latency_ms: null },
        filesystem: { status: 'ok', latency_ms: null },
        scheduler: null,
        ai_provider: { status: 'disabled', latency_ms: null },
      },
      resources: { cpu_pct: 0, memory_used_pct: 0, disk_used_pct: 0 },
      license: { license_type: 'academic', valid: true, commercial_use: 'no', contact: '', message: '' },
    }),
  );
}

async function mockRole(page: Page, role: 'admin' | 'user') {
  await page.route('**/api/auth/me', (route) =>
    json(route, 200, { authenticated: true, username: `e2e-${role}`, role }),
  );
}

interface ClusterStub {
  clusters: Array<typeof CLUSTER>;
  probeCalls: string[];
  probeGate: Deferred<{ status: number; body: unknown }> | null;
  upsertBodies: Array<Record<string, unknown>>;
  upsertGate: Deferred<{ status: number; body: unknown }> | null;
  deleteCalls: string[];
  deleteGate: Deferred<{ status: number; body: unknown }> | null;
}

/** Mock /api/clusters CRUD + probe against a mutable in-memory list. */
async function stubClusters(page: Page): Promise<ClusterStub> {
  const stub: ClusterStub = {
    clusters: [{ ...CLUSTER }],
    probeCalls: [],
    probeGate: null,
    upsertBodies: [],
    upsertGate: null,
    deleteCalls: [],
    deleteGate: null,
  };

  await page.route('**/api/clusters/*/probe', async (route) => {
    const id = route.request().url().split('/api/clusters/')[1].split('/')[0];
    stub.probeCalls.push(id);
    if (stub.probeGate) {
      const { status, body } = await stub.probeGate.promise;
      return json(route, status, body);
    }
    return json(route, 200, { ok: true, hostname: 'login1', scheduler: 'slurm', version: '23.11', duration_ms: 42 });
  });

  await page.route('**/api/clusters/*', async (route) => {
    const url = new URL(route.request().url());
    const id = decodeURIComponent(url.pathname.split('/api/clusters/')[1]);
    if (route.request().method() === 'DELETE') {
      stub.deleteCalls.push(id);
      if (stub.deleteGate) {
        const { status, body } = await stub.deleteGate.promise;
        if (status !== 200) return json(route, status, body);
      }
      stub.clusters = stub.clusters.filter((c) => c.id !== id);
      return json(route, 200, { deleted: id });
    }
    return route.fallback();
  });

  await page.route('**/api/clusters', async (route) => {
    const method = route.request().method();
    if (method === 'GET') {
      return json(route, 200, stub.clusters);
    }
    if (method === 'POST') {
      const body = route.request().postDataJSON() as Record<string, unknown>;
      stub.upsertBodies.push(body);
      if (stub.upsertGate) {
        const { status, body: responseBody } = await stub.upsertGate.promise;
        if (status !== 200) return json(route, status, responseBody);
      }
      const saved = {
        ...CLUSTER,
        id: String(body.id),
        name: String(body.name),
        ssh_host: String(body.ssh_host),
        ssh_port: Number(body.ssh_port ?? 22),
        ssh_user: (body.ssh_user as string | undefined) ?? null,
        scheduler: (body.scheduler as string | undefined) ?? 'auto',
        remote_dir: (body.remote_dir as string | undefined) ?? null,
        enabled: true,
      };
      stub.clusters = [...stub.clusters.filter((c) => c.id !== saved.id), saved];
      return json(route, 200, saved);
    }
    return route.fallback();
  });

  return stub;
}

async function openClusters(page: Page) {
  await mockMode(page, 'personal');
  await mockRole(page, 'admin');
  await page.goto('/clusters');
  await expect(page.getByText('Lab SLURM cluster')).toBeVisible({ timeout: 15_000 });
  return page.locator('.data-table tbody tr', { hasText: 'Lab SLURM cluster' });
}

test('Probe stays available after a result, announces success, and Clear hides it (#1829)', async ({ page }) => {
  await mockMode(page, 'personal');
  await mockRole(page, 'admin');
  const stub = await stubClusters(page);
  const gate = deferred<{ status: number; body: unknown }>();
  stub.probeGate = gate;

  const row = await openClusters(page);
  const probe = row.getByRole('button', { name: 'Probe' });
  await probe.click();

  // While the probe is in flight the button is disabled and reports aria-busy.
  await expect(probe).toBeDisabled();
  await expect(probe).toHaveAttribute('aria-busy', 'true');
  await expect(row.getByText('Probing…')).toBeVisible();

  gate.resolve({
    status: 200,
    body: { ok: true, hostname: 'login1', scheduler: 'slurm', version: '23.11', duration_ms: 42 },
  });
  stub.probeGate = null;

  const result = row.locator('[role="status"]');
  await expect(result).toHaveText('login1 · scheduler: slurm · 23.11 · 42ms');
  await expect(result).toHaveAttribute('aria-live', 'polite');
  await expect(probe).toBeVisible();
  await expect(probe).toBeEnabled();

  // Clear removes the result; Probe is still there for a fresh run.
  await row.getByRole('button', { name: 'Clear' }).click();
  await expect(row.locator('[role="status"]')).toHaveCount(0);
  await expect(probe).toBeVisible();
});

test('a failed probe is announced as an alert and redacts hostnames/IPs (#1829)', async ({ page }) => {
  await mockMode(page, 'personal');
  await mockRole(page, 'admin');
  const stub = await stubClusters(page);
  stub.probeGate = deferred<{ status: number; body: unknown }>();

  const row = await openClusters(page);
  await row.getByRole('button', { name: 'Probe' }).click();
  stub.probeGate.resolve({
    status: 200,
    body: { ok: false, error: 'ssh: connect to host 10.0.0.5 failed', duration_ms: 5 },
  });

  const alert = row.locator('[role="alert"]');
  await expect(alert).toContainText('Failed:');
  await expect(alert).toContainText('ssh: connect to host [redacted] failed');
  await expect(alert).not.toContainText('10.0.0.5');
  // The re-probe control is still rendered next to the error.
  await expect(row.getByRole('button', { name: 'Probe' })).toBeEnabled();
});

test('a probe network error reports the probe-failed message, not a load error (#1829)', async ({ page }) => {
  await mockMode(page, 'personal');
  await mockRole(page, 'admin');
  await stubClusters(page);
  // Override the probe route (registered later, so it matches first).
  await page.route('**/api/clusters/*/probe', (route) => route.abort('failed'));

  const row = await openClusters(page);
  await row.getByRole('button', { name: 'Probe' }).click();

  const alert = row.locator('[role="alert"]');
  await expect(alert).toContainText('Failed:');
  await expect(alert).toContainText('Failed to fetch');
  await expect(alert).not.toContainText('Failed to load clusters');
  await expect(page.locator('.tool-palette-hint.error')).toHaveCount(0);
});

test('save is single-flight, clears the probe result, and announces the notice (#1829)', async ({ page }) => {
  await mockMode(page, 'personal');
  await mockRole(page, 'admin');
  const stub = await stubClusters(page);

  const row = await openClusters(page);
  // Probe first so there is a result to invalidate.
  await row.getByRole('button', { name: 'Probe' }).click();
  await expect(row.locator('[role="status"]')).toBeVisible();

  await page.getByLabel('ID (stable key)').fill('lab-slurm');
  await page.getByLabel('Name', { exact: true }).fill('Lab SLURM cluster');
  await page.getByLabel('SSH host').fill('login2.lab.example.edu');

  const gate = deferred<{ status: number; body: unknown }>();
  stub.upsertGate = gate;
  const save = page.getByRole('button', { name: 'Save cluster' });
  await save.click();

  await expect(save).toBeDisabled();
  await expect(save).toHaveAttribute('aria-busy', 'true');
  // A programmatic second submit while in flight must not send a second POST.
  await page.locator('form.login-form').evaluate((form) => {
    (form as HTMLFormElement).requestSubmit();
  });
  expect(stub.upsertBodies).toHaveLength(1);
  expect(stub.upsertBodies[0].ssh_host).toBe('login2.lab.example.edu');

  gate.resolve({ status: 200, body: { ...CLUSTER, ssh_host: 'login2.lab.example.edu' } });
  stub.upsertGate = null;

  const notice = page.locator('.tool-palette-hint[role="status"]');
  await expect(notice).toContainText('Cluster "Lab SLURM cluster" saved.');
  // The in-flight flag cleared (aria-busy is false); the form itself was reset
  // by the successful save, so the button is disabled until it is refilled.
  await expect(save).toHaveAttribute('aria-busy', 'false');
  await expect(page.getByLabel('ID (stable key)')).toHaveValue('');
  // The reload after save cleared every probe result (the definition changed).
  await expect(page.getByText('login1 · scheduler: slurm')).toHaveCount(0);
});

test('delete is single-flight and clears probe results after reload (#1829)', async ({ page }) => {
  await mockMode(page, 'personal');
  await mockRole(page, 'admin');
  const stub = await stubClusters(page);

  const row = await openClusters(page);
  await row.getByRole('button', { name: 'Probe' }).click();
  await expect(row.locator('[role="status"]')).toBeVisible();

  page.on('dialog', (dialog) => void dialog.accept());
  const gate = deferred<{ status: number; body: unknown }>();
  stub.deleteGate = gate;
  const del = row.getByRole('button', { name: 'Remove cluster "Lab SLURM cluster"?' });
  await del.click();

  await expect(del).toBeDisabled();
  expect(stub.deleteCalls).toEqual(['lab-slurm']);
  await page.evaluate(() => {
    const btn = document.querySelector('button.icon-btn.danger') as HTMLButtonElement | null;
    btn?.click();
  });
  expect(stub.deleteCalls).toHaveLength(1);

  gate.resolve({ status: 200, body: { deleted: 'lab-slurm' } });
  await expect(page.locator('.tool-palette-hint[role="status"]')).toContainText('Cluster "Lab SLURM cluster" removed.');
  await expect(page.locator('.data-table tbody tr', { hasText: 'Lab SLURM cluster' })).toHaveCount(0);
  await expect(page.getByText('login1 · scheduler: slurm')).toHaveCount(0);
});

test('a failed save shows an error alert and re-enables the button (#1829)', async ({ page }) => {
  await mockMode(page, 'personal');
  await mockRole(page, 'admin');
  const stub = await stubClusters(page);

  await openClusters(page);
  await page.getByLabel('ID (stable key)').fill('lab-slurm');
  await page.getByLabel('Name', { exact: true }).fill('Lab SLURM cluster');
  await page.getByLabel('SSH host').fill('login.lab.example.edu');

  stub.upsertGate = deferred<{ status: number; body: unknown }>();
  const save = page.getByRole('button', { name: 'Save cluster' });
  await save.click();
  stub.upsertGate.resolve({
    status: 500,
    body: { code: 'DB_ERROR', message: 'cluster store unavailable' },
  });

  const error = page.locator('.tool-palette-hint.error[role="alert"]');
  await expect(error).toBeVisible();
  await expect(error).toContainText('cluster store unavailable');
  await expect(save).toBeEnabled();
});
