import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Page, type TestInfo } from '@playwright/test';

const WCAG22_AA_TAGS = [
  'wcag2a',
  'wcag2aa',
  'wcag21a',
  'wcag21aa',
  'wcag22a',
  'wcag22aa',
];

function formatAxeViolations(
  label: string,
  violations: Array<{
    id: string;
    impact?: string | null;
    description?: string;
    helpUrl?: string;
    nodes: Array<{ target?: unknown[]; failureSummary?: string }>;
  }>,
): string {
  if (violations.length === 0) return '';
  return (
    `\n[${label}] ${violations.length} axe violation(s):\n` +
    violations
      .map((v) => {
        const targets = v.nodes
          .slice(0, 6)
          .map((n) => `    - ${(n.target ?? []).map(String).join(' > ')}`)
          .join('\n');
        return `  [${String(v.impact ?? 'unknown').toUpperCase()}] ${v.id}: ${v.description ?? ''}\n${targets}`;
      })
      .join('\n')
  );
}

async function assertSpaceA11yAndGeometry(
  page: Page,
  testInfo: TestInfo,
  label: string,
): Promise<void> {
  const results = await new AxeBuilder({ page })
    .withTags(WCAG22_AA_TAGS)
    .analyze();

  if (results.violations.length > 0) {
    await testInfo.attach(`axe-${label}.json`, {
      body: JSON.stringify(results.violations, null, 2),
      contentType: 'application/json',
    });
  }

  expect(
    results.violations,
    formatAxeViolations(label, results.violations),
  ).toEqual([]);

  const hasOverflow = await page.evaluate(
    () => document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
  );
  expect(hasOverflow, `[${label}] horizontal overflow detected`).toBe(false);

  // Check WCAG 2.5.8 minimum 24x24px target size on visible controls & hit handles
  const smallTargets = await page.evaluate(() => {
    const selectors = [
      '.titlebar button',
      '.left-rail button',
      '.right-slot .bar button',
      '.stage-tabs button',
      '.stage-toolbar button',
      '.worktree-strip button',
      '.vw-dir-th button',
      '.vw-dir-tlbar button',
      '.vw-hud button',
      '.asset-hub-topbar button',
      '.workshop-topbar button',
      '.vw-tree-acts button',
      '.composer-queue-add button',
      '.composer button',
      '.composer-popover button',
      '.tb-popover-card button',
      '.vw-floating-editor button',
      '.vw-floating-editor-resize',
      '.vw-cue-lock-close',
      '.vw-dir-clip-trim',
      '.vw-port',
      '.org-dept-section button',
      '.endpoint-card button',
      '.fallback-chain button',
      '.hit-24',
      '.activity-bar button',
      '.vw-voice-row button',
      '.cy-seg-row',
    ];
    const failures: Array<{ selector: string; text: string; w: number; h: number }> = [];
    for (const sel of selectors) {
      for (const el of document.querySelectorAll<HTMLElement>(sel)) {
        const style = window.getComputedStyle(el);
        if (style.display === 'none' || style.visibility === 'hidden') continue;
        if (el.closest('[inert], [aria-hidden="true"]')) continue;
        const rect = el.getBoundingClientRect();
        if (rect.width === 0 && rect.height === 0) continue;
        if (rect.width < 23.5 || rect.height < 23.5) {
          failures.push({
            selector: sel,
            text: (el.getAttribute('aria-label') || el.getAttribute('title') || el.textContent || '').trim(),
            w: Math.round(rect.width * 10) / 10,
            h: Math.round(rect.height * 10) / 10,
          });
        }
      }
    }
    return failures;
  });

  expect(
    smallTargets,
    `[${label}] interactive control(s) smaller than 24x24px: ${JSON.stringify(smallTargets)}`,
  ).toEqual([]);
}

test.describe('WCAG 2.2 AA & Keyboard Ergonomics', () => {
  test('studios and dual TitleBar popovers pass strict WCAG 2.2 AA axe-core scan, zero overflow, and >= 24x24px target sizes', async ({
    page,
  }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
    page.on('console', (msg) => {
      if (msg.type() === 'error') errors.push(`console.error: ${msg.text()}`);
    });

    await page.goto('/');
    await expect(page.locator('.titlebar')).toBeVisible();

    const viewport = page.viewportSize();
    const isMobile = Boolean(viewport && viewport.width <= 768);
    const leftRail = page.locator('.left-rail');

    // 1. Default Code Studio (`code` + `right-slot`)
    await expect(page.locator('.worktree-strip')).toBeVisible();
    await expect(page.locator('.detail-bottom-inner .composer-input')).toBeVisible();
    if (isMobile) {
      const centerBox = await page.locator('.center-stage').boundingBox();
      expect(centerBox?.width ?? 0).toBeGreaterThanOrEqual(300);
    }
    await assertSpaceA11yAndGeometry(page, testInfo, 'code');

    // 2. TitleBar `工作区活动` & `agy-lens` floating popovers (`实时`, `成本与额度`, `额度`, `历史与清理`)
    const overviewBtn = page.locator('.titlebar button', { hasText: '工作区活动' });
    if ((await overviewBtn.count()) > 0) {
      await overviewBtn.click();
      await assertSpaceA11yAndGeometry(page, testInfo, 'titlebar-overview');
      await page.keyboard.press('Escape');
    }

    await page.locator('.titlebar .tb-lens-pill').click();
    const lensPopover = page.locator('.tb-popover-card.is-lens');
    await expect(lensPopover).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-overview');
    await lensPopover.getByRole('tab', { name: '实时', exact: true }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-live');
    await lensPopover.getByRole('tab', { name: '额度', exact: true }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-quota');
    await lensPopover.getByRole('tab', { name: '历史与清理', exact: true }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-history');
    await page.keyboard.press('Escape');

    // 3. Switch to Video Studio (`canvas` & `director`) via `部门/员工切换`
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频制作' }).first().click();

    await expect(page.locator('.vw-figstage')).toBeVisible();
    if (!isMobile) {
      const treeFileRow = page.locator('.vw-drawer-left .vw-tree-row:has(.vw-tree-acts)').first();
      if ((await treeFileRow.count()) > 0) {
        await treeFileRow.hover();
      }
    }
    await assertSpaceA11yAndGeometry(page, testInfo, 'video-canvas');

    await page.locator('.titlebar [role="tab"]', { hasText: '导演台' }).click();
    await expect(page.locator('.vw-director')).toBeVisible();
    await expect(page.locator('.vw-dir-clip').first()).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'video-director');

    expect(errors).toEqual([]);
  });

  test('all 5 left-rail plugin overlays, MediaTtsProvidersPane, and GuardrailsPanel pass strict WCAG 2.2 AA scan', async ({
    page,
  }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
    page.on('console', (msg) => {
      if (msg.type() === 'error') errors.push(`console.error: ${msg.text()}`);
    });

    await page.goto('/');
    await expect(page.locator('.titlebar')).toBeVisible();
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
    const firstAsset = assetHub.locator('.asset-card').first();
    if ((await firstAsset.count()) === 0) {
      await assetHub.getByRole('button', { name: '+ 录入资产' }).click();
      await assetHub.locator('input[name="title"]').fill('暗房片头纹理');
      await assetHub.locator('input[name="pack"]').fill('公共视觉');
      await assetHub.getByRole('button', { name: '保存资产' }).click();
    }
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
    if ((await firstMoveDown.count()) > 0 && (await firstMoveDown.isEnabled())) {
      await firstMoveDown.click();
    }
    const secondMoveUp = strategy.locator('button[aria-label^="上移 "]').nth(1);
    if ((await secondMoveUp.count()) > 0 && (await secondMoveUp.isEnabled())) {
      await secondMoveUp.click();
    }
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
    await timeoutInput.evaluate((el) => {
      el.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      el.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true, cancelable: true }),
      );
      el.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    });
    await expect(timeoutInput).toHaveValue('999');

    // 4. `引擎接入` (`对话引擎与账号池` + `媒体与配音生成服务` validation & configure)
    await leftRail.getByRole('button', { name: '引擎接入' }).click();
    const engines = page.getByTestId('engines-stage');
    await expect(engines).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-engines');

    const firstCard = engines.locator('.endpoint-card').first();
    await expect(firstCard).toBeVisible();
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

    // 5. `偏好设置` + DarkroomSelect keyboard navigation + Esc return to viewport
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
    await page.keyboard.press('End');
    await page.keyboard.press('Home');
    await page.keyboard.press('Escape');
    await expect(dkMenu).toHaveCount(0);
    await expect(dkBtn).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await expect(dkMenu).toBeVisible();
    await page.keyboard.press('Enter');
    await expect(dkMenu).toHaveCount(0);
    await expect(dkBtn).toBeFocused();

    await page.keyboard.press('Escape');
    await expect(page.locator('.plugin-overlay-layer[role="dialog"]')).toHaveCount(0);
    await expect(page.locator('.worktree-strip')).toBeVisible();

    expect(errors).toEqual([]);
  });

  test('verifies C-P0-05 focus/shortcut isolation, 5-level single-consumer Esc, Shift+\\ snapshot, Combobox + IME, keyboard scrub/trim/connect, >=24px zoom ports, and muted contrast', async ({
    page,
  }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
    page.on('console', (msg) => {
      if (msg.type() === 'error') errors.push(`console.error: ${msg.text()}`);
    });

    await page.goto('/');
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
    const hubBtn = page.locator('.composer button[title^="切换当前对话组合配置"]');
    await hubBtn.click();
    const hubPopover = page.locator('.composer-popover[aria-label="组合配置快速切换"]');
    await expect(hubPopover).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'composer-hub-popover');
    const altHubItem = hubPopover.locator('.composer-popover-item:not(.is-active)').first();
    if ((await altHubItem.count()) > 0) {
      await altHubItem.click();
      await expect(hubPopover).toHaveCount(0);
      await hubBtn.click();
      await expect(hubPopover).toBeVisible();
      const revertBtn = hubPopover.locator('.composer-revert-btn');
      await expect(revertBtn).toBeVisible();
      const revertBox = await revertBtn.boundingBox();
      expect(revertBox).not.toBeNull();
      expect(revertBox?.width ?? 0).toBeGreaterThanOrEqual(23.5);
      expect(revertBox?.height ?? 0).toBeGreaterThanOrEqual(23.5);
      await assertSpaceA11yAndGeometry(page, testInfo, 'composer-hub-popover-overridden');
      await revertBtn.click();
      await expect(hubPopover).toHaveCount(0);
      await hubBtn.click();
      await expect(hubPopover).toBeVisible();
    }
    await hubPopover.locator('button:not(:disabled)').first().focus();
    await page.keyboard.press('Escape');
    await expect(hubPopover).toHaveCount(0);
    await expect(hubBtn).toBeFocused();

    // C. CommandPalette (Ctrl+K): inert shell, z-index > 70, combobox ARIA, full Tab wrap, IME guard, Esc focus return
    const quickJumpBtn = page.locator('.titlebar .tb-chip').first();
    await quickJumpBtn.focus();
    await page.keyboard.press('Control+k');
    const backdrop = page.locator('.cmd-palette-backdrop');
    const paletteDialog = page.locator('.cmd-palette[role="dialog"]');
    await expect(paletteDialog).toBeVisible();
    await expect(page.locator('.app-shell-root')).toHaveAttribute('inert', '');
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

    // IME isComposing Enter inside CommandPalette does NOT execute/close palette
    await paletteInput.evaluate((el) => {
      el.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      el.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true, cancelable: true }),
      );
      el.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    });
    await expect(paletteDialog).toBeVisible();

    // Full Tab wrap from last item back to input and Shift+Tab wrap back to last item
    await page.keyboard.press('Shift+Tab');
    const lastOptionId = await paletteDialog.locator('[role="option"]').last().getAttribute('id');
    const activeOnWrapBack = await page.evaluate(() => document.activeElement?.id ?? '');
    expect(activeOnWrapBack).toBe(lastOptionId);
    await page.keyboard.press('Tab');
    await expect(paletteInput).toBeFocused();

    await page.keyboard.press('Escape');
    await expect(paletteDialog).toHaveCount(0);
    await expect(page.locator('.app-shell-root')).not.toHaveAttribute('inert', '');
    await expect(quickJumpBtn).toBeFocused();

    // D. Composer IME isComposing Enter guard & sequential queue banner
    const composerInput = page.locator('.detail-bottom-inner .composer-input');
    await composerInput.fill('测试中文输入法不误发送');
    await composerInput.evaluate((el) => {
      el.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      el.dispatchEvent(
        new KeyboardEvent('keydown', {
          key: 'Enter',
          isComposing: true,
          bubbles: true,
          cancelable: true,
        }),
      );
      el.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    });
    await expect(composerInput).toHaveValue('测试中文输入法不误发送');

    // E. agy-lens QuotaPane: no interactive buttons inside role="img", keyboard-operable cy-seg-row, cy-drill frame-by-frame zero-jump
    await page.locator('.titlebar .tb-lens-pill').click();
    const lensPopover = page.locator('.tb-popover-card.is-lens');
    await lensPopover.getByRole('tab', { name: '额度', exact: true }).click();
    const cyStage = lensPopover.locator('.cy-stage');
    await expect(cyStage).toBeVisible();
    const beforeBox = await cyStage.boundingBox();
    expect(beforeBox).not.toBeNull();
    const firstCbar = cyStage.locator('button.cbar').first();
    await expect(firstCbar).toBeVisible();
    await firstCbar.click();
    await expect(cyStage).toHaveClass(/is-drill/);
    await expect(lensPopover.locator('.seg-plot[role="img"] button')).toHaveCount(0);
    const segRows = lensPopover.locator('.cy-seg-row');
    if ((await segRows.count()) > 0) {
      await segRows.first().focus();
      await page.keyboard.press('Enter');
      await expect(segRows.first()).toHaveAttribute('aria-pressed', 'true');
    }
    const frameHeights = await cyStage.evaluate(
      (el) =>
        new Promise<number[]>((resolve) => {
          const heights: number[] = [];
          let count = 0;
          const step = () => {
            heights.push(el.getBoundingClientRect().height);
            count += 1;
            if (count >= 12) resolve(heights);
            else requestAnimationFrame(step);
          };
          requestAnimationFrame(step);
        }),
    );
    for (const h of frameHeights) {
      expect(Math.abs(h - (beforeBox?.height ?? h))).toBeLessThanOrEqual(1);
    }
    await page.keyboard.press('Escape');
    await expect(cyStage).not.toHaveClass(/is-drill/);
    await expect(firstCbar).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(lensPopover).toHaveCount(0);

    // F. Shift+\ explicit focus mode snapshot (desktop & video studio)
    const leftRail = page.locator('.left-rail');
    if (!isMobile) {
      const toggleRightBtn = page.locator('.titlebar button[aria-label="展开 / 收起右栏"]');
      await toggleRightBtn.click(); // rightCollapsed = true, leftCompact = false
      await expect(page.locator('.workspace-grid')).toHaveClass(/right-collapsed/);
      await page.locator('.worktree-strip').click();
      await page.keyboard.press('Shift+Backslash'); // false -> true: captures [false, true]
      await expect(page.locator('.workspace-grid')).toHaveClass(/left-collapsed/);
      await expect(page.locator('.workspace-grid')).toHaveClass(/right-collapsed/);
      // Manual panel toggle while in focus mode must NOT overwrite snapshot
      await toggleRightBtn.click();
      await expect(page.locator('.workspace-grid')).not.toHaveClass(/right-collapsed/);
      await page.keyboard.press('Shift+Backslash'); // true -> false: restores [false, true]
      await expect(page.locator('.workspace-grid')).not.toHaveClass(/left-collapsed/);
      await expect(page.locator('.workspace-grid')).toHaveClass(/right-collapsed/);
      await toggleRightBtn.click(); // restore right expanded
    }

    // Switch to Video Studio
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频制作' }).first().click();
    await expect(page.locator('.vw-figstage')).toBeVisible();

    if (!isMobile) {
      // WorkspaceFileTree IME guard + >= 24px rename input height
      const fileRow = page.locator('.vw-drawer-left .vw-tree-row:has(.vw-tree-acts)').first();
      await fileRow.focus();
      await page.keyboard.press('F2');
      const renameInput = page.locator('.vw-drawer-left input[aria-label="重命名文件"]');
      if ((await renameInput.count()) > 0) {
        const renameBox = await renameInput.boundingBox();
        expect(renameBox?.height ?? 0).toBeGreaterThanOrEqual(23.5);
        await renameInput.evaluate((el) => {
          el.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
          el.dispatchEvent(
            new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true, cancelable: true }),
          );
          el.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
        });
        await expect(renameInput).toBeVisible();
        await page.keyboard.press('Escape'); // Tier 3 Esc cancels inline rename
        await expect(renameInput).toHaveCount(0);
      }

      // GroupFrame IME guard
      const glabel = page.locator('.vw-glabel').first();
      if ((await glabel.count()) > 0) {
        await glabel.dblclick();
        const grpInput = page.locator('input[aria-label="重命名分组"]');
        await expect(grpInput).toBeVisible();
        await grpInput.evaluate((el) => {
          el.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
          el.dispatchEvent(
            new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true, cancelable: true }),
          );
          el.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
        });
        await expect(grpInput).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(grpInput).toHaveCount(0);
      }
    }

    // G. Canvas: 5-tier Esc (Tier 1..5), Tier 3 node drag cancel, 0.25x zoom >= 24px .vw-port, keyboard edge connection
    const docNode = page.locator('.vw-node').filter({ hasNotText: '主成片' }).first();
    const secondNode = page.locator('.vw-node').filter({ hasNotText: '主成片' }).nth(1);
    await expect(docNode).toBeVisible();

    // Zoom out to 0.25x and verify .vw-port stays >= 24x24px
    await docNode.click();
    await expect(docNode).toHaveClass(/is-sel/);
    const zoomOutBtn = page.locator('.vw-canvas-hud-bottom button[aria-label="缩小画布"]');
    for (let i = 0; i < 12; i += 1) {
      await zoomOutBtn.click();
    }
    await expect(page.locator('.vw-canvas-hud-bottom button', { hasText: '25%' })).toBeVisible();
    const zoomedPortBox = await docNode.locator('.vw-port').boundingBox();
    expect(zoomedPortBox).not.toBeNull();
    expect(zoomedPortBox?.width ?? 0).toBeGreaterThanOrEqual(23.5);
    expect(zoomedPortBox?.height ?? 0).toBeGreaterThanOrEqual(23.5);
    await page.locator('.vw-canvas-hud-bottom button', { hasText: '25%' }).click();
    await expect(page.locator('.vw-canvas-hud-bottom button', { hasText: '100%' })).toBeVisible();

    // Keyboard edge connection via .vw-port
    if ((await secondNode.count()) > 0) {
      const edgesBefore = await page.locator('.vw-edges path.vw-edge').count();
      const portBtn = docNode.locator('.vw-port');
      await portBtn.focus();
      await page.keyboard.press('Enter');
      await expect(page.locator('.vw-figstage')).toHaveClass(/is-linking/);
      await secondNode.focus();
      await page.keyboard.press('Enter');
      await expect(page.locator('.vw-figstage')).not.toHaveClass(/is-linking/);
      await expect(page.locator('.vw-edges path.vw-edge')).toHaveCount(edgesBefore + 1);
    }

    // Tier 3 Esc cancels active node drag & reverts position
    await docNode.click();
    const boxBeforeDrag = await docNode.boundingBox();
    expect(boxBeforeDrag).not.toBeNull();
    await page.mouse.move(boxBeforeDrag!.x + 40, boxBeforeDrag!.y + 20);
    await page.mouse.down();
    await page.mouse.move(boxBeforeDrag!.x + 120, boxBeforeDrag!.y + 70, { steps: 4 });
    const boxDuringDrag = await docNode.boundingBox();
    expect(boxDuringDrag).not.toBeNull();
    expect(
      Math.abs((boxDuringDrag?.x ?? 0) - (boxBeforeDrag?.x ?? 0)) > 20 ||
        Math.abs((boxDuringDrag?.y ?? 0) - (boxBeforeDrag?.y ?? 0)) > 20,
    ).toBe(true);
    await page.keyboard.press('Escape');
    await page.mouse.up();
    const boxAfterEscDrag = await docNode.boundingBox();
    expect(Math.abs((boxAfterEscDrag?.x ?? 0) - (boxBeforeDrag?.x ?? 0))).toBeLessThanOrEqual(2);
    await expect(docNode).toHaveClass(/is-sel/);

    // Tier 4 Esc resets active Space pan tool without clearing selection
    await page.locator('.vw-figstage').focus();
    await page.keyboard.down('Space');
    await expect(page.locator('.vw-figstage')).toHaveClass(/is-panning/);
    await page.keyboard.press('Escape');
    await expect(page.locator('.vw-figstage')).not.toHaveClass(/is-panning/);
    await page.keyboard.up('Space');
    await expect(docNode).toHaveClass(/is-sel/);

    // Tier 5 Esc clears selection
    await page.keyboard.press('Escape');
    await expect(docNode).not.toHaveClass(/is-sel/);

    // Tier 1 Esc closes FloatingEditor (NodeDocumentModal media + text failed-save draft preservation + subtitle + VoiceStudioEditor)
    await docNode.dblclick();
    const floatingEditor = page.locator('.vw-floating-editor[role="dialog"]');
    await expect(floatingEditor).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'node-doc-media');
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

    const scriptNode = page.locator('.vw-node', { hasText: '定稿脚本' }).first();
    await expect(scriptNode).toBeVisible();
    await scriptNode.dblclick();
    await expect(floatingEditor).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'node-doc-text');

    // Failed save preserves edited draft and keeps FloatingEditor open with alert
    const docTextarea = floatingEditor.locator('textarea');
    await expect(docTextarea).toBeVisible();
    const originalDocText = await docTextarea.inputValue();
    const draftDocText = `${originalDocText}\n\n[草稿保留校验]`;
    await docTextarea.fill(draftDocText);
    await page.evaluate(() => {
      const subtleObj = window.crypto?.subtle as unknown as {
        digest: (...args: unknown[]) => Promise<ArrayBuffer>;
        __origDigest?: (...args: unknown[]) => Promise<ArrayBuffer>;
      };
      if (subtleObj && !subtleObj.__origDigest) {
        subtleObj.__origDigest = subtleObj.digest.bind(subtleObj);
        subtleObj.digest = async () => {
          throw new Error('模拟写入校验失败');
        };
      }
    });
    await floatingEditor.getByRole('button', { name: '保存更改' }).click();
    await expect(floatingEditor.locator('[role="alert"]')).toContainText('模拟写入校验失败');
    await expect(floatingEditor).toBeVisible();
    await expect(docTextarea).toHaveValue(draftDocText);
    await page.evaluate(() => {
      const subtleObj = window.crypto?.subtle as unknown as {
        digest: (...args: unknown[]) => Promise<ArrayBuffer>;
        __origDigest?: (...args: unknown[]) => Promise<ArrayBuffer>;
      };
      if (subtleObj && subtleObj.__origDigest) {
        subtleObj.digest = subtleObj.__origDigest;
        delete subtleObj.__origDigest;
      }
    });
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);
    await scriptNode.dblclick();
    await expect(floatingEditor).toBeVisible();
    await expect(floatingEditor.locator('textarea')).toHaveValue(draftDocText);
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

    const subNode = page.locator('.vw-node', { hasText: '字幕' }).first();
    if ((await subNode.count()) > 0) {
      await subNode.dblclick();
      await expect(floatingEditor).toBeVisible();
      await assertSpaceA11yAndGeometry(page, testInfo, 'node-doc-subtitle');
      await page.keyboard.press('Escape');
      await expect(floatingEditor).toHaveCount(0);
    }

    const voiceNode = page.locator('.vw-node', { hasText: '旁白配音' }).first();
    await expect(voiceNode).toBeVisible();
    await voiceNode.dblclick();
    const voiceEditor = page.locator('.vw-voice-ed');
    await expect(voiceEditor).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'voice-studio-editor');
    await voiceEditor.getByRole('button', { name: '+ 新增句' }).click();
    await voiceEditor.locator('.vw-voice-row').last().getByRole('button', { name: '试听' }).click();
    await expect(floatingEditor.locator('[role="alert"]')).toContainText('尚未合成真实音频文件');

    // Open DarkroomSelect inside VoiceStudioEditor: 1st Esc dismisses ONLY the dropdown; 2nd Esc closes VoiceStudioEditor
    const timbreTrigger = voiceEditor.locator('button.dk-select-btn[aria-haspopup="listbox"]').first();
    await timbreTrigger.click();
    const timbreMenu = voiceEditor.locator('.dk-select-menu[role="listbox"]').first();
    await expect(timbreMenu).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(timbreMenu).toHaveCount(0);
    await expect(floatingEditor).toBeVisible();
    await expect(timbreTrigger).toBeFocused();

    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

    // H. DirectorStage: C-P0-05 shortcut isolation, keyboard scrub & trim, muted track contrast, ExportDialog focus lifecycle
    await page.locator('.titlebar [role="tab"]', { hasText: '导演台' }).click();
    const director = page.locator('.vw-director');
    await expect(director).toBeVisible();
    const firstClip = page.locator('.vw-dir-clip').first();
    await expect(firstClip).toBeVisible();
    const clipsCount = await page.locator('.vw-dir-clip').count();

    // Select clip, then open CommandPalette and press Delete/Space/Ctrl+S -> background DirectorStage MUST ignore all of them
    await firstClip.click();
    await expect(firstClip).toHaveClass(/is-sel/);
    await page.keyboard.press('Control+k');
    await expect(paletteDialog).toBeVisible();
    await page.keyboard.press('Delete');
    await page.keyboard.press('Space');
    await page.keyboard.press('Control+s');
    await page.keyboard.press('Escape');
    await expect(paletteDialog).toHaveCount(0);
    await expect(page.locator('.vw-dir-clip')).toHaveCount(clipsCount);
    await expect(page.locator('.vw-dir-tp-primary')).not.toHaveClass(/is-playing/);

    // Focus unrelated TitleBar button and press Delete -> DirectorStage clip MUST NOT be deleted
    await page.locator('.titlebar .tb-lens-pill').focus();
    await page.keyboard.press('Delete');
    await expect(page.locator('.vw-dir-clip')).toHaveCount(clipsCount);

    // Keyboard scrub on MonitorViewport slider
    const jogSlider = page.locator('.vw-dir-jog[role="slider"]');
    await jogSlider.focus();
    const t0 = Number(await jogSlider.getAttribute('aria-valuenow'));
    await page.keyboard.press('ArrowRight');
    const t1 = Number(await jogSlider.getAttribute('aria-valuenow'));
    expect(t1).toBeGreaterThan(t0);
    await page.keyboard.press('Shift+ArrowRight');
    const t2 = Number(await jogSlider.getAttribute('aria-valuenow'));
    expect(t2).toBeGreaterThan(t1);
    await page.keyboard.press('Home');
    expect(Number(await jogSlider.getAttribute('aria-valuenow'))).toBe(0);

    // Keyboard clip nudge & trim handle >= 24px + arrow adjustment
    await firstClip.focus();
    await page.keyboard.press('Enter');
    const trimRight = firstClip.locator('.vw-dir-clip-trim.is-r');
    const trimBox = await trimRight.boundingBox();
    expect(trimBox?.width ?? 0).toBeGreaterThanOrEqual(23.5);
    expect(trimBox?.height ?? 0).toBeGreaterThanOrEqual(23.5);
    const durBefore = Number(await trimRight.getAttribute('aria-valuenow'));
    await trimRight.focus();
    await page.keyboard.press('ArrowRight');
    const durAfter = Number(await trimRight.getAttribute('aria-valuenow'));
    expect(durAfter).toBeGreaterThan(durBefore);

    // Muted track contrast: opacity === 1, explicit mute badge visible, zero axe color-contrast violations
    const muteBtn = page.locator('.vw-dir-th button[title="轨道静音"]').first();
    await muteBtn.click();
    const offTrack = page.locator('.vw-dir-track.is-off').first();
    await expect(offTrack).toBeVisible();
    const offOpacity = await offTrack.evaluate((el) => getComputedStyle(el).opacity);
    expect(offOpacity).toBe('1');
    await expect(offTrack.locator('.vw-dir-track-status-badge')).toContainText('已静音');
    await assertSpaceA11yAndGeometry(page, testInfo, 'director-muted-track');

    // Positive control: Delete removes selected clip when DirectorStage is focused
    const lastClip = page.locator('.vw-dir-clip').last();
    await lastClip.click();
    await expect(lastClip).toHaveClass(/is-sel/);
    await page.keyboard.press('Delete');
    await expect(page.locator('.vw-dir-clip')).toHaveCount(clipsCount - 1);

    // ExportDialog focus-in, strict axe, and Esc focus restore
    const exportBtn = page.locator('.titlebar button', { hasText: '导出成片' });
    await exportBtn.click();
    const exportSheet = page.locator('aside.vw-right-sheet[role="dialog"]');
    await expect(exportSheet).toBeVisible();
    const focusInsideExport = await page.evaluate(() =>
      Boolean(document.activeElement?.closest('aside.vw-right-sheet[role="dialog"]')),
    );
    expect(focusInsideExport).toBe(true);
    await assertSpaceA11yAndGeometry(page, testInfo, 'export-dialog');
    await page.keyboard.press('Escape');
    await expect(exportSheet).toHaveCount(0);
    await expect(exportBtn).toBeFocused();

    // Reduced motion emulation
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.locator('.titlebar .tb-lens-pill').click();
    await expect(lensPopover).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(lensPopover).toHaveCount(0);

    expect(errors).toEqual([]);
  });
});
