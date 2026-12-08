import { expect, type Locator } from '@playwright/test';

interface ProbeWindow extends Window {
  releaseLedger?: () => void;
}

// Hold delivery of the real kernel response while the drill finishes opening.
export async function holdLedgerResponse(stage: Locator) {
  await stage.evaluate(() => {
    const original = window.fetch;
    const gate = new Promise<void>(resolve => { (window as ProbeWindow).releaseLedger = resolve; });
    window.fetch = async (...args) => {
      const result = original.apply(window, args);
      const input = args[0];
      if (new URL(input instanceof Request ? input.url : String(input), location.href)
        .pathname.endsWith('/get_quota_cycle_drill')) {
        window.fetch = original;
        await gate;
      }
      return result;
    };
  });
}

export async function checkLedgerFrames(stage: Locator) {
  const back = stage.locator('.cy-drill-head button');
  await expect(back).toBeFocused();
  await expect(stage.locator('.cy-seg-list')).toHaveAttribute('aria-busy', 'true');
  const readings = await stage.evaluate(async el => {
    const drill = el.querySelector<HTMLElement>('.cy-drill')!;
    await Promise.all(drill.getAnimations().map(animation => animation.finished));
    const button = drill.querySelector('button')!;
    const list = drill.querySelector('.cy-seg-list')!;
    const origins = new Map<Element, DOMRect>();
    let maxShift = 0, keptFocus = true, settledFrames = 0;
    const frame = () => new Promise<void>(done => requestAnimationFrame(() => done()));
    const start = performance.now();
    const listOrigin = list.getBoundingClientRect();
    for (let i = 0; settledFrames < 3 && performance.now() - start < 5000; i++) {
      await frame();
      keptFocus &&= document.activeElement === button;
      for (const control of drill.querySelectorAll('.cy-drill-head button, .cy-drill-meta, .cy-drill-stats, .seg-plot, .cy-seg-list, .cy-seg-row, .seg-foot')) {
        const rect = control.getBoundingClientRect();
        const origin = origins.get(control) ?? rect;
        origins.set(control, origin);
        maxShift = Math.max(maxShift, Math.abs(rect.x - origin.x), Math.abs(rect.y - origin.y));
      }
      const row = list.querySelector('button');
      if (row && list.getAttribute('aria-busy') === 'false') {
        const rect = row.getBoundingClientRect();
        maxShift = Math.max(maxShift, Math.abs(rect.y - listOrigin.y), Math.abs(rect.x - listOrigin.x));
        settledFrames++;
      }
      if (i === 2) (window as ProbeWindow).releaseLedger!();
    }
    delete (window as ProbeWindow).releaseLedger;
    return { keptFocus, maxShift, settledFrames };
  });
  await expect(stage.locator('.cy-drill-head')).toContainText('段级计费账本');
  expect(readings.settledFrames).toBe(3);
  expect(readings.keptFocus).toBe(true);
  expect(readings.maxShift).toBeLessThanOrEqual(1);
}
