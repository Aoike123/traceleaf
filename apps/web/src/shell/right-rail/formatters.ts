/**
 * Shared formatting helpers, context dot palette mapping, and right-rail types.
 */
import type { WorkedStep } from '../../contracts/os.ts';

export function formatCompact(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
  return String(value);
}

/** Deterministic byte rendering for cleanup reclaimed-space readouts. */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'] as const;
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

export function quotaRampColor(remainingFraction: number): string {
  if (remainingFraction >= 0.7) return 'var(--q-high)';
  if (remainingFraction >= 0.4) return 'var(--q-medium)';
  if (remainingFraction >= 0.2) return 'var(--q-low)';
  return 'var(--q-critical)';
}

/** Strict --t-* telemetry quantitative palette; never used outside right-rail charts. */
export const DOT_COLOR_BY_KEY: Record<string, string> = {
  system_prompt: 'var(--t-system)',
  studio_guide: 'var(--t-system)',
  studio_state: 'var(--t-system)',
  tools_schema: 'var(--t-system)',
  skills_sop: 'var(--t-custom)',
  subagents: 'var(--t-agent)',
  chat_history: 'var(--t-user)',
  tool_results: 'var(--t-tool)',
  free: 'var(--empty)',
};

/** Compact 100-dot legend labels (kept plain-language, no internal keys). */
export const DOT_LABEL_BY_KEY: Record<string, string> = {
  system_prompt: '系统注入',
  studio_guide: '工作室指南',
  studio_state: '工作室状态',
  tools_schema: '工具 Schema',
  skills_sop: '技能与规则',
  subagents: '子代理',
  chat_history: '对话内容',
  tool_results: '工具结果',
  free: '剩余空间',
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
  nodeId?: string;
  turnId?: string;
  role: 'user' | 'assistant' | 'system_handoff';
  text: string;
  reasoningText?: string;
  workedSteps?: WorkedStep[];
  focusLabel?: string;
  trackLabel?: string;
  costUsd?: number;
  tokensSummary?: string;
  streaming?: boolean;
  status?: 'streaming' | 'completed' | 'cancelled' | 'failed' | 'interrupted';
}
