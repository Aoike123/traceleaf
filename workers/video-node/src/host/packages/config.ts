import fs from 'node:fs';
import path from 'node:path';
import { atomicWrite, err } from '../project/storage/store.ts';
import { object, readPlain, safePath, text } from '../assets/validation.ts';
import type { HostCredentialService } from '../adapter/types.ts';
import type { ProviderRuntime } from '../../shared/provider-runtime.ts';

export interface PackField {
  key: string;
  label: string;
  type: 'text' | 'url' | 'secret' | 'select';
  options?: Array<{ value: string; label: string }>;
  required?: boolean;
  help?: string;
}
export type CategoryMeta = Record<string, { label?: string; summary?: string }>;
export type PackConfigDeclaration = (
  | { kind: 'fields'; fields: PackField[] }
  | { kind: 'providers'; categories: string[]; categoryMeta?: CategoryMeta }
) & {
  test?: (config: {
    values: Record<string, string>;
    secrets: Record<string, string>;
  }) => Promise<{ ok: boolean; message: string }>;
};
export const packKeyRef = (pack: string, key: string) =>
  `VW_PACK_${Buffer.from(pack).toString('hex').toUpperCase()}_${Buffer.from(key).toString('hex').toUpperCase()}`;

export interface PackProvidersPort {
  registerPack(pack: string, categories: string[], categoryMeta?: CategoryMeta): void;
  unregisterPack(pack: string): void;
  forPack(pack: string): {
    view(dir?: string): Promise<{
      providers: Array<{
        label: string;
        unavailable?: boolean;
        key: { configured: boolean; optional?: boolean };
      }>;
      routes: Record<string, string[]>;
      fallbackRoutes?: Record<string, string[]>;
    }>;
    routes?: Record<string, unknown>;
    summary(): { kind: 'providers'; configured: boolean };
  };
  runtime(
    pack: string,
    opts?: { isEnabled?: (dir?: string) => boolean },
  ): ProviderRuntime & Record<string, unknown>;
}

export type PackConfigReadResult =
  | { pack: string; kind: null; configured: boolean; problems: string[] }
  | {
      pack: string;
      kind: 'providers';
      categories: string[];
      configured: boolean;
      problems: string[];
    }
  | {
      pack: string;
      kind: 'fields';
      fields: PackField[];
      values: Record<string, string>;
      secrets: Record<string, { configured: boolean }>;
      configured: boolean;
      problems: string[];
    };

export function createPackConfigs({
  root,
  credentials = () => null,
  providers,
}: {
  root: string;
  credentials?: () => HostCredentialService | null;
  providers?: PackProvidersPort;
}) {
  const declarations = new Map<string, PackConfigDeclaration>();
  const summaries = new Map<string, { kind: 'fields' | 'providers'; configured: boolean }>();
  const queues = new Map<string, Promise<unknown>>();
  const validPack = (pack: unknown): string => {
    if (typeof pack !== 'string' || !/^[a-z0-9][a-z0-9-]{0,39}$/.test(pack))
      throw err(400, '缺少或无效的 pack');
    return pack;
  };
  const get = (pack: string) => declarations.get(validPack(pack));
  const fileOf = (pack: string) => path.join(root, 'packs', validPack(pack), 'config.json');
  const exclusive = <T>(pack: string, action: () => Promise<T>): Promise<T> => {
    const next = (queues.get(pack) || Promise.resolve()).catch(() => {}).then(action);
    queues.set(pack, next);
    return next.finally(() => {
      if (queues.get(pack) === next) queues.delete(pack);
    });
  };
  function register(pack: string, raw: PackConfigDeclaration) {
    validPack(pack);
    object(raw);
    if (declarations.has(pack)) throw err(409, '包只能声明一份配置');
    if (raw.test !== undefined && typeof raw.test !== 'function') throw err(400, 'test 必须是函数');
    let def: PackConfigDeclaration;
    if (raw.kind === 'fields') {
      if (!Array.isArray(raw.fields) || raw.fields.length > 64) throw err(400, 'fields 最多 64 项');
      const keys = new Set<string>();
      const fields = raw.fields.map((f) => {
        object(f);
        if (
          !/^[a-z][a-zA-Z0-9_]{0,63}$/.test(f.key) ||
          keys.has(f.key) ||
          !['text', 'url', 'secret', 'select'].includes(f.type)
        )
          throw err(400, '配置字段重复或无效');
        keys.add(f.key);
        text(f.label, 'label', 160);
        if (f.help !== undefined) text(f.help, 'help', 2000, true);
        if (
          f.type === 'select' &&
          (!Array.isArray(f.options) ||
            !f.options.length ||
            f.options.some((o) => typeof o.value !== 'string' || typeof o.label !== 'string'))
        )
          throw err(400, 'select 缺少选项');
        return structuredClone(f);
      });
      def = { ...raw, fields };
    } else if (raw.kind === 'providers') {
      if (
        !Array.isArray(raw.categories) ||
        !raw.categories.length ||
        raw.categories.some((c) => typeof c !== 'string' || !/^[a-z][a-z0-9_-]{0,31}$/.test(c))
      )
        throw err(400, '服务能力类别必须为合法标识符');
      let categoryMeta: CategoryMeta | undefined;
      if (raw.categoryMeta !== undefined) {
        object(raw.categoryMeta);
        categoryMeta = {};
        for (const [k, v] of Object.entries(raw.categoryMeta)) {
          if (!/^[a-z][a-z0-9_-]{0,31}$/.test(k)) throw err(400, `categoryMeta 类别无效：${k}`);
          const entry = object(v);
          categoryMeta[k] = {
            ...(entry.label !== undefined ? { label: text(entry.label, 'label', 80) } : {}),
            ...(entry.summary !== undefined
              ? { summary: text(entry.summary, 'summary', 240, true) }
              : {}),
          };
        }
      }
      def = {
        ...raw,
        categories: [...new Set(raw.categories)],
        ...(categoryMeta ? { categoryMeta } : {}),
      };
      providers?.registerPack(pack, def.categories, categoryMeta);
    } else throw err(400, '配置 kind 无效');
    declarations.set(pack, def);
    summaries.set(pack, { kind: def.kind, configured: false });
    return () => {
      if (declarations.get(pack) === def) {
        declarations.delete(pack);
        summaries.delete(pack);
        providers?.unregisterPack(pack);
      }
    };
  }
  function valuesOf(pack: string): Record<string, string> {
    const file = fileOf(pack);
    if (!safePath(file)) return {};
    const row = JSON.parse(readPlain(file, 256 * 1024));
    if (row.version !== 1 || row.pack !== pack) throw err(409, '包配置身份不符');
    const rawValues = object(row.values);
    return Object.fromEntries(
      Object.entries(rawValues).map(([k, v]) => [k, typeof v === 'string' ? v : String(v ?? '')]),
    );
  }
  async function secretValue(pack: string, key: string) {
    const ref = packKeyRef(pack, key),
      c = credentials();
    const hit = await c?.resolve?.(ref);
    return hit?.value || process.env[ref] || '';
  }
  async function read(pack: string): Promise<PackConfigReadResult> {
    const def = get(pack);
    if (!def) return { pack, kind: null, configured: true, problems: [] };
    let result: PackConfigReadResult;
    if (def.kind === 'providers') {
      if (!providers) throw err(501, '宿主未配置服务商管理');
      const view = await providers.forPack(pack).view('');
      const problems = view.providers
        .filter((p) => !(p.key.configured || p.key.optional) || p.unavailable)
        .map((p) => `服务商「${p.label}」未配置密钥或类型不可用`);
      if (!view.providers.length) problems.push('尚未配置服务商');
      if (!def.categories.some((c) => (view.fallbackRoutes?.[c] ?? view.routes[c])?.length))
        problems.push('尚未选择能力路由');
      result = {
        pack,
        kind: def.kind,
        categories: def.categories,
        configured: !problems.length,
        problems,
      };
    } else {
      const stored = valuesOf(pack),
        values: Record<string, string> = {},
        secrets: Record<string, { configured: boolean }> = {},
        problems: string[] = [];
      for (const f of def.fields) {
        const value = f.type === 'secret' ? await secretValue(pack, f.key) : stored[f.key] || '';
        if (f.type === 'secret') secrets[f.key] = { configured: !!value };
        else values[f.key] = value;
        if (f.required && !value) problems.push(`请配置「${f.label}」`);
      }
      result = {
        pack,
        kind: def.kind,
        fields: def.fields,
        values,
        secrets,
        configured: !problems.length,
        problems,
      };
    }
    if (get(pack) === def) summaries.set(pack, { kind: def.kind, configured: result.configured });
    return result;
  }
  async function write(pack: string, input: unknown): Promise<PackConfigReadResult> {
    return exclusive(pack, async () => {
      const def = get(pack);
      const rawInput =
        input && typeof input === 'object' && !Array.isArray(input)
          ? (input as Record<string, unknown>)
          : {};
      if (
        def?.kind === 'providers' &&
        !Object.keys(object(rawInput.values ?? {})).length &&
        !Object.keys(object(rawInput.secrets ?? {})).length
      )
        return read(pack);
      if (def?.kind !== 'fields')
        throw err(400, '该包没有字段型配置，请用带 pack 的服务商设置接口');
      const obj = object(input);
      const changes = object(obj.values ?? {}),
        secretChanges = object(obj.secrets ?? {}),
        values = { ...valuesOf(pack) };
      for (const [key, value] of Object.entries(changes)) {
        const field = def.fields.find((f) => f.key === key && f.type !== 'secret');
        if (!field) throw err(400, `未知普通字段：${key}`);
        const strVal = text(value, key, 16384, true);
        if (strVal && field.type === 'url') {
          let u: URL;
          try {
            u = new URL(strVal);
          } catch {
            throw err(400, 'URL 无效');
          }
          if (!['http:', 'https:'].includes(u.protocol) || u.username || u.password)
            throw err(400, 'URL 不允许凭据或非 HTTP 协议');
        }
        if (
          strVal &&
          field.type === 'select' &&
          !(field.options || []).some((o) => o.value === strVal)
        )
          throw err(400, `「${field.label}」的选项无效`);
        values[key] = strVal;
      }
      for (const [key, value] of Object.entries(secretChanges)) {
        if (!def.fields.some((f) => f.key === key && f.type === 'secret'))
          throw err(400, `未知密钥字段：${key}`);
        if (value !== null) text(value, key, 16384, true);
      }
      const c = credentials(),
        file = fileOf(pack);
      safePath(path.dirname(file), true);
      safePath(file);
      const entries = Object.entries(secretChanges);
      if (entries.length) {
        if (!c?.set || !c?.unset) throw err(501, '宿主没有可写凭据库');
        try {
          for (const [key, value] of entries) {
            const ref = packKeyRef(pack, key);
            if (value === null || value === '') await c.unset(ref);
            else await c.set(ref, String(value));
          }
        } catch {
          throw err(502, '凭据库更新失败');
        }
      }
      if (get(pack) !== def) throw err(409, '包配置声明已撤销');
      fs.mkdirSync(path.dirname(file), { recursive: true });
      safePath(file);
      atomicWrite(file, JSON.stringify({ version: 1, pack, values }, null, 2));
      return read(pack);
    });
  }
  async function test(pack: string) {
    const def = get(pack);
    if (!def?.test) throw err(404, '该包没有声明连通性测试');
    const secrets: Record<string, string> = {},
      values = def.kind === 'fields' ? valuesOf(pack) : {};
    if (def.kind === 'fields')
      for (const f of def.fields.filter((f) => f.type === 'secret'))
        secrets[f.key] = await secretValue(pack, f.key);
    try {
      const result = await def.test({ values, secrets });
      return {
        ok: !!result.ok,
        message: String(result.message)
          .split(/\r?\n/)[0]
          .slice(0, 500)
          .replace(
            new RegExp(
              Object.values(secrets)
                .filter(Boolean)
                .map((v) => String(v).replace(/[.*+?^${}()|[\]\\]/g, '\\$&'))
                .join('|') || '(?!)',
              'g',
            ),
            '[密钥]',
          ),
      };
    } catch {
      return { ok: false, message: '连通性测试失败，请检查包配置' };
    }
  }
  return {
    register,
    read,
    write,
    test,
    runtime: (pack: string, opts?: { isEnabled?: (dir?: string) => boolean }) =>
      providers?.runtime(pack, opts),
    dataDir: (pack: string) => path.dirname(fileOf(pack)),
    providerView: (pack: string, dir?: string) => providers?.forPack(pack).view(dir),
    providerRoutes: (pack: string) => providers?.forPack(pack).routes || {},
    summary: (pack: string) => {
      if (get(pack)?.kind === 'providers' && providers) {
        try {
          return providers.forPack(pack).summary();
        } catch {
          return { kind: 'providers' as const, configured: false };
        }
      }
      return summaries.get(pack) || null;
    },
  };
}
export type PackConfigs = ReturnType<typeof createPackConfigs>;
