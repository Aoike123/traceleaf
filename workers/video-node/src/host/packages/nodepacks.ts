// 节点包加载（Host）。定义格式见 src/shared/nodetypes.ts。
// 节点类型是**开发级能力**（某种文件怎么显示、能不能改），只有两个来源：
//   1. 插件发行目录的 nodes/（随本包发布）
//   2. 已安装的其它插件调 registerNodePack(dir) 注册（装到插件侧，不是项目里）
// 项目工作区里没有任何节点包目录：AI 或人往项目里放 JSON 不会多出节点类型。
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { normalizeType } from '../shared/nodetypes.ts';
import { PACK_API_VERSION } from '../shared/contracts.ts';
import { errorMessage } from '../adapter/errors.ts';

declare const __VW_RELEASE__: boolean | undefined;

export const NODES_DIR = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  typeof __VW_RELEASE__ !== 'undefined' && __VW_RELEASE__ ? '../../nodes' : '../../../nodes',
);

const SKIP = /^(\.|node_modules$)/;
export const PACK_NAME = /^[a-z0-9][a-z0-9-]{0,39}$/;
const readJson = (f: string): unknown => JSON.parse(fs.readFileSync(f, 'utf8').replace(/^﻿/, ''));

export type PackRiskTier = 'core' | 'elevated';
export type NodeType = ReturnType<typeof normalizeType> & { overrides?: string };
export type NodePack = {
  name: string;
  origin: string;
  dir: string;
  label: string;
  description: string;
  summary?: string;
  riskTier?: PackRiskTier;
  apiVersion: number | null;
  compatible: boolean;
  types: NodeType[];
  errors: string[];
  version?: string;
  lifecycle?: string;
  host?: string;
  client?: string;
  clientSource?: string;
};

/** 读一个根目录下的所有包：每个子文件夹一个包 */
function packsIn(root: string, origin: string): NodePack[] {
  const out: NodePack[] = [];
  let dirs;
  try {
    dirs = fs
      .readdirSync(root, { withFileTypes: true })
      .filter((e) => e.isDirectory() && !SKIP.test(e.name));
  } catch {
    return out;
  }
  for (const d of dirs.sort((a, b) => a.name.localeCompare(b.name))) {
    const dir = path.join(root, d.name);
    const pack: NodePack = {
      name: d.name,
      origin,
      dir,
      label: d.name,
      description: '',
      riskTier: 'elevated',
      apiVersion: 1,
      compatible: true,
      types: [],
      errors: [],
    };
    try {
      if (fs.existsSync(path.join(dir, 'pack.json'))) {
        const meta = readJson(path.join(dir, 'pack.json'));
        if (!meta || typeof meta !== 'object' || Array.isArray(meta))
          throw new Error('需要包声明对象');
        const m = meta as Record<string, unknown>;
        pack.apiVersion =
          m.apiVersion === undefined
            ? 1
            : Number.isSafeInteger(m.apiVersion)
              ? (m.apiVersion as number)
              : null;
        if (pack.apiVersion !== PACK_API_VERSION || m.resources !== undefined) {
          pack.compatible = false;
          pack.errors.push('UNSUPPORTED_CONTRACT：当前仅支持 apiVersion: 1，资源 SDK v2 尚未启用');
          out.push(pack);
          continue;
        }
        if (m.label) pack.label = String(m.label);
        if (
          m.version !== undefined &&
          (typeof m.version !== 'string' || !/^\d+\.\d+\.\d+(?:-[a-zA-Z0-9.-]+)?$/.test(m.version))
        )
          throw new Error('version 必须是三段版本号');
        pack.version = (typeof m.version === 'string' && m.version) || '0.0.0';
        pack.lifecycle = (typeof m.lifecycle === 'string' && m.lifecycle) || 'drain';
        if (pack.lifecycle !== 'drain')
          throw new Error('当前仅支持 drain：停用后拒绝新调用，既有调用受控收尾');
        if (m.description) pack.description = String(m.description);
        if (m.riskTier !== undefined) {
          if (m.riskTier !== 'core' && m.riskTier !== 'elevated') {
            throw new Error('riskTier 必须是 core 或 elevated');
          }
          pack.riskTier = m.riskTier;
        }
        const vwMeta =
          m.vw && typeof m.vw === 'object' && !Array.isArray(m.vw)
            ? (m.vw as Record<string, unknown>)
            : undefined;
        const summary = vwMeta?.summary;
        if (summary !== undefined) {
          if (
            typeof summary !== 'string' ||
            !summary.trim() ||
            [...summary].length > 40 ||
            /[\p{Cc}\u2028\u2029]|<\/?[a-z][^>]*>|<!--/iu.test(summary)
          ) {
            throw new Error('vw.summary 必须是 1–40 个字符的单行纯文本');
          }
          pack.summary = summary;
        }
        // 重型包：Host 模块 / 浏览器模块，路径必须在包里，包名只能是 [a-z0-9-]
        for (const k of ['host', 'client', 'clientSource'] as const) {
          if (m[k] === undefined) continue;
          const rel = String(m[k] || '');
          if (!rel || !inside(dir, rel)) {
            pack.errors.push(`pack.json：${k} 必须是包文件夹里的相对路径`);
            continue;
          }
          if (!PACK_NAME.test(d.name)) {
            pack.errors.push(`包名「${d.name}」只能是小写字母 / 数字 / -，带模块的包不启动`);
            continue;
          }
          pack[k] = path.resolve(dir, rel);
        }
      }
    } catch (e: unknown) {
      pack.compatible = false;
      pack.errors.push(`pack.json：${errorMessage(e)}`);
      out.push(pack);
      continue;
    }
    let files: string[] = [];
    try {
      files = fs
        .readdirSync(dir)
        .filter((f) => f.endsWith('.json') && f !== 'pack.json' && !SKIP.test(f))
        .sort();
    } catch {
      /* 忽略 */
    }
    for (const f of files) {
      try {
        const t = normalizeType(readJson(path.join(dir, f)), { pack: d.name, origin, file: f });
        if (t.script && !inside(dir, t.script)) throw new Error(`${t.id}：script 必须在包文件夹里`);
        if (t.style && !inside(dir, t.style)) throw new Error(`${t.id}：style 必须在包文件夹里`);
        pack.types.push(t);
      } catch (e: unknown) {
        pack.errors.push(`${f}：${errorMessage(e)}`);
      }
    }
    if (pack.errors.length) {
      pack.compatible = false;
      pack.types = [];
      delete pack.host;
      delete pack.client;
      delete pack.clientSource;
    }
    out.push(pack);
  }
  return out;
}
const inside = (dir: string, rel: string) => {
  const p = path.resolve(dir, rel);
  return p.startsWith(dir + path.sep);
};

/**
 * 能用的全部节点类型：已登记目录中的包。
 * @param {string[]} extra 其它插件注册的包根目录
 * @returns {{ types: Map<string, object>, packs: object[] }}
 */
export function loadTypes(
  extra: string[] = [],
  { nodesDir = NODES_DIR }: { nodesDir?: string } = {},
) {
  const roots = [...new Set([nodesDir, ...extra].map((root) => path.resolve(root)))];
  const packs = roots.flatMap((root) => packsIn(root, 'package'));
  const types = new Map<string, NodeType>();
  const counts = new Map<string, number>();
  for (const p of packs) counts.set(p.name, (counts.get(p.name) || 0) + 1);
  for (const p of packs)
    if ((counts.get(p.name) ?? 0) > 1) {
      p.compatible = false;
      p.errors.push('包名重复，拒绝加载');
      p.types = [];
      delete p.host;
      delete p.client;
      delete p.clientSource;
    }
  const claimed = new Set<string>();
  const conflicts = new Set<string>();
  for (const pack of packs.filter((p) => p.compatible))
    for (const type of pack.types) {
      if (claimed.has(type.id)) conflicts.add(type.id);
      claimed.add(type.id);
    }
  for (const pack of packs) {
    const collisions = pack.types.filter((type) => conflicts.has(type.id));
    if (collisions.length) {
      pack.compatible = false;
      pack.errors.push('节点类型 ID 冲突：' + collisions.map((type) => type.id).join('、'));
      pack.types = [];
      delete pack.host;
      delete pack.client;
      delete pack.clientSource;
    }
    if (pack.compatible) for (const type of pack.types) types.set(type.id, type);
  }
  return { types, packs };
}

/**
 * 按项目关掉的包过滤类型表（项目级节点包开关，见 packages/packs.ts）。
 * 过滤后的表用来 resolveType：关掉的包的类型不再认领文件，已有节点显示为未认领文件。
 * @param {Map<string, object>} types loadTypes().types
 * @param {Set<string>} disabled 关掉的包名
 */
export function filterTypes(
  types: Map<string, NodeType>,
  disabled: Set<string> | Iterable<string> = new Set(),
) {
  const off: Set<string> = disabled instanceof Set ? disabled : new Set(disabled || []);
  if (!off.size) return types;
  const out = new Map<string, NodeType>();
  for (const [id, t] of types) if (!t.pack || !off.has(t.pack)) out.set(id, t);
  return out;
}

/** 给客户端：类型（去掉本机路径）+ 包清单；关掉的包的类型不出现，包清单里标 disabled。 */
export function typesForClient(
  { types, packs }: { types: Map<string, NodeType>; packs: NodePack[] },
  { disabled = new Set<string>() }: { disabled?: Set<string> | Iterable<string> } = {},
) {
  const off = disabled instanceof Set ? disabled : new Set(disabled || []);
  return {
    types: [...filterTypes(types, off).values()].map(({ file, script, style, ...t }) => ({
      ...t,
      ...(script ? { script: true } : {}),
    })),
    packs: packs.map((p) => ({
      name: p.name,
      origin: p.origin,
      label: p.label,
      description: p.description,
      summary: p.summary,
      riskTier: p.riskTier,
      dir: p.dir,
      apiVersion: p.apiVersion,
      compatible: p.compatible,
      types: p.types.map((t) => t.id),
      errors: p.errors,
      ...(p.host ? { host: true } : {}),
      ...(p.client ? { client: true } : {}),
      ...(off.has(p.name) ? { disabled: true } : {}),
    })),
  };
}

/** 类型定义引用的包内文件（script / style）的绝对路径 */
export function nodeTypeFile(
  packs: NodePack[],
  t: { pack?: string; origin?: string },
  rel?: string,
) {
  const p = packs.find((x) => x.name === t.pack && x.origin === t.origin);
  return p && rel && inside(p.dir, rel) ? path.resolve(p.dir, rel) : null;
}
