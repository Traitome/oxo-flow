import { test, expect } from '@playwright/test';

// Issue #1759: importing from a share link while signed out must land on
// /login?reason=share-import and show the share-phase notice, not blame an
// invalid token. The e2e server runs in personal mode (no auth middleware),
// so the team/hpc 401 is simulated at the route level with the exact
// structured body the require_auth middleware emits.

const TOKEN = 'share1759token';

const LANDING = {
  pipeline: {
    name: 'Shared RNA-seq',
    version: '1.0.0',
    rules_count: 1,
    visibility: 'link',
  },
  dag: ['align'],
  toml_content: '[workflow]\nname = "Shared RNA-seq"\n\n[[rules]]\nname = "align"\nshell = "echo align"\n',
  owner: 'e2e-owner',
  created_at: '2026-01-01T00:00:00Z',
  expires_at: null,
  recent_run: null,
};

test('signed-out share import redirects to /login with the share-import notice', async ({ page }) => {
  let importCalls = 0;
  await page.route(`**/api/share/${TOKEN}`, (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(LANDING) }),
  );
  await page.route('**/api/pipelines/import', (route) => {
    importCalls += 1;
    return route.fulfill({
      status: 401,
      contentType: 'application/json',
      body: JSON.stringify({
        code: 'AUTH_REQUIRED',
        message: 'Authentication required in team/hpc mode',
      }),
    });
  });

  await page.goto(`/share/${TOKEN}`);
  await expect(page.getByRole('heading', { name: 'Shared RNA-seq' })).toBeVisible();
  await page.getByRole('button', { name: /Import into my workspace/ }).click();

  await page.waitForURL(/\/login\?reason=share-import/, { timeout: 15_000 });
  expect(importCalls).toBe(1);
  await expect(page.getByText('Import failed — you may need to sign in first.')).toBeVisible();
  // The generic invalid-token message must not be shown.
  await expect(page.getByText('Sign-in is no longer valid — sign in again.')).toHaveCount(0);
});
