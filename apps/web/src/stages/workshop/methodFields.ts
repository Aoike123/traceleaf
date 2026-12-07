import type { MethodVersion, UnifiedMethod } from '../../contracts/os.ts';
import type { UpsertUnifiedMethodRequest } from '../../lib/bridge/platform.ts';

export type MethodScope = UpsertUnifiedMethodRequest['scope'];

export const scopeLabels: Record<MethodScope, string> = {
  video: '视频',
  code: '代码',
  general: '通用',
};

export const scopeOptions = Object.entries(scopeLabels).map(([value, label]) => ({ value, label }));

export function methodSummary(version?: MethodVersion): string {
  const summary = (version as (MethodVersion & { summary?: unknown }) | undefined)?.summary;
  return typeof summary === 'string' ? summary : '';
}

export function splitEntries(text: string): string[] {
  return [...new Set(text.split(/[,，、\n]/).map((part) => part.trim()).filter(Boolean))];
}

export function newestVersion(method: UnifiedMethod): number {
  return Math.max(method.active_version, ...method.versions.map((version) => version.version));
}

export function scopeLabel(scope: string): string {
  return scopeLabels[scope as MethodScope] ?? '通用';
}
