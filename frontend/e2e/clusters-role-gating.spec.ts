import { test, expect, type Page } from '@playwright/test';

// Issue #1756: Clusters page admin-only controls for the user role.
//
// GET /api/clusters is open to every authenticated user (a user needs to see
// what a run can target), but upsert/delete/probe are admin-only outside
// personal mode (clusters/handlers.rs `require_cluster_admin`). A team `user`
// must see the list without the create form, Probe, or Delete controls, and
// must not flash those controls before the role is resolved.

async function mockMode(page: Page, mode: 'personal' | 'team') {
  await page.route('**/api/health', (route) => route.fulfill({
    status: 200,
    contentType: 'application/json',
    body: JSON.stringify({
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
  }));
}

async function mockRole(page: Page, role: 'admin' | 'user') {
  await page.route('**/api/auth/me', (route) => route.fulfill({
    status: 200,
    contentType: 'application/json',
    body: JSON.stringify({ authenticated: true, username: `e2e-${role}`, role }),
  }));
}

const CLUSTER_LIST = [
  {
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
  },
];

async function mockClusters(page: Page) {
  await page.route('**/api/clusters', (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    return route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(CLUSTER_LIST),
    });
  });
}

test.describe('Clusters page role gating (issue #1756)', () => {
  test('team non-admin sees the cluster list but no admin-only controls', async ({ page }) => {
    await mockMode(page, 'team');
    await mockRole(page, 'user');
    await mockClusters(page);

    await page.goto('/clusters');

    // The list still renders for a regular user.
    await expect(page.getByText('Lab SLURM cluster')).toBeVisible();
    await expect(page.getByText('login.lab.example.edu:22')).toBeVisible();

    // Admin-only controls are absent and the notice explains why.
    await expect(page.locator('form.login-form')).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Save cluster' })).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Probe' })).toHaveCount(0);
    await expect(page.locator('button.icon-btn.danger')).toHaveCount(0);
    await expect(page.getByTestId('clusters-admin-only')).toBeVisible();
  });

  test('team admin sees the form, Probe, and Delete controls', async ({ page }) => {
    await mockMode(page, 'team');
    await mockRole(page, 'admin');
    await mockClusters(page);

    await page.goto('/clusters');

    await expect(page.getByText('Lab SLURM cluster')).toBeVisible();
    await expect(page.locator('form.login-form')).toBeVisible();
    await expect(page.getByRole('button', { name: 'Save cluster' })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Probe' })).toBeVisible();
    await expect(page.locator('button.icon-btn.danger')).toHaveCount(1);
    await expect(page.getByTestId('clusters-admin-only')).toHaveCount(0);
  });

  test('personal mode keeps the admin controls for the local operator', async ({ page }) => {
    await mockMode(page, 'personal');
    await mockRole(page, 'user');
    await mockClusters(page);

    await page.goto('/clusters');

    await expect(page.getByText('Lab SLURM cluster')).toBeVisible();
    await expect(page.locator('form.login-form')).toBeVisible();
    await expect(page.getByRole('button', { name: 'Save cluster' })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Probe' })).toBeVisible();
    await expect(page.locator('button.icon-btn.danger')).toHaveCount(1);
  });
});
