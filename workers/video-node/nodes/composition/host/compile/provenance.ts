import { workspaceStorage, type WorkspaceStoragePort } from '../storage/workspace.ts';
import fs from 'node:fs';
import path from 'node:path';
import { parseComposition } from '../../shared/document.ts';
import { checkedPath, contentPath, durableFile, readBytes } from '../storage/files.ts';

export interface CompositionProvenance {
  version: 1;
  /** pathKey(fileRel) -> pathKey(ownerCompRel)[] */
  owners: Record<string, string[]>;
}

export const normalizePosix = (p: string) =>
  String(p || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '');

export const pathKey = (p: string) => {
  const norm = normalizePosix(p);
  return process.platform === 'win32' ? norm.toLowerCase() : norm;
};

const PROVENANCE_REL = 'composition-history/provenance.json';
const emptyProvenance = (): CompositionProvenance => ({ version: 1, owners: {} });

/** 只读加载模块创建归属；缺失或损坏时不写盘、不登记工作区。 */
export function readProvenance(
  projectRoot: string,
  storage?: WorkspaceStoragePort,
): CompositionProvenance {
  const state = workspaceStorage(storage).lookupStateDir(projectRoot);
  if (!state) return emptyProvenance();
  try {
    const abs = checkedPath(state, PROVENANCE_REL);
    const bytes = readBytes(abs, 16 * 1024 * 1024);
    if (!bytes) return emptyProvenance();
    const parsed = JSON.parse(bytes.toString('utf8'));
    if (
      !parsed ||
      parsed.version !== 1 ||
      !parsed.owners ||
      typeof parsed.owners !== 'object' ||
      Array.isArray(parsed.owners)
    ) {
      return emptyProvenance();
    }
    const owners: Record<string, string[]> = {};
    for (const [rawKey, rawList] of Object.entries(parsed.owners as Record<string, unknown>)) {
      const k = pathKey(rawKey);
      if (!k || !Array.isArray(rawList)) continue;
      const list = [
        ...new Set(
          rawList
            .filter((x): x is string => typeof x === 'string')
            .map(pathKey)
            .filter(Boolean),
        ),
      ];
      if (list.length) owners[k] = list;
    }
    return { version: 1, owners };
  } catch {
    return emptyProvenance();
  }
}

export function applyProvenanceForChanges(
  projectRoot: string,
  entry: string | undefined,
  changes: Array<{ path: string; before: string | null; after: string | null }>,
  storage?: WorkspaceStoragePort,
): void {
  const compKey = entry ? pathKey(entry) : '';
  const relevant = changes.filter(
    (c) =>
      !/\.composition\.json$/i.test(c.path) &&
      ((c.before === null && c.after !== null && !!compKey) || c.after === null),
  );
  if (!relevant.length) return;
  const abs = checkedPath(workspaceStorage(storage).resolveStateDir(projectRoot), PROVENANCE_REL);
  if (!compKey && !fs.existsSync(abs)) return;
  const prov = readProvenance(projectRoot, storage);
  let changed = false;
  for (const c of relevant) {
    const k = pathKey(c.path);
    if (!k) continue;
    if (c.after === null) {
      if (Object.hasOwn(prov.owners, k)) {
        delete prov.owners[k];
        changed = true;
      }
    } else if (c.before === null && compKey) {
      const list = prov.owners[k] ? [...prov.owners[k]] : [];
      if (!list.includes(compKey)) {
        list.push(compKey);
        prov.owners[k] = list;
        changed = true;
      }
    }
  }
  if (!changed) return;
  fs.mkdirSync(path.dirname(abs), { recursive: true });
  durableFile(abs, JSON.stringify(prov));
}

/** 只读扫描项目内所有 .composition.json（忽略隐藏目录、node_modules 与符号链接，最多 500 份）。 */
export function listProjectCompositions(projectRoot: string) {
  const found: string[] = [];
  let truncated = false;
  const walk = (dirAbs: string, relPrefix: string) => {
    if (truncated) return;
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(dirAbs, { withFileTypes: true });
    } catch {
      return;
    }
    entries.sort((a, b) => a.name.localeCompare(b.name));
    for (const ent of entries) {
      if (truncated) break;
      if (ent.name.startsWith('.') || ent.name.toLowerCase() === 'node_modules') continue;
      const rel = relPrefix ? `${relPrefix}/${ent.name}` : ent.name;
      const full = path.join(dirAbs, ent.name);
      if (ent.isSymbolicLink()) continue;
      if (ent.isDirectory()) {
        walk(full, rel);
      } else if (ent.isFile() && /\.composition\.json$/i.test(ent.name)) {
        if (found.length === 500) truncated = true;
        else found.push(rel);
      }
    }
  };
  walk(projectRoot, '');
  return { paths: found, truncated };
}

/** 只读收集全部 .composition.json 的显式 code source 归属：pathKey(codeRel) -> Set<pathKey(compRel)>。 */
export function collectExplicitCodeOwners(
  projectRoot: string,
  overrideByKey?: ReadonlyMap<string, string | null>,
): Map<string, Set<string>> {
  const owners = new Map<string, Set<string>>();
  const compEntries = new Map<string, string>();
  for (const rel of listProjectCompositions(projectRoot).paths) {
    compEntries.set(pathKey(rel), rel);
  }
  if (overrideByKey) {
    for (const [k, v] of overrideByKey) {
      if (!/\.composition\.json$/i.test(k)) continue;
      if (v === null) compEntries.delete(k);
      else if (!compEntries.has(k)) compEntries.set(k, k);
    }
  }
  for (const [compKey, compRel] of compEntries) {
    let rawText: string | null = null;
    if (overrideByKey?.has(compKey)) {
      const ov = overrideByKey.get(compKey);
      if (ov === null || ov === undefined) continue;
      rawText = ov;
    } else {
      try {
        const abs = contentPath(projectRoot, compRel, 'read', () => {});
        const bytes = readBytes(abs, 4 * 1024 * 1024);
        if (!bytes) continue;
        rawText = bytes.toString('utf8');
      } catch {
        continue;
      }
    }
    try {
      const doc = parseComposition(JSON.parse(rawText));
      for (const s of Object.values(doc.sources)) {
        if (s.kind !== 'code') continue;
        const codeKey = pathKey(s.path);
        if (!codeKey) continue;
        let set = owners.get(codeKey);
        if (!set) {
          set = new Set<string>();
          owners.set(codeKey, set);
        }
        set.add(compKey);
      }
    } catch {
      /* 损坏或非合成 JSON 静默跳过，不登记工作区 也不触发权限回调 */
    }
  }
  return owners;
}

/** 统一 4 级合成内在模块优先级：0=自身/暂存/显式声明，1=无主且未被任何合成显式声明，2=无主但被其他合成显式声明，3=他方 provenance 拥有。 */
export function makeCompositionTier(
  provenance: CompositionProvenance,
  explicitOwnersByKey: ReadonlyMap<string, ReadonlySet<string>>,
  compRel: string,
  compExplicitCodeKeys: ReadonlySet<string>,
  aliasCompRels: readonly string[] = [],
): (rel: string, key: string, isOverride?: boolean) => number {
  const compKey = pathKey(compRel);
  const aliasKeys = aliasCompRels.map(pathKey).filter(Boolean);
  return (_rel: string, key: string, isOverride = false): number => {
    if (isOverride || compExplicitCodeKeys.has(key)) return 0;
    const owners = provenance.owners[key];
    if (owners?.includes(compKey) || aliasKeys.some((ak) => owners?.includes(ak))) return 0;
    if (!owners?.length) {
      const explicitComps = explicitOwnersByKey.get(key);
      return explicitComps && explicitComps.size > 0 ? 2 : 1;
    }
    return 3;
  };
}
