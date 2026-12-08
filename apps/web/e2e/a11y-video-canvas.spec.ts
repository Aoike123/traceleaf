import * as fs from 'node:fs';
import * as path from 'node:path';
import { expect, test } from './tauri-fixture.ts';
import {
  assertActionBarClearance,
  assertMin24HitTarget,
  assertSpaceA11yAndGeometry,
  createErrorCollector,
  dispatchImeComposingEnter,
  dispatchInternalImeEscape,
} from './a11y-helpers.ts';

function videoWorkspacePath(relativePath: string): string {
  const root = process.env.MERIDIAN_E2E_VIDEO_WS?.trim();
  if (!root) {
    throw new Error('MERIDIAN_E2E_VIDEO_WS is required for the real video-demo fixture');
  }
  return path.join(root, ...relativePath.split('/'));
}

test.describe('WCAG 2.2 AA & Keyboard Ergonomics — video canvas', () => {
  test('Escape before the first drag frame preserves selection, position and both history stacks', async ({ page }) => {
    await page.locator('.left-rail').getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频导演' }).first().click();
    const stage = page.locator('.vw-figstage');
    // Keyboard fit must arrive at its settled transform in the activation task.
    await page.getByRole('button', { name: '缩小画布' }).click();
    const fit = page.locator('.vw-canvas-hud-bottom button', { hasText: '全览适应' });
    const cam = stage.locator('.vw-cam');
    const beforeFit = await cam.evaluate(el => el.style.transform);
    await fit.evaluate(button => {
      document.addEventListener('click', () => {
        button.dataset.fitAtClick = document.querySelector<HTMLElement>('.vw-cam')!.style.transform;
      }, { once: true });
    });
    await fit.press('Enter');
    const atClick = await fit.getAttribute('data-fit-at-click');
    expect(atClick).toMatch(/^translate\(/);
    expect(atClick).not.toBe(beforeFit);
    await cam.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    expect(await cam.evaluate(el => el.style.transform)).toBe(atClick);

    const node = stage.locator('.vw-node').first();
    await node.focus();
    await page.keyboard.press('Space');
    await expect(node).toHaveClass(/is-sel/);
    const position = () => node.evaluate(el => [Number.parseFloat(el.style.left), Number.parseFloat(el.style.top)]);
    const [x, y] = await position();
    await stage.press('ArrowRight');
    await stage.press('ArrowDown');
    await stage.press('Control+z');
    await expect.poll(position).toEqual([x + 1, y]);

    // All four dispatches share one JS task. No animation frame or passive React
    // effect can intervene between pointerdown, queued movement and Escape.
    const consumed = await node.evaluate(el => {
      const { left, top } = el.getBoundingClientRect();
      const pointer = (type: string, dx: number) => new PointerEvent(type, {
        bubbles: true, cancelable: true, isPrimary: true, pointerId: 41, button: 0,
        buttons: type === 'pointerup' ? 0 : 1, clientX: left + 10 + dx, clientY: top + 10,
      });
      el.dispatchEvent(pointer('pointerdown', 0));
      el.dispatchEvent(pointer('pointermove', 80));
      const escape = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
      el.dispatchEvent(escape);
      el.dispatchEvent(pointer('pointerup', 80));
      return escape.defaultPrevented;
    });
    expect(consumed).toBe(true);
    await expect(node).toHaveClass(/is-sel/);
    expect(await position()).toEqual([x + 1, y]);
    await stage.press('Control+Shift+z');
    await expect.poll(position).toEqual([x + 1, y + 1]);
    await stage.press('Control+z');
    await expect.poll(position).toEqual([x + 1, y]);
    await stage.press('Control+z');
    await expect.poll(position).toEqual([x, y]);
  });

  test('a disk revision conflict keeps the local draft through Escape until discard is confirmed', async ({ page }) => {
    await page.locator('.left-rail').getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频导演' }).first().click();
    const script = page.locator('[data-node-id="node_script"]');
    await script.press('Enter');
    const editor = page.locator('.vw-floating-editor');
    const field = editor.locator('textarea');
    await expect(field).toBeEditable();
    const file = videoWorkspacePath('script/intro.md');
    const original = fs.readFileSync(file, 'utf8');
    const draft = original + '\nLocal draft';
    const disk = original + '\nIndependent disk edit';
    await field.fill(draft);
    fs.writeFileSync(file, disk);
    try {
      await editor.getByRole('button', { name: '保存更改' }).click();
      await expect(editor.getByTestId('doc-conflict-banner')).toBeVisible();
      await field.press('Escape');
      await expect(field).toHaveValue(draft);
      await editor.getByRole('button', { name: '继续编辑' }).click();
      await field.fill(draft + '!');
      await editor.getByRole('button', { name: '放弃修改并关闭' }).click();
      await expect(field).toHaveValue(draft + '!');
      await editor.getByRole('button', { name: '确认放弃草稿' }).click();
      await expect(editor).toHaveCount(0);
      expect(fs.readFileSync(file, 'utf8')).toBe(disk);
      await script.press('Enter');
      await expect(field).toHaveValue(disk);
      await field.press('Escape');
    } finally {
      fs.writeFileSync(file, original);
    }
  });

  test('Video Canvas foreground-exclusive Esc, 0.25x zoom >= 24px targets, keyboard edges/stale badge, 320px FloatingEditor zero-clipping, IME replies, and resize Esc->pointerup rollback', async ({
    page,
  }, testInfo) => {
    const errors = createErrorCollector(page);
    await expect(page.locator('.titlebar')).toBeVisible();
    const viewport = page.viewportSize();
    const isMobile = Boolean(viewport && viewport.width <= 768);
    const leftRail = page.locator('.left-rail');

    // Switch to Video Studio
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频导演' }).first().click();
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
    await glabel.locator('.vw-group-toggle').dblclick();
    const grpInput = page.locator('input[aria-label="重命名分组"]');
    await expect(grpInput).toBeVisible();
    await dispatchImeComposingEnter(grpInput);
    await expect(grpInput).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(grpInput).toHaveCount(0);

    await glabel.getByRole('button', { name: /重命名分组/ }).press('Enter');
    await expect(grpInput).toBeFocused();
    await grpInput.fill('叙事组');
    await grpInput.press('Enter');
    await expect(glabel).toContainText('叙事组');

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
    const groupHeaderSize = await glabel.boundingBox();
    expect(groupHeaderSize?.width ?? 0).toBeGreaterThanOrEqual(24);
    expect(groupHeaderSize?.height ?? 0).toBeGreaterThanOrEqual(24);
    await assertActionBarClearance(page);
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
    await page.getByRole('button', { name: '放大画布' }).click();
    await expect.poll(() => page.locator('.vw-cam').evaluate(el => (el as HTMLElement).style.transform))
      .toMatch(/^translate\(.*\) scale\(1\.15\)$/);
    await assertActionBarClearance(page);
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
    expect((await dispatchInternalImeEscape(replyInput)).defaultPrevented).toBe(false);
    await expect(page.locator('.vw-pop').filter({ has: replyInput })).toBeVisible();
    await expect(replyInput).toHaveValue('审片补充中文回复');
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
    const dragStart = await docNode.evaluate(el => {
      const r = el.getBoundingClientRect();
      const x = r.x + r.width / 2, y = r.y + r.height / 2;
      const hit = document.elementFromPoint(x, y);
      if (!el.contains(hit) || hit?.closest('button, .vw-handle')) {
        throw new Error(`Card centre intercepted by ${hit?.className}`);
      }
      return { x, y };
    });
    await page.mouse.move(dragStart.x, dragStart.y);
    await page.mouse.down();
    await page.mouse.move(dragStart.x + 80, dragStart.y + 50, { steps: 4 });
    await expect.poll(async () => {
      const during = (await docNode.boundingBox())!;
      return Math.max(Math.abs(during.x - boxBeforeDrag!.x), Math.abs(during.y - boxBeforeDrag!.y));
    }).toBeGreaterThan(20);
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

    const grip = floatingEditor.locator('.vw-floating-editor-resize');
    const frameSize = () => floatingEditor.evaluate(el => [el.style.width, el.style.height]);
    const beforeSteps = await frameSize();
    await floatingEditor.getByRole('button', { name: '调整编辑器尺寸' }).press('Enter');
    const sizeDialog = page.getByRole('dialog', { name: '调整编辑器尺寸' });
    await sizeDialog.getByRole('button', { name: '缩小高度' }).press('Enter');
    await expect.poll(async () => parseFloat((await frameSize())[1]!)).toBeCloseTo(parseFloat(beforeSteps[1]!) - 16);
    await sizeDialog.getByRole('button', { name: '增大高度' }).click();
    await sizeDialog.press('Escape');
    await expect(sizeDialog).toHaveCount(0);
    const initialSize = await frameSize();
    expect(initialSize).toEqual(beforeSteps);
    const panelBox = (await floatingEditor.boundingBox())!;
    const gripBox = (await grip.boundingBox())!;
    const gripX = gripBox.x + gripBox.width / 2;
    const gripY = gripBox.y + gripBox.height / 2;
    await grip.evaluate(el => {
      el.addEventListener('pointerdown', event => {
        el.dataset.capturedId = String((event as PointerEvent).pointerId);
      }, { once: true });
    });
    await page.mouse.move(gripX, gripY);
    await page.mouse.down();
    await page.mouse.move(gripX, gripY - 40);
    await expect.poll(async () => (await floatingEditor.boundingBox())!.height).toBeCloseTo(panelBox.height - 40, 0);
    expect(await frameSize()).toEqual(initialSize);
    await grip.evaluate(el => el.dispatchEvent(new PointerEvent('pointercancel', {
      pointerId: Number(el.dataset.capturedId), bubbles: true,
    })));
    await page.mouse.up();
    expect(await frameSize()).toEqual(initialSize);
    expect((await floatingEditor.boundingBox())!.height).toBeCloseTo(panelBox.height, 0);
    await page.mouse.move(gripX, gripY);
    await page.mouse.down();
    await page.mouse.move(gripX, gripY - 40);
    await page.mouse.up();
    await expect.poll(async () => Number.parseFloat((await frameSize())[1]!))
      .toBeCloseTo(Number.parseFloat(initialSize[1]!) - 40, 0);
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

    // Failed save preserves edited draft and keeps FloatingEditor open with alert.
    // Flip the real workspace document to read-only so the kernel's atomic rename
    // fails with a genuine non-CAS I/O error; restore it before the retry save.
    const docTextarea = floatingEditor.locator('textarea');
    await expect(docTextarea).toBeVisible();
    const originalDocText = await docTextarea.inputValue();
    const draftDocText = `${originalDocText}\n\n[草稿保留校验]`;
    await docTextarea.fill(draftDocText);
    const scriptDocPath = videoWorkspacePath('script/intro.md');
    const originalMode = fs.statSync(scriptDocPath).mode & 0o777;
    fs.chmodSync(scriptDocPath, 0o444);
    try {
      await saveBtn.click();
      const saveAlert = floatingEditor.locator('[role="alert"]');
      await expect(saveAlert).toBeVisible();
      await expect(saveAlert).toContainText(
        /Access is denied|permission denied|拒绝访问|os error 5|EACCES|EPERM/i,
      );
      await expect(floatingEditor).toBeVisible();
      await expect(docTextarea).toHaveValue(draftDocText);
    } finally {
      fs.chmodSync(scriptDocPath, originalMode);
    }
    await closeBtn.click();
    await expect(floatingEditor).toHaveCount(0);
    await scriptNode.dblclick();
    await expect(floatingEditor).toBeVisible();
    await expect(floatingEditor.locator('textarea')).toHaveValue(draftDocText);
    await page.keyboard.press('Escape');
    await expect(floatingEditor).toHaveCount(0);

    await page.locator('.vw-canvas-hud-bottom button', { hasText: '全览适应' }).click();
    await page.waitForTimeout(280);
    // The real video-demo workspace exposes a single editable markdown document
    // (script/intro.md); re-open it and verify the FloatingEditor text surface
    // keeps its measured geometry and a11y contract across remounts.
    const textDocNode = page.locator('.vw-node', { hasText: '定稿脚本' }).first();
    await expect(textDocNode).toBeVisible();
    await textDocNode.dblclick();
    await expect(floatingEditor).toBeVisible();
    await assertSpaceA11yAndGeometry(page, testInfo, 'node-doc-text-remount');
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
});
