import AxeBuilder from '@axe-core/playwright';
import { expect, type Locator, type Page, type TestInfo } from '@playwright/test';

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

export async function assertSpaceA11yAndGeometry(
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

  // This shell is single-frame. Run axe in its existing WebView2 target so
  // report generation cannot open an about:blank window.
  const results = await new AxeBuilder({ page })
    .setLegacyMode()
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

export async function openTitleBarAction(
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

export async function dispatchImeComposingEnter(locator: Locator): Promise<void> {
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

export async function dispatchInternalImeEscape(locator: Locator): Promise<{ defaultPrevented: boolean }> {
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

export async function dispatchRepeatEscape(locator: Locator): Promise<void> {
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

export async function assertMin24HitTarget(locator: Locator, label: string): Promise<void> {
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

export async function assertActionBarClearance(page: Page) {
  const bar = page.locator('.vw-actbar');
  await expect(bar).toBeVisible();
  const collisions = await bar.evaluate(el => {
    const barRect = el.getBoundingClientRect();
    const stage = document.querySelector('.vw-figstage')!.getBoundingClientRect();
    return Array.from(document.querySelectorAll('.vw-node-outer-title, .vw-glabel, .vw-handle'))
      .filter(label => {
        const rect = label.getBoundingClientRect();
        return Math.max(rect.left, stage.left, barRect.left) < Math.min(rect.right, stage.right, barRect.right)
          && Math.max(rect.top, stage.top, barRect.top) < Math.min(rect.bottom, stage.bottom, barRect.bottom);
      }).map(label => label.textContent);
  });
  expect(collisions).toEqual([]);
}

/** Verify a full 24px square, then deliver a real pointer click to each control. */
export async function assertDistinctPointerTargets(page: Page, targets: Locator) {
  const boxes = [];
  for (const target of await targets.all()) {
    await target.scrollIntoViewIfNeeded();
    const box = (await target.boundingBox())!;
    expect(box.width).toBeGreaterThanOrEqual(24);
    expect(box.height).toBeGreaterThanOrEqual(24);
    for (const other of boxes) {
      const overlapX = Math.min(other.x + other.width, box.x + box.width) - Math.max(other.x, box.x);
      const overlapY = Math.min(other.y + other.height, box.y + box.height) - Math.max(other.y, box.y);
      expect(Math.min(overlapX, overlapY)).toBeLessThanOrEqual(0);
    }
    boxes.push(box);
    const reachable = await target.evaluate(el => {
      const r = el.getBoundingClientRect();
      const x = r.x + r.width / 2, y = r.y + r.height / 2;
      return [-11.99, 0, 11.99].every(dx => [-11.99, 0, 11.99].every(dy =>
        el.contains(document.elementFromPoint(x + dx, y + dy))));
    });
    expect(reachable, await target.getAttribute('class') ?? 'pointer target').toBe(true);
    await target.evaluate(el => {
      el.removeAttribute('data-pointer-hit');
      el.addEventListener('pointerdown', ev => {
        if (ev.isTrusted) el.setAttribute('data-pointer-hit', 'true');
      }, { once: true });
    });
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    await expect(target).toHaveAttribute('data-pointer-hit', 'true');
  }
}

export function createErrorCollector(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(`console.error: ${msg.text()}`);
  });
  return errors;
}
