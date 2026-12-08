import { checkLedgerFrames, holdLedgerResponse } from './quota-ledger-probe.ts';
import { expect, test } from './tauri-fixture.ts';
import {
  assertSpaceA11yAndGeometry,
  createErrorCollector,
  dispatchImeComposingEnter,
  dispatchInternalImeEscape,
  dispatchRepeatEscape,
  openTitleBarAction,
} from './a11y-helpers.ts';

test.describe('WCAG 2.2 AA & Keyboard Ergonomics — shell, overlays & command surfaces', () => {
  test('studios and dual TitleBar popovers pass strict WCAG 2.2 AA axe-core scan, zero overflow, and >= 24x24px target sizes', async ({
    page,
  }, testInfo) => {
    const errors = createErrorCollector(page);
    await expect(page.locator('.titlebar')).toBeVisible();

    const viewport = page.viewportSize();
    const isMobile = Boolean(viewport && viewport.width <= 768);
    const leftRail = page.locator('.left-rail');

    // 1. Default Code Studio (`code` + `right-slot`)
    await expect(page.locator('.worktree-strip')).toBeVisible();
    await expect(page.locator('.detail-bottom-inner .composer-input')).toBeVisible();
    if (isMobile) {
      const centerBox = await page.locator('.center-stage').boundingBox();
      const minCenterW = viewport && viewport.width <= 340 ? 240 : 300;
      expect(centerBox?.width ?? 0).toBeGreaterThanOrEqual(minCenterW);
    }
    await assertSpaceA11yAndGeometry(page, testInfo, 'code', {
      requiredSelectors: ['.worktree-strip button', '.composer button'],
    });

    // 2. TitleBar `工作区活动` & `agy-lens` floating popovers (`实时`, `额度`, `历史与清理`) + mobile overflow keyboard menu
    if (isMobile) {
      const tbOverflow = await page.locator('.titlebar').evaluate(
        (el) => el.scrollWidth > el.clientWidth + 1,
      );
      expect(tbOverflow, 'mobile titlebar must have zero horizontal scroll').toBe(false);
      const overflowBtn = page.locator('.titlebar .tb-overflow-btn');
      await overflowBtn.focus();
      await overflowBtn.click();
      const overflowMenu = page.locator('.tb-overflow-menu[role="menu"]');
      await expect(overflowMenu).toBeVisible();
      await assertSpaceA11yAndGeometry(page, testInfo, 'titlebar-overflow-menu', {
        requiredSelectors: ['.tb-overflow-menu [role="menuitem"]'],
      });
      await page.keyboard.press('ArrowDown');
      await page.keyboard.press('End');
      await page.keyboard.press('Home');
      await page.keyboard.press('Escape');
      await expect(overflowMenu).toHaveCount(0);
      await expect(overflowBtn).toBeFocused();
    }

    const overviewTrigger = await openTitleBarAction(page, isMobile, 'overview');
    await expect(page.locator('.tb-popover-card.is-overview')).toBeFocused();
    await assertSpaceA11yAndGeometry(page, testInfo, 'titlebar-overview', {
      requiredSelectors: ['.tb-popover-card.is-overview button'],
    });
    await page.keyboard.press('Control+k');
    await expect(page.locator('.cmd-palette-input')).toBeFocused();
    await expect(page.locator('.tb-popover-card[data-state="open"]')).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(overviewTrigger).toBeFocused();
    await openTitleBarAction(page, isMobile, 'overview');
    await page.keyboard.press('Escape');
    await expect(page.locator('.tb-popover-card.is-overview')).toHaveCount(0);

    await openTitleBarAction(page, isMobile, 'lens');
    const lensPopover = page.locator('.tb-popover-card.is-lens');
    await expect(lensPopover).toBeVisible();
    await expect(lensPopover).toBeFocused();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-overview', {
      requiredSelectors: ['.tb-popover-card.is-lens [role="tab"]'],
    });
    await lensPopover.getByRole('tab', { name: '实时', exact: true }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-live');
    await lensPopover.getByRole('tab', { name: '额度', exact: true }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-quota');
    await lensPopover.getByRole('tab', { name: '历史与清理', exact: true }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-history');
    await page.keyboard.press('Escape');
    await expect(lensPopover).toHaveCount(0);

    // 3. Switch to Video Studio (`canvas` & `director`) via `部门/员工切换`
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频导演' }).first().click();

    await expect(page.locator('.vw-figstage')).toBeVisible();
    if (isMobile) {
      await page.locator('.vw-cue-strip button', { hasText: '项目文件' }).click();
    }
    const treeFileRow = page.locator('.vw-drawer-left .vw-tree-row:has(.vw-tree-acts)').first();
    await expect(treeFileRow).toBeVisible();
    await treeFileRow.hover();
    if (isMobile) {
      await assertSpaceA11yAndGeometry(page, testInfo, 'video-canvas-drawer', {
        requiredSelectors: ['.vw-drawer-left button'],
      });
      await page.locator('.vw-drawer-left button[aria-label="收起工程文件"]').click();
      await expect(page.locator('.vw-drawer-left')).toHaveCount(0);
    }
    await assertSpaceA11yAndGeometry(page, testInfo, 'video-canvas', {
      requiredSelectors: ['.vw-cue-strip button', '.vw-canvas-hud-bottom button'],
    });

    await page.locator('.titlebar [role="tab"]', { hasText: '导演台' }).click();
    await expect(page.locator('.vw-director')).toBeVisible();
    await expect(page.locator('.vw-dir-clip').first()).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'video-director', {
      requiredSelectors: ['.vw-dir-tlbar button', '.vw-dir-vctl button'],
    });

    expect(errors).toEqual([]);
  });

  test('all 5 left-rail plugin overlays, MediaTtsProvidersPane, GuardrailsPanel, and Engines context menu pass strict WCAG 2.2 AA scan & single-consumer Esc', async ({
    page,
  }, testInfo) => {
    const errors = createErrorCollector(page);
    await expect(page.locator('.titlebar')).toBeVisible();
    const viewport = page.viewportSize();
    const isMobile = Boolean(viewport && viewport.width <= 768);
    const leftRail = page.locator('.left-rail');

    // 1. `部门/员工切换` + inert studio host + Esc returns directly to active employee viewport
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await expect(page.locator('.plugin-overlay-layer[role="dialog"]')).toBeVisible();
    await expect(page.locator('.center-stage-host')).toHaveAttribute('inert', '');
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-org');
    await page.keyboard.press('Escape');
    await expect(page.locator('.plugin-overlay-layer[role="dialog"]')).toHaveCount(0);
    await expect(page.locator('.center-stage-host')).not.toHaveAttribute('inert', '');
    await expect(page.locator('.worktree-strip')).toBeVisible();

    // 2. `全局资产库` + cardMenu single-consumer Esc (closes menu ONLY, keeps overlay open)
    await leftRail.getByRole('button', { name: '全局资产库' }).click();
    const assetHub = page.getByTestId('asset-hub-stage');
    await expect(assetHub).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-assets');
    await assetHub.getByRole('button', { name: '+ 录入资产' }).click();
    await assetHub.locator('input[name="title"]').fill('暗房片头纹理');
    await assetHub.locator('input[name="pack"]').fill('公共视觉');
    await assetHub.getByRole('button', { name: '保存资产' }).click();
    if (viewport && viewport.width <= 640) {
      await expect(assetHub.locator('.asset-detail-drawer')).toBeVisible();
      await assetHub.locator('.asset-detail-back').click();
    }
    const firstAsset = assetHub.locator('.asset-card').first();
    await expect(firstAsset).toBeVisible();
    await firstAsset.click({ button: 'right' });
    await expect(page.locator('.vw-context-menu[role="menu"]')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.locator('.vw-context-menu[role="menu"]')).toHaveCount(0);
    await expect(assetHub).toBeVisible();

    // 3. `做法与模型组合 Hub` (all 4 tabs + GuardrailsPanel custom baseline & IME guard)
    await leftRail.getByRole('button', { name: '做法与模型组合 Hub' }).click();
    const strategy = page.getByTestId('strategy-stage');
    await expect(strategy).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-combo-hub');
    await strategy.getByRole('tab', { name: '角色分工与备用池' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-combo-routing');

    const firstAddFallbackBtn = strategy.getByRole('button', { name: '+ 添加备用池' }).first();
    await expect(firstAddFallbackBtn).toBeVisible();
    await firstAddFallbackBtn.click();
    const candidateBtn = strategy.locator('.fallback-chain .seg-pills button.btn-inst').first();
    await expect(candidateBtn).toBeVisible();
    await candidateBtn.click();
    await expect(strategy.getByText('有未应用的草稿')).toBeVisible();
    const firstMoveDown = strategy.locator('button[aria-label^="下移 "]').first();
    await expect(firstMoveDown).toBeEnabled();
    await firstMoveDown.click();
    const secondMoveUp = strategy.locator('button[aria-label^="上移 "]').nth(1);
    await expect(secondMoveUp).toBeEnabled();
    await secondMoveUp.click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-combo-routing-edited');
    const firstRemoveFallback = strategy.locator('button[aria-label^="移除 "]').first();
    await expect(firstRemoveFallback).toBeVisible();
    await firstRemoveFallback.click();
    await strategy.getByRole('button', { name: '放弃草稿' }).click();
    await expect(strategy.getByText('有未应用的草稿')).toHaveCount(0);

    await strategy.getByRole('tab', { name: '做法库' }).click();
    await expect(page.getByTestId('workshop-stage')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-combo-workshop');

    await strategy.getByRole('tab', { name: '全局执行护栏' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-combo-guardrails');
    const timeoutInput = strategy.locator('input[type="number"]').first();
    await timeoutInput.fill('999');
    await dispatchImeComposingEnter(timeoutInput);
    await expect(timeoutInput).toHaveValue('999');

    // 4. `引擎接入` (`对话引擎与账号池`, unified overlay context menu Esc, & `媒体与配音生成服务` validation)
    await leftRail.getByRole('button', { name: '引擎接入' }).click();
    const engines = page.getByTestId('engines-stage');
    await expect(engines).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-engines');

    const firstCard = engines.locator('.endpoint-card').first();
    await expect(firstCard).toBeVisible();
    await firstCard.click({ button: 'right' });
    const enginesCtxMenu = page.locator('.vw-context-menu[role="menu"]');
    await expect(enginesCtxMenu).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-engines-context-menu');
    await page.keyboard.press('Escape');
    await expect(enginesCtxMenu).toHaveCount(0);
    await expect(engines).toBeVisible();

    await firstCard.getByRole('button', { name: '测速' }).click();
    await expect(firstCard.locator('[role="status"]')).toBeVisible();

    const cardsBeforeDelete = await engines.locator('.endpoint-card').count();
    const lastDialogueCard = engines.locator('[id$="-panel-0"] .endpoint-card').last();
    await lastDialogueCard.getByRole('button', { name: '删除' }).click();
    await expect(lastDialogueCard.getByRole('button', { name: '确认删除' })).toBeVisible();
    await lastDialogueCard.getByRole('button', { name: '取消' }).click();
    await expect(lastDialogueCard.getByRole('button', { name: '确认删除' })).toHaveCount(0);
    await lastDialogueCard.getByRole('button', { name: '删除' }).click();
    await lastDialogueCard.getByRole('button', { name: '确认删除' }).click();
    await expect(engines.locator('.endpoint-card')).toHaveCount(cardsBeforeDelete - 1);

    await engines.getByRole('tab', { name: '媒体与配音生成服务' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-engines-media');
    const mediaBtn = engines.getByRole('button', { name: /修改接入|配置服务/ }).first();
    await mediaBtn.click();
    const mediaUrlInput = engines.locator('input[placeholder="https://..."]');
    await mediaUrlInput.fill('not-a-valid-url');
    await engines.getByRole('button', { name: '保存配置' }).click();
    await expect(engines.locator('[role="alert"]')).toContainText('合法的媒体服务地址');
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-engines-media-editing');
    await engines.getByRole('button', { name: '取消' }).click();

    // 5. `偏好设置` + DarkroomSelect keyboard navigation & IME composing guard + Esc return
    await leftRail.getByRole('button', { name: '偏好设置' }).click();
    const settings = page.getByTestId('settings-stage');
    await expect(settings).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-settings');

    const dkBtn = settings.locator('button.dk-select-btn[aria-haspopup="listbox"]').first();
    await expect(dkBtn).toBeVisible();
    await dkBtn.focus();
    await page.keyboard.press('ArrowDown');
    const dkMenu = settings.locator('.dk-select-menu[role="listbox"]').first();
    await expect(dkMenu).toBeVisible();
    await dispatchImeComposingEnter(dkMenu);
    await expect(dkMenu).toBeVisible();
    await page.keyboard.press('End');
    await page.keyboard.press('Home');
    await page.keyboard.press('Escape');
    await expect(dkMenu).toHaveCount(0);
    await expect(dkBtn).toBeFocused();

    // Select item via Enter, then verify Tab / Shift+Tab advances deterministically within settings (not lost to body)
    await page.keyboard.press('ArrowDown');
    await expect(dkMenu).toBeVisible();
    await page.keyboard.press('Enter');
    await expect(dkMenu).toHaveCount(0);
    await expect(dkBtn).toBeFocused();
    await page.keyboard.press('Tab');
    const afterDkTabInside = await settings.evaluate(
      (root) =>
        Boolean(
          document.activeElement &&
            document.activeElement !== document.body &&
            root.contains(document.activeElement),
        ),
    );
    expect(afterDkTabInside).toBe(true);
    await page.keyboard.press('Shift+Tab');
    await expect(dkBtn).toBeFocused();

    // Pressing Tab while DarkroomSelect listbox is open closes menu cleanly and lands on next focusable sibling (never body)
    await page.keyboard.press('ArrowDown');
    await expect(dkMenu).toBeVisible();
    await page.keyboard.press('Tab');
    await expect(dkMenu).toHaveCount(0);
    const tabFromOpenInsideSettings = await settings.evaluate(
      (root) => Boolean(document.activeElement && document.activeElement !== document.body && root.contains(document.activeElement)),
    );
    expect(tabFromOpenInsideSettings).toBe(true);
    await page.keyboard.press('Shift+Tab');
    await expect(dkBtn).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await expect(dkMenu).toBeVisible();
    await page.waitForFunction(() => Boolean(document.activeElement?.closest('.dk-select-menu')));
    await page.keyboard.press('Home');
    await page.keyboard.press('Enter');
    await expect(dkMenu).toHaveCount(0);

    await page.keyboard.press('Escape');
    await expect(page.locator('.plugin-overlay-layer[role="dialog"]')).toHaveCount(0);
    await expect(page.locator('.worktree-strip')).toBeVisible();

    expect(errors).toEqual([]);
  });

  test('CommandPalette, PendingAttentionDrawer focus trap + rail shortcut isolation, Composer, cy-drill zero-jump, and Shift+\\ ephemeral focus mode', async ({
    page,
  }, testInfo) => {
    const errors = createErrorCollector(page);
    await expect(page.locator('.titlebar')).toBeVisible();
    const viewport = page.viewportSize();
    const isMobile = Boolean(viewport && viewport.width <= 768);

    // A. Tab / Shift+Tab navigation & :focus-visible indicator
    await page.keyboard.press('Tab');
    const focusedStyle = await page.evaluate(() => {
      const el = document.activeElement as HTMLElement | null;
      if (!el) return null;
      const cs = window.getComputedStyle(el);
      return {
        tag: el.tagName,
        matchesFocusVisible: el.matches(':focus-visible'),
        outlineStyle: cs.outlineStyle,
        outlineWidth: cs.outlineWidth,
        boxShadow: cs.boxShadow,
      };
    });
    expect(focusedStyle).not.toBeNull();
    expect(focusedStyle?.matchesFocusVisible).toBe(true);
    expect(
      focusedStyle?.outlineStyle !== 'none' || focusedStyle?.boxShadow !== 'none',
    ).toBe(true);
    await page.keyboard.press('Shift+Tab');

    // B. Composer bottom quick-switch capsules, thread override revert target >= 24px, & Esc dismissal
    if (viewport && viewport.width <= 640) {
      await page.locator('.composer .composer-config-toggle').click();
    }
    const hubBtn = page.locator('.composer button[title^="切换当前对话组合配置"]');
    await hubBtn.click();
    const hubPopover = page.locator('.composer-popover[aria-label="组合配置快速切换"]');
    await expect(hubPopover).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'composer-hub-popover');
    const altHubItem = hubPopover.locator('.composer-popover-item:not(.is-active)').first();
    await expect(altHubItem).toBeVisible();
    await altHubItem.click();
    await expect(hubPopover).toHaveCount(0);
    await hubBtn.click();
    await expect(hubPopover).toBeVisible();
    const revertBtn = hubPopover.locator('.composer-revert-btn');
    await expect(revertBtn).toBeVisible();
    const revertBox = await revertBtn.boundingBox();
    expect(revertBox).not.toBeNull();
    expect(revertBox?.width ?? 0).toBeGreaterThanOrEqual(24.0);
    expect(revertBox?.height ?? 0).toBeGreaterThanOrEqual(24.0);
    await assertSpaceA11yAndGeometry(page, testInfo, 'composer-hub-popover-overridden');
    await revertBtn.click();
    await expect(hubPopover).toHaveCount(0);
    await hubBtn.click();
    await expect(hubPopover).toBeVisible();
    await hubPopover.locator('button:not(:disabled)').first().focus();
    await page.keyboard.press('Escape');
    await expect(hubPopover).toHaveCount(0);
    await expect(hubBtn).toBeFocused();

    // C. CommandPalette (Ctrl+K): strict WCAG 2.2 AA axe scan, inert shell, z-index > 70, combobox ARIA, bidirectional Tab wrap, IME/repeat Escape guards, Esc focus return
    const paletteTriggerTarget = isMobile
      ? page.locator('.titlebar .tb-overflow-btn')
      : page.locator('.titlebar .tb-chip').first();
    await paletteTriggerTarget.focus();
    await page.keyboard.press('Control+k');
    const backdrop = page.locator('.cmd-palette-backdrop');
    const paletteDialog = page.locator('.cmd-palette[role="dialog"]');
    await expect(paletteDialog).toBeVisible();
    await expect(page.locator('.app-shell-root')).toHaveAttribute('inert', '');
    await assertSpaceA11yAndGeometry(page, testInfo, 'command-palette');
    const paletteZ = await backdrop.evaluate((el) => Number(getComputedStyle(el).zIndex));
    expect(paletteZ).toBeGreaterThan(70);

    const paletteInput = paletteDialog.locator('.cmd-palette-input');
    await expect(paletteInput).toBeFocused();
    await expect(paletteInput).toHaveAttribute('role', 'combobox');
    await expect(paletteInput).toHaveAttribute('aria-expanded', 'true');
    const firstActiveDesc = await paletteInput.getAttribute('aria-activedescendant');
    expect(firstActiveDesc).toBeTruthy();

    await page.keyboard.press('ArrowDown');
    const secondActiveDesc = await paletteInput.getAttribute('aria-activedescendant');
    expect(secondActiveDesc).toBeTruthy();
    expect(secondActiveDesc).not.toEqual(firstActiveDesc);

    await dispatchImeComposingEnter(paletteInput);
    await expect(paletteDialog).toBeVisible();

    const imeEscResult = await dispatchInternalImeEscape(paletteInput);
    expect(imeEscResult.defaultPrevented).toBe(false);
    await expect(paletteDialog).toBeVisible();

    await dispatchRepeatEscape(paletteInput);
    await expect(paletteDialog).toBeVisible();

    await page.keyboard.press('Shift+Tab');
    const lastOptionId = await paletteDialog.locator('[role="option"]').last().getAttribute('id');
    const activeOnWrapBack = await page.evaluate(() => document.activeElement?.id ?? '');
    expect(activeOnWrapBack).toBe(lastOptionId);
    await page.keyboard.press('Tab');
    await expect(paletteInput).toBeFocused();

    await page.keyboard.press('Escape');
    await expect(paletteDialog).toHaveCount(0);
    await expect(page.locator('.app-shell-root')).not.toHaveAttribute('inert', '');
    await expect(paletteTriggerTarget).toBeFocused();

    // D. PendingAttentionDrawer: initial focus, strict axe scan, inert background shell, bidirectional Tab wrap, rail shortcut blocking, unmount focus recovery, Esc focus return
    const pendingReturnTarget = await openTitleBarAction(page, isMobile, 'pending');
    const pendingDrawer = page.locator('.pending-drawer[role="dialog"]');
    await expect(pendingDrawer).toBeVisible();
    await expect(page.locator('.app-shell-root')).toHaveAttribute('inert', '');
    await assertSpaceA11yAndGeometry(page, testInfo, 'pending-attention-drawer');

    const initialInsideDrawer = await page.evaluate(() =>
      Boolean(document.activeElement?.closest('.pending-drawer[role="dialog"]')),
    );
    expect(initialInsideDrawer).toBe(true);

    // Bidirectional Tab focus trap wrap inside drawer
    const drawerFirstSelector =
      'a[href], button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';
    const focusInfo = await pendingDrawer.evaluate((el, sel) => {
      const items = Array.from(el.querySelectorAll<HTMLElement>(sel)).filter((n) => {
        const cs = getComputedStyle(n);
        return cs.display !== 'none' && cs.visibility !== 'hidden';
      });
      return { count: items.length, firstLabel: items[0]?.getAttribute('aria-label') || items[0]?.textContent?.trim() };
    }, drawerFirstSelector);
    expect(focusInfo.count).toBeGreaterThanOrEqual(2);
    await pendingDrawer.locator(drawerFirstSelector).first().focus();
    await page.keyboard.press('Shift+Tab');
    const wrappedToLast = await pendingDrawer.evaluate((el, sel) => {
      const items = Array.from(el.querySelectorAll<HTMLElement>(sel)).filter((n) => {
        const cs = getComputedStyle(n);
        return cs.display !== 'none' && cs.visibility !== 'hidden';
      });
      return document.activeElement === items[items.length - 1];
    }, drawerFirstSelector);
    expect(wrappedToLast).toBe(true);
    await page.keyboard.press('Tab');
    const wrappedToFirst = await pendingDrawer.evaluate((el, sel) => {
      const items = Array.from(el.querySelectorAll<HTMLElement>(sel)).filter((n) => {
        const cs = getComputedStyle(n);
        return cs.display !== 'none' && cs.visibility !== 'hidden';
      });
      return document.activeElement === items[0];
    }, drawerFirstSelector);
    expect(wrappedToFirst).toBe(true);

    // Global rail shortcuts MUST be blocked while focused inside modal drawer
    const gridClassesBeforeShortcuts = await page.locator('.workspace-grid').getAttribute('class');
    await page.keyboard.press('Shift+Backslash');
    await page.keyboard.press('Control+b');
    await page.keyboard.press('Control+Backslash');
    await expect(page.locator('.workspace-grid')).toHaveAttribute('class', gridClassesBeforeShortcuts ?? '');

    // When a focused attention item action resolves & unmounts, focus recovers inside drawer (not body)
    const firstCardAction = pendingDrawer.locator('.approval-card button').first();
    if ((await firstCardAction.count()) > 0) {
      await firstCardAction.focus();
      await firstCardAction.click();
      await expect.poll(async () =>
        page.evaluate(() =>
          Boolean(document.activeElement?.closest('.pending-drawer[role="dialog"]')),
        ),
      ).toBe(true);
    }

    await page.keyboard.press('Escape');
    await expect(pendingDrawer).toHaveCount(0);
    await expect(page.locator('.app-shell-root')).not.toHaveAttribute('inert', '');
    await expect(pendingReturnTarget).toBeFocused();

    // E. Composer IME isComposing Enter guard
    const composerInput = page.locator('.detail-bottom-inner .composer-input');
    await composerInput.fill('测试中文输入法不误发送');
    await dispatchImeComposingEnter(composerInput);
    await expect(composerInput).toHaveValue('测试中文输入法不误发送');

    // F. agy-lens QuotaPane: cy-drill frame-by-frame pre-open -> open -> close zero-jump + CLS check + reduced-motion transition/transform check
    await openTitleBarAction(page, isMobile, 'lens');
    const lensPopover = page.locator('.tb-popover-card.is-lens');
    await lensPopover.getByRole('tab', { name: '额度', exact: true }).click();
    const cyStage = lensPopover.locator('.cy-stage');
    await expect(cyStage).toBeVisible();
    const firstCbar = cyStage.locator('button.cbar').first();
    await expect(firstCbar).toBeVisible();
    await page.waitForFunction(() => {
      const el = document.querySelector<HTMLElement>('.tb-popover-card.is-lens');
      if (!el) return false;
      const cs = getComputedStyle(el);
      if (cs.display === 'none' || cs.visibility === 'hidden') return false;
      if (parseFloat(cs.opacity) < 0.99) return false;
      const anims = typeof el.getAnimations === 'function' ? el.getAnimations() : [];
      return anims.every((a) => a.playState !== 'running');
    });
    const beforeBox = await cyStage.boundingBox();
    expect(beforeBox).not.toBeNull();

    const startStageProbe = async () =>
      cyStage.evaluate((el) => {
        let cls = 0;
        const heights: number[] = [el.getBoundingClientRect().height];
        const slots = new Map<string, number[]>();
        const sampleSlots = () => {
          for (const selector of ['.cy-drill-head', '.cy-drill-meta', '.cy-drill-stats', '.seg-plot', '.cy-seg-list', '.seg-foot']) {
            const slot = el.querySelector<HTMLElement>(`.cy-drill ${selector}`);
            if (slot) slots.set(selector, [...(slots.get(selector) ?? []), slot.offsetTop]);
          }
        };
        const mutations = new MutationObserver(sampleSlots);
        mutations.observe(el, { subtree: true, childList: true, characterData: true });
        let running = true;
        let obs: PerformanceObserver | null = null;
        try {
          obs = new PerformanceObserver((list) => {
            for (const entry of list.getEntries() as Array<PerformanceEntry & { value?: number; hadRecentInput?: boolean }>) {
              if (!entry.hadRecentInput) cls += entry.value ?? 0;
            }
          });
          obs.observe({ type: 'layout-shift', buffered: false } as PerformanceObserverInit);
        } catch {
          obs = null;
        }
        const tick = () => {
          heights.push(el.getBoundingClientRect().height);
          if (running) requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
        (window as unknown as Record<string, unknown>).__meridianStageProbeStop = () => {
          running = false;
          obs?.disconnect();
          mutations.disconnect();
          return { heights, cls, slots: Object.fromEntries(slots) };
        };
      });
    const stopStageProbe = async () =>
      page.evaluate(() => {
        const stop = (window as unknown as Record<string, (() => { heights: number[]; cls: number; slots: Record<string, number[]> }) | undefined>).__meridianStageProbeStop;
        return stop ? stop() : { heights: [], cls: 0, slots: {} as Record<string, number[]> };
      });

    await holdLedgerResponse(cyStage);
    await startStageProbe();
    await firstCbar.click();
    await expect(cyStage).toHaveClass(/is-drill/);
    await page.waitForTimeout(260);
    await checkLedgerFrames(cyStage);
    const openProbe = await stopStageProbe();
    expect(Object.keys(openProbe.slots)).toHaveLength(6);
    for (const positions of Object.values(openProbe.slots)) {
      expect(Math.max(...positions) - Math.min(...positions)).toBeLessThanOrEqual(1);
    }
    await expect(cyStage.locator('.cy-drill-head button')).toBeFocused();
    expect(openProbe.cls).toBeLessThanOrEqual(0.01);
    for (const h of openProbe.heights) {
      expect(Math.abs(h - (beforeBox?.height ?? h))).toBeLessThanOrEqual(1);
    }

    await expect(lensPopover.locator('.seg-plot[role="img"] button')).toHaveCount(0);
    const segRows = lensPopover.locator('.cy-seg-row');
    await expect(segRows.first()).toBeVisible();
    await segRows.first().focus();
    await page.keyboard.press('Enter');
    await expect(segRows.first()).toHaveAttribute('aria-pressed', 'true');

    await startStageProbe();
    await page.keyboard.press('Escape');
    await expect(cyStage).not.toHaveClass(/is-drill/);
    await page.waitForTimeout(260);
    const closeProbe = await stopStageProbe();
    expect(closeProbe.cls).toBeLessThanOrEqual(0.01);
    for (const h of closeProbe.heights) {
      expect(Math.abs(h - (beforeBox?.height ?? h))).toBeLessThanOrEqual(1);
    }
    await expect(firstCbar).toBeFocused();

    // Verify prefers-reduced-motion: reduce collapses cy-drill transition & transform
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await firstCbar.click();
    await expect(cyStage).toHaveClass(/is-drill/);
    const reducedDrillStyle = await cyStage.locator('.cy-drill').evaluate((el) => {
      const cs = getComputedStyle(el);
      return { transitionDuration: cs.transitionDuration, transform: cs.transform };
    });
    for (const dur of reducedDrillStyle.transitionDuration.split(',')) {
      const sec = parseFloat(dur);
      expect(Number.isNaN(sec) ? 0 : sec).toBeLessThanOrEqual(0.01);
    }
    expect(['none', 'matrix(1, 0, 0, 1, 0, 0)']).toContain(reducedDrillStyle.transform);
    await page.keyboard.press('Escape');
    await expect(cyStage).not.toHaveClass(/is-drill/);
    await page.keyboard.press('Escape');
    await expect(lensPopover).toHaveCount(0);
    await page.emulateMedia({ reducedMotion: 'no-preference' });

    // G. Shift+\ pure ephemeral override across desktop/mobile, Studio switch, & page reload
    const toggleRightBtn = page.locator('.titlebar button[aria-label="展开 / 收起右栏"]');
    await toggleRightBtn.click(); // toggle rightCollapsed persistence (`true` on desktop, `false` on mobile)
    if (isMobile) {
      await expect(page.locator('.workspace-grid')).not.toHaveClass(/right-collapsed/);
    } else {
      await expect(page.locator('.workspace-grid')).toHaveClass(/right-collapsed/);
    }
    await page.locator(isMobile ? '.right-slot' : '.worktree-strip').click();

    // Enter ephemeral focus mode via Shift+\
    await page.keyboard.press('Shift+Backslash');
    await expect(page.locator('.workspace-grid')).toHaveClass(/left-collapsed/);
    await expect(page.locator('.workspace-grid')).toHaveClass(/right-collapsed/);

    if (!isMobile) {
      // Resize across mobile breakpoint and back on desktop: persisted preference must NOT be corrupted
      await page.setViewportSize({ width: 390, height: 844 });
      await expect(page.locator('.workspace-grid')).toHaveClass(/right-collapsed/);
      await page.setViewportSize({ width: 1440, height: 900 });
    }

    // Manual toggle inside focus mode + Shift+\ exit restores pre-focus snapshot
    await toggleRightBtn.click();
    await expect(page.locator('.workspace-grid')).not.toHaveClass(/right-collapsed/);
    await page.keyboard.press('Shift+Backslash');
    if (isMobile) {
      await expect(page.locator('.workspace-grid')).not.toHaveClass(/right-collapsed/);
    } else {
      await expect(page.locator('.workspace-grid')).not.toHaveClass(/left-collapsed/);
      await expect(page.locator('.workspace-grid')).toHaveClass(/right-collapsed/);
    }

    // Re-enter focus mode, switch to Video Studio & test Shift+\ without corrupting persistence
    await page.keyboard.press('Shift+Backslash');
    await expect(page.locator('.workspace-grid')).toHaveClass(/left-collapsed/);
    const leftRail = page.locator('.left-rail');
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频导演' }).first().click();
    await expect(page.locator('.vw-figstage')).toBeVisible();
    await page.keyboard.press('Shift+Backslash');
    if (isMobile) {
      await expect(page.locator('.workspace-grid')).not.toHaveClass(/right-collapsed/);
    } else {
      await expect(page.locator('.workspace-grid')).not.toHaveClass(/left-collapsed/);
      await expect(page.locator('.workspace-grid')).toHaveClass(/right-collapsed/);
    }

    // Reload verifies persisted rightCollapsed was preserved intact (Shift+\ never persisted focus override)
    if (!isMobile) {
      await page.setViewportSize(viewport!);
    }
    await page.reload();
    await expect(page.locator('.titlebar')).toBeVisible();
    await expect(page.locator('.workspace-grid')).toHaveClass(/right-collapsed/);
    if (isMobile) {
      await page.locator('.titlebar .tb-overflow-btn').click();
      await page.locator('.tb-overflow-menu [role="menuitem"]', { hasText: '展开 / 收起右栏' }).click();
    } else {
      await page.locator('.titlebar button[aria-label="展开 / 收起右栏"]').click();
    }
    await expect(page.locator('.workspace-grid')).not.toHaveClass(/right-collapsed/);

    expect(errors).toEqual([]);
  });
});
