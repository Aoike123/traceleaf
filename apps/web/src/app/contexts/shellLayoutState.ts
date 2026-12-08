/**
 * Pure ephemeral layout & foreground Escape-layer helpers for ShellNavigationContext.
 * Keeps Shift+\ focus mode and responsive breakpoint auto-collapse strictly isolated
 * from persisted desktop preferences (`useLocalPreference`).
 */

export interface FocusOverrides {
  leftCompact: boolean;
  rightCollapsed: boolean;
  videoDrawerCollapsed: boolean;
}

export interface ResponsiveLayoutState {
  desktopLeftCompact: boolean;
  desktopVideoDrawerCollapsed: boolean;
  narrowViewport: boolean;
  mobileViewport: boolean;
  narrowRightOverride: boolean | null;
  narrowVideoDrawerOverride: boolean | null;
  mobileLeftOverride: boolean | null;
  isFocusMode: boolean;
  focusOverrides: FocusOverrides;
}

export interface EffectiveLayout {
  leftCompact: boolean;
  rightCollapsed: boolean;
  videoDrawerCollapsed: boolean;
}

export function createInitialResponsiveLayoutState(
  narrowViewport = false,
  mobileViewport = false,
): ResponsiveLayoutState {
  return {
    desktopLeftCompact: false,
    desktopVideoDrawerCollapsed: false,
    narrowViewport,
    mobileViewport,
    narrowRightOverride: null,
    narrowVideoDrawerOverride: null,
    mobileLeftOverride: null,
    isFocusMode: false,
    focusOverrides: {
      leftCompact: true,
      rightCollapsed: true,
      videoDrawerCollapsed: true,
    },
  };
}

export function resolveEffectiveLayout(
  state: ResponsiveLayoutState,
  prefRightCollapsed: boolean,
): EffectiveLayout {
  if (state.isFocusMode) {
    return { ...state.focusOverrides };
  }
  return {
    leftCompact: state.mobileViewport
      ? (state.mobileLeftOverride ?? true)
      : state.desktopLeftCompact,
    rightCollapsed: state.narrowViewport
      ? (state.narrowRightOverride ?? true)
      : prefRightCollapsed,
    videoDrawerCollapsed: state.narrowViewport
      ? (state.narrowVideoDrawerOverride ?? true)
      : state.desktopVideoDrawerCollapsed,
  };
}

export function toggleFocusModeState(state: ResponsiveLayoutState): ResponsiveLayoutState {
  if (!state.isFocusMode) {
    return {
      ...state,
      isFocusMode: true,
      focusOverrides: {
        leftCompact: true,
        rightCollapsed: true,
        videoDrawerCollapsed: true,
      },
    };
  }
  return {
    ...state,
    isFocusMode: false,
  };
}

export function applyViewportBreakpoints(
  state: ResponsiveLayoutState,
  next: { narrowViewport: boolean; mobileViewport: boolean },
): ResponsiveLayoutState {
  const narrowChanged = next.narrowViewport !== state.narrowViewport;
  const mobileChanged = next.mobileViewport !== state.mobileViewport;
  if (!narrowChanged && !mobileChanged) return state;
  return {
    ...state,
    narrowViewport: next.narrowViewport,
    mobileViewport: next.mobileViewport,
    narrowRightOverride: narrowChanged ? null : state.narrowRightOverride,
    narrowVideoDrawerOverride: narrowChanged ? null : state.narrowVideoDrawerOverride,
    mobileLeftOverride: mobileChanged ? null : state.mobileLeftOverride,
  };
}

export function applyLeftCompactChange(
  state: ResponsiveLayoutState,
  prefRightCollapsed: boolean,
  next: boolean | ((prev: boolean) => boolean),
): ResponsiveLayoutState {
  const current = resolveEffectiveLayout(state, prefRightCollapsed).leftCompact;
  const resolved = typeof next === 'function' ? next(current) : next;
  if (state.isFocusMode) {
    return {
      ...state,
      focusOverrides: { ...state.focusOverrides, leftCompact: resolved },
    };
  }
  if (state.mobileViewport) {
    return {
      ...state,
      mobileLeftOverride: resolved,
    };
  }
  return {
    ...state,
    desktopLeftCompact: resolved,
  };
}

export function applyVideoDrawerChange(
  state: ResponsiveLayoutState,
  prefRightCollapsed: boolean,
  next: boolean | ((prev: boolean) => boolean),
): ResponsiveLayoutState {
  const current = resolveEffectiveLayout(state, prefRightCollapsed).videoDrawerCollapsed;
  const resolved = typeof next === 'function' ? next(current) : next;
  if (state.isFocusMode) {
    return {
      ...state,
      focusOverrides: { ...state.focusOverrides, videoDrawerCollapsed: resolved },
    };
  }
  if (state.narrowViewport) {
    return {
      ...state,
      narrowVideoDrawerOverride: resolved,
    };
  }
  return {
    ...state,
    desktopVideoDrawerCollapsed: resolved,
  };
}

export function applyRightCollapsedChange(
  state: ResponsiveLayoutState,
  prefRightCollapsed: boolean,
  next: boolean | ((prev: boolean) => boolean),
): { state: ResponsiveLayoutState; persistPrefRightCollapsed: boolean | null } {
  const current = resolveEffectiveLayout(state, prefRightCollapsed).rightCollapsed;
  const resolved = typeof next === 'function' ? next(current) : next;
  if (state.isFocusMode) {
    return {
      state: {
        ...state,
        focusOverrides: { ...state.focusOverrides, rightCollapsed: resolved },
      },
      persistPrefRightCollapsed: null,
    };
  }
  if (state.narrowViewport) {
    return {
      state: {
        ...state,
        narrowRightOverride: resolved,
      },
      persistPrefRightCollapsed: null,
    };
  }
  return {
    state,
    persistPrefRightCollapsed: resolved,
  };
}

export function isImeComposingEvent(
  e: {
    nativeEvent?: { isComposing?: boolean } | null;
    isComposing?: boolean;
    keyCode?: number;
    target?: EventTarget | null;
  },
  composingRefCurrent = false,
): boolean {
  const targetComposing =
    typeof Element !== 'undefined' &&
    e.target instanceof Element &&
    Boolean(e.target.closest('[data-ime-composing="true"]'));
  const activeComposing =
    typeof document !== 'undefined' &&
    Boolean(document.activeElement?.closest?.('[data-ime-composing="true"]'));
  return Boolean(
    composingRefCurrent ||
      targetComposing ||
      activeComposing ||
      e.nativeEvent?.isComposing ||
      e.isComposing ||
      e.keyCode === 229,
  );
}
