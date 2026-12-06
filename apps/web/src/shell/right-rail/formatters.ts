/**
 * Shared formatting helpers, context dot palette mapping, and right-rail types.
 */
export function formatCompact(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
  return String(value);
}

export function quotaRampColor(remainingFraction: number): string {
  if (remainingFraction >= 0.7) return '#38c27c';
  if (remainingFraction >= 0.4) return '#f9ab00';
  if (remainingFraction >= 0.2) return '#f58434';
  return '#f25f5c';
}

export const DOT_COLOR_BY_KEY: Record<string, string> = {
  system_prompt: 'var(--c-system)',
  studio_guide: 'var(--c-system)',
  studio_state: 'var(--c-system)',
  tools_schema: 'var(--c-system)',
  skills_sop: 'var(--c-custom)',
  subagents: 'var(--c-agent)',
  chat_history: 'var(--c-user)',
  tool_results: 'var(--c-tool)',
  free: 'var(--empty)',
};

/** Display order mirrors the agy-lens overview layout: system -> user -> agent -> tool -> custom -> free. */
export const DOT_DISPLAY_ORDER = [
  'system_prompt',
  'chat_history',
  'subagents',
  'tool_results',
  'skills_sop',
  'free',
] as const;

export interface AssistantMessage {
  id: string;
  role: 'user' | 'assistant';
  text: string;
}
