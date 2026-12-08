/**
 * Scoped focus restoration and immediate `inert` isolation for exiting popovers.
 */

export interface ScopedFocusRestoreOptions {
  trigger: HTMLElement | null;
  popover: HTMLElement | null;
  activeElement: Element | null;
  competingUiOpen?: boolean;
}

export interface PopoverPresenceInput {
  open: boolean;
  rendered: boolean;
  reducedMotion: boolean;
}

export interface PopoverPresenceState {
  rendered: boolean;
  state: 'open' | 'closing';
  inert: boolean;
}

/**
 * Derives popover presence, data-state, and synchronous `inert` flag directly from render state
 * so closing popovers become `inert` on the same frame without waiting for an async effect tick.
 */
export function derivePopoverPresenceState({
  open,
  rendered,
  reducedMotion,
}: PopoverPresenceInput): PopoverPresenceState {
  if (open) {
    return { rendered: true, state: 'open', inert: false };
  }
  if (rendered && !reducedMotion) {
    return { rendered: true, state: 'closing', inert: true };
  }
  return { rendered: false, state: 'closing', inert: true };
}

/**
 * Verifies an async exit cleanup callback still belongs to the latest closed open-instance token
 * so rapid close -> reopen on the same frame can never unmount a newly opened popover.
 */
export function shouldCommitExitCleanup(
  currentToken: number,
  closingToken: number,
  isOpen: boolean,
): boolean {
  return !isOpen && currentToken === closingToken;
}

export function isFocusOwnedByPopover({
  trigger,
  popover,
  activeElement,
}: {
  trigger: HTMLElement | null;
  popover: HTMLElement | null;
  activeElement: Element | null;
}): boolean {
  return (
    activeElement === null ||
    activeElement.tagName === 'BODY' ||
    activeElement.tagName === 'HTML' ||
    (trigger !== null && activeElement === trigger) ||
    (popover !== null && popover.contains(activeElement))
  );
}

/**
 * Verifies both open-instance token match and that active focus has not intentionally moved
 * outside the closing container before restoring focus to the trigger.
 */
export function shouldRestoreFocusForInstance({
  currentToken,
  closingToken,
  opener,
  container,
  activeElement,
  competingUiOpen = false,
}: {
  currentToken: number;
  closingToken: number;
  opener: HTMLElement | null;
  container: HTMLElement | null;
  activeElement: Element | null;
  competingUiOpen?: boolean;
}): boolean {
  if (competingUiOpen || currentToken !== closingToken) {
    return false;
  }
  return isFocusOwnedByPopover({
    trigger: opener,
    popover: container,
    activeElement,
  });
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
  if (!isFocusOwnedByPopover({ trigger, popover, activeElement })) {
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
