import { expect, test } from '@playwright/test';

test.describe('Meridian D65 UI Feel & IA Guardrails', () => {
  test('enforces single darkroom palette, clean nav IA, inline browser, video auto-compact, and zero overflow', async ({
    page,
  }) => {
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
    page.on('console', (msg) => {
      if (msg.type() === 'error') {
        errors.push(`console.error: ${msg.text()}`);
      }
    });

    await page.goto('/');
    await expect(page.locator('.titlebar')).toBeVisible();

    // 1. Dark-only theme & zero raw <select>
    const themeAttr = await page.evaluate(() => document.documentElement.getAttribute('data-theme'));
    expect(themeAttr).toBe('dark');
    await expect(page.locator('select')).toHaveCount(0);

    // 2. Single 40px titlebar + zero horizontal overflow
    const titleBox = await page.locator('.titlebar').boundingBox();
    expect(titleBox?.height).toBeGreaterThanOrEqual(38);
    expect(titleBox?.height).toBeLessThanOrEqual(44);
    const hasOverflow = await page.evaluate(
      () => document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
    );
    expect(hasOverflow).toBe(false);

    // 3. LeftRail 7 global navigation entries (no standalone browser/roles/cleanup pages)
    const leftRail = page.locator('.left-rail');
    await expect(leftRail.getByRole('button', { name: '总览' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '片库' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '做法库' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '分工与策略' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '引擎与模型' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '偏好设置' })).toBeVisible();

    // 4. In-thread browser collaboration: ZERO empty placeholder when idle, reveals when triggered
    await expect(page.locator('[data-testid="inline-browser-card"]')).toHaveCount(0);
    const openBrowserBtn = page.getByRole('button', { name: '打开流内浏览器' }).first();
    await openBrowserBtn.click();
    await expect(page.locator('[data-testid="inline-browser-card"]')).toBeVisible();
    await page.getByRole('button', { name: '收起流内浏览器' }).first().click();
    await expect(page.locator('[data-testid="inline-browser-card"]')).toHaveCount(0);

    // 5. Right rail History 4th subview (`清理`) with ledger-preservation guarantee
    await page.locator('.right-rail [role="tab"]', { hasText: '历史' }).click();
    const cleanSubviewBtn = page.locator('.right-rail button', { hasText: '清理' }).first();
    await expect(cleanSubviewBtn).toBeVisible();
    await cleanSubviewBtn.click();
    await expect(page.locator('.right-rail')).toContainText('账本');

    // 6. Global AssetHub (`片库`) contact sheet 16:10, CRUD & detail drawer
    await leftRail.getByRole('button', { name: '片库' }).click();
    const assetHub = page.getByTestId('asset-hub-stage');
    await expect(assetHub).toBeVisible();
    await assetHub.getByRole('button', { name: '+ 录入资产' }).click();
    await assetHub.locator('input[name="title"]').fill('暗房片头纹理');
    await assetHub.locator('input[name="pack"]').fill('公共视觉');
    await assetHub.getByRole('button', { name: '保存资产' }).click();
    const firstCard = assetHub.locator('.asset-card').first();
    await expect(firstCard).toBeVisible();
    await firstCard.click();
    await expect(assetHub.locator('.asset-detail-drawer')).toBeVisible();

    // 7. Workshop (`做法库`) handbook layout
    await leftRail.getByRole('button', { name: '做法库' }).click();
    await expect(page.getByTestId('workshop-stage')).toBeVisible();
    await expect(page.locator('select')).toHaveCount(0);

    // 8. Strategy & Guardrails (`分工与策略`) strict 2-tab separation
    await leftRail.getByRole('button', { name: '分工与策略' }).click();
    const strategy = page.getByTestId('strategy-stage');
    await expect(strategy).toBeVisible();
    await expect(strategy.getByRole('tab', { name: '分工方案' })).toBeVisible();
    await expect(strategy.getByRole('tab', { name: '全局执行护栏' })).toBeVisible();
    await strategy.getByRole('tab', { name: '全局执行护栏' }).click();
    await expect(strategy).toContainText('浏览器策略');
    await expect(page.locator('select')).toHaveCount(0);

    // 8b. Engines (`引擎与模型`) dual tabs & zero raw <select>
    await leftRail.getByRole('button', { name: '引擎与模型' }).click();
    const engines = page.getByTestId('engines-stage');
    await expect(engines).toBeVisible();
    await expect(engines.getByRole('tab', { name: '对话引擎与账号池' })).toBeVisible();
    await expect(engines.getByRole('tab', { name: '媒体与配音生成服务' })).toBeVisible();
    await expect(page.locator('select')).toHaveCount(0);

    // 8c. Settings (`偏好设置`) DarkroomSelect & amber .dk-switch-track
    await leftRail.getByRole('button', { name: '偏好设置' }).click();
    const settings = page.getByTestId('settings-stage');
    await expect(settings).toBeVisible();
    await expect(settings.locator('.dk-switch-track').first()).toBeVisible();
    await expect(page.locator('select')).toHaveCount(0);

    // 9. Video Studio: auto-compact LeftRail to 48px, single TitleBar (zero `.vw-topbar`), 2-tab right rail + 40px edge strip
    const initialLeftBox = await leftRail.boundingBox();
    expect(initialLeftBox?.width).toBeGreaterThan(180);

    await leftRail.locator('.nav-item', { hasText: '春季发布会 60s' }).first().click();
    const compactLeftBox = await leftRail.boundingBox();
    expect(compactLeftBox?.width).toBeLessThanOrEqual(54);

    // Stage budget >= 65% of viewport width at 1440px
    const viewport = page.viewportSize();
    if (viewport && viewport.width >= 1400) {
      const workBox = await page.locator('.vw-work').boundingBox();
      expect((workBox?.width ?? 0) / viewport.width).toBeGreaterThanOrEqual(0.65);
    }

    // Single topbar check (zero .vw-topbar anywhere)
    await expect(page.locator('.vw-topbar')).toHaveCount(0);
    await expect(page.locator('.titlebar [role="tab"]', { hasText: '画布' })).toBeVisible();
    await expect(page.locator('.titlebar [role="tab"]', { hasText: '导演台' })).toBeVisible();

    // Video RightRail renders ONLY 2 creation tabs (`属性`, `助手`) + 40px edge strip
    const rightTabs = page.locator('.right-rail .bar [role="tab"]');
    await expect(rightTabs).toHaveCount(2);
    await expect(page.locator('.right-rail-strip')).toBeVisible();
    const stripBox = await page.locator('.right-rail-strip').boundingBox();
    expect(stripBox?.width).toBeCloseTo(40, 2);

    // 1-click toggle to Telemetry switches to 4 tabs
    await page.locator('.right-rail-strip button[aria-label="遥测"]').click();
    await expect(page.locator('.right-rail .bar [role="tab"]')).toHaveCount(4);

    // Return to Overview restores expanded LeftRail width
    await leftRail.getByRole('button', { name: '总览' }).click();
    const restoredLeftBox = await leftRail.boundingBox();
    expect(restoredLeftBox?.width).toBeGreaterThan(180);

    // Final overflow & zero console/page errors assertion
    const endOverflow = await page.evaluate(
      () => document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
    );
    expect(endOverflow).toBe(false);
    expect(errors).toEqual([]);
  });
});
