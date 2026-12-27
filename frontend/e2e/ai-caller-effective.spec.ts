import { test, expect, type Page } from '@playwright/test';

/**
 * Issue #1751: the SPA gates AI availability on the CALLER-effective state
 * (`effective_configured` from `GET /api/ai/config/user`), not the shared
 * runtime snapshot (`is_configured` from `GET /api/ai/config`).
 *
 * A team non-admin who saved their own key never changes the shared runtime,
 * so the masked shared payload reports `is_configured: false` while chat
 * resolves the caller's own provider. The inverse also holds: a fail-closed
 * per-user row reports `effective_configured: false` even when the shared
 * runtime is configured.
 */

const MASKED_SHARED_CONFIG = { provider: '', model: null, api_url: null, is_configured: false };
const SHARED_CONFIGURED = { provider: 'deepseek', model: 'deepseek-chat', api_url: '', is_configured: true };

function userConfig(configured: boolean, effectiveConfigured: boolean) {
  return {
    user_config: {
      provider: effectiveConfigured ? 'claude' : 'openai',
      api_url: '',
      model: '',
      api_key_set: effectiveConfigured,
      is_configured: effectiveConfigured,
      search_enabled: true,
      monitor_enabled: true,
      auto_retry_enabled: false,
      max_correction_rounds: 3,
    },
    configured,
    effective_configured: effectiveConfigured,
    disabled_by_env: false,
  };
}

async function mockAiState(page: Page, shared: Record<string, unknown>, user: Record<string, unknown>) {
  await page.route('**/api/ai/config', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(shared) }),
  );
  await page.route('**/api/ai/config/user', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(user) }),
  );
}

test('own usable provider counts while the shared runtime is unconfigured', async ({ page }) => {
  await mockAiState(page, MASKED_SHARED_CONFIG, userConfig(false, true));

  // Dashboard: the AI entry card stays the enabled button (never the dashed
  // "not set up" card) after the caller-effective fetch settles. The card is
  // enabled by default before load, so wait for the response and a render
  // tick rather than asserting immediately.
  const userResponse = page.waitForResponse(
    (r) => r.url().endsWith('/api/ai/config/user') && r.request().method() === 'GET',
  );
  await page.goto('/');
  await userResponse;
  await page.waitForTimeout(300);
  await expect(page.locator('button.entry-card').filter({ hasText: 'Generate with AI' })).toBeVisible();
  await expect(page.getByText('AI assistant is not set up')).toHaveCount(0);

  // Chat: the composer stays enabled after the same fetch settles.
  const chatResponse = page.waitForResponse(
    (r) => r.url().endsWith('/api/ai/config/user') && r.request().method() === 'GET',
  );
  await page.goto('/chat');
  await chatResponse;
  await page.waitForTimeout(300);
  await expect(page.locator('textarea.intent-input')).toBeEnabled();
  await expect(page.getByText(/AI assistant is not set up on this server/)).toHaveCount(0);
});

test('a fail-closed per-user row disables the UI even when the shared runtime is configured', async ({ page }) => {
  await mockAiState(page, SHARED_CONFIGURED, userConfig(false, false));

  await page.goto('/');
  // The dashed disabled card appears (it is a <div>, not the enabled <button>).
  await expect(page.getByText('AI assistant is not set up')).toBeVisible({ timeout: 15_000 });
  await expect(page.locator('button.entry-card').filter({ hasText: 'Generate with AI' })).toHaveCount(0);

  await page.goto('/chat');
  await expect(page.getByText(/AI assistant is not set up on this server/)).toBeVisible({ timeout: 15_000 });
  await expect(page.locator('textarea.intent-input')).toBeDisabled();
});
