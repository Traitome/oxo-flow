import { test, expect } from '@playwright/test';

/**
 * Issue #1752: `POST /api/chat/send` answers HTTP 200 with a typed SSE stream
 * whose `error` frame carries the structured `{code, message, detail,
 * suggestion}` payload. ChatUI must surface that as an `ApiError` so the
 * `AI_NOT_CONFIGURED` catch branch flips the composer to its disabled state,
 * and the Send button must be gated on that state too.
 */

const AI_NOT_CONFIGURED_SSE = [
  'event: error',
  'data: {"code":"AI_NOT_CONFIGURED","message":"AI assistant is not configured"}',
  '',
  'event: done',
  'data: {"session_id":"s1","mode":"chat"}',
  '',
].join('\n');

const CONFIGURED_AI = {
  provider: 'deepseek',
  model: 'deepseek-chat',
  api_url: '',
  is_configured: true,
};

const USER_CONFIGURED_AI = {
  user_config: null,
  configured: true,
  effective_configured: true,
  disabled_by_env: false,
};

test('an SSE error frame with AI_NOT_CONFIGURED disables the chat composer', async ({ page }) => {
  await page.route('**/api/ai/config', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(CONFIGURED_AI) }),
  );
  await page.route('**/api/ai/config/user', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(USER_CONFIGURED_AI) }),
  );
  await page.route('**/api/chat/send', (route) =>
    route.fulfill({ status: 200, contentType: 'text/event-stream', body: AI_NOT_CONFIGURED_SSE }),
  );

  await page.goto('/chat');
  const input = page.locator('textarea.intent-input');
  const send = page.locator('button[aria-label="Send message"]');
  await expect(input).toBeEnabled();
  await input.fill('What is fastp?');
  await send.click();

  // The structured error reaches the catch branch: the disabled state renders,
  // the composer is disabled, and the Send button is disabled with it.
  const disabledMessage = page.getByText(/AI assistant is not set up on this server/);
  await expect(disabledMessage).toBeVisible({ timeout: 10_000 });
  await expect(input).toBeDisabled();
  await expect(send).toBeDisabled();
  await expect(page.locator('.chat-container')).toContainText('AI assistant is not configured');
});

test('the Send button is gated on aiConfigured even with text in the composer', async ({ page }) => {
  // Hold the caller-effective read until text is in the composer: the
  // composer starts enabled, so this is the one state where `input` is
  // non-empty while the caller turns out to have no usable provider.
  let releaseUserConfig: () => void = () => {};
  const userConfigGate = new Promise<void>((resolve) => {
    releaseUserConfig = resolve;
  });
  await page.route('**/api/ai/config', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(CONFIGURED_AI) }),
  );
  await page.route('**/api/ai/config/user', async (route) => {
    await userConfigGate;
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ ...USER_CONFIGURED_AI, configured: false, effective_configured: false }),
    });
  });

  await page.goto('/chat');
  const input = page.locator('textarea.intent-input');
  const send = page.locator('button[aria-label="Send message"]');
  await expect(input).toBeEnabled();
  await input.fill('What is fastp?');
  await expect(send).toBeEnabled();

  releaseUserConfig();
  await expect(input).toBeDisabled({ timeout: 10_000 });
  await expect(send).toBeDisabled();
});
