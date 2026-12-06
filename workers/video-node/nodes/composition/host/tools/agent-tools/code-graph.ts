import fs from 'node:fs';
import path from 'node:path';
import { importCandidates, scanImports, sourceExtensions } from '../../compile/source-imports.ts';
import { compositionPath, parseComposition, validCompositionId } from '../../../shared/document.ts';
import type { Composition, CompositionLayer } from '../../../shared/document.ts';
import { baselineSourceToken } from '../../compile/compiler.ts';
import type { CompileCompositionOptions } from '../../compile/compiler.ts';
import type { CompositionChange } from '../../storage/transactions.ts';
import { contentHash, contentPath, readBytes } from '../../storage/files.ts';
import type { CompositionAccess } from '../../storage/files.ts';
import {
  collectExplicitCodeOwners,
  listProjectCompositions,
  makeCompositionTier,
  pathKey,
  readProvenance,
} from '../../compile/provenance.ts';
import type { CompositionProvenance } from '../../compile/provenance.ts';
import { errorCode } from '../../types.ts';
import {
  assetKey,
  canReadWith,
  canWriteWith,
  collectLayers,
  explicitCodeKeysOf,
  normalizePosix,
  stableJson,
} from './types.ts';

export function resolveRelativeImport(
  projectRoot: string,
  from: string,
  spec: string,
  stagedKeys?: Set<string>,
  canRead?: (rel: string) => boolean,
  candidateTier?: (rel: string, key: string, isOverride?: boolean) => number,
): string | null {
  if (!spec.startsWith('./') && !spec.startsWith('../')) return null;
  let best: { tier: number; rel: string; staged: boolean } | null = null;
  for (const candidate of importCandidates(from, spec)) {
    const normCandidate = normalizePosix(candidate);
    if (
      !compositionPath(normCandidate) ||
      normCandidate
        .split('/')
        .some((part) => part.startsWith('.') || part.toLowerCase() === 'node_modules')
    ) {
      continue;
    }
    const key = assetKey(normCandidate);
    const staged = !!stagedKeys?.has(key);
    let exists = staged;
    if (!exists) {
      try {
        const abs = contentPath(projectRoot, normCandidate, 'read', () => {});
        exists = !!fs.statSync(abs, { throwIfNoEntry: false })?.isFile();
      } catch {
        /* 越界或隐藏路径忽略 */
      }
    }
    if (!exists) continue;
    const tier = staged ? 0 : candidateTier ? candidateTier(normCandidate, key, false) : 0;
    if (!best || tier < best.tier) {
      best = { tier, rel: normCandidate, staged };
      if (tier <= 0) break;
    }
  }
  if (!best) return null;
  if (!best.staged && canRead && !canRead(best.rel)) return null;
  return best.rel;
}

/** 轻量读取单个源码模块的静态相对导入（不触发编译错误中断，供只读依赖收集与人类改动哈希使用）。 */
export function parseRelativeImportsSafe(
  projectRoot: string,
  rel: string,
  overrideText?: string,
  stagedKeys?: Set<string>,
  canRead?: (rel: string) => boolean,
  candidateTier?: (rel: string, key: string, isOverride?: boolean) => number,
): string[] {
  const ext = path.posix.extname(rel).toLowerCase();
  if (!sourceExtensions.has(ext)) return [];
  let text = overrideText;
  if (text === undefined) {
    try {
      if (canRead && !canRead(rel)) return [];
      const abs = contentPath(projectRoot, rel, 'read', () => {});
      const bytes = readBytes(abs, 4 * 1024 * 1024);
      if (!bytes) return [];
      text = bytes.toString('utf8');
    } catch {
      return [];
    }
  }
  const out: string[] = [];
  try {
    scanImports(rel, text, (spec) => {
      const target = resolveRelativeImport(
        projectRoot,
        rel,
        spec,
        stagedKeys,
        canRead,
        candidateTier,
      );
      if (target) out.push(target);
    });
  } catch {
    /* 语法暂损时不中断哈希或扫描 */
  }
  return [...new Set(out)];
}

/** 收集单份源码入口的静态相对依赖闭包。 */
export function collectCodeClosure(
  projectRoot: string,
  entryCode: string,
  overrides: Record<string, string> = {},
  canRead?: (rel: string) => boolean,
  candidateTier?: (rel: string, key: string, isOverride?: boolean) => number,
): Set<string> {
  const overrideByKey = new Map<string, string>();
  for (const [k, v] of Object.entries(overrides)) overrideByKey.set(assetKey(k), v);
  const stagedKeys = new Set(overrideByKey.keys());
  const visited = new Set<string>();
  const visitedKeys = new Set<string>();
  const queue = [normalizePosix(entryCode)];
  while (queue.length) {
    const cur = queue.shift()!;
    const curKey = assetKey(cur);
    if (visitedKeys.has(curKey)) continue;
    visitedKeys.add(curKey);
    visited.add(cur);
    for (const dep of parseRelativeImportsSafe(
      projectRoot,
      cur,
      overrideByKey.get(curKey),
      stagedKeys,
      canRead,
      candidateTier,
    )) {
      if (!visitedKeys.has(assetKey(dep))) queue.push(dep);
    }
  }
  return visited;
}

/** 收集当前合成引用的全部源码文件（入口 + 相对依赖）的 SHA-256 指纹；不要求编译通过。 */
export function collectCodeHashes(
  projectRoot: string,
  doc: Composition,
  authorize: CompositionAccess,
  entry?: string,
  provenance?: CompositionProvenance,
  explicitOwnersByKey?: ReadonlyMap<string, ReadonlySet<string>>,
): Record<string, string | null> {
  const canRead = canReadWith(authorize);
  const candidateTier = entry
    ? makeCompositionTier(
        provenance ?? readProvenance(projectRoot),
        explicitOwnersByKey ?? collectExplicitCodeOwners(projectRoot),
        entry,
        explicitCodeKeysOf(doc),
      )
    : undefined;
  const hashes: Record<string, string | null> = {};
  const queue: string[] = [];
  for (const s of Object.values(doc.sources)) {
    if (s.kind === 'code') queue.push(normalizePosix(s.path));
  }
  const visited = new Map<string, string | null>();
  while (queue.length) {
    const rel = queue.shift()!;
    const key = assetKey(rel);
    if (visited.has(key)) {
      if (!Object.hasOwn(hashes, rel)) hashes[rel] = visited.get(key)!;
      continue;
    }
    try {
      const abs = contentPath(projectRoot, rel, 'read', authorize);
      const bytes = readBytes(abs, 4 * 1024 * 1024);
      const h = bytes ? contentHash(bytes) : null;
      visited.set(key, h);
      hashes[rel] = h;
      if (bytes && sourceExtensions.has(path.posix.extname(rel).toLowerCase())) {
        for (const dep of parseRelativeImportsSafe(
          projectRoot,
          rel,
          bytes.toString('utf8'),
          undefined,
          canRead,
          candidateTier,
        )) {
          if (!visited.has(assetKey(dep))) queue.push(dep);
        }
      }
    } catch (error: unknown) {
      if (errorCode(error) === 'access_denied') throw error;
      visited.set(key, null);
      hashes[rel] = null;
    }
  }
  return hashes;
}

export function summarizeLayerTree(
  layers: CompositionLayer[],
  doc: Composition,
  depth = 0,
): string[] {
  const indent = '  '.repeat(depth);
  const lines: string[] = [];
  for (const l of layers) {
    const end = Math.round((l.time.start + l.time.duration) * 1000) / 1000;
    const src = l.source ? doc.sources[l.source] : null;
    const srcDesc = l.children
      ? `组(${l.children.length}层)`
      : src
        ? `${l.source} [${src.kind}:${src.path}]`
        : l.source || '空';
    lines.push(
      `${indent}- ${l.id}「${l.name}」 ${l.time.start}–${end}s${l.hidden ? ' [隐藏]' : ''} · ${srcDesc}`,
    );
    if (l.children?.length) lines.push(...summarizeLayerTree(l.children, doc, depth + 1));
  }
  return lines;
}

export function formatCompositionDiff(
  prevDoc: Composition,
  nextDoc: Composition,
  prevCodes: Record<string, string | null>,
  nextCodes: Record<string, string | null>,
): string[] {
  const out: string[] = [];
  for (const k of ['name', 'width', 'height', 'fps', 'duration'] as const) {
    if (prevDoc[k] !== nextDoc[k]) out.push(`~ 设置 ${k}: ${prevDoc[k]} → ${nextDoc[k]}`);
  }
  const prevLayers = collectLayers(prevDoc.layers);
  const nextLayers = collectLayers(nextDoc.layers);
  for (const [id, entry] of nextLayers) {
    if (!prevLayers.has(id)) out.push(`+ 图层 ${id}「${entry.layer.name}」`);
  }
  for (const [id, entry] of prevLayers) {
    if (!nextLayers.has(id)) out.push(`- 图层 ${id}「${entry.layer.name}」`);
  }
  for (const [id, entry] of nextLayers) {
    const old = prevLayers.get(id);
    if (!old) continue;
    const { children: _oc, ...oldSelf } = old.layer;
    const { children: _nc, ...newSelf } = entry.layer;
    if (stableJson(oldSelf) !== stableJson(newSelf) || old.pathLabel !== entry.pathLabel) {
      out.push(`~ 图层 ${id}「${entry.layer.name}」`);
    }
  }
  const allCodePaths = new Set([...Object.keys(prevCodes), ...Object.keys(nextCodes)]);
  for (const p of [...allCodePaths].sort()) {
    if (prevCodes[p] !== nextCodes[p]) {
      if (prevCodes[p] == null) out.push(`+ 源码 ${p}`);
      else if (nextCodes[p] == null) out.push(`- 源码 ${p}`);
      else out.push(`~ 源码 ${p}`);
    }
  }
  return out;
}

export function allocateForkPath(
  projectRoot: string,
  origPath: string,
  suffixTag: string,
  reserved: Set<string>,
): string {
  const compMatch = /\.composition\.json$/i.exec(origPath);
  const ext = compMatch ? compMatch[0] : path.posix.extname(origPath);
  const stem = origPath.slice(0, origPath.length - ext.length);
  const cleanTag = suffixTag.replace(/[^a-zA-Z0-9_-]+/g, '_').slice(0, 24) || 'inst';
  let candidate = `${stem}.${cleanTag}${ext}`;
  let idx = 2;
  while (reserved.has(assetKey(candidate)) || fs.existsSync(path.join(projectRoot, candidate))) {
    candidate = `${stem}.${cleanTag}_${idx++}${ext}`;
  }
  reserved.add(assetKey(candidate));
  return candidate;
}

/** 替换 TS/JS/TSX/JSX 中的静态相对 import/export/require 字符串字面量。 */
export function rewriteRelativeImports(
  code: string,
  fromFile: string,
  replacements: Map<string, string>,
  projectRoot: string,
  canRead?: (rel: string) => boolean,
  candidateTier?: (rel: string, key: string) => number,
): string {
  if (!sourceExtensions.has(path.posix.extname(fromFile).toLowerCase()) || !replacements.size)
    return code;
  const repByKey = new Map<string, string>();
  for (const [k, v] of replacements) repByKey.set(assetKey(k), v);
  const stagedKeys = new Set(repByKey.keys());
  const edits: Array<{ start: number; end: number; text: string }> = [];
  scanImports(
    fromFile,
    code,
    (specifier, start, end) => {
      const resolved = resolveRelativeImport(
        projectRoot,
        fromFile,
        specifier,
        stagedKeys,
        canRead,
        candidateTier,
      );
      if (!resolved) return;
      const newTarget = repByKey.get(assetKey(resolved));
      if (!newTarget) return;
      let relSpec = path.posix.relative(path.posix.dirname(fromFile), newTarget);
      if (!relSpec.startsWith('.')) relSpec = `./${relSpec}`;
      edits.push({ start, end, text: JSON.stringify(relSpec) });
    },
    { includeTypes: true },
  );
  if (!edits.length) return code;
  edits.sort((a, b) => b.start - a.start);
  let next = code;
  for (const e of edits) next = next.slice(0, e.start) + e.text + next.slice(e.end);
  return next;
}

export function allocateUniqueSourceId(doc: Composition, hint: string): string {
  const clean =
    hint
      .replace(/[^a-zA-Z0-9_.-]+/g, '_')
      .replace(/^[^a-zA-Z0-9]+/, '')
      .slice(0, 64) || 'code';
  let candidate = clean;
  let i = 2;
  while (Object.hasOwn(doc.sources, candidate) || !validCompositionId(candidate)) {
    candidate = `${clean.slice(0, 56)}_${i++}`;
  }
  return candidate;
}

export function collectCompositionReferrers(projectRoot: string) {
  const referrers = new Map<string, Set<string>>();
  const { paths, truncated } = listProjectCompositions(projectRoot);
  for (const compRel of paths) {
    const parentKey = assetKey(compRel);
    try {
      const abs = contentPath(projectRoot, compRel, 'read', () => {});
      const bytes = readBytes(abs, 4 * 1024 * 1024);
      if (!bytes) continue;
      const doc = parseComposition(JSON.parse(bytes.toString('utf8')));
      for (const s of Object.values(doc.sources)) {
        if (s.kind !== 'composition') continue;
        const childKey = assetKey(s.path);
        let set = referrers.get(childKey);
        if (!set) {
          set = new Set<string>();
          referrers.set(childKey, set);
        }
        set.add(parentKey);
      }
    } catch {
      /* 忽略损坏合成 */
    }
  }
  return { referrers, paths, truncated };
}

export function buildCompileBaselineOptions(
  projectRoot: string,
  changes: CompositionChange[],
  authorize: CompositionAccess,
  forkedOrigins?: ReadonlyMap<string, string>,
  extraBaselineComps: readonly string[] = [],
): CompileCompositionOptions {
  const canRead = canReadWith(authorize);
  const canWrite = canWriteWith(authorize);
  const modifiedKeys = new Set(changes.map((c) => pathKey(c.path)));
  const baselineSourcesByComp = new Map<string, Set<string>>();
  const addBaselineFrom = (compKey: string, baselineRel: string) => {
    if (baselineSourcesByComp.has(compKey)) return;
    try {
      const abs = contentPath(projectRoot, baselineRel, 'read', authorize);
      const bytes = readBytes(abs, 4 * 1024 * 1024);
      if (!bytes) return;
      const baseDoc = parseComposition(JSON.parse(bytes.toString('utf8')));
      const tokens = new Set<string>();
      for (const [sid, s] of Object.entries(baseDoc.sources)) {
        tokens.add(baselineSourceToken(sid, s));
      }
      baselineSourcesByComp.set(compKey, tokens);
    } catch {
      /* 无法读取或非合同时不放行基线 */
    }
  };
  for (const c of changes) {
    if (!/\.composition\.json$/i.test(c.path)) continue;
    const cNorm = normalizePosix(c.path);
    const cKey = pathKey(cNorm);
    if (c.expected !== null) {
      if (canWrite(cNorm) && canRead(cNorm)) addBaselineFrom(cKey, cNorm);
    } else {
      const origin = forkedOrigins?.get(cKey);
      if (origin && canRead(origin) && canWrite(cNorm)) addBaselineFrom(cKey, origin);
    }
  }
  for (const comp of extraBaselineComps) {
    if (!/\.composition\.json$/i.test(comp)) continue;
    const cNorm = normalizePosix(comp);
    if (canWrite(cNorm) && canRead(cNorm)) addBaselineFrom(pathKey(cNorm), cNorm);
  }
  return { baselineSourcesByComp, modifiedKeys };
}
