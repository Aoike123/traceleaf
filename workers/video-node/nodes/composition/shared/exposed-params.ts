import type { JsonValue } from './document.ts';

export type LayerExposedParamType = 'number' | 'string' | 'boolean' | 'color' | 'select';

export interface LayerExposedParamOption {
  label: string;
  value: string | number | boolean;
}

export interface LayerExposedParam {
  key: string;
  label: string;
  type: LayerExposedParamType;
  value?: unknown;
  defaultValue?: unknown;
  min?: number;
  max?: number;
  step?: number;
  unit?: string;
  options?: LayerExposedParamOption[];
  description?: string;
}

const FORBIDDEN_KEYS = new Set(['__proto__', 'prototype', 'constructor']);
const KEY_RE = /^[a-zA-Z_$][\w.-]{0,63}$/;
const VALID_TYPES = new Set<LayerExposedParamType>([
  'number',
  'string',
  'boolean',
  'color',
  'select',
]);
const MAX_PARAMS = 64;

const isPlainObj = (v: unknown): v is Record<string, unknown> =>
  !!v &&
  typeof v === 'object' &&
  !Array.isArray(v) &&
  (Object.getPrototypeOf(v) === Object.prototype || Object.getPrototypeOf(v) === null);

function mapTypeFromRaw(item: Record<string, unknown>): LayerExposedParamType | null {
  const rawType = typeof item.type === 'string' ? item.type.trim().toLowerCase() : '';
  if (VALID_TYPES.has(rawType as LayerExposedParamType)) return rawType as LayerExposedParamType;
  const control = typeof item.control === 'string' ? item.control.trim().toLowerCase() : '';
  if (control === 'number' || control === 'slider') return 'number';
  if (control === 'text' || control === 'textarea') return 'string';
  if (control === 'toggle' || control === 'checkbox') return 'boolean';
  if (control === 'color') return 'color';
  if (control === 'select') return 'select';
  if (Array.isArray(item.options) && item.options.length > 0) return 'select';
  const def = item.defaultValue !== undefined ? item.defaultValue : item.default;
  if (typeof def === 'number') return 'number';
  if (typeof def === 'boolean') return 'boolean';
  if (typeof def === 'string') return /^#[0-9a-f]{3,8}$/i.test(def.trim()) ? 'color' : 'string';
  return null;
}

function normalizeOptions(raw: unknown): LayerExposedParamOption[] | undefined {
  if (!Array.isArray(raw) || !raw.length) return undefined;
  const out: LayerExposedParamOption[] = [];
  for (const item of raw.slice(0, 64)) {
    if (typeof item === 'string' || typeof item === 'number' || typeof item === 'boolean') {
      out.push({ label: String(item), value: item });
      continue;
    }
    if (!isPlainObj(item)) continue;
    const val = item.value;
    if (typeof val !== 'string' && typeof val !== 'number' && typeof val !== 'boolean') continue;
    const label =
      typeof item.label === 'string' && item.label.trim()
        ? item.label.trim().slice(0, 120)
        : String(val);
    out.push({ label, value: val });
  }
  return out.length ? out : undefined;
}

export function validateExposedParams(raw: unknown): LayerExposedParam[] {
  if (!Array.isArray(raw)) return [];
  const out: LayerExposedParam[] = [];
  const seen = new Set<string>();
  for (const entry of raw.slice(0, MAX_PARAMS)) {
    if (!isPlainObj(entry)) continue;
    const key = typeof entry.key === 'string' ? entry.key.trim() : '';
    if (!key || !KEY_RE.test(key) || FORBIDDEN_KEYS.has(key) || seen.has(key)) continue;
    const label =
      typeof entry.label === 'string' && entry.label.trim()
        ? entry.label.trim().slice(0, 120)
        : key;
    const type = mapTypeFromRaw(entry);
    if (!type) continue;
    seen.add(key);

    const param: LayerExposedParam = { key, label, type };
    if (typeof entry.min === 'number' && Number.isFinite(entry.min)) param.min = entry.min;
    if (typeof entry.max === 'number' && Number.isFinite(entry.max)) param.max = entry.max;
    if (param.min !== undefined && param.max !== undefined && param.min > param.max) {
      const tmp = param.min;
      param.min = param.max;
      param.max = tmp;
    }
    if (typeof entry.step === 'number' && Number.isFinite(entry.step) && entry.step > 0)
      param.step = entry.step;
    if (typeof entry.unit === 'string' && entry.unit.trim())
      param.unit = entry.unit.trim().slice(0, 24);
    if (typeof entry.description === 'string' && entry.description.trim()) {
      param.description = entry.description.trim().slice(0, 400);
    }
    if (type === 'select') {
      const options = normalizeOptions(entry.options);
      if (!options?.length) continue;
      param.options = options;
    }
    const rawDefault = entry.defaultValue !== undefined ? entry.defaultValue : entry.default;
    if (rawDefault !== undefined) {
      const coerced = coerceLayerPropValue(param, rawDefault);
      if (coerced !== undefined) param.defaultValue = coerced;
      else if (type === 'select' && param.options?.length)
        param.defaultValue = param.options[0].value;
    }
    if (entry.value !== undefined) {
      const coercedVal = coerceLayerPropValue(param, entry.value);
      if (coercedVal !== undefined) param.value = coercedVal;
    }
    out.push(param);
  }
  return out;
}

export function coerceLayerPropValue(
  param: LayerExposedParam,
  val: unknown,
): JsonValue | undefined {
  if (val === undefined) return undefined;
  switch (param.type) {
    case 'number': {
      const n =
        typeof val === 'number' ? val : typeof val === 'string' && val.trim() ? Number(val) : NaN;
      if (!Number.isFinite(n)) return undefined;
      let clamped = n;
      if (typeof param.min === 'number' && Number.isFinite(param.min))
        clamped = Math.max(param.min, clamped);
      if (typeof param.max === 'number' && Number.isFinite(param.max))
        clamped = Math.min(param.max, clamped);
      return Math.round(clamped * 10000) / 10000;
    }
    case 'boolean': {
      if (typeof val === 'boolean') return val;
      if (val === 'true' || val === 1 || val === '1') return true;
      if (val === 'false' || val === 0 || val === '0') return false;
      return undefined;
    }
    case 'color': {
      if (typeof val !== 'string') return undefined;
      const s = val.trim().slice(0, 120);
      return s || undefined;
    }
    case 'string': {
      if (typeof val === 'string') return val.slice(0, 20000);
      if (typeof val === 'number' || typeof val === 'boolean') return String(val);
      return undefined;
    }
    case 'select': {
      const opts = param.options || [];
      if (!opts.length) return undefined;
      const exact = opts.find((o) => o.value === val);
      if (exact) return exact.value;
      const str = String(val);
      const byStr = opts.find((o) => String(o.value) === str);
      return byStr ? byStr.value : undefined;
    }
    default:
      return undefined;
  }
}

export function bindExposedParamValues(
  params: LayerExposedParam[],
  props?: Record<string, JsonValue> | null,
): LayerExposedParam[] {
  return params.map((p) => {
    const raw = props && Object.hasOwn(props, p.key) ? props[p.key] : undefined;
    const coerced = raw !== undefined ? coerceLayerPropValue(p, raw) : undefined;
    return {
      ...p,
      value: coerced !== undefined ? coerced : p.defaultValue,
    };
  });
}
