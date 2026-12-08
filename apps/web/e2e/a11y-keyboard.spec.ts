import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Locator, type Page, type TestInfo } from '@playwright/test';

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

function formatAxeIncomplete(
  label: string,
  incomplete: Array<{
    id: string;
    impact?: string | null;
    description?: string;
    nodes: Array<{ target?: unknown[]; failureSummary?: string }>;
  }>,
): string {
  if (incomplete.length === 0) return '';
  return (
    `\n[${label}] ${incomplete.length} unresolved axe incomplete item(s):\n` +
    incomplete
      .map((item) => {
        const targets = item.nodes
          .slice(0, 6)
          .map((n) => `    - ${(n.target ?? []).map(String).join(' > ')}: ${n.failureSummary ?? ''}`)
          .join('\n');
        return `  [${String(item.impact ?? 'unknown').toUpperCase()}] ${item.id}: ${item.description ?? ''}\n${targets}`;
      })
      .join('\n')
  );
}

async function assertSpaceA11yAndGeometry(
  page: Page,
  testInfo: TestInfo,
  label: string,
  options?: { requiredSelectors?: string[] },
): Promise<void> {
  await page.waitForFunction(() => {
    const els = document.querySelectorAll<HTMLElement>(
      '.plugin-overlay-layer, .tb-popover-card, .composer-popover, .pending-drawer, .vw-pop',
    );
    for (const el of els) {
      const cs = getComputedStyle(el);
      if (cs.display === 'none' || cs.visibility === 'hidden') continue;
      if (parseFloat(cs.opacity) < 0.99) return false;
      const anims = typeof el.getAnimations === 'function' ? el.getAnimations() : [];
      if (anims.some((a) => a.playState === 'running')) return false;
    }
    return true;
  });

  const results = await new AxeBuilder({ page })
    .withTags(WCAG22_AA_TAGS)
    .analyze();

  if (results.incomplete.length > 0) {
    await testInfo.attach(`axe-${label}-incomplete.json`, {
      body: JSON.stringify(
        results.incomplete.map((item) => ({
          id: item.id,
          impact: item.impact,
          nodes: item.nodes.slice(0, 4).map((n) => ({
            target: n.target,
            failureSummary: n.failureSummary,
          })),
        })),
        null,
        2,
      ),
      contentType: 'application/json',
    });
  }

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

  expect(
    results.incomplete,
    formatAxeIncomplete(label, results.incomplete),
  ).toEqual([]);

  const hasOverflow = await page.evaluate(
    () => document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
  );
  expect(hasOverflow, `[${label}] horizontal overflow detected`).toBe(false);

  // Check WCAG 2.5.8 minimum strict 24.0x24.0px target size + non-empty selectors + nested clipping containers
  const geometryReport = await page.evaluate((requiredSelectors: string[]) => {
    const selectors = [
      '.titlebar button',
      '.left-rail button',
      '.right-slot .bar button',
      '.stage-tabs button',
      '.stage-toolbar button',
      '.worktree-strip button',
      '.vw-dir-th button',
      '.vw-dir-tlbar button',
      '.vw-dir-vctl button',
      '.vw-dir-short-strip button',
      '.vw-hud button',
      '.vw-cue-strip button',
      '.asset-hub-topbar button',
      '.workshop-topbar button',
      '.vw-tree-acts button',
      '.composer-queue-add button',
      '.composer button',
      '.composer-popover button',
      '.tb-popover-card button',
      '.tb-overflow-menu button',
      '.vw-floating-editor button',
      '.vw-floating-editor-resize',
      '.vw-cue-lock-close',
      '.vw-dir-clip-trim',
      '.vw-port',
      '.vw-pin',
      '.vw-edge-note',
      '.vw-stale-badge',
      '.org-dept-section button',
      '.endpoint-card button',
      '.fallback-chain button',
      '.hit-24',
      '.activity-bar button',
      '.vw-voice-row button',
      '.cy-seg-row',
      '.insp-step-btn',
      '.cmd-palette [role="option"]',
      '.cmd-palette button',
      '.pending-drawer button',
    ];
    const failures: Array<{ selector: string; text: string; w: number; h: number }> = [];
    const clippingFailures: Array<{ selector: string; text: string; reason: string }> = [];
    let matchedCount = 0;

    const checkVisible = (el: HTMLElement) => {
      const style = window.getComputedStyle(el);
      if (style.display === 'none' || style.visibility === 'hidden') return false;
      if (el.closest('[inert], [aria-hidden="true"]')) return false;
      const rect = el.getBoundingClientRect();
      return rect.width > 0 || rect.height > 0;
    };

    const missingRequired: string[] = [];
    for (const req of requiredSelectors) {
      let reqMatched = 0;
      for (const el of document.querySelectorAll<HTMLElement>(req)) {
        if (checkVisible(el)) reqMatched += 1;
      }
      if (reqMatched === 0) missingRequired.push(req);
    }

    const chromeClipRoots = new Set([
      'titlebar',
      'vw-dir-vctl',
      'vw-dir-tlbar',
      'vw-dir-short-strip',
      'vw-dir-monitor-col',
      'vw-dir-upper',
      'vw-director',
      'vw-floating-editor',
      'cmd-palette',
      'pending-drawer',
      'tb-overflow-menu',
    ]);

    for (const sel of selectors) {
      for (const el of document.querySelectorAll<HTMLElement>(sel)) {
        if (!checkVisible(el)) continue;
        matchedCount += 1;
        const rect = el.getBoundingClientRect();
        const text = (el.getAttribute('aria-label') || el.getAttribute('title') || el.textContent || '').trim();
        if (rect.width < 24.0 || rect.height < 24.0) {
          failures.push({
            selector: sel,
            text,
            w: Math.round(rect.width * 10) / 10,
            h: Math.round(rect.height * 10) / 10,
          });
        }

        // Check nested non-scrollable clipping containers (`overflow: hidden | clip`) on chrome/controls
        let anc = el.parentElement;
        let stopX = false;
        let stopY = false;
        while (anc && anc !== document.documentElement) {
          const acs = window.getComputedStyle(anc);
          const ox = acs.overflowX;
          const oy = acs.overflowY;
          if (ox === 'auto' || ox === 'scroll') stopX = true;
          if (oy === 'auto' || oy === 'scroll') stopY = true;
          if (stopX && stopY) break;
          const isStrictClipAncestor =
            ((!stopX && (ox === 'hidden' || ox === 'clip')) || (!stopY && (oy === 'hidden' || oy === 'clip'))) &&
            Array.from(anc.classList).some((c) => chromeClipRoots.has(c));
          if (isStrictClipAncestor) {
            const ar = anc.getBoundingClientRect();
            if (!stopX && (ox === 'hidden' || ox === 'clip') && (rect.left < ar.left - 1 || rect.right > ar.right + 1)) {
              clippingFailures.push({
                selector: sel,
                text,
                reason: `clipped horizontally inside .${Array.from(anc.classList).join('.')} (el [${Math.round(rect.left)}..${Math.round(rect.right)}] vs anc [${Math.round(ar.left)}..${Math.round(ar.right)}])`,
              });
              break;
            }
            if (!stopY && (oy === 'hidden' || oy === 'clip') && (rect.top < ar.top - 1 || rect.bottom > ar.bottom + 1)) {
              clippingFailures.push({
                selector: sel,
                text,
                reason: `clipped vertically inside .${Array.from(anc.classList).join('.')} (el [${Math.round(rect.top)}..${Math.round(rect.bottom)}] vs anc [${Math.round(ar.top)}..${Math.round(ar.bottom)}])`,
              });
              break;
            }
          }
          anc = anc.parentElement;
        }
      }
    }
    return { failures, clippingFailures, matchedCount, missingRequired };
  }, options?.requiredSelectors ?? []);

  expect(
    geometryReport.matchedCount,
    `[${label}] selector loop matched 0 visible controls`,
  ).toBeGreaterThan(0);
  expect(
    geometryReport.missingRequired,
    `[${label}] required selector(s) matched 0 visible controls: ${JSON.stringify(geometryReport.missingRequired)}`,
  ).toEqual([]);
  expect(
    geometryReport.failures,
    `[${label}] interactive control(s) smaller than strict 24.0x24.0px: ${JSON.stringify(geometryReport.failures)}`,
  ).toEqual([]);
  expect(
    geometryReport.clippingFailures,
    `[${label}] interactive control(s) clipped by nested container: ${JSON.stringify(geometryReport.clippingFailures)}`,
  ).toEqual([]);
}

async function openTitleBarAction(
  page: Page,
  isMobile: boolean,
  action: 'overview' | 'lens' | 'pending',
): Promise<Locator> {
  if (isMobile) {
    const overflowBtn = page.locator('.titlebar .tb-overflow-btn');
    await expect(overflowBtn).toBeVisible();
    await overflowBtn.click();
    const labelMap = {
      overview: /工作区活动|Workspace Activity/,
      lens: /算力与费用监测|Telemetry & Cost/,
      pending: /待拍板|待审批|Pending/,
    } as const;
    const item = page.locator('.tb-overflow-menu [role="menuitem"]', { hasText: labelMap[action] });
    await expect(item).toBeVisible();
    await item.click();
    return overflowBtn;
  }
  if (action === 'overview') {
    const btn = page.locator('.titlebar button', { hasText: '工作区活动' });
    await expect(btn).toBeVisible();
    await btn.click();
    return btn;
  }
  if (action === 'lens') {
    const btn = page.locator('.titlebar .tb-lens-pill');
    await expect(btn).toBeVisible();
    await btn.click();
    return btn;
  }
  const btn = page.locator('.titlebar button[title="打开待审批与核实队列"]');
  await expect(btn).toBeVisible();
  await btn.focus();
  await btn.click();
  return btn;
}

async function dispatchImeComposingEnter(locator: Locator): Promise<void> {
  await locator.evaluate((el) => {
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
}

async function dispatchInternalImeEscape(locator: Locator): Promise<{ defaultPrevented: boolean }> {
  return locator.evaluate((el) => {
    el.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    const ev = new KeyboardEvent('keydown', {
      key: 'Escape',
      isComposing: false,
      bubbles: true,
      cancelable: true,
    });
    const notCanceled = el.dispatchEvent(ev);
    el.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    return { defaultPrevented: !notCanceled || ev.defaultPrevented };
  });
}

async function dispatchRepeatEscape(locator: Locator): Promise<void> {
  await locator.evaluate((el) => {
    el.dispatchEvent(
      new KeyboardEvent('keydown', {
        key: 'Escape',
        repeat: true,
        bubbles: true,
        cancelable: true,
      }),
    );
  });
}

async function assertMin24HitTarget(locator: Locator, label: string): Promise<void> {
  await locator.scrollIntoViewIfNeeded();
  await expect(locator).toBeVisible();
  const box = await locator.boundingBox();
  expect(box, `[${label}] missing boundingBox`).not.toBeNull();
  expect(box?.width ?? 0, `[${label}] width < 24.0px`).toBeGreaterThanOrEqual(24.0);
  expect(box?.height ?? 0, `[${label}] height < 24.0px`).toBeGreaterThanOrEqual(24.0);
  const hitMatches = await locator.evaluate((el) => {
    const r = el.getBoundingClientRect();
    const cx = r.left + r.width / 2;
    const cy = r.top + r.height / 2;
    const topEl = document.elementFromPoint(cx, cy);
    return Boolean(topEl && (topEl === el || el.contains(topEl)));
  });
  expect(hitMatches, `[${label}] center point hit did not resolve to control`).toBe(true);
}

function createErrorCollector(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(`console.error: ${msg.text()}`);
  });
  return errors;
}

test.describe('WCAG 2.2 AA & Keyboard Ergonomics', () => {
  test('studios and dual TitleBar popovers pass strict WCAG 2.2 AA axe-core scan, zero overflow, and >= 24x24px target sizes', async ({
    page,
  }, testInfo) => {
    const errors = createErrorCollector(page);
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

    await openTitleBarAction(page, isMobile, 'overview');
    await assertSpaceA11yAndGeometry(page, testInfo, 'titlebar-overview', {
      requiredSelectors: ['.tb-popover-card.is-overview button'],
    });
    await page.keyboard.press('Escape');
    await expect(page.locator('.tb-popover-card.is-overview')).toHaveCount(0);

    await openTitleBarAction(page, isMobile, 'lens');
    const lensPopover = page.locator('.tb-popover-card.is-lens');
    await expect(lensPopover).toBeVisible();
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
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频制作' }).first().click();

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
    await page.goto('/');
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
    const beforeBox = await cyStage.boundingBox();
    expect(beforeBox).not.toBeNull();
    const firstCbar = cyStage.locator('button.cbar').first();
    await expect(firstCbar).toBeVisible();

    const startStageProbe = async () =>
      cyStage.evaluate((el) => {
        let cls = 0;
        const heights: number[] = [el.getBoundingClientRect().height];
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
          return { heights, cls };
        };
      });
    const stopStageProbe = async () =>
      page.evaluate(() => {
        const stop = (window as unknown as Record<string, (() => { heights: number[]; cls: number }) | undefined>).__meridianStageProbeStop;
        return stop ? stop() : { heights: [], cls: 0 };
      });

    await startStageProbe();
    await firstCbar.click();
    await expect(cyStage).toHaveClass(/is-drill/);
    await page.waitForTimeout(260);
    const openProbe = await stopStageProbe();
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
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频制作' }).first().click();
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

  test('Video Canvas foreground-exclusive Esc, 0.25x zoom >= 24px targets, keyboard edges/stale badge, 320px FloatingEditor zero-clipping, IME replies, and resize Esc->pointerup rollback', async ({
    page,
  }, testInfo) => {
    const errors = createErrorCollector(page);
    await page.goto('/');
    await expect(page.locator('.titlebar')).toBeVisible();
    const viewport = page.viewportSize();
    const isMobile = Boolean(viewport && viewport.width <= 768);
    const leftRail = page.locator('.left-rail');

    // Switch to Video Studio
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频制作' }).first().click();
    await expect(page.locator('.vw-figstage')).toBeVisible();

    // WorkspaceFileTree IME guard + >= 24.0px rename input height (all viewports)
    if (isMobile) {
      await page.locator('.vw-cue-strip button', { hasText: '项目文件' }).click();
      await expect(page.locator('.vw-drawer-left')).toBeVisible();
    }
    const fileRow = page.locator('.vw-drawer-left .vw-tree-row:has(.vw-tree-acts)').first();
    await expect(fileRow).toBeVisible();
    await fileRow.focus();
    await page.keyboard.press('F2');
    const renameInput = page.locator('.vw-drawer-left input[aria-label="重命名文件"]');
    await expect(renameInput).toBeVisible();
    const renameBox = await renameInput.boundingBox();
    expect(renameBox?.height ?? 0).toBeGreaterThanOrEqual(24.0);
    await dispatchImeComposingEnter(renameInput);
    await expect(renameInput).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(renameInput).toHaveCount(0);
    if (isMobile) {
      await page.locator('.vw-drawer-left button[aria-label="收起工程文件"]').click();
      await expect(page.locator('.vw-drawer-left')).toHaveCount(0);
    }

    // GroupFrame IME guard (all viewports)
    await page.locator('.vw-canvas-hud-bottom button', { hasText: '全览适应' }).click();
    await page.waitForTimeout(280);
    const glabel = page.locator('.vw-glabel').first();
    await expect(glabel).toBeVisible();
    await glabel.dblclick();
    const grpInput = page.locator('input[aria-label="重命名分组"]');
    await expect(grpInput).toBeVisible();
    await dispatchImeComposingEnter(grpInput);
    await expect(grpInput).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(grpInput).toHaveCount(0);

    const docNode = page.locator('.vw-node').filter({ hasNotText: '主成片' }).first();
    const secondNode = page.locator('.vw-node').filter({ hasNotText: '主成片' }).nth(1);
    await expect(docNode).toBeVisible();
    await expect(secondNode).toBeVisible();

    // 1. 0.25x canvas zoom: fit stage first so all nodes remain in bounds, then zoom to 25% and verify strict >= 24.0x24.0px targets + non-overlapping East port & East handle
    await page.locator('.vw-canvas-hud-bottom button', { hasText: '全览适应' }).click();
    await docNode.click();
    await expect(docNode).toHaveClass(/is-sel/);
    const zoomOutBtn = page.locator('.vw-canvas-hud-bottom button[aria-label="缩小画布"]');
    for (let i = 0; i < 12; i += 1) {
      await zoomOutBtn.click();
    }
    await expect(page.locator('.vw-canvas-hud-bottom button', { hasText: '25%' })).toBeVisible();
    await assertMin24HitTarget(docNode.locator('.vw-port'), '0.25x-vw-port');
    await assertMin24HitTarget(docNode.locator('.vw-handle.is-e'), '0.25x-vw-handle-e');
    await assertMin24HitTarget(docNode.locator('.vw-handle.is-se'), '0.25x-vw-handle-se');
    await assertMin24HitTarget(page.locator('.vw-actbar button').first(), '0.25x-vw-actbar-btn');
    await assertMin24HitTarget(page.locator('.vw-pin').first(), '0.25x-vw-pin');
    await assertMin24HitTarget(page.locator('.vw-stale-badge').first(), '0.25x-vw-stale-badge');

    const portBoxAt25 = await docNode.locator('.vw-port').boundingBox();
    const eastHandleBoxAt25 = await docNode.locator('.vw-handle.is-e').boundingBox();
    expect(portBoxAt25).not.toBeNull();
    expect(eastHandleBoxAt25).not.toBeNull();
    const portEastOverlap =
      Math.min(portBoxAt25!.x + portBoxAt25!.width, eastHandleBoxAt25!.x + eastHandleBoxAt25!.width) >
        Math.max(portBoxAt25!.x, eastHandleBoxAt25!.x) &&
      Math.min(portBoxAt25!.y + portBoxAt25!.height, eastHandleBoxAt25!.y + eastHandleBoxAt25!.height) >
        Math.max(portBoxAt25!.y, eastHandleBoxAt25!.y);
    expect(portEastOverlap, 'East port and East resize handle hitboxes must not overlap at 0.25x').toBe(false);

    await page.locator('.vw-canvas-hud-bottom button', { hasText: '25%' }).click();
    await expect(page.locator('.vw-canvas-hud-bottom button', { hasText: '100%' })).toBeVisible();
    await page.locator('.vw-canvas-hud-bottom button', { hasText: '全览适应' }).click();
    await page.waitForTimeout(260);
    await page.keyboard.press('Escape');
    await expect(docNode).not.toHaveClass(/is-sel/);

    // 1b. Space multi-select, Tab-focus vs selection isolation, and group command
    await docNode.focus();
    await page.keyboard.press('Space');
    await expect(docNode).toHaveClass(/is-sel/);
    await secondNode.focus();
    await expect(secondNode).not.toHaveClass(/is-sel/);
    const docPosBeforeTabMove = await docNode.boundingBox();
    const docWorldXBefore = await docNode.evaluate((el) => parseFloat((el as HTMLElement).style.left));
    const nodeCountBeforeKeyTest = await page.locator('.vw-node').count();
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('Delete');
    await expect(page.locator('.vw-node')).toHaveCount(nodeCountBeforeKeyTest);
    const docWorldXAfter = await docNode.evaluate((el) => parseFloat((el as HTMLElement).style.left));
    expect(docWorldXAfter).toBe(docWorldXBefore);
    const docPosAfterTabMove = await docNode.boundingBox();
    expect(Math.abs((docPosAfterTabMove?.x ?? 0) - (docPosBeforeTabMove?.x ?? 0))).toBeLessThanOrEqual(1);

    await page.keyboard.press('Space');
    await expect(docNode).toHaveClass(/is-sel/);
    await expect(secondNode).toHaveClass(/is-sel/);
    const groupBtn = page.locator('.vw-canvas-hud-bottom button', { hasText: '合并分组' });
    await expect(groupBtn).toBeVisible();
    const groupsBefore = await page.locator('.vw-groupframe').count();
    await groupBtn.click();
    await expect(page.locator('.vw-groupframe')).toHaveCount(groupsBefore + 1);
    await page.locator('.vw-canvas-hud-bottom button[aria-label="撤销"]').click();
    await expect(page.locator('.vw-groupframe')).toHaveCount(groupsBefore);
    await page.keyboard.press('Escape');
    await expect(docNode).not.toHaveClass(/is-sel/);

    // 2. CanvasNodeCard child button ("确认现版") receives Enter/Space without parent swallowing
    const staleBadge = page.locator('.vw-stale-badge').first();
    await staleBadge.focus();
    await page.keyboard.press('Enter');
    await expect(page.locator('.vw-stale-badge')).toHaveCount(0);
    await expect(page.locator('.vw-floating-editor[role="dialog"]')).toHaveCount(0);

    // 3. Link-mode pointerdown -> Esc -> pointerup cancels cleanly, then valid link + edge menu arrow nav & foreground-exclusive Esc behind Settings
    const edgesBefore = await page.locator('.vw-edges path.vw-edge').count();
    await docNode.focus();
    await page.keyboard.press('Space');
    await expect(docNode).toHaveClass(/is-sel/);
    const portBtn = docNode.locator('.vw-port');
    await portBtn.focus();
    await page.keyboard.press('Enter');
    await expect(page.locator('.vw-figstage')).toHaveClass(/is-linking/);
    const secondBoxForCancel = await secondNode.boundingBox();
    expect(secondBoxForCancel).not.toBeNull();
    await page.mouse.move(secondBoxForCancel!.x + 30, secondBoxForCancel!.y + 20);
    await page.mouse.down();
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await expect(page.locator('.vw-figstage')).not.toHaveClass(/is-linking/);
    await expect(page.locator('.vw-edges path.vw-edge')).toHaveCount(edgesBefore);

    await portBtn.focus();
    await page.keyboard.press('Enter');
    await expect(page.locator('.vw-figstage')).toHaveClass(/is-linking/);
    await secondNode.focus();
    await page.keyboard.press('Enter');
    await expect(page.locator('.vw-figstage')).not.toHaveClass(/is-linking/);
    await expect(page.locator('.vw-edges path.vw-edge')).toHaveCount(edgesBefore + 1);

    const unannotatedEdgeBtn = page.locator('.vw-edge-note.is-unannotated').first();
    await expect(unannotatedEdgeBtn).toBeVisible();
    await unannotatedEdgeBtn.focus();
    await page.keyboard.press('Enter');
    const edgeMenu = page.locator('.vw-pop [role="menu"]');
    await expect(edgeMenu).toBeVisible();

    // Arrow-key navigation inside edge menu
    const firstMenuItem = edgeMenu.locator('[role="menuitem"]').first();
    await firstMenuItem.focus();
    await page.keyboard.press('ArrowDown');
    const movedInEdgeMenu = await edgeMenu.evaluate(
      (menu) => Boolean(document.activeElement && menu.contains(document.activeElement) && document.activeElement !== menu.querySelector('[role="menuitem"]')),
    );
    expect(movedInEdgeMenu).toBe(true);
    await page.keyboard.press('End');
    await page.keyboard.press('Home');
    await expect(firstMenuItem).toBeFocused();

    // Background portaled edgeMenu inside inert center-stage MUST NOT close on Esc while foreground Settings overlay is active
    await page.keyboard.press('Control+k');
    const cmdInputFromCanvas = page.locator('.cmd-palette[role="dialog"] .cmd-palette-input');
    await expect(cmdInputFromCanvas).toBeVisible();
    await cmdInputFromCanvas.fill('偏好设置');
    await cmdInputFromCanvas.press('Enter');
    const settingsFromEdge = page.getByTestId('settings-stage');
    await expect(settingsFromEdge).toBeVisible();
    await expect(edgeMenu).toBeVisible();
    const edgeMenuInInertHost = await edgeMenu.evaluate((el) => Boolean(el.closest('[inert]')));
    expect(edgeMenuInInertHost).toBe(true);

    await page.keyboard.press('Escape');
    await expect(settingsFromEdge).toHaveCount(0);
    await expect(edgeMenu).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(edgeMenu).toHaveCount(0);

    // Re-open edgeMenu and apply annotation via keyboard
    await unannotatedEdgeBtn.focus();
    await page.keyboard.press('Enter');
    await expect(edgeMenu).toBeVisible();
    await edgeMenu.getByRole('menuitem', { name: '依赖关系' }).press('Enter');
    await expect(edgeMenu).toHaveCount(0);

    // 4. CanvasAnnotations IME reply guard
    const firstPin = page.locator('.vw-pin').first();
    await firstPin.click();
    const replyInput = page.locator('input[placeholder="补充批注回复…"]');
    await expect(replyInput).toBeVisible();
    await replyInput.fill('审片补充中文回复');
    await dispatchImeComposingEnter(replyInput);
    await expect(replyInput).toHaveValue('审片补充中文回复');
    await replyInput.press('Enter');
    await expect(replyInput).toHaveValue('');
    await page.keyboard.press('Escape');
    await expect(replyInput).toHaveCount(0);

    // 5. Tier 3 Esc -> pointerup rollback on node drag AND resize handle (with clean undo/redo invariant)
    await docNode.click();
    await expect(docNode).toHaveClass(/is-sel/);
    const undoBtn = page.locator('.vw-canvas-hud-bottom button[aria-label="撤销"]');
    const redoBtn = page.locator('.vw-canvas-hud-bottom button[aria-label="重做"]');
    const undoWasDisabledBeforeResize = await undoBtn.isDisabled();
    const redoWasDisabledBeforeResize = await redoBtn.isDisabled();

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

    const seHandle = docNode.locator('.vw-handle.is-se');
    await expect(seHandle).toBeVisible();
    const boxBeforeResize = await docNode.boundingBox();
    const seBox = await seHandle.boundingBox();
    expect(boxBeforeResize).not.toBeNull();
    expect(seBox).not.toBeNull();
    await page.mouse.move(seBox!.x + seBox!.width / 2, seBox!.y + seBox!.height / 2);
    await page.mouse.down();
    await page.mouse.move(seBox!.x + 70, seBox!.y + 50, { steps: 4 });
    const boxDuringResize = await docNode.boundingBox();
    expect((boxDuringResize?.width ?? 0) - (boxBeforeResize?.width ?? 0)).toBeGreaterThan(20);
    await page.keyboard.press('Escape');
    await page.mouse.up();
    const boxAfterEscResize = await docNode.boundingBox();
    expect(Math.abs((boxAfterEscResize?.width ?? 0) - (boxBeforeResize?.width ?? 0))).toBeLessThanOrEqual(2);
    expect(Math.abs((boxAfterEscResize?.height ?? 0) - (boxBeforeResize?.height ?? 0))).toBeLessThanOrEqual(2);
    expect(await undoBtn.isDisabled()).toBe(undoWasDisabledBeforeResize);
    expect(await redoBtn.isDisabled()).toBe(redoWasDisabledBeforeResize);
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

    // 6. FloatingEditor (media, text zero-clipping & failed-save draft preservation, foreground-exclusive Esc behind plugin overlay, subtitle, voice)
    await docNode.dblclick();
    const floatingEditor = page.locator('.vw-floating-editor[role="dialog"]');
    await expect(floatingEditor).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'node-doc-media');
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

    await page.locator('.vw-canvas-hud-bottom button', { hasText: '全览适应' }).click();
    const scriptNode = page.locator('.vw-node', { hasText: '定稿脚本' }).first();
    await expect(scriptNode).toBeVisible();
    await scriptNode.dblclick();
    await expect(floatingEditor).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'node-doc-text');

    // Verify FloatingEditor close & save buttons remain inside viewport (zero clipping at 320px and desktop)
    const feBox = await floatingEditor.boundingBox();
    const closeBtn = floatingEditor.getByRole('button', { name: '关闭编辑器' });
    const saveBtn = floatingEditor.getByRole('button', { name: '保存更改' });
    const closeBox = await closeBtn.boundingBox();
    const saveBox = await saveBtn.boundingBox();
    expect(feBox).not.toBeNull();
    expect(closeBox).not.toBeNull();
    expect(saveBox).not.toBeNull();
    expect(feBox!.x).toBeGreaterThanOrEqual(-0.5);
    expect(feBox!.x + feBox!.width).toBeLessThanOrEqual((viewport?.width ?? 1440) + 1);
    expect(closeBox!.x + closeBox!.width).toBeLessThanOrEqual((viewport?.width ?? 1440) + 1);
    expect(saveBox!.x + saveBox!.width).toBeLessThanOrEqual((viewport?.width ?? 1440) + 1);
    await expect(closeBtn).toBeVisible();
    await expect(saveBtn).toBeVisible();

    // Foreground-exclusive Esc: open plugin overlay above FloatingEditor; 1st Esc closes ONLY plugin, keeps FloatingEditor open
    await leftRail.getByRole('button', { name: '偏好设置' }).click();
    const pluginOverlay = page.locator('.plugin-overlay-layer[role="dialog"]');
    await expect(pluginOverlay).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(pluginOverlay).toHaveCount(0);
    await expect(floatingEditor).toBeVisible();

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
    await saveBtn.click();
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
    await closeBtn.click();
    await expect(floatingEditor).toHaveCount(0);
    await scriptNode.dblclick();
    await expect(floatingEditor).toBeVisible();
    await expect(floatingEditor.locator('textarea')).toHaveValue(draftDocText);
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

    await page.locator('.vw-canvas-hud-bottom button', { hasText: '全览适应' }).click();
    await page.waitForTimeout(280);
    const subNode = page.locator('.vw-node', { hasText: '字幕' }).first();
    await expect(subNode).toBeVisible();
    await subNode.dblclick();
    await expect(floatingEditor).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'node-doc-subtitle');
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

    const voiceNode = page.locator('.vw-node', { hasText: '旁白配音' }).first();
    await expect(voiceNode).toBeVisible();
    await voiceNode.dblclick();
    const voiceEditor = page.locator('.vw-voice-ed');
    await expect(voiceEditor).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'voice-studio-editor');
    await voiceEditor.getByRole('button', { name: '+ 新增句' }).click();
    await voiceEditor.locator('.vw-voice-row').last().getByRole('button', { name: '试听' }).click();
    await expect(floatingEditor.locator('[role="alert"]')).toContainText('尚未合成真实音频文件');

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

    expect(errors).toEqual([]);
  });

  test('Video Director timeline 22px clip non-overlapping >=24px trim hitzones, >=3:1 contrast, Esc->pointerup rollback, splitter keyboard height, MonitorViewport IME, and ExportDialog', async ({
    page,
  }, testInfo) => {
    const errors = createErrorCollector(page);
    await page.goto('/');
    await expect(page.locator('.titlebar')).toBeVisible();
    const viewport = page.viewportSize();
    const isMobile = Boolean(viewport && viewport.width <= 768);
    const leftRail = page.locator('.left-rail');
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频制作' }).first().click();
    await page.locator('.titlebar [role="tab"]', { hasText: '导演台' }).click();

    const director = page.locator('.vw-director');
    await expect(director).toBeVisible();
    const firstClip = page.locator('.vw-dir-clip').first();
    await expect(firstClip).toBeVisible();
    const clipsCount = await page.locator('.vw-dir-clip').count();

    // 1. Shortcut isolation inside CommandPalette & unrelated TitleBar button
    await firstClip.click();
    await expect(firstClip).toHaveClass(/is-sel/);
    await page.keyboard.press('Control+k');
    const paletteDialog = page.locator('.cmd-palette[role="dialog"]');
    await expect(paletteDialog).toBeVisible();
    await page.keyboard.press('Delete');
    await page.keyboard.press('Space');
    await page.keyboard.press('Control+s');
    await page.keyboard.press('Escape');
    await expect(paletteDialog).toHaveCount(0);
    await expect(page.locator('.vw-dir-clip')).toHaveCount(clipsCount);
    await expect(page.locator('.vw-dir-tp-primary')).not.toHaveClass(/is-playing/);

    const focusOutsideDirectorTarget = isMobile
      ? page.locator('.titlebar .tb-overflow-btn')
      : page.locator('.titlebar .tb-lens-pill');
    await focusOutsideDirectorTarget.focus();
    await page.keyboard.press('Delete');
    await expect(page.locator('.vw-dir-clip')).toHaveCount(clipsCount);

    // 2. MonitorViewport keyboard scrub + IME frame annotation guard + Esc mid-Monitor-drag & mid-ruler-scrub rollback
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

    // Esc mid-Monitor layer drag rollback
    await firstClip.click();
    const selOverlayBox = page.locator('.vw-dir-selbox');
    await expect(selOverlayBox).toBeVisible();
    const selBeforeMonDrag = await selOverlayBox.boundingBox();
    expect(selBeforeMonDrag).not.toBeNull();
    await page.mouse.move(
      selBeforeMonDrag!.x + selBeforeMonDrag!.width / 2,
      selBeforeMonDrag!.y + selBeforeMonDrag!.height / 2,
    );
    await page.mouse.down();
    await page.mouse.move(
      selBeforeMonDrag!.x + selBeforeMonDrag!.width / 2 + 28,
      selBeforeMonDrag!.y + selBeforeMonDrag!.height / 2 + 18,
      { steps: 4 },
    );
    await page.keyboard.press('Escape');
    await page.mouse.up();
    const selAfterEscMonDrag = await selOverlayBox.boundingBox();
    expect(Math.abs((selAfterEscMonDrag?.x ?? 0) - (selBeforeMonDrag?.x ?? 0))).toBeLessThanOrEqual(2);
    expect(Math.abs((selAfterEscMonDrag?.y ?? 0) - (selBeforeMonDrag?.y ?? 0))).toBeLessThanOrEqual(2);

    // Esc mid-Timeline ruler scrub rollback
    const rulerEl = page.locator('.vw-dir-ruler');
    const rulerBox = await rulerEl.boundingBox();
    expect(rulerBox).not.toBeNull();
    const timeBeforeScrub = Number(await jogSlider.getAttribute('aria-valuenow'));
    await page.mouse.move(rulerBox!.x + 40, rulerBox!.y + rulerBox!.height / 2);
    await page.mouse.down();
    await page.mouse.move(rulerBox!.x + Math.min(rulerBox!.width - 10, 140), rulerBox!.y + rulerBox!.height / 2, {
      steps: 4,
    });
    await page.keyboard.press('Escape');
    await page.mouse.up();
    expect(Number(await jogSlider.getAttribute('aria-valuenow'))).toBeCloseTo(timeBeforeScrub, 1);

    await director.getByRole('button', { name: '帧批注' }).click();
    const pinInput = director.locator('input[placeholder="针对当前画面帧写下批注意见…"]');
    await expect(pinInput).toBeVisible();
    await pinInput.fill('画面帧中文批注');
    await dispatchImeComposingEnter(pinInput);
    await expect(pinInput).toHaveValue('画面帧中文批注');
    await expect(pinInput).toBeVisible();
    await pinInput.press('Enter');
    await expect(pinInput).toHaveCount(0);

    // 3. Keyboard splitter height adjustment + dynamic max-height clamp keeping Monitor stage & playhead controls visible & clickable
    const timelineEl = page.locator('.vw-dir-tl');
    const heightBeforeStep = (await timelineEl.boundingBox())?.height ?? 0;
    const growHeightBtn = director.getByRole('button', { name: '增大时间线高度' });
    const shrinkHeightBtn = director.getByRole('button', { name: '减小时间线高度' });
    await growHeightBtn.focus();
    await page.keyboard.press('Enter');
    const heightAfterGrow = (await timelineEl.boundingBox())?.height ?? 0;
    expect(heightAfterGrow).toBeGreaterThan(heightBeforeStep);
    for (let step = 0; step < 8; step += 1) {
      if (await growHeightBtn.isDisabled()) break;
      await growHeightBtn.press('Enter');
    }
    const heightAtMax = (await timelineEl.boundingBox())?.height ?? 0;
    const monitorStageBox = await page.locator('.vw-dir-stage').boundingBox();
    expect(monitorStageBox?.height ?? 0).toBeGreaterThan(40);
    await assertMin24HitTarget(director.locator('.vw-dir-tp-primary'), 'max-tl-play-btn');

    await shrinkHeightBtn.focus();
    for (let step = 0; step < 4; step += 1) {
      if (await shrinkHeightBtn.isDisabled()) break;
      await page.keyboard.press('Enter');
    }
    const heightAfterShrink = (await timelineEl.boundingBox())?.height ?? 0;
    expect(heightAfterShrink).toBeLessThan(heightAtMax);

    // 4. Short 22px clip + adjacent short clips on same track: non-overlapping >=24.0px trim handles, short-clip strip chips, shrink-trim Esc, & >= 3.0:1 static trim marker contrast
    await jogSlider.focus();
    await page.keyboard.press('Home');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowRight'); // playhead = 2.0s (20px -> clamped 22px at 10px/s)
    await firstClip.click();
    await director.getByRole('button', { name: '分割片段' }).click();
    await expect(page.locator('.vw-dir-clip')).toHaveCount(clipsCount + 1);

    // Create an adjacent short clip right after it on the same track at 4.0s
    await jogSlider.focus();
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowRight'); // playhead = 4.0s
    await page.locator('.vw-dir-clip').nth(1).click();
    await director.getByRole('button', { name: '分割片段' }).click();
    await expect(page.locator('.vw-dir-clip')).toHaveCount(clipsCount + 2);

    const zoomRange = director.locator('input[aria-label="时间轴缩放比例"]');
    await zoomRange.fill('10');

    const shortChips = director.locator('.vw-dir-short-strip .vw-dir-short-chip');
    expect(await shortChips.count()).toBeGreaterThanOrEqual(2);
    const chip0Box = await shortChips.nth(0).boundingBox();
    const chip1Box = await shortChips.nth(1).boundingBox();
    expect(chip0Box).not.toBeNull();
    expect(chip1Box).not.toBeNull();
    expect(chip0Box!.width).toBeGreaterThanOrEqual(24.0);
    expect(chip0Box!.height).toBeGreaterThanOrEqual(24.0);
    expect(chip1Box!.width).toBeGreaterThanOrEqual(24.0);
    expect(chip1Box!.height).toBeGreaterThanOrEqual(24.0);
    const chipsOverlap =
      Math.min(chip0Box!.x + chip0Box!.width, chip1Box!.x + chip1Box!.width) >
        Math.max(chip0Box!.x, chip1Box!.x) + 0.5 &&
      Math.min(chip0Box!.y + chip0Box!.height, chip1Box!.y + chip1Box!.height) >
        Math.max(chip0Box!.y, chip1Box!.y) + 0.5;
    expect(chipsOverlap, 'Adjacent short clip chips in short-strip must not overlap').toBe(false);
    await assertMin24HitTarget(shortChips.nth(0), 'short-chip-0');
    await assertMin24HitTarget(shortChips.nth(1), 'short-chip-1');

    await shortChips.nth(0).click();
    const shortClip = page.locator('.vw-dir-clip').first();
    const shortClipBox = await shortClip.boundingBox();
    expect(shortClipBox).not.toBeNull();
    expect(shortClipBox!.width).toBeGreaterThanOrEqual(21);
    expect(shortClipBox!.width).toBeLessThanOrEqual(24);
    const shortLeftTrim = shortClip.locator('.vw-dir-clip-trim.is-l');
    const shortRightTrim = shortClip.locator('.vw-dir-clip-trim.is-r');
    await shortRightTrim.scrollIntoViewIfNeeded();
    await assertMin24HitTarget(shortRightTrim, 'short-right-trim-hit');
    const leftTrimBox = await shortLeftTrim.boundingBox();
    const rightTrimBox = await shortRightTrim.boundingBox();
    expect(leftTrimBox).not.toBeNull();
    expect(rightTrimBox).not.toBeNull();
    expect(leftTrimBox!.width).toBeGreaterThanOrEqual(24.0);
    expect(leftTrimBox!.height).toBeGreaterThanOrEqual(24.0);
    expect(rightTrimBox!.width).toBeGreaterThanOrEqual(24.0);
    expect(rightTrimBox!.height).toBeGreaterThanOrEqual(24.0);
    expect(leftTrimBox!.x + leftTrimBox!.width).toBeLessThanOrEqual(rightTrimBox!.x + 0.5);

    // Shrink-trim drag preview keeps trim handle >= 24.0x24.0px before Esc restores
    const shortDurBefore = Number(await shortRightTrim.getAttribute('aria-valuenow'));
    await page.mouse.move(rightTrimBox!.x + rightTrimBox!.width / 2, rightTrimBox!.y + rightTrimBox!.height / 2);
    await page.mouse.down();
    await page.mouse.move(rightTrimBox!.x - 8, rightTrimBox!.y + rightTrimBox!.height / 2, { steps: 3 });
    const rightTrimDuringShrink = await shortRightTrim.boundingBox();
    expect(rightTrimDuringShrink?.width ?? 0).toBeGreaterThanOrEqual(24.0);
    expect(rightTrimDuringShrink?.height ?? 0).toBeGreaterThanOrEqual(24.0);
    await page.keyboard.press('Escape');
    await page.mouse.up();
    expect(Number(await shortRightTrim.getAttribute('aria-valuenow'))).toBe(shortDurBefore);

    // Dedicated short-strip stepper button works by keyboard
    const shortDurStepBtn = director.locator('.vw-dir-short-strip button[aria-label*="右修剪延长"]');
    await expect(shortDurStepBtn).toBeVisible();
    await assertMin24HitTarget(shortDurStepBtn, 'short-strip-dur-step');
    await shortDurStepBtn.focus();
    await page.keyboard.press('Enter');
    expect(Number(await shortRightTrim.getAttribute('aria-valuenow'))).toBeGreaterThan(shortDurBefore);

    const trimMarkerContrast = await shortClip.evaluate((clipEl) => {
      const parseRgba = (cssColor: string): [number, number, number, number] => {
        const match = cssColor.match(/rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([0-9.]+))?\)/);
        if (!match) return [0, 0, 0, 1];
        return [
          Number(match[1]),
          Number(match[2]),
          Number(match[3]),
          match[4] !== undefined ? Number(match[4]) : 1,
        ];
      };
      const compositeOver = (
        fg: [number, number, number, number],
        bg: [number, number, number, number],
      ): [number, number, number] => {
        const a = fg[3];
        return [
          fg[0] * a + bg[0] * (1 - a),
          fg[1] * a + bg[1] * (1 - a),
          fg[2] * a + bg[2] * (1 - a),
        ];
      };
      const luminance = ([r, g, b]: [number, number, number]) => {
        const toLinear = (c: number) => {
          const s = c / 255;
          return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
        };
        return 0.2126 * toLinear(r) + 0.7152 * toLinear(g) + 0.0722 * toLinear(b);
      };
      const trimEl = clipEl.querySelector('.vw-dir-clip-trim.is-r');
      const tlEl = clipEl.closest('.vw-dir-tl');
      if (!trimEl || !tlEl) return 0;
      const stageBg = parseRgba(getComputedStyle(tlEl).backgroundColor);
      const clipBg = compositeOver(parseRgba(getComputedStyle(clipEl).backgroundColor), stageBg);
      const markerFg = compositeOver(parseRgba(getComputedStyle(trimEl, '::after').backgroundColor), [
        clipBg[0],
        clipBg[1],
        clipBg[2],
        1,
      ]);
      const l1 = luminance(markerFg);
      const l2 = luminance(clipBg);
      return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
    });
    expect(trimMarkerContrast).toBeGreaterThanOrEqual(3.0);

    // Restore zoom so normal clip drag & trim handles are comfortably separated
    await zoomRange.fill('26');

    // 5. Tier 3 Esc -> pointerup rollback on clip drag and trim gesture
    const targetClip = page.locator('.vw-dir-clip').nth(2);
    await targetClip.scrollIntoViewIfNeeded();
    await targetClip.click();
    await expect(targetClip).toHaveClass(/is-sel/);
    const clipDragBefore = await targetClip.boundingBox();
    expect(clipDragBefore).not.toBeNull();
    await page.mouse.move(clipDragBefore!.x + clipDragBefore!.width / 2, clipDragBefore!.y + clipDragBefore!.height / 2);
    await page.mouse.down();
    await page.mouse.move(clipDragBefore!.x + clipDragBefore!.width / 2 + 78, clipDragBefore!.y + clipDragBefore!.height / 2, {
      steps: 4,
    });
    await page.keyboard.press('Escape');
    await page.mouse.up();
    const clipDragAfter = await targetClip.boundingBox();
    expect(Math.abs((clipDragAfter?.x ?? 0) - (clipDragBefore?.x ?? 0))).toBeLessThanOrEqual(2);
    await expect(targetClip).toHaveClass(/is-sel/);

    const trimRight = targetClip.locator('.vw-dir-clip-trim.is-r');
    await trimRight.scrollIntoViewIfNeeded();
    await assertMin24HitTarget(trimRight, 'target-trim-right-hit');
    const trimBox = await trimRight.boundingBox();
    expect(trimBox?.width ?? 0).toBeGreaterThanOrEqual(24.0);
    expect(trimBox?.height ?? 0).toBeGreaterThanOrEqual(24.0);
    const durBeforeEscTrim = Number(await trimRight.getAttribute('aria-valuenow'));
    await page.mouse.move(trimBox!.x + trimBox!.width / 2, trimBox!.y + trimBox!.height / 2);
    await page.mouse.down();
    await page.mouse.move(trimBox!.x + 60, trimBox!.y + trimBox!.height / 2, { steps: 4 });
    await page.keyboard.press('Escape');
    await page.mouse.up();
    const durAfterEscTrim = Number(await trimRight.getAttribute('aria-valuenow'));
    expect(durAfterEscTrim).toBe(durBeforeEscTrim);

    // Keyboard trim arrow adjustment
    await trimRight.focus();
    await page.keyboard.press('ArrowRight');
    const durAfterArrow = Number(await trimRight.getAttribute('aria-valuenow'));
    expect(durAfterArrow).toBeGreaterThan(durBeforeEscTrim);

    // 5b. Keyboard-only Inspector clip `in` trim & Monitor layer x/y/w/h/scaleX/scaleY transform controls
    if (isMobile) {
      await page.locator('.titlebar .tb-overflow-btn').click();
      await page.locator('.tb-overflow-menu [role="menuitem"]', { hasText: '展开 / 收起右栏' }).click();
    }
    const rightSlot = page.locator('.right-slot');
    await expect(rightSlot).toBeVisible();
    const inspectorTab = rightSlot.getByRole('tab', { name: '属性与生成' });
    if ((await inspectorTab.count()) > 0) {
      await inspectorTab.click();
    }
    const inInput = rightSlot.locator('input[aria-label="素材入点 (秒)"]');
    await inInput.scrollIntoViewIfNeeded();
    await expect(inInput).toBeVisible();
    const inBefore = Number(await inInput.inputValue());
    const incInBtn = rightSlot.getByRole('button', { name: '增大素材入点 (秒)' });
    await incInBtn.focus();
    await page.keyboard.press('Enter');
    await expect.poll(async () => Number(await inInput.inputValue())).toBeGreaterThan(inBefore);

    const xInput = rightSlot.locator('input[aria-label="横坐标 X"]');
    const scaleXInput = rightSlot.locator('input[aria-label="横向缩放"]');
    await expect(xInput).toBeVisible();
    await expect(scaleXInput).toBeVisible();
    const selBoxBeforeInspector = await selOverlayBox.boundingBox();
    expect(selBoxBeforeInspector).not.toBeNull();
    const incXBtn = rightSlot.getByRole('button', { name: '增大横坐标 X' });
    await incXBtn.focus();
    await page.keyboard.press('Enter');
    await expect
      .poll(async () => (await selOverlayBox.boundingBox())?.x ?? 0)
      .toBeGreaterThan(selBoxBeforeInspector!.x);
    const selBoxAfterX = await selOverlayBox.boundingBox();

    const incScaleXBtn = rightSlot.getByRole('button', { name: '增大横向缩放' });
    await incScaleXBtn.focus();
    await page.keyboard.press('Enter');
    await expect
      .poll(async () => (await selOverlayBox.boundingBox())?.width ?? 0)
      .toBeGreaterThan(selBoxAfterX!.width);
    if (isMobile) {
      await page.locator('.titlebar .tb-overflow-btn').click();
      await page.locator('.tb-overflow-menu [role="menuitem"]', { hasText: '展开 / 收起右栏' }).click();
    }

    // 6. Muted track contrast: opacity === 1, explicit mute badge visible, zero axe color-contrast violations
    const muteBtn = page.locator('.vw-dir-th button[title="轨道静音"]').first();
    await muteBtn.click();
    const offTrack = page.locator('.vw-dir-track.is-off').first();
    await expect(offTrack).toBeVisible();
    const offOpacity = await offTrack.evaluate((el) => getComputedStyle(el).opacity);
    expect(offOpacity).toBe('1');
    await expect(offTrack.locator('.vw-dir-track-status-badge')).toContainText('已静音');
    await assertSpaceA11yAndGeometry(page, testInfo, 'director-muted-track');

    // Positive control: Delete removes selected clip when DirectorStage is focused
    const clipCountNow = await page.locator('.vw-dir-clip').count();
    const lastClip = page.locator('.vw-dir-clip').last();
    await lastClip.click();
    await expect(lastClip).toHaveClass(/is-sel/);
    await page.keyboard.press('Delete');
    await expect(page.locator('.vw-dir-clip')).toHaveCount(clipCountNow - 1);

    // 7. ExportDialog focus-in, strict axe, and Esc focus restore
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

    expect(errors).toEqual([]);
  });
});
