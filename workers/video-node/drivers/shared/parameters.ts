import { err, clamp } from './http.ts';
import type { ParameterRule, ProviderToolArgs, ProviderWarning } from './types.ts';

export function inferGenerationMode(
  operation: string,
  inputs: {
    assets?: Array<{ role?: string; kind?: string }>;
    first_frame_asset_id?: unknown;
    last_frame_asset_id?: unknown;
    reference_asset_ids?: unknown;
    voice?: unknown;
  },
): string {
  if (operation === 'generate_image') {
    const hasRefs =
      (Array.isArray(inputs.assets) && inputs.assets.length > 0) ||
      (Array.isArray(inputs.reference_asset_ids) && inputs.reference_asset_ids.length > 0);
    return hasRefs ? 'i2i' : 't2i';
  }
  if (operation === 'generate_video') {
    const hasFirst =
      Boolean(inputs.first_frame_asset_id) ||
      Boolean(inputs.assets?.some((a) => a.role === 'first_frame'));
    const hasLast =
      Boolean(inputs.last_frame_asset_id) ||
      Boolean(inputs.assets?.some((a) => a.role === 'last_frame'));
    if (hasFirst && hasLast) return 'kf2v';
    if (hasFirst || hasLast) return 'i2v';
    const hasRefs =
      (Array.isArray(inputs.assets) && inputs.assets.length > 0) ||
      (Array.isArray(inputs.reference_asset_ids) && inputs.reference_asset_ids.length > 0);
    return hasRefs ? 'r2v' : 't2v';
  }
  if (operation === 'generate_speech') {
    return inputs.voice ? 'voice_clone' : 'tts';
  }
  if (operation === 'transcribe_audio') return 'stt';
  return 'default';
}

/**
 * Resolve driver-namespaced options cleanly:
 * - If `args.providerOptions` is provided, read ONLY `args.providerOptions[driverId]` (zero cross-driver leaks!).
 * - Legacy flat `args.options` is only used as fallback when `args.providerOptions` is absent.
 */
export function resolveProviderOptions(
  driverId: string,
  args: Pick<ProviderToolArgs, 'providerOptions' | 'options'>,
): Record<string, unknown> {
  if (args.providerOptions && typeof args.providerOptions === 'object') {
    const scoped = args.providerOptions[driverId];
    return scoped && typeof scoped === 'object' && !Array.isArray(scoped) ? { ...scoped } : {};
  }
  return args.options && typeof args.options === 'object' && !Array.isArray(args.options)
    ? { ...args.options }
    : {};
}

export const CORE_PARAMETER_KEYS = [
  'negative_prompt',
  'aspect_ratio',
  'size',
  'n',
  'seed',
  'duration_seconds',
  'resolution',
  'fps',
  'generate_audio',
  'speed',
  'format',
  'first_frame_asset_id',
  'last_frame_asset_id',
  'reference_asset_ids',
] as const;

export function applyParameterPolicy({
  rules,
  coreArgs,
  strictParameters = false,
}: {
  rules: ParameterRule[];
  coreArgs: Record<string, unknown>;
  strictParameters?: boolean;
}): {
  applied: Record<string, unknown>;
  warnings: ProviderWarning[];
} {
  const ruleMap = new Map(rules.map((r) => [r.key, r]));
  const applied: Record<string, unknown> = { ...coreArgs };
  const warnings: ProviderWarning[] = [];

  for (const key of CORE_PARAMETER_KEYS) {
    const rawVal = coreArgs[key];
    if (rawVal === undefined || rawVal === '' || (Array.isArray(rawVal) && rawVal.length === 0)) {
      delete applied[key];
      continue;
    }

    const rule = ruleMap.get(key);
    if (!rule) {
      warnings.push({
        code: 'unsupported',
        field: key,
        requested: rawVal,
        detail: `目标模型不支持参数 ${key}`,
      });
      delete applied[key];
      continue;
    }

    if (rule.enum && rule.enum.length) {
      const exact = rule.enum.includes(rawVal);
      if (!exact) {
        const lowerStr = typeof rawVal === 'string' ? rawVal.toLowerCase() : null;
        const ciMatch =
          lowerStr !== null
            ? rule.enum.find((e) => typeof e === 'string' && e.toLowerCase() === lowerStr)
            : undefined;
        if (ciMatch !== undefined) {
          applied[key] = ciMatch;
        } else {
          warnings.push({
            code: 'unsupported',
            field: key,
            requested: rawVal,
            detail: `${key}「${String(rawVal)}」不在支持列表（${rule.enum.map(String).join(' / ')}）内`,
          });
          delete applied[key];
          continue;
        }
      }
    }

    if (rule.type === 'number' || rule.type === 'integer') {
      if (typeof rawVal !== 'number' || !Number.isFinite(rawVal)) {
        warnings.push({
          code: 'unsupported',
          field: key,
          requested: rawVal,
          detail: `${key} 必须是${rule.type === 'integer' ? '有效整数' : '有效数字'}`,
        });
        delete applied[key];
        continue;
      }
      let nextVal = rawVal;
      if (rule.type === 'integer' && !Number.isInteger(rawVal)) {
        nextVal = Math.round(rawVal);
        warnings.push({
          code: 'mapped',
          field: key,
          requested: rawVal,
          applied: nextVal,
          detail: `${key} 需要整数，已取整为 ${nextVal}`,
        });
      }
      const lo = rule.min ?? -Infinity;
      const hi = rule.max ?? Infinity;
      if (nextVal < lo || nextVal > hi) {
        nextVal = clamp(nextVal, lo, hi);
        warnings.push({
          code: 'clamped',
          field: key,
          requested: rawVal,
          applied: nextVal,
          detail: `${key} 已钳制到 [${rule.min ?? '-∞'}, ${rule.max ?? '∞'}]`,
        });
      }
      applied[key] = nextVal;
    }

    if (rule.type === 'boolean' && typeof rawVal !== 'boolean') {
      warnings.push({
        code: 'unsupported',
        field: key,
        requested: rawVal,
        detail: `${key} 必须是布尔值`,
      });
      delete applied[key];
      continue;
    }

    if (rule.type === 'array' && Array.isArray(rawVal) && rule.maxItems !== undefined) {
      if (rawVal.length > rule.maxItems) {
        const sliced = rawVal.slice(0, rule.maxItems);
        warnings.push({
          code: 'clamped',
          field: key,
          requested: rawVal.length,
          applied: sliced.length,
          detail: `${key} 最多 ${rule.maxItems} 项，已截断多余输入`,
        });
        applied[key] = sliced;
      }
    }
  }

  if (strictParameters) {
    const blocking = warnings.filter(
      (w) => w.code === 'unsupported' || w.code === 'mapped' || w.code === 'clamped',
    );
    if (blocking.length) {
      throw err(
        400,
        `严格参数校验未通过：${blocking.map((w) => w.detail || `${w.field} (${w.code})`).join('；')}`,
        {
          code: 'UNSUPPORTED_PARAMETERS',
          warnings,
          retryableOnFallback: true,
        },
      );
    }
  }

  return { applied, warnings };
}

export function supportsToParameterRules(fields: readonly string[]): ParameterRule[] {
  return fields.map((key) => {
    if (key === 'n' || key === 'seed' || key === 'fps') return { key, type: 'integer' };
    if (key === 'duration_seconds' || key === 'speed') return { key, type: 'number' };
    if (key === 'generate_audio') return { key, type: 'boolean' };
    if (key === 'reference_asset_ids') return { key, type: 'array' };
    return { key, type: 'string' };
  });
}

export function rulesToJsonSchema(
  rules: ParameterRule[],
  extraProps: Record<string, unknown> = {},
) {
  const properties: Record<string, Record<string, unknown>> = {};
  const required: string[] = [];
  const sorted = [...rules].sort((a, b) => (a.order ?? 999) - (b.order ?? 999));
  for (const r of sorted) {
    const prop: Record<string, unknown> = { type: r.type };
    if (r.description) prop.description = r.description;
    if (r.enum) prop.enum = r.enum;
    if (r.min !== undefined) prop.minimum = r.min;
    if (r.max !== undefined) prop.maximum = r.max;
    if (r.default !== undefined) prop.default = r.default;
    if (r.maxItems !== undefined) prop.maxItems = r.maxItems;
    if (r.type === 'array') prop.items = { type: 'string' };
    properties[r.key] = prop;
    if (r.required) required.push(r.key);
  }
  return {
    type: 'object',
    properties: { ...properties, ...extraProps },
    ...(required.length ? { required } : {}),
  };
}
