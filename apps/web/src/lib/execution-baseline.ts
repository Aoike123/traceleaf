import type { ExecutionBaseline } from '../contracts/os.ts';

export interface ParsedExecutionBaseline {
  mode: ExecutionBaseline;
  customNote: string;
}

export const EXECUTION_BASELINE_OPTIONS: ReadonlyArray<{
  value: ExecutionBaseline;
  label: string;
}> = [
  { value: 'lean', label: '精简基线 lean' },
  { value: 'risk_tested', label: '风险验证基线 risk_tested' },
  { value: 'custom', label: '自定义 custom' },
];

export function parseExecutionBaseline(raw: string | null | undefined): ParsedExecutionBaseline {
  const trimmed = raw?.trim() ?? '';
  if (!trimmed) {
    return { mode: 'risk_tested', customNote: '' };
  }
  if (trimmed === 'lean') {
    return { mode: 'lean', customNote: '' };
  }
  if (trimmed === 'risk_tested') {
    return { mode: 'risk_tested', customNote: '' };
  }
  if (trimmed === 'custom') {
    return { mode: 'custom', customNote: '' };
  }
  if (trimmed.startsWith('custom:')) {
    return { mode: 'custom', customNote: trimmed.slice('custom:'.length).trim() };
  }
  return { mode: 'custom', customNote: trimmed };
}

export function serializeExecutionBaseline(
  mode: ExecutionBaseline,
  customNote?: string | null,
): string {
  if (mode === 'lean' || mode === 'risk_tested') return mode;
  const note = customNote?.trim() ?? '';
  return note ? `custom:${note}` : 'custom';
}
