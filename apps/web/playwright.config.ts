import { defineConfig } from '@playwright/test';

/**
 * Strict Tauri-Kernel-Only E2E configuration.
 *
 * There is intentionally no `webServer` and no browser `channel`: tests connect
 * to the real WebView2 page exposed by `meridian-desktop` through CDP (see
 * `e2e/tauri-fixture.ts` and `scripts/run-tauri-e2e.mjs`).
 */
export default defineConfig({
  testDir: './e2e',
  timeout: 90_000,
  workers: 1,
  fullyParallel: false,
  retries: 0,
  reporter: [
    ['list'],
    ['json', { outputFile: 'test-results/playwright-manifest.json' }],
  ],
  use: {
    viewport: { width: 1440, height: 900 },
  },
  projects: [
    {
      name: 'desktop-1440',
      use: { viewport: { width: 1440, height: 900 } },
    },
    {
      name: 'desktop-1280',
      use: { viewport: { width: 1280, height: 800 } },
    },
    {
      name: 'mobile-390',
      use: { viewport: { width: 390, height: 844 } },
    },
    {
      name: 'narrow-320',
      use: { viewport: { width: 320, height: 720 } },
    },
  ],
});
