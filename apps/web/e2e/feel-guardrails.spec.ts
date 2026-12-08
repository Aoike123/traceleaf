import { expect, test } from './tauri-fixture';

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

    const viewport = page.viewportSize();
    const isMobile = Boolean(viewport && viewport.width <= 768);

    // 3. Zero `CeoInboxStage` / legacy 8-space nav + top-left fixed vertical plugin stack (5 entries) + hairline divider + dynamic Code leftSlot
    await expect(page.locator('[data-testid="ceo-inbox-stage"], .ceo-inbox')).toHaveCount(0);
    const leftRail = page.locator('.left-rail');
    const pluginButtons = leftRail.locator('.left-plugin-stack button');
    await expect(pluginButtons).toHaveCount(5);
    await expect(leftRail.getByRole('button', { name: /部门\/员工切换/ })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '全局资产库' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '做法与模型组合 Hub' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '引擎接入' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: '偏好设置' })).toBeVisible();
    await expect(leftRail.getByRole('button', { name: /总控台|CEO|账号矩阵|部门日报/ })).toHaveCount(0);
    const pluginBoxes = await pluginButtons.evaluateAll((els) =>
      els.map((el) => el.getBoundingClientRect().y),
    );
    for (let i = 1; i < pluginBoxes.length; i += 1) {
      expect(pluginBoxes[i]).toBeGreaterThan(pluginBoxes[i - 1]!);
    }
    if (isMobile) {
      const centerBox = await page.locator('.center-stage').boundingBox();
      const minCenterW = viewport && viewport.width <= 340 ? 240 : 300;
      expect(centerBox?.width ?? 0).toBeGreaterThanOrEqual(minCenterW);
    } else {
      await expect(leftRail.locator('.left-stack-divider')).toBeVisible();
      const group = leftRail.locator('.project-group').filter({ hasText: 'code-demo' });
      const header = group.locator('.project-group-head');
      const activeRow = group.locator('.wt-row.is-active');
      await expect(activeRow).toContainText('code-demo · 主分支');
      await header.click();
      await expect(header).toHaveAttribute('aria-expanded', 'false');
      await page.reload();
      await expect(header).toHaveAttribute('aria-expanded', 'false');
      await expect(group.locator('.wt-row')).toHaveCount(0);
      await header.click();
      await expect(activeRow).toBeVisible();
    }

    // 4. Default Code Studio center stream + coupled CodeRightInspector + absent rightSlot toggle + unified Composer quick-switches
    await expect(page.locator('.worktree-strip')).toBeVisible();
    const rightSlot = page.locator('.right-slot');
    const toggleRightBtn = page.locator('.titlebar button[aria-label="展开 / 收起右栏"]');
    if (isMobile) {
      await expect(rightSlot).toHaveCount(0);
      await toggleRightBtn.click();
      await expect(rightSlot).toBeVisible();
      await toggleRightBtn.click();
      await expect(rightSlot).toHaveCount(0);
    } else {
      await expect(rightSlot).toBeVisible();
      await expect(rightSlot.getByRole('tab', { name: /文件/ })).toBeVisible();
      await expect(rightSlot.getByRole('tab', { name: '分支与合入' })).toBeVisible();
      await toggleRightBtn.click();
      await expect(rightSlot).toHaveCount(0);
      await expect(page.locator('.workspace-grid')).toHaveClass(/right-collapsed/);
      await toggleRightBtn.click();
      await expect(rightSlot).toBeVisible();
    }

    await expect(page.locator('[data-testid="inline-browser-card"]')).toHaveCount(0);
    const openBrowserBtn = page.getByRole('button', { name: /查看会话/ }).first();
    await expect(openBrowserBtn).toBeEnabled();
    await openBrowserBtn.click();
    await expect(page.locator('[data-testid="inline-browser-card"]')).toBeVisible();
    await page.getByRole('button', { name: /收起会话/ }).first().click();
    await expect(page.locator('[data-testid="inline-browser-card"]')).toHaveCount(0);

    // 5. TitleBar center-right `Overview` & far-right `agy-lens` floating popovers expanding downward (NO fixed telemetry sidebar)
    await expect(page.locator('.right-rail')).toHaveCount(0);
    const overviewTrigger = page.locator('.titlebar button', { hasText: '工作区活动' });
    const overflowBtn = page.locator('.titlebar .tb-overflow-btn');
    if (isMobile) {
      await expect(overflowBtn).toBeVisible();
      await overflowBtn.click();
      const ovItem = page.locator('.tb-overflow-menu [role="menuitem"]', { hasText: '工作区活动' });
      await expect(ovItem).toBeVisible();
      await ovItem.click();
    } else {
      await expect(overviewTrigger).toBeVisible();
      const ovTriggerBox = await overviewTrigger.boundingBox();
      await overviewTrigger.click();
      const overviewPopoverCheck = page.locator('.tb-popover-card.is-overview');
      await expect(overviewPopoverCheck).toBeVisible();
      const ovCardBox = await overviewPopoverCheck.boundingBox();
      expect(ovTriggerBox).not.toBeNull();
      expect(ovCardBox).not.toBeNull();
      expect(ovCardBox!.y).toBeGreaterThanOrEqual(ovTriggerBox!.y + ovTriggerBox!.height - 2);
    }
    const overviewPopover = page.locator('.tb-popover-card.is-overview');
    await expect(overviewPopover).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(overviewPopover).toHaveCount(0);
    await expect(isMobile ? overflowBtn : overviewTrigger).toBeFocused();

    const lensTrigger = page.locator('.titlebar .tb-lens-pill');
    if (isMobile) {
      await overflowBtn.click();
      const lensItem = page.locator('.tb-overflow-menu [role="menuitem"]', { hasText: '算力与费用监测' });
      await expect(lensItem).toBeVisible();
      await lensItem.click();
    } else {
      await expect(lensTrigger).toBeVisible();
      const lensTriggerBox = await lensTrigger.boundingBox();
      await lensTrigger.click();
      const lensBoxCheck = await page.locator('.tb-popover-card.is-lens').boundingBox();
      expect(lensTriggerBox).not.toBeNull();
      expect(lensBoxCheck).not.toBeNull();
      expect(lensBoxCheck!.y).toBeGreaterThanOrEqual(lensTriggerBox!.y + lensTriggerBox!.height - 2);
    }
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
    await expect(isMobile ? overflowBtn : lensTrigger).toBeFocused();

    // Composer all 3 quick-switch capsules open upward from bottom-left and return focus on Esc
    if (viewport && viewport.width <= 640) {
      await page.locator('.composer .composer-config-toggle').click();
    }
    const hubTrigger = page.locator('.composer button[title^="切换当前对话组合配置"]');
    await hubTrigger.click();
    const hubPopover = page.locator('.composer-popover[aria-label="组合配置快速切换"]');
    await expect(hubPopover).toBeVisible();
    await expect(hubPopover).toContainText('设为该员工默认');
    await expect(hubPopover.getByRole('button', { name: '智能矩阵轮转' })).toBeVisible();
    await expect(hubPopover.getByRole('button', { name: '指定算力池' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(hubPopover).toHaveCount(0);
    await expect(hubTrigger).toBeFocused();

    const trackTrigger = page.locator('.composer button[title^="切换主控引擎与模型"]');
    await trackTrigger.click();
    const composerPopover = page.locator('.composer-popover[aria-label="主控引擎与模型"]');
    await expect(composerPopover).toBeVisible();
    // transform-origin is in layout pixels, even mid-way through the opening scale animation.
    const { origin: compOrigin, width, height } = await composerPopover.evaluate((el: HTMLElement) => ({
      origin: getComputedStyle(el).transformOrigin,
      width: el.offsetWidth,
      height: el.offsetHeight,
    }));
    const [cxStr, cyStr] = compOrigin.split(' ');
    if (!isMobile) {
      expect(parseFloat(cxStr)).toBeLessThanOrEqual(1);
    } else {
      expect(parseFloat(cxStr)).toBeLessThanOrEqual(width + 2);
    }
    expect(parseFloat(cyStr)).toBeGreaterThan(height * 0.8);
    await page.keyboard.press('Escape');
    await expect(composerPopover).toHaveCount(0);
    await expect(trackTrigger).toBeFocused();

    const effortTrigger = page.locator('.composer button[title^="调整思考强度"]');
    await effortTrigger.click();
    const effortPopover = page.locator('.composer-popover[aria-label="思考强度与执行基线"]');
    await expect(effortPopover).toBeVisible();
    await expect(effortPopover).toContainText('思考强度');
    await expect(effortPopover).toContainText('执行基线');
    await page.keyboard.press('Escape');
    await expect(effortPopover).toHaveCount(0);
    await expect(effortTrigger).toBeFocused();

    // 6. Global AssetHub (`全局资产库`) overlay + Esc returns to active Code studio
    await leftRail.getByRole('button', { name: '全局资产库' }).click();
    const assetHub = page.getByTestId('asset-hub-stage');
    await expect(assetHub).toBeVisible();
    await assetHub.getByRole('button', { name: '+ 录入资产' }).click();
    await assetHub.locator('input[name="title"]').fill('暗房片头纹理');
    await assetHub.locator('input[name="pack"]').fill('公共视觉');
    await assetHub.getByRole('button', { name: '保存资产' }).click();
    if (viewport && viewport.width <= 640) {
      await expect(assetHub.locator('.asset-detail-drawer')).toBeVisible();
      await assetHub.locator('.asset-detail-back').click();
    }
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
    const videoEmpCard = page.locator('.org-emp-card button.org-emp-main', { hasText: '视频导演' }).first();
    await expect(videoEmpCard).toBeVisible();
    await videoEmpCard.click();

    await expect(page.locator('.vw-figstage')).toBeVisible();
    await expect(page.locator('.vw-topbar')).toHaveCount(0);
    await expect(page.locator('.titlebar [role="tab"]', { hasText: '画布' })).toBeVisible();
    await expect(page.locator('.titlebar [role="tab"]', { hasText: '导演台' })).toBeVisible();

    // Video RightSlot swaps from CodeRightInspector to VideoRightInspector (2 tabs: `属性与生成`, `导演助手`)
    if (!isMobile) {
      await expect(rightSlot.getByRole('tab', { name: '分支与合入' })).toHaveCount(0);
      await expect(rightSlot.getByRole('tab', { name: '属性与生成' })).toBeVisible();
      await expect(rightSlot.getByRole('tab', { name: '导演助手' })).toBeVisible();
      await expect(page.locator('.right-slot .bar [role="tab"]')).toHaveCount(2);
    }

    // Stage budget >= 55% of viewport width at 1440px (with left + right panels open) & zero gutter when hidden
    if (viewport && viewport.width >= 1400) {
      const workBox = await page.locator('.vw-work').boundingBox();
      expect((workBox?.width ?? 0) / viewport.width).toBeGreaterThanOrEqual(0.55);
    }

    if (!isMobile) {
      // Collapsing Video leftSlot leaves ZERO `.left-slot-scroll` and ZERO `.left-stack-divider` gutter inside LeftRail,
      // while `部门/员工切换` plugin remains accessible from top-left vertical stack
      await page.locator('.vw-cue-strip button', { hasText: '项目文件' }).click();
      await expect(page.locator('.left-rail .left-slot-scroll')).toHaveCount(0);
      await expect(page.locator('.left-rail .left-stack-divider')).toHaveCount(0);
      await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
      await expect(page.locator('.plugin-overlay-layer[role="dialog"]')).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(page.locator('.plugin-overlay-layer[role="dialog"]')).toHaveCount(0);
      await page.locator('.vw-cue-strip button', { hasText: '项目文件' }).click();
      await expect(page.locator('.left-slot-scroll .vw-drawer-left')).toBeVisible();
    }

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
    expect(feHeadBox).not.toBeNull();
    await page.mouse.move(feHeadBox!.x + 60, feHeadBox!.y + 16);
    await page.mouse.down();
    await page.mouse.move(feHeadBox!.x + 110, feHeadBox!.y + 46, { steps: 4 });
    await page.mouse.up();
    const feAfter = await floatingEditor.boundingBox();
    expect(feAfter).not.toBeNull();
    expect(
      Math.abs((feAfter?.x ?? 0) - (feBefore?.x ?? 0)) +
        Math.abs((feAfter?.y ?? 0) - (feBefore?.y ?? 0)),
    ).toBeGreaterThanOrEqual(20);
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

    // Reduced motion emulation: popovers open/close instantaneously with zero errors
    await page.emulateMedia({ reducedMotion: 'reduce' });
    if (isMobile) {
      await overflowBtn.click();
      await page.locator('.tb-overflow-menu [role="menuitem"]', { hasText: '算力与费用监测' }).click();
    } else {
      await lensTrigger.click();
    }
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
