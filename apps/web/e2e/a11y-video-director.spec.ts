import { expect, test } from './tauri-fixture.ts';
import {
  assertDistinctPointerTargets,
  assertMin24HitTarget,
  assertSpaceA11yAndGeometry,
  createErrorCollector,
  dispatchImeComposingEnter,
} from './a11y-helpers.ts';

test.describe('WCAG 2.2 AA & Keyboard Ergonomics — video director', () => {
  test('Video Director timeline 22px clip non-overlapping >=24px trim hitzones, >=3:1 contrast, Esc->pointerup rollback, splitter keyboard height, MonitorViewport IME, and ExportDialog', async ({
    page,
  }, testInfo) => {
    const errors = createErrorCollector(page);
    await expect(page.locator('.titlebar')).toBeVisible();
    const viewport = page.viewportSize();
    const isMobile = Boolean(viewport && viewport.width <= 768);
    const leftRail = page.locator('.left-rail');
    await leftRail.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频导演' }).first().click();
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
    await zoomRange.fill('26');
    await firstClip.press('Enter');
    const trimEnd = firstClip.locator('.vw-dir-clip-trim.is-r');
    for (let i = 0; i < 3; i++) await trimEnd.press('ArrowLeft');
    await expect(trimEnd).toHaveAttribute('aria-valuenow', '1.7');
    expect((await firstClip.boundingBox())!.width).toBeCloseTo(44.2, 1);
    await assertDistinctPointerTargets(page, firstClip.locator('.vw-dir-clip-trim'));
    for (let i = 0; i < 3; i++) await trimEnd.press('ArrowRight');
    await expect(trimEnd).toHaveAttribute('aria-valuenow', '2');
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
    if (isMobile) {
      const trigger = page.locator('.vw-track-menu-trigger').first();
      const header = page.locator('.vw-dir-th').first();
      for (const width of [320, 390, 420, 768]) {
        await page.setViewportSize({ width, height: viewport!.height });
        const nameWidth = await header.locator('span[title]').evaluate(el => el.getBoundingClientRect().width);
        expect(nameWidth).toBeGreaterThanOrEqual(44);
        expect(await header.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
        await expect(trigger).toBeVisible();
      }
      await page.setViewportSize(viewport!);
      await trigger.click();
      const muteItem = page.getByRole('menuitem', { name: '静音此轨道' });
      await expect(muteItem).toBeFocused();
      await muteItem.click();
      await expect(trigger).toBeFocused();
    } else {
      await muteBtn.click();
    }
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
