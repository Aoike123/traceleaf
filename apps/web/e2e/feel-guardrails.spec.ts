import { expect, test } from '@playwright/test';

test.describe('Meridian D65 UI Feel & 3-Column IA Guardrails', () => {
  test('enforces single darkroom palette, vertical top-left plugin stack, WorkspaceViewRegistry 3-column flow, dual TitleBar popovers, and zero overflow', async ({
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

    // 3. Top-left fixed vertical plugin stack (5 entries) + hairline divider + dynamic Code leftSlot
    const leftRail = page.locator('.left-rail');
    await expect(leftRail.getByRole('button', { name: /部门\/员工切换/ })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '全局资产库' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '做法与模型组合 Hub' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '引擎接入' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '偏好设置' })).toBeVisible();
    await expect(leftRail.locator('.left-stack-divider')).toBeVisible();
    await expect(leftRail.locator('.wt-row').first()).toBeVisible();

    // 4. Default Code Studio center stream + inline browser + unified Composer quick-switches + Right Slot
    await expect(page.locator('.worktree-strip')).toBeVisible();
    await expect(page.locator('.right-slot')).toBeVisible();
    await expect(page.locator('[data-testid="inline-browser-card"]')).toHaveCount(0);
    const openBrowserBtn = page.getByRole('button', { name: '打开流内浏览器' }).first();
    await openBrowserBtn.click();
    await expect(page.locator('[data-testid="inline-browser-card"]')).toBeVisible();
    await page.getByRole('button', { name: '收起流内浏览器' }).first().click();
    await expect(page.locator('[data-testid="inline-browser-card"]')).toHaveCount(0);

    // 5. TitleBar far-right `agy-lens` floating micro-capsule & downward 4-tab popover (NO fixed telemetry sidebar)
    await expect(page.locator('.right-rail')).toHaveCount(0);
    const lensTrigger = page.locator('.titlebar .tb-lens-pill');
    await expect(lensTrigger).toBeVisible();
    await page.locator('.titlebar .tb-lens-pill').click();
    const lensPopover = page.locator('.tb-popover-card.is-lens');
    await expect(lensPopover).toBeVisible();
    const lensOrigin = await lensPopover.evaluate((el) => getComputedStyle(el).transformOrigin);
    const lensBox = await lensPopover.boundingBox();
    expect(lensBox).not.toBeNull();
    // top-right transform-origin: x near card width, y === 0px
    const [oxStr, oyStr] = lensOrigin.split(' ');
    expect(parseFloat(oxStr)).toBeGreaterThan((lensBox?.width ?? 0) * 0.8);
    expect(parseFloat(oyStr)).toBeLessThanOrEqual(1);
    await lensPopover.locator('[role="tab"]', { hasText: '历史与清理' }).click();
    const cleanSubviewBtn = lensPopover.locator('button.seg-btn', { hasText: '清理' }).first();
    await expect(cleanSubviewBtn).toBeVisible();
    await cleanSubviewBtn.click();
    await expect(lensPopover).toContainText('账本');
    await page.keyboard.press('Escape');
    await expect(lensPopover).toHaveCount(0);
    await expect(lensTrigger).toBeFocused();

    // Composer quick-switch popover opens upward from bottom-left and returns focus on Esc
    const trackTrigger = page.locator('.composer button[title="切换主控引擎与模型"]');
    await trackTrigger.click();
    const composerPopover = page.locator('.composer-popover[aria-label="主控引擎与模型"]');
    await expect(composerPopover).toBeVisible();
    const compOrigin = await composerPopover.evaluate((el) => getComputedStyle(el).transformOrigin);
    const compBox = await composerPopover.boundingBox();
    const [cxStr, cyStr] = compOrigin.split(' ');
    expect(parseFloat(cxStr)).toBeLessThanOrEqual(1);
    expect(parseFloat(cyStr)).toBeGreaterThan((compBox?.height ?? 0) * 0.8);
    await page.keyboard.press('Escape');
    await expect(composerPopover).toHaveCount(0);
    await expect(trackTrigger).toBeFocused();

    // 6. Global AssetHub (`全局资产库`) overlay + Esc returns to active Code studio
    await leftRail.getByRole('button', { name: '全局资产库' }).click();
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

    // 7. `做法与模型组合 Hub` overlay (4 tabs: 模型组合 Hub / 角色分工与备用池 / 做法库 / 全局执行护栏)
    await leftRail.getByRole('button', { name: '做法与模型组合 Hub' }).click();
    const strategy = page.getByTestId('strategy-stage');
    await expect(strategy).toBeVisible();
    await expect(strategy.getByRole('tab', { name: '模型组合 Hub' })).toBeVisible();
    await expect(strategy.getByRole('tab', { name: '角色分工与备用池' })).toBeVisible();
    await expect(strategy.getByRole('tab', { name: '做法库' })).toBeVisible();
    await expect(strategy.getByRole('tab', { name: '全局执行护栏' })).toBeVisible();
    await strategy.getByRole('tab', { name: '做法库' }).click();
    await expect(page.getByTestId('workshop-stage')).toBeVisible();
    await strategy.getByRole('tab', { name: '全局执行护栏' }).click();
    await expect(strategy).toContainText('浏览器策略');
    await expect(page.locator('select')).toHaveCount(0);

    // 8. `引擎接入` dual tabs & zero raw <select>
    await leftRail.getByRole('button', { name: '引擎接入' }).click();
    const engines = page.getByTestId('engines-stage');
    await expect(engines).toBeVisible();
    await expect(engines.getByRole('tab', { name: '对话引擎与账号池' })).toBeVisible();
    await expect(engines.getByRole('tab', { name: '媒体与配音生成服务' })).toBeVisible();
    await expect(page.locator('select')).toHaveCount(0);

    // 9. `偏好设置` DarkroomSelect & amber .dk-switch-track
    await leftRail.getByRole('button', { name: '偏好设置' }).click();
    const settings = page.getByTestId('settings-stage');
    await expect(settings).toBeVisible();
    await expect(settings.locator('.dk-switch-track').first()).toBeVisible();
    await expect(page.locator('select')).toHaveCount(0);

    // 10. Switch to Video Employee via `部门/员工切换` overlay -> Video Studio 3-column viewport
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    const videoEmpCard = page.locator('.org-emp-card button.org-emp-main', { hasText: '视频工作区' }).first();
    await expect(videoEmpCard).toBeVisible();
    await videoEmpCard.click();

    await expect(page.locator('.vw-figstage')).toBeVisible();
    await expect(page.locator('.vw-topbar')).toHaveCount(0);
    await expect(page.locator('.titlebar [role="tab"]', { hasText: '画布' })).toBeVisible();
    await expect(page.locator('.titlebar [role="tab"]', { hasText: '导演台' })).toBeVisible();

    // Video RightSlot has 2 tabs (`属性与生成`, `导演助手`)
    await expect(page.locator('.right-slot .bar [role="tab"]')).toHaveCount(2);

    // Stage budget >= 55% of viewport width at 1440px (with left + right panels open) & zero gutter when hidden
    const viewport = page.viewportSize();
    if (viewport && viewport.width >= 1400) {
      const workBox = await page.locator('.vw-work').boundingBox();
      expect((workBox?.width ?? 0) / viewport.width).toBeGreaterThanOrEqual(0.55);
    }

    // Collapsing Video leftSlot leaves ZERO `.vw-drawer-left` gutter inside LeftRail
    await page.locator('.vw-cue-strip button', { hasText: '项目文件' }).click();
    await expect(page.locator('.left-slot-scroll .vw-drawer-left')).toHaveCount(0);
    await page.locator('.vw-cue-strip button', { hasText: '项目文件' }).click();
    await expect(page.locator('.left-slot-scroll .vw-drawer-left')).toBeVisible();

    // FloatingEditor GPU translate3d drag + Esc Tier 1 close
    const docNode = page.locator('.vw-node').filter({ hasNotText: '主成片' }).first();
    await docNode.dblclick();
    const floatingEditor = page.locator('.vw-floating-editor[role="dialog"]');
    await expect(floatingEditor).toBeVisible();
    const feBefore = await floatingEditor.boundingBox();
    expect(feBefore).not.toBeNull();
    const feLeftStyle = await floatingEditor.evaluate((el) => (el as HTMLElement).style.left);
    expect(feLeftStyle).toBe('0px');
    const feHead = floatingEditor.locator('.vw-floating-editor-head');
    const feHeadBox = await feHead.boundingBox();
    if (feHeadBox) {
      await page.mouse.move(feHeadBox.x + 60, feHeadBox.y + 16);
      await page.mouse.down();
      await page.mouse.move(feHeadBox.x + 110, feHeadBox.y + 46, { steps: 4 });
      await page.mouse.up();
    }
    const feAfter = await floatingEditor.boundingBox();
    expect(feAfter).not.toBeNull();
    expect(Math.abs((feAfter?.x ?? 0) - (feBefore?.x ?? 0))).toBeGreaterThanOrEqual(20);
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

    // Reduced motion emulation: popovers open/close instantaneously with zero errors
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await lensTrigger.click();
    await expect(lensPopover).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(lensPopover).toHaveCount(0);

    // Final overflow & zero console/page errors assertion
    const endOverflow = await page.evaluate(
      () => document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
    );
    expect(endOverflow).toBe(false);
    expect(errors).toEqual([]);
  });
});
