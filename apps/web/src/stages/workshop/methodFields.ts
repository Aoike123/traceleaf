import type { MethodVersion, RoleOverrideSpec, StudioDescriptor, UnifiedMethod } from '../../contracts/os.ts';
import type { UpsertUnifiedMethodRequest } from '../../lib/bridge/platform.ts';

export type MethodScope = UpsertUnifiedMethodRequest['scope'];

export const scopeLabels: Record<string, string> = {
  video: '视频',
  code: '代码',
  general: '通用',
};

export const scopeOptions = Object.entries(scopeLabels).map(([value, label]) => ({ value, label }));

export function buildScopeOptions(
  studioDescriptors?: readonly StudioDescriptor[],
  registeredDescriptors?: readonly { id: string; labelZh: string }[],
): { value: string; label: string }[] {
  const seen = new Set<string>(['general']);
  const options: { value: string; label: string }[] = [{ value: 'general', label: '通用' }];

  for (const desc of studioDescriptors ?? []) {
    if (!desc.id || seen.has(desc.id)) continue;
    seen.add(desc.id);
    options.push({
      value: desc.id,
      label: desc.capabilities.label_zh || scopeLabels[desc.id] || desc.label || desc.id,
    });
  }

  for (const reg of registeredDescriptors ?? []) {
    if (!reg.id || seen.has(reg.id)) continue;
    seen.add(reg.id);
    options.push({
      value: reg.id,
      label: reg.labelZh || scopeLabels[reg.id] || reg.id,
    });
  }

  if (options.length === 1) {
    options.push({ value: 'video', label: '视频' }, { value: 'code', label: '代码' });
  }

  return options;
}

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

export function scopeLabel(
  scope: string,
  studioDescriptors?: readonly StudioDescriptor[],
): string {
  if (scope === 'general') return '通用';
  const matched = studioDescriptors?.find((d) => d.id === scope);
  if (matched) {
    return matched.capabilities.label_zh || matched.label || scope;
  }
  return scopeLabels[scope] ?? (scope || '通用');
}

export function buildMethodRoleOverrideFields(
  existingOverrides: readonly RoleOverrideSpec[] | undefined,
  clearRoleOverrides: boolean,
): Pick<UpsertUnifiedMethodRequest, 'role_overrides' | 'clear_role_overrides'> {
  if (clearRoleOverrides) {
    return { clear_role_overrides: true };
  }
  if (existingOverrides && existingOverrides.length > 0) {
    return {
      role_overrides: existingOverrides.map((entry) => ({ ...entry })),
    };
  }
  return {};
}
