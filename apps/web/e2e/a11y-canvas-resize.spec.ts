import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test as base } from './tauri-fixture.ts';
import { assertActionBarClearance, assertDistinctPointerTargets } from './a11y-helpers.ts';

const test = base.extend<{ canvasFile: string }>({
  canvasFile: [async ({ page }, use) => {
    const file = path.join(process.env.MERIDIAN_E2E_VIDEO_WS!, 'canvas.json');
    const original = await readFile(file, 'utf8');
    try {
      await use(file);
    } finally {
      // Unload the editor and its debounced saves before restoring the shared workspace.
      await page.reload({ waitUntil: 'domcontentloaded' });
      await writeFile(file, original);
    }
  }, { auto: true }],
});

test('all eight minimum-card targets remain reachable at quarter zoom and support resize steps', async ({ page }) => {
  await page.locator('.left-rail').getByRole('button', { name: /部门\/员工切换/ }).click();
  await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频导演' }).first().click();
  const card = page.locator('[data-node-id="node_script"]');
  await card.press('Space');
  const zoom = page.getByRole('button', { name: '缩小画布' });
  for (let i = 0; i < 12; i++) await zoom.click();
  await expect(page.locator('.vw-canvas-hud-bottom button', { hasText: '25%' })).toBeVisible();
  await page.getByRole('button', { name: '调整节点尺寸' }).press('Enter');
  const dialog = page.getByRole('dialog', { name: '调整节点尺寸' });
  const size = () => card.evaluate(el => [parseFloat(el.style.width), parseFloat(el.style.height)]);
  const original = await size();
  for (const [direction, dw, dh] of [
    ['左上', 16, 16], ['上边', 0, 16], ['右上', 16, 16], ['右边', 16, 0],
    ['右下', 16, 16], ['下边', 0, 16], ['左下', 16, 16], ['左边', 16, 0],
  ] as const) {
    await dialog.getByRole('button', { name: '增大' + direction }).press('Enter');
    expect(await size()).toEqual([original[0]! + dw, original[1]! + dh]);
    await dialog.getByRole('button', { name: '缩小' + direction }).click();
    expect(await size()).toEqual(original);
  }
  const widthSteps = Math.ceil((original[0]! - 150) / 16);
  for (let i = 0; i < widthSteps; i++) await dialog.getByRole('button', { name: '缩小右边' }).click();
  const steps = Math.ceil((original[1]! - 76) / 16);
  for (let i = 0; i < steps; i++) await dialog.getByRole('button', { name: '缩小下边' }).click();
  await dialog.press('Escape');
  await expect(dialog).toHaveCount(0);
  expect((await card.boundingBox())!.width).toBeCloseTo(37.5, 1);
  expect((await card.boundingBox())!.height).toBeCloseTo(19, 1);
  await assertActionBarClearance(page);
  const handles = card.locator('.vw-handle');
  await expect(handles).toHaveCount(8);
  await assertDistinctPointerTargets(page, handles);
  for (let i = 0; i < steps + widthSteps; i++) await page.getByRole('button', { name: '撤销', exact: true }).click();
  expect(await size()).toEqual(original);
});

test('an oversized selection docks its action bar and leaves its edge handles clickable', async ({ page, canvasFile }) => {
  const doc = JSON.parse(await readFile(canvasFile, 'utf8'));
  const node = { ...doc.nodes[0], x: 0, y: 0, w: 400, h: 3200 };
  await writeFile(canvasFile, JSON.stringify({ ...doc, nodes: [node], edges: [], groups: [], comments: [] }));
  await page.getByRole('button', { name: /部门\/员工切换/ }).click();
  await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频导演' }).first().click();
  const card = page.locator('.vw-node');
  await expect(card).toHaveCount(1);
  await card.press('Space');
  await page.locator('.vw-canvas-hud-bottom button', { hasText: '全览适应' }).press('Enter');
  await expect(page.locator('.vw-canvas-hud-bottom button', { hasText: '25%' })).toBeVisible();
  const bar = page.locator('.vw-actbar');
  await expect(bar).toHaveCSS('position', 'static');
  const stageBox = (await page.locator('.vw-figstage').boundingBox())!;
  expect((await bar.boundingBox())!.y).toBeGreaterThanOrEqual(stageBox.y + stageBox.height);
  await assertActionBarClearance(page);
  await assertDistinctPointerTargets(page, card.locator('.vw-handle.is-e, .vw-handle.is-w'));
});
