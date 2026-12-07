/**
 * Scoped focus restoration and immediate `inert` isolation for exiting popovers.
 */

export interface ScopedFocusRestoreOptions {
  trigger: HTMLElement | null;
  popover: HTMLElement | null;
  activeElement: Element | null;
  competingUiOpen?: boolean;
}

/**
 * Restores focus back to the popover's trigger ONLY if focus is still owned by the
 * closing popover (inside the popover, on the trigger itself, or fallen to body/null)
 * and no competing UI (e.g., CommandPalette or sibling popover) is opening.
 */
export function restoreFocusIfScoped({
  trigger,
  popover,
  activeElement,
  competingUiOpen = false,
}: ScopedFocusRestoreOptions): boolean {
  if (competingUiOpen || !trigger || !trigger.isConnected) {
    return false;
  }
  const focusOwnedByClosingPopover =
    activeElement === null ||
    activeElement.tagName === 'BODY' ||
    activeElement.tagName === 'HTML' ||
    activeElement === trigger ||
    (popover !== null && popover.contains(activeElement));
  if (!focusOwnedByClosingPopover) {
    return false;
  }
  trigger.focus();
  return true;
}

/**
 * Applies or removes native `inert` property + attribute immediately on DOM nodes
 * so exiting popovers cannot receive Tab focus during their exit transition.
 */
export function syncInertState(el: HTMLElement | null, inert: boolean): void {
  if (!el) return;
  const target = el as HTMLElement & { inert: boolean };
  target.inert = inert;
  if (inert) {
    el.setAttribute('inert', '');
  } else {
    el.removeAttribute('inert');
  }
}
