export interface HighlightOptionLike {
  value: string;
}

export interface ResolveHighlightedOptionParams {
  wasOpen: boolean;
  isOpen: boolean;
  options: readonly HighlightOptionLike[];
  selectedValue: string;
  highlightedValue: string | null;
  prevIndex: number;
}

/**
 * Resolves the highlighted option index for DarkroomSelect:
 * - Only initializes to `selectedValue` when transitioning closed -> open.
 * - Preserves the user's actively highlighted option (by value) across parent
 *   re-renders that pass fresh `options` array identities while open.
 */
export function resolveHighlightedOptionIndex({
  wasOpen,
  isOpen,
  options,
  selectedValue,
  highlightedValue,
  prevIndex,
}: ResolveHighlightedOptionParams): { index: number; highlightedValue: string | null } {
  if (!isOpen || options.length === 0) {
    return { index: 0, highlightedValue: null };
  }
  if (!wasOpen) {
    const selectedIdx = options.findIndex((opt) => opt.value === selectedValue);
    const index = selectedIdx >= 0 ? selectedIdx : 0;
    return { index, highlightedValue: options[index]?.value ?? null };
  }
  if (highlightedValue !== null) {
    const preservedIdx = options.findIndex((opt) => opt.value === highlightedValue);
    if (preservedIdx >= 0) {
      return { index: preservedIdx, highlightedValue };
    }
  }
  const clamped = Math.max(0, Math.min(prevIndex, options.length - 1));
  return { index: clamped, highlightedValue: options[clamped]?.value ?? null };
}
