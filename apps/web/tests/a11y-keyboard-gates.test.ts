import { readWorkbenchSource } from './readWorkbenchSource.ts';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, it } from 'node:test';
import {
  applyLeftCompactChange,
  applyRightCollapsedChange,
  applyVideoDrawerChange,
  applyViewportBreakpoints,
  createInitialResponsiveLayoutState,
  isImeComposingEvent,
  resolveEffectiveLayout,
  toggleFocusModeState,
} from '../src/app/contexts/shellLayoutState.ts';
import { RULER_LEAD_IN } from '../src/studios/video/director/timelinePreview.ts';

const WEB_ROOT = resolve(import.meta.dirname, '..');

function readText(relPath: string): string {
  return readFileSync(resolve(WEB_ROOT, relPath), 'utf8');
}

function hexToRgb(hex: string): [number, number, number] {
  const clean = hex.replace('#', '').trim();
  return [
    Number.parseInt(clean.slice(0, 2), 16),
    Number.parseInt(clean.slice(2, 4), 16),
    Number.parseInt(clean.slice(4, 6), 16),
  ];
}

function relativeLuminance(rgb: [number, number, number]): number {
  const linear = rgb.map((c) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * linear[0]! + 0.7152 * linear[1]! + 0.0722 * linear[2]!;
}

function contrastRatio(hexA: string, hexB: string): number {
  const la = relativeLuminance(hexToRgb(hexA));
  const lb = relativeLuminance(hexToRgb(hexB));
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

describe('Shell layout state ephemeral focus mode and breakpoint isolation', () => {
  it('keeps Shift+\\ focus mode purely ephemeral across persisted prefs, breakpoint resizes, and Studio switching', () => {
    const prefRightCollapsed = true;
    const initial = createInitialResponsiveLayoutState(false, false);

    assert.equal(initial.isFocusMode, false);
    assert.deepEqual(resolveEffectiveLayout(initial, prefRightCollapsed), {
      leftCompact: false,
      rightCollapsed: true,
      videoDrawerCollapsed: false,
    });

    // Enter focus mode via Shift+\: ephemeral overrides collapse all drawers without mutating persisted pref
    const entered = toggleFocusModeState(initial);
    assert.equal(entered.isFocusMode, true);
    assert.deepEqual(resolveEffectiveLayout(entered, prefRightCollapsed), {
      leftCompact: true,
      rightCollapsed: true,
      videoDrawerCollapsed: true,
    });

    // Simulate resize across narrow/mobile breakpoint (1440 -> 390 -> 1440) while isFocusMode is active
    const mobileState = applyViewportBreakpoints(entered, {
      narrowViewport: true,
      mobileViewport: true,
    });
    assert.equal(mobileState.isFocusMode, true);
    assert.deepEqual(resolveEffectiveLayout(mobileState, prefRightCollapsed), {
      leftCompact: true,
      rightCollapsed: true,
      videoDrawerCollapsed: true,
    });

    const restoredDesktop = applyViewportBreakpoints(mobileState, {
      narrowViewport: false,
      mobileViewport: false,
    });
    assert.equal(restoredDesktop.isFocusMode, true);

    // Exit focus mode via Shift+\: restores pre-focus layout cleanly with untouched prefRightCollapsed=true
    const exited = toggleFocusModeState(restoredDesktop);
    assert.equal(exited.isFocusMode, false);
    assert.deepEqual(resolveEffectiveLayout(exited, prefRightCollapsed), {
      leftCompact: false,
      rightCollapsed: true,
      videoDrawerCollapsed: false,
    });
  });

  it('auto-collapses right panel below desktop threshold without corrupting persisted preference', () => {
    const prefRightCollapsed = false;
    const desktop = createInitialResponsiveLayoutState(false, false);
    assert.equal(resolveEffectiveLayout(desktop, prefRightCollapsed).rightCollapsed, false);

    // Shrink to 390px mobile: right & left collapse ephemerally, persisted stays false
    const mobile = applyViewportBreakpoints(desktop, {
      narrowViewport: true,
      mobileViewport: true,
    });
    assert.equal(resolveEffectiveLayout(mobile, prefRightCollapsed).rightCollapsed, true);
    assert.equal(resolveEffectiveLayout(mobile, prefRightCollapsed).leftCompact, true);
    assert.equal(resolveEffectiveLayout(mobile, prefRightCollapsed).videoDrawerCollapsed, true);

    // Manual override on mobile only writes narrowRightOverride, never persisted pref
    const manualMobileRight = applyRightCollapsedChange(mobile, prefRightCollapsed, false);
    assert.equal(manualMobileRight.persistPrefRightCollapsed, null);
    assert.equal(resolveEffectiveLayout(manualMobileRight.state, prefRightCollapsed).rightCollapsed, false);

    // Expand back to 1440px desktop: right expands again from untouched persisted preference
    const backDesktop = applyViewportBreakpoints(manualMobileRight.state, {
      narrowViewport: false,
      mobileViewport: false,
    });
    assert.equal(resolveEffectiveLayout(backDesktop, prefRightCollapsed).rightCollapsed, false);
    assert.equal(resolveEffectiveLayout(backDesktop, prefRightCollapsed).leftCompact, false);
    assert.equal(resolveEffectiveLayout(backDesktop, prefRightCollapsed).videoDrawerCollapsed, false);
  });

  it('keeps manual panel toggles isolated while in focusMode and persists only explicit desktop toggles outside focusMode', () => {
    const prefRightCollapsed = false;
    let state = createInitialResponsiveLayoutState(false, false);
    state = toggleFocusModeState(state);
    assert.equal(state.isFocusMode, true);

    // Manual panel changes during focus mode update ephemeral focusOverrides without touching persisted pref
    const rightToggle = applyRightCollapsedChange(state, prefRightCollapsed, (prev) => !prev);
    state = rightToggle.state;
    assert.equal(rightToggle.persistPrefRightCollapsed, null);
    assert.equal(resolveEffectiveLayout(state, prefRightCollapsed).rightCollapsed, false);

    state = applyLeftCompactChange(state, prefRightCollapsed, false);
    state = applyVideoDrawerChange(state, prefRightCollapsed, false);
    assert.deepEqual(resolveEffectiveLayout(state, prefRightCollapsed), {
      leftCompact: false,
      rightCollapsed: false,
      videoDrawerCollapsed: false,
    });

    // Exiting focus mode restores original desktop snapshot
    state = toggleFocusModeState(state);
    assert.deepEqual(resolveEffectiveLayout(state, prefRightCollapsed), {
      leftCompact: false,
      rightCollapsed: false,
      videoDrawerCollapsed: false,
    });

    // Outside focus mode on desktop, explicit toggles return persistPrefRightCollapsed
    const explicitRight = applyRightCollapsedChange(state, prefRightCollapsed, true);
    assert.equal(explicitRight.persistPrefRightCollapsed, true);
  });
});

describe('IME composition guard helper', () => {
  it('blocks commit keys during composition across nativeEvent, standard isComposing, keyCode 229, and ref flag', () => {
    assert.equal(isImeComposingEvent({ isComposing: true }), true);
    assert.equal(isImeComposingEvent({ nativeEvent: { isComposing: true } }), true);
    assert.equal(isImeComposingEvent({ keyCode: 229 }), true);
    assert.equal(isImeComposingEvent({}, true), true);
    assert.equal(
      isImeComposingEvent({ isComposing: false, keyCode: 13, nativeEvent: { isComposing: false } }, false),
      false,
    );
  });
});

describe('Accessibility & geometry source invariants', () => {
  it('keeps static timeline trim marker contrast >= 3.0:1 and non-overlapping 24px hitzones on 22px short clips', () => {
    const tokensCss = readText('src/design/tokens.css');
    const directorCss = readText('src/design/video-director.css');

    const mutedMatch = tokensCss.match(/--muted:\s*(#[0-9a-fA-F]{6})/);
    const cardMatch = tokensCss.match(/--surface-card:\s*(#[0-9a-fA-F]{6})/);
    assert.ok(mutedMatch?.[1], 'tokens.css should define --muted');
    assert.ok(cardMatch?.[1], 'tokens.css should define --surface-card');

    const ratio = contrastRatio(mutedMatch[1], cardMatch[1]);
    assert.ok(ratio >= 3.0, `Expected trim marker contrast >= 3.0:1, got ${ratio.toFixed(2)}:1`);

    assert.match(directorCss, /\.vw-dir-clip-trim\s*\{[\s\S]*?width:\s*24px;/);
    assert.match(directorCss, /\.vw-dir-clip-trim\.is-l\s*\{\s*left:\s*-16px;/);
    assert.match(directorCss, /\.vw-dir-clip-trim\.is-r\s*\{\s*right:\s*-16px;/);
    assert.ok(RULER_LEAD_IN >= 16, `Expected RULER_LEAD_IN >= 16, got ${RULER_LEAD_IN}`);
  });

  it('wires foreground-exclusive Esc, unified overlay inert root, 320px FloatingEditor clamping, and Tier 3 resize rollback', () => {
    const shellNav = readWorkbenchSource('app/contexts/ShellNavigationContext.tsx');
    const gestures = readText('src/studios/video/canvas/useCanvasGestures.ts');
    const floatingEditor = readText('src/studios/video/components/FloatingEditor.tsx');
    const editorsCss = readText('src/design/video-editors.css');

    assert.ok(shellNav.includes("'engines-context-menu'"));
    assert.ok(shellNav.includes("'asset-empty-trash'"));
    assert.ok(shellNav.includes("'timeline-gesture'"));
    assert.ok(shellNav.includes('isEntryForegroundEligible'));

    assert.match(gestures, /activeGestureCleanupRef\.current\s*=\s*onCancel/);
    assert.match(floatingEditor, /Math\.min\(minWidth,\s*hostW\)/);
    assert.match(editorsCss, /min-width:\s*min\(320px,\s*100%\)/);
  });
});
