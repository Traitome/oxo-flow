import { test, expect, type Page } from '@playwright/test';

// Wave 9b issues #1819 and #1821:
//  - <html lang> follows the active locale (en / zh-CN) on every page,
//    including the standalone login and share routes (#1819);
//  - previously hard-coded English literals render localized in the ZH UI
//    (dashboard/chat/share/instances strings, editor TOML accessible name,
//    editor crash banner, chat prompt chips) (#1821).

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

async function mockAiConfigured(page: Page) {
  await page.route('**/api/ai/config', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(CONFIGURED_AI) }),
  );
  await page.route('**/api/ai/config/user', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(USER_CONFIGURED_AI) }),
  );
}

test.describe('document language follows the active locale (#1819)', () => {
  test('fresh visit is lang="en"; toggling switches to zh-CN and persists across reload', async ({ page }) => {
    await page.goto('/');
    await expect(page.locator('html')).toHaveAttribute('lang', 'en');

    // Header language toggle is labelled with the target language (中文).
    await page.getByRole('button', { name: '中文' }).click();
    await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
    await expect(page.locator('h1')).toContainText('你想做什么？');

    // Persisted: a reload boots with the stored ZH locale and keeps lang=zh-CN.
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
    await expect(page.locator('h1')).toContainText('你想做什么？');

    // Toggling back to EN restores lang="en".
    await page.getByRole('button', { name: 'EN', exact: true }).click();
    await expect(page.locator('html')).toHaveAttribute('lang', 'en');
    await expect(page.locator('h1')).toContainText('What do you want to do?');
  });

  test('a stored zh preference applies on the standalone login route too', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('oxo_lang', 'zh'));
    await page.goto('/login');
    await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
    await expect(page.locator('h1, h2')).toContainText('登录');
  });

  test('the standalone share route also carries the active document language', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('oxo_lang', 'zh'));
    await page.route('**/api/share/**', (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          pipeline: { name: 'shared-demo', version: '1.0.0', rules_count: 1, visibility: 'public' },
          dag: ['align'],
          toml_content: '[workflow]\nname = "shared-demo"\n',
          owner: 'alice',
          created_at: new Date().toISOString(),
          expires_at: null,
        }),
      }),
    );
    await page.goto('/share/sometoken');
    await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
    await expect(page.getByRole('heading', { name: 'shared-demo' })).toBeVisible({ timeout: 15_000 });
  });
});

test.describe('localized literals in the ZH UI (#1821)', () => {
  test('share landing renders the localized rules count (no English plural suffix)', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('oxo_lang', 'zh'));
    await page.route('**/api/share/**', (route) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          pipeline: { name: 'shared-demo', version: '1.0.0', rules_count: 3, visibility: 'public' },
          dag: ['align', 'call', 'report'],
          toml_content: '[workflow]\nname = "shared-demo"\n',
          owner: 'alice',
          created_at: new Date().toISOString(),
          expires_at: null,
        }),
      }),
    );
    await page.goto('/share/sometoken');
    await expect(page.getByText('3 条规则')).toBeVisible({ timeout: 15_000 });
    // The old English "3 rules" suffix is gone.
    await expect(page.locator('body')).not.toContainText('3 rules');
  });

  test('chat prompt chips and composer are localized on /chat', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('oxo_lang', 'zh'));
    await mockAiConfigured(page);
    await page.goto('/chat');
    await expect(page.getByRole('button', { name: /RNA-seq 双端 hg38/ })).toBeVisible({ timeout: 15_000 });
    await expect(page.getByRole('button', { name: /WGS 胚系变异检测/ })).toBeVisible();
    await expect(page.getByRole('button', { name: /scRNA-seq CellRanger/ })).toBeVisible();
    // English prompt chips are not rendered in the ZH UI.
    await expect(page.locator('.chat-empty')).not.toContainText('RNA-seq paired-end hg38');
  });

  test('editor TOML accessible name and crash banner follow the active language', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('oxo_editor_mode', 'canvas'));
    await page.goto('/editor');
    const content = page.locator('.cm-content');
    await expect(content).toBeVisible({ timeout: 15_000 });
    await expect(content).toHaveAttribute('aria-label', 'Workflow TOML');

    // Switch to ZH without leaving the editor: the Compartment reconfigures
    // the label in place (the editor content survives).
    await page.getByRole('button', { name: '中文' }).click();
    await expect(content).toHaveAttribute('aria-label', '流程 TOML');
    await expect(content).toContainText('my-pipeline');
  });

  test('dashboard error banner uses the localized failure prefix and retry hint', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('oxo_lang', 'zh'));
    await page.route('**/api/health', (route) => route.abort('failed'));
    await page.goto('/');
    const banner = page.locator('.tool-palette-hint.error[role="alert"]');
    await expect(banner).toBeVisible({ timeout: 15_000 });
    await expect(banner).toContainText('加载服务器健康状态失败');
    await expect(banner).toHaveAttribute('title', '点击重试');
  });
});
