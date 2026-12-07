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

  const seriousOrCritical = results.violations.filter(
    (v) => v.impact === 'serious' || v.impact === 'critical',
  );

  if (seriousOrCritical.length > 0) {
    await testInfo.attach(`axe-${label}.json`, {
      body: JSON.stringify(seriousOrCritical, null, 2),
      contentType: 'application/json',
    });
  }

  expect(
    seriousOrCritical,
    formatAxeViolations(label, seriousOrCritical),
  ).toEqual([]);

  const hasOverflow = await page.evaluate(
    () => document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
  );
  expect(hasOverflow, `[${label}] horizontal overflow detected`).toBe(false);

  // Check WCAG 2.5.8 minimum 24x24px target size on visible rail/header/toolbar/track controls
  const smallTargets = await page.evaluate(() => {
    const selectors = [
      '.titlebar button',
      '.left-rail button',
      '.right-rail .bar button',
      '.right-rail-strip button',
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
      '.activity-bar button',
      '.vw-voice-row button',
    ];
    const failures: Array<{ selector: string; text: string; w: number; h: number }> = [];
    for (const sel of selectors) {
      for (const el of document.querySelectorAll<HTMLElement>(sel)) {
        const style = window.getComputedStyle(el);
        if (style.display === 'none' || style.visibility === 'hidden') continue;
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
  test('all 8 spaces pass WCAG 2.2 AA axe-core scan, zero overflow, and >= 24x24px target sizes', async ({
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

    // 1. CEO space (`总览`) + strict Composer tab-scoping
    await assertSpaceA11yAndGeometry(page, testInfo, 'ceo');
    await expect(page.locator('.detail-bottom-inner .composer-input')).toBeVisible();
    await page.locator('.stage-tabs [role="tab"]', { hasText: '账号产线' }).click();
    await expect(page.locator('.detail-bottom-wrap')).toHaveCount(0);
    await expect(page.locator('.center-stage .composer')).toHaveCount(0);
    await assertSpaceA11yAndGeometry(page, testInfo, 'ceo-accounts');
    await page.locator('.stage-tabs [role="tab"]', { hasText: '部门日报' }).click();
    await expect(page.locator('.detail-bottom-wrap')).toHaveCount(0);
    await expect(page.locator('.center-stage .composer')).toHaveCount(0);
    await assertSpaceA11yAndGeometry(page, testInfo, 'ceo-reports');
    await page.getByRole('button', { name: /返回收件箱下达任务/ }).click();
    await expect(page.locator('.detail-bottom-inner .composer-input')).toBeVisible();

    // Also scan right-rail telemetry tabs (`实时`, `概览`, `额度`, `历史`)
    await page.locator('.right-rail [role="tab"]', { hasText: '实时' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'right-rail-live');
    await page.locator('.right-rail [role="tab"]', { hasText: '额度' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'right-rail-quota');
    await page.locator('.right-rail [role="tab"]', { hasText: '历史' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'right-rail-history');

    // 2. Video Canvas & Director
    await leftRail.locator('.nav-item', { hasText: '春季发布会 60s' }).first().click();
    await expect(page.locator('.vw-figstage')).toBeVisible();
    const treeFileRow = page.locator('.vw-drawer-left .vw-tree-row:has(.vw-tree-acts)').first();
    if ((await treeFileRow.count()) > 0) {
      await treeFileRow.hover();
    }
    await assertSpaceA11yAndGeometry(page, testInfo, 'video-canvas');

    await page.locator('.titlebar [role="tab"]', { hasText: '导演台' }).click();
    await expect(page.locator('.vw-director')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'video-director');

    // 3. Code Studio (leave video space first so expanded left rail reveals code worktrees)
    await leftRail.getByRole('button', { name: '总览' }).click();
    const firstWorktree = leftRail.locator('.wt-row').first();
    await expect(firstWorktree).toBeVisible();
    await firstWorktree.click();
    await expect(page.locator('.worktree-strip')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'code');

    // 4. Assets (`片库`)
    await leftRail.getByRole('button', { name: '片库' }).click();
    await expect(page.getByTestId('asset-hub-stage')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'assets');

    // 5. Workshop (`做法库`)
    await leftRail.getByRole('button', { name: '做法库' }).click();
    await expect(page.getByTestId('workshop-stage')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'workshop');

    // 6. Strategy (`分工与策略` + `全局执行护栏`)
    await leftRail.getByRole('button', { name: '分工与策略' }).click();
    await expect(page.getByTestId('strategy-stage')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'strategy');
    await page.getByTestId('strategy-stage').getByRole('tab', { name: '全局执行护栏' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'strategy-guardrails');

    // 7. Engines (`引擎与模型` + `媒体与配音生成服务`)
    await leftRail.getByRole('button', { name: '引擎与模型' }).click();
    await expect(page.getByTestId('engines-stage')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'engines');
    await page.getByTestId('engines-stage').getByRole('tab', { name: '媒体与配音生成服务' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'engines-media');

    // 8. Settings (`偏好设置`)
    await leftRail.getByRole('button', { name: '偏好设置' }).click();
    await expect(page.getByTestId('settings-stage')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'settings');

    expect(errors).toEqual([]);
  });

  test('verifies Tab focus-visible, DarkroomSelect, CommandPalette trap, Shift+\\ focus mode, 5-tier Esc, cy-drill zero-jump, IME guard, and context menus', async ({
    page,
  }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
    page.on('console', (msg) => {
      if (msg.type() === 'error') errors.push(`console.error: ${msg.text()}`);
    });

    await page.goto('/');
    await expect(page.locator('.titlebar')).toBeVisible();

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

    // B. DarkroomSelect ArrowDown/ArrowUp/Enter/Esc + focus return to trigger
    const modelSelectTrigger = page.locator('.composer .dk-select-btn[aria-label^="模型"]');
    await modelSelectTrigger.focus();
    await expect(modelSelectTrigger).toBeFocused();
    await page.keyboard.press('ArrowDown');
    const selectMenu = page.locator('.composer .dk-select-menu[role="listbox"]');
    await expect(selectMenu).toBeVisible();
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Escape');
    await expect(selectMenu).toHaveCount(0);
    await expect(modelSelectTrigger).toBeFocused();

    // Open again and select via ArrowDown + Enter
    const initialModelLabel = await modelSelectTrigger.innerText();
    await page.keyboard.press('ArrowDown');
    await expect(selectMenu).toBeVisible();
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Enter');
    await expect(selectMenu).toHaveCount(0);
    await expect(modelSelectTrigger).toBeFocused();
    const nextModelLabel = await modelSelectTrigger.innerText();
    expect(nextModelLabel).not.toBe('');
    if ((await selectMenu.count()) === 0 && initialModelLabel === nextModelLabel) {
      // ensure selecting another option if first was same
      await page.keyboard.press('ArrowDown');
      await page.keyboard.press('ArrowUp');
      await page.keyboard.press('Enter');
      await expect(modelSelectTrigger).toBeFocused();
    }

    // C. CommandPalette (Ctrl+K) focus trap (Tab) & focus return on Esc
    const quickJumpBtn = page.locator('.titlebar .tb-chip').first();
    await quickJumpBtn.focus();
    await page.keyboard.press('Control+k');
    const paletteDialog = page.locator('.cmd-palette[role="dialog"]');
    await expect(paletteDialog).toBeVisible();
    const paletteInput = paletteDialog.locator('input');
    await expect(paletteInput).toBeFocused();

    for (let i = 0; i < 4; i += 1) {
      await page.keyboard.press('Tab');
      const inside = await page.evaluate(() =>
        Boolean(document.activeElement?.closest('.cmd-palette[role="dialog"]')),
      );
      expect(inside).toBe(true);
    }
    await page.keyboard.press('Shift+Tab');
    const stillInside = await page.evaluate(() =>
      Boolean(document.activeElement?.closest('.cmd-palette[role="dialog"]')),
    );
    expect(stillInside).toBe(true);

    await page.keyboard.press('Escape');
    await expect(paletteDialog).toHaveCount(0);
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

    // Add to sequential queue via + trigger
    await page.locator('.composer button[aria-label="添加到下一步待办"]').click();
    const queueInput = page.locator('.composer-queue-add input');
    await expect(queueInput).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'ceo-queue-add');
    await queueInput.fill('排队任务一');
    await page.locator('.composer-queue-add button', { hasText: '加入' }).click();
    await expect(page.locator('.composer-queue-banner')).toContainText('顺序待办队列');

    // E. .cy-drill zero-height-jump (<= 1px) & Esc returns focus to originating .cbar
    await page.locator('.right-rail [role="tab"]', { hasText: '额度' }).click();
    const cyStage = page.locator('.cy-stage');
    await expect(cyStage).toBeVisible();
    const beforeBox = await cyStage.boundingBox();
    expect(beforeBox).not.toBeNull();
    const firstCbar = cyStage.locator('button.cbar').first();
    await expect(firstCbar).toBeVisible();
    await firstCbar.click();
    await expect(cyStage).toHaveClass(/is-drill/);
    await expect(cyStage.locator('.cy-overview')).toBeHidden();
    const afterBox = await cyStage.boundingBox();
    expect(afterBox).not.toBeNull();
    expect(Math.abs((afterBox?.height ?? 0) - (beforeBox?.height ?? 0))).toBeLessThanOrEqual(1);
    await assertSpaceA11yAndGeometry(page, testInfo, 'right-rail-quota-drill');
    await page.keyboard.press('Escape');
    await expect(cyStage).not.toHaveClass(/is-drill/);
    await expect(firstCbar).toBeFocused();

    // F. Shift+\ dual-sidebar + video drawer focus mode round-trip
    const leftRail = page.locator('.left-rail');
    await leftRail.locator('.nav-item', { hasText: '春季发布会 60s' }).first().click();
    await expect(page.locator('.vw-figstage')).toBeVisible();
    const rightMain = page.locator('.right-rail-main');
    const fileDrawer = page.locator('.vw-drawer-left');
    await expect(leftRail).toHaveClass(/is-rail-compact/);
    await expect(rightMain).toBeVisible();
    await expect(fileDrawer).toBeVisible();

    await page.locator('.vw-figstage').click({ position: { x: 20, y: 20 } });
    await page.keyboard.press('Shift+Backslash');
    await expect(rightMain).toBeHidden();
    await expect(fileDrawer).toHaveClass(/is-collapsed/);

    await page.keyboard.press('Shift+Backslash');
    await expect(rightMain).toBeVisible();
    await expect(fileDrawer).not.toHaveClass(/is-collapsed/);
    await expect(leftRail).toHaveClass(/is-rail-compact/);

    // G. 5-tier Esc unwind stack + FloatingEditor non-modal canvas + Canvas context menu
    // Double-click a non-composition node to open FloatingEditor
    const docNode = page.locator('.vw-node').filter({ hasNotText: '主成片' }).first();
    await docNode.dblclick();
    const floatingEditor = page.locator('.vw-floating-editor[role="dialog"]');
    await expect(floatingEditor).toBeVisible();

    // Canvas underneath remains non-modal & interactive (no blocking scrim; stage pointer works)
    await expect(page.locator('.vw-modal-scrim')).toHaveCount(0);
    await page.locator('.vw-figstage').click({ position: { x: 16, y: 16 }, force: true });
    await expect(floatingEditor).toBeVisible();

    // Tier 1 Esc closes FloatingEditor
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

    // Tier 2 Esc closes RightSheetContainer popover
    const modelSheetBtn = page.locator('.right-rail-main button', { hasText: '模型' }).first();
    await modelSheetBtn.click();
    await expect(modelSheetBtn).toHaveAttribute('aria-pressed', 'true');
    await page.keyboard.press('Escape');
    await expect(modelSheetBtn).toHaveAttribute('aria-pressed', 'false');

    // Tier 2 Esc closes canvas right-click context menu
    await page.locator('.vw-figstage').click({ button: 'right', position: { x: 40, y: 40 } });
    const ctxMenu = page.locator('.vw-context-menu[role="menu"]');
    await expect(ctxMenu).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(ctxMenu).toHaveCount(0);

    // Tier 5 Esc clears node selection
    await docNode.click();
    await expect(docNode).toHaveClass(/is-sel/);
    await page.keyboard.press('Escape');
    await expect(docNode).not.toHaveClass(/is-sel/);

    // H. Context menus on Code diff / strip & Assets + Esc dismiss
    await leftRail.getByRole('button', { name: '总览' }).click();
    await leftRail.locator('.wt-row').first().click();
    await expect(page.locator('.worktree-strip')).toBeVisible();
    const diffTarget = page.locator('.diff-head').first();
    await expect(diffTarget).toBeVisible();
    await diffTarget.click({ button: 'right' });
    await expect(page.locator('.vw-context-menu[role="menu"]')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.locator('.vw-context-menu[role="menu"]')).toHaveCount(0);

    await leftRail.getByRole('button', { name: '片库' }).click();
    const assetHub = page.getByTestId('asset-hub-stage');
    await expect(assetHub).toBeVisible();
    const assetCard = assetHub.locator('.asset-card').first();
    if ((await assetCard.count()) === 0) {
      await assetHub.getByRole('button', { name: '+ 录入资产' }).click();
      await assetHub.locator('input[name="title"]').fill('暗房片头参考');
      await assetHub.locator('input[name="pack"]').fill('公共视觉');
      await assetHub.getByRole('button', { name: '保存资产' }).click();
    }
    await expect(assetCard).toBeVisible();
    await assetCard.click({ button: 'right' });
    await expect(page.locator('.vw-context-menu[role="menu"]')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.locator('.vw-context-menu[role="menu"]')).toHaveCount(0);

    expect(errors).toEqual([]);
  });
});
