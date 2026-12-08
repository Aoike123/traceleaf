/**
 * Playwright fixture for the real Tauri desktop WebView2 kernel.
 *
 * There is exactly one live WebView2 page (`http://tauri.localhost/`).
 * Every test connects to it over CDP, applies the project viewport, resets
 * persisted UI preferences, reloads so the page re-hydrates from the seeded
 * real SQLite kernel, and disconnects the CDP handle without killing Tauri.
 */
import { chromium, expect, test as base, type Page } from '@playwright/test';

const DEFAULT_VIEWPORT = { width: 1440, height: 900 };
const CDP_CONNECT_ATTEMPTS = 8;
const CDP_RETRY_DELAY_MS = 300;

declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke?: (command: string, args?: Record<string, unknown>) => Promise<unknown>;
    };
  }
}

function retryDelay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function connectToWebView(cdpUrl: string): Promise<{
  browser: Awaited<ReturnType<typeof chromium.connectOverCDP>>;
  page: Page;
}> {
  let lastError: unknown = null;
  for (let attempt = 1; attempt <= CDP_CONNECT_ATTEMPTS; attempt += 1) {
    try {
      const browser = await chromium.connectOverCDP(cdpUrl);
      const context = browser.contexts()[0];
      if (!context) {
        await browser.close().catch(() => {});
        throw new Error('The connected Tauri WebView2 has no browser context');
      }
      const pages = context.pages();
      const page =
        pages.find((entry) => entry.url().includes('tauri.localhost')) ?? pages[0] ?? null;
      if (!page) {
        await browser.close().catch(() => {});
        throw new Error('The connected Tauri WebView2 has no page target');
      }
      return { browser, page };
    } catch (error) {
      lastError = error;
      if (attempt < CDP_CONNECT_ATTEMPTS) await retryDelay(CDP_RETRY_DELAY_MS);
    }
  }
  throw new Error(
    `Failed to connect to the Tauri WebView2 CDP endpoint (${cdpUrl}): ${
      lastError instanceof Error ? lastError.message : String(lastError)
    }`,
  );
}

export const test = base.extend<{ page: Page }>({
  page: async ({}, use, testInfo) => {
    const cdpUrl = process.env.MERIDIAN_CDP_URL?.trim();
    if (!cdpUrl) {
      throw new Error(
        'MERIDIAN_CDP_URL is required: run the suite through `npm run test:e2e:tauri`',
      );
    }

    const { browser, page } = await connectToWebView(cdpUrl);
    try {
      const viewport = testInfo.project.use.viewport ?? DEFAULT_VIEWPORT;
      await page.setViewportSize(viewport);

      // Preferences persist in the shared WebView2 profile. Each Playwright test
      // must start from deterministic shell defaults; reload after clearing so
      // the app re-hydrates from the seeded kernel instead of the previous test.
      await page.evaluate(() => {
        try {
          window.localStorage.clear();
          window.sessionStorage.clear();
        } catch {
          // Storage may be unavailable on a transient navigation; reload still resets React state.
        }
      });

      await page.reload({ waitUntil: 'domcontentloaded' });
      await expect(page.locator('.titlebar')).toBeVisible({ timeout: 30000 });
      await page.waitForFunction(
        () => Boolean(window.__TAURI_INTERNALS__?.invoke),
        undefined,
        { timeout: 30000 },
      );
      await page.waitForFunction(
        () => {
          const workspaceTitle = document
            .querySelector('.left-workspace-title')
            ?.textContent?.trim();
          const bridgeStatus = document
            .querySelector('.left-foot-status')
            ?.textContent?.trim();
          return Boolean(
            workspaceTitle ||
              bridgeStatus?.includes('内核已连接') ||
              bridgeStatus?.includes('Kernel connected'),
          );
        },
        undefined,
        { timeout: 30000 },
      );

      await use(page);
    } finally {
      // Only tears down the CDP connection; the Tauri process keeps running.
      await browser.close().catch(() => {});
    }
  },
});

export { expect };
