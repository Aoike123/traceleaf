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
      '.org-dept-section button',
      '.endpoint-card button',
      '.fallback-chain button',
      '.hit-24',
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
  test('studios and dual TitleBar popovers pass WCAG 2.2 AA axe-core scan, zero overflow, and >= 24x24px target sizes', async ({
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

    // 1. Default Code Studio (`code` + `right-slot`)
    await expect(page.locator('.worktree-strip')).toBeVisible();
    await expect(page.locator('.detail-bottom-inner .composer-input')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'code');

    // 2. TitleBar `Overview` & `agy-lens` floating popovers (`实时`, `概览`, `额度`, `历史与清理`)
    const overviewBtn = page.locator('.titlebar button', { hasText: 'Overview' });
    if ((await overviewBtn.count()) > 0) {
      await overviewBtn.click();
      await assertSpaceA11yAndGeometry(page, testInfo, 'titlebar-overview');
      await page.keyboard.press('Escape');
    }

    await page.locator('.titlebar .tb-lens-pill').click();
    const lensPopover = page.locator('.tb-popover-card.is-lens');
    await expect(lensPopover).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-overview');
    await lensPopover.locator('[role="tab"]', { hasText: '实时' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-live');
    await lensPopover.locator('[role="tab"]', { hasText: '额度' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-quota');
    await lensPopover.locator('[role="tab"]', { hasText: '历史与清理' }).click();
    await assertSpaceA11yAndGeometry(page, testInfo, 'agy-lens-history');
    await page.keyboard.press('Escape');

    // 3. Switch to Video Studio (`canvas` & `director`) via `部门/员工切换`
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频工作区' }).first().click();

    await expect(page.locator('.vw-figstage')).toBeVisible();
    const treeFileRow = page.locator('.vw-drawer-left .vw-tree-row:has(.vw-tree-acts)').first();
    if ((await treeFileRow.count()) > 0) {
      await treeFileRow.hover();
    }
    await assertSpaceA11yAndGeometry(page, testInfo, 'video-canvas');

    await page.locator('.titlebar [role="tab"]', { hasText: '导演台' }).click();
    await expect(page.locator('.vw-director')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'video-director');

    expect(errors).toEqual([]);
  });

  test('all 5 left-rail plugin overlays pass WCAG 2.2 AA axe-core scan, zero overflow, and >= 24x24px target sizes', async ({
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

    // 1. `部门/员工切换` + Esc returns directly to active employee viewport
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await expect(page.locator('.plugin-overlay-layer[role="dialog"]')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-org');
    await page.keyboard.press('Escape');
    await expect(page.locator('.plugin-overlay-layer[role="dialog"]')).toHaveCount(0);
    await expect(page.locator('.worktree-strip')).toBeVisible();
    await expect(page.locator('.right-slot')).toBeVisible();

    // 2. `全局资产库`
    await leftRail.getByRole('button', { name: '全局资产库' }).click();
    await expect(page.getByTestId('asset-hub-stage')).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'plugin-assets');

    // 3. `做法与模型组合 Hub` (all 4 tabs + RoleRoutingPanel ordered fallback_pool_ids)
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

    // 4. `引擎接入` (`对话引擎与账号池` + `probePoolEndpoint` + 2-step `deletePoolEndpoint` + `媒体与配音生成服务`)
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

  test('verifies Tab focus-visible, Composer quick-switch popovers, CommandPalette trap, Shift+\\ focus mode, 5-tier Esc, cy-drill zero-jump, IME guard, and context menus', async ({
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

    // B. Composer bottom quick-switch capsules (ComboHub, Track/Model, Effort/Baseline) & Esc dismissal
    const hubBtn = page.locator('.composer button[title="切换当前对话组合配置"]');
    await hubBtn.click();
    const hubPopover = page.locator('.composer-popover[aria-label="组合配置快速切换"]');
    await expect(hubPopover).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'composer-hub-popover');
    await page.keyboard.press('Escape');
    await expect(hubPopover).toHaveCount(0);
    await expect(hubBtn).toBeFocused();

    const trackBtn = page.locator('.composer button[title="切换主控引擎与模型"]');
    await trackBtn.click();
    const trackPopover = page.locator('.composer-popover[aria-label="主控引擎与模型"]');
    await expect(trackPopover).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'composer-track-popover');
    await page.keyboard.press('Escape');
    await expect(trackPopover).toHaveCount(0);
    await expect(trackBtn).toBeFocused();

    const effortBtn = page.locator('.composer button[title="调整思考强度与执行基线"]');
    await effortBtn.click();
    const effortPopover = page.locator('.composer-popover[aria-label="思考强度与执行基线"]');
    await expect(effortPopover).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'composer-effort-popover');
    await page.keyboard.press('Escape');
    await expect(effortPopover).toHaveCount(0);
    await expect(effortBtn).toBeFocused();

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

    await page.locator('.composer button[aria-label="添加到下一步待办"]').click();
    const queueInput = page.locator('.composer-queue-add input');
    await expect(queueInput).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'code-queue-add');
    await queueInput.fill('排队任务一');
    await page.locator('.composer-queue-add button', { hasText: '加入' }).click();
    await expect(page.locator('.composer-queue-banner')).toContainText('顺序待办队列');

    // E. agy-lens `.cy-drill` zero-height-jump (<= 1px) & Esc returns focus to originating .cbar
    await page.locator('.titlebar .tb-lens-pill').click();
    const lensPopover = page.locator('.tb-popover-card.is-lens');
    await lensPopover.locator('[role="tab"]', { hasText: '额度' }).click();
    const cyStage = lensPopover.locator('.cy-stage');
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
    await page.keyboard.press('Escape');
    await expect(cyStage).not.toHaveClass(/is-drill/);
    await expect(firstCbar).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(lensPopover).toHaveCount(0);

    // F. Shift+\ dual-sidebar + video drawer focus mode round-trip
    const leftRail = page.locator('.left-rail');
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频工作区' }).first().click();
    await expect(page.locator('.vw-figstage')).toBeVisible();
    const rightSlot = page.locator('.right-slot');
    const fileDrawer = page.locator('.vw-drawer-left');
    await expect(rightSlot).toBeVisible();
    await expect(fileDrawer).toBeVisible();

    await page.locator('.vw-figstage').click({ position: { x: 20, y: 20 } });
    await page.keyboard.press('Shift+Backslash');
    await expect(rightSlot).toHaveCount(0);
    await expect(fileDrawer).toHaveCount(0);

    await page.keyboard.press('Shift+Backslash');
    await expect(rightSlot).toBeVisible();
    await expect(fileDrawer).toBeVisible();

    // G. 5-tier Esc unwind stack + FloatingEditor non-modal canvas + Canvas context menu
    const docNode = page.locator('.vw-node').filter({ hasNotText: '主成片' }).first();
    await docNode.dblclick();
    const floatingEditor = page.locator('.vw-floating-editor[role="dialog"]');
    await expect(floatingEditor).toBeVisible();

    await expect(page.locator('.vw-modal-scrim')).toHaveCount(0);
    await page.locator('.vw-figstage').click({ position: { x: 16, y: 16 }, force: true });
    await expect(floatingEditor).toBeVisible();

    // Tier 1 Esc closes FloatingEditor
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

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

    // G2. VoiceStudioEditor TTS UI (real TTS synthesis + zero WebAudio beep placebo) & WCAG 2.2 AA
    const voiceNode = page.locator('.vw-node', { hasText: '旁白配音' }).first();
    await expect(voiceNode).toBeVisible();
    await voiceNode.dblclick();
    const voiceEditor = page.locator('.vw-voice-ed');
    await expect(voiceEditor).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'voice-studio-editor');
    await expect(voiceEditor.getByRole('button', { name: '生成全部配音' })).toBeVisible();
    await voiceEditor.getByRole('button', { name: '+ 新增句' }).click();
    const addedSentenceRow = voiceEditor.locator('.vw-voice-row').last();
    await addedSentenceRow.getByRole('button', { name: '试听' }).click();
    const voiceDialog = page.locator('.vw-floating-editor[role="dialog"]');
    await expect(voiceDialog.locator('[role="alert"]')).toContainText('尚未合成真实音频文件');
    await expect(voiceDialog.getByRole('button', { name: '前往引擎接入' })).toBeVisible();
    await voiceEditor.getByRole('button', { name: '生成全部配音' }).click();
    await expect(voiceDialog).toContainText('已完成逐句配音波形合成');
    await page.keyboard.press('Escape');
    await expect(voiceDialog).toHaveCount(0);

    // H. Context menus on Code diff & Assets + Esc dismiss
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '研发工作区' }).first().click();
    await expect(page.locator('.worktree-strip')).toBeVisible();
    const diffTarget = page.locator('.diff-head').first();
    await expect(diffTarget).toBeVisible();
    await diffTarget.click({ button: 'right' });
    await expect(page.locator('.vw-context-menu[role="menu"]')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.locator('.vw-context-menu[role="menu"]')).toHaveCount(0);

    await leftRail.getByRole('button', { name: '全局资产库' }).click();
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
