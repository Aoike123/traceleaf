// 标准 TypeScript 编译，仅做模块解析/依赖闭包；项目代码只在隔离浏览器内执行。
import type { WorkspaceStoragePort } from '../storage/workspace.ts';
import fs from 'node:fs';
import path from 'node:path';
import ts from 'typescript';
import { resolveImportCandidate, scanImports, sourceExtensions } from './source-imports.ts';
import { ALLOWED_RUNTIME_PACKAGE_SET, MISSING_RUNTIME_HINT } from './runtime-contract.ts';
import { compositionPath, parseComposition } from '../../shared/document.ts';
import type { Composition, CompositionSource } from '../../shared/document.ts';
import type { NativeCompositionBundle, NativeModule } from '../../shared/bundle.ts';
import { contentPath, readBytes, contentHash, compositionError as fail } from '../storage/files.ts';
import type { CompositionAccess } from '../storage/files.ts';
import {
  collectExplicitCodeOwners,
  listProjectCompositions,
  makeCompositionTier,
  normalizePosix,
  pathKey,
  readProvenance,
} from './provenance.ts';

// Checking the directory listing catches new owners outside the compiled graph. Parse the
// composition documents again only when one of those files changes.
const ownerCache = new Map<string, { stamp: string; owners: Map<string, Set<string>> }>();

function explicitOwners(root: string, overrides?: ReadonlyMap<string, string | null>) {
  if (overrides?.size) return collectExplicitCodeOwners(root, overrides);
  const stamp = JSON.stringify(
    listProjectCompositions(root).paths.map((rel) => {
      const st = fs.lstatSync(path.join(root, rel), { bigint: true, throwIfNoEntry: false });
      return [rel, st && `${st.dev}:${st.ino}:${st.ctimeNs}:${st.mtimeNs}:${st.size}:${st.nlink}`];
    }),
  );
  const previous = ownerCache.get(root);
  if (previous?.stamp === stamp) return previous.owners;
  const owners = collectExplicitCodeOwners(root);
  ownerCache.set(root, { stamp, owners });
  if (ownerCache.size > 8) ownerCache.delete(ownerCache.keys().next().value!);
  return owners;
}

function resolutionInputs(
  root: string,
  storage?: WorkspaceStoragePort,
  overrides?: ReadonlyMap<string, string | null>,
) {
  const provenance = readProvenance(root, storage);
  const explicitOwnersByKey = explicitOwners(root, overrides);
  const epoch = contentHash(
    JSON.stringify([
      provenance.owners,
      Array.from(explicitOwnersByKey, ([key, owners]) => [key, [...owners]]),
    ]),
  );
  return { provenance, explicitOwnersByKey, epoch };
}

export function candidateResolutionEpoch(project: string, storage?: WorkspaceStoragePort) {
  return resolutionInputs(fs.realpathSync(project), storage).epoch;
}

export interface CompileCompositionOptions {
  storage?: WorkspaceStoragePort;
  missingCandidates?: Set<string>;
  resolution?: { epoch: string };
  /** 对可写合成中修改前已存在且未改动的基线来源分支，仅在内部编译校验该分支时放行只读。 */
  baselineSourcesByComp?: ReadonlyMap<string, ReadonlySet<string>>;
  /** 本次修订中被修改或新建的相对路径键（这些文件自身及静态导入链一律严格走 authorize）。 */
  modifiedKeys?: ReadonlySet<string>;
}

export function importCandidatesUnchanged(missing: ReadonlySet<string>) {
  for (const abs of missing) {
    const stat = fs.lstatSync(abs, { throwIfNoEntry: false });
    if (stat && !stat.isDirectory()) return false;
  }
  return true;
}

export function baselineSourceToken(sid: string, source: CompositionSource): string {
  return `${sid}\u0000${source.kind}\u0000${pathKey(source.path)}\u0000${source.kind === 'code' ? source.export : ''}`;
}

export const ASSET_MIME_MAP: Record<string, string> = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.gif': 'image/gif',
  '.svg': 'image/svg+xml',
  '.avif': 'image/avif',
  '.mp4': 'video/mp4',
  '.webm': 'video/webm',
  '.mov': 'video/quicktime',
  '.mp3': 'audio/mpeg',
  '.wav': 'audio/wav',
  '.flac': 'audio/flac',
  '.m4a': 'audio/mp4',
  '.ogg': 'audio/ogg',
  '.ttf': 'font/ttf',
  '.otf': 'font/otf',
  '.woff': 'font/woff',
  '.woff2': 'font/woff2',
};

export function transpileCompositionModule(norm: string, text: string): string {
  const compiled = ts.transpileModule(text, {
    fileName: norm,
    reportDiagnostics: true,
    compilerOptions: {
      target: ts.ScriptTarget.ES2022,
      module: ts.ModuleKind.CommonJS,
      jsx: ts.JsxEmit.ReactJSX,
      esModuleInterop: true,
    },
  });
  const errors =
    compiled.diagnostics?.filter((d) => d.category === ts.DiagnosticCategory.Error) || [];
  if (errors.length)
    fail(
      'compile_error',
      norm +
        ': ' +
        errors.map((d) => ts.flattenDiagnosticMessageText(d.messageText, ' ')).join('\n') +
        '\n提示：可用 vw_composition_read({ view: "runtime" }) 核对 TSX 沙盒契约，改既有代码优先用 files[].edits 局部替换。',
    );
  return compiled.outputText + '\n//# sourceURL=composition:///' + norm;
}
export function compileComposition(
  project: string,
  entry: string,
  authorize: CompositionAccess,
  overrides: Record<string, string | null> = {},
  options?: CompileCompositionOptions,
) {
  const root = fs.realpathSync(project),
    normEntry = normalizePosix(entry),
    result: NativeCompositionBundle = {
      root: normEntry,
      documents: {},
      modules: {},
      assets: {},
      hashes: {},
      hash: '',
    };
  const overrideByKey = new Map<string, string | null>();
  for (const [k, v] of Object.entries(overrides)) overrideByKey.set(pathKey(k), v);
  const { provenance, explicitOwnersByKey, epoch } = resolutionInputs(
    root,
    options?.storage,
    overrideByKey,
  );
  let hasRelativeImports = false;
  const loadedHashes = new Map<string, string>();
  const visitedDocs = new Map<string, Composition>();
  const visitedModules = new Map<string, NativeModule>();
  const visitedAssets = new Map<string, string>();
  const strictDocs = new Set<string>();
  const strictModules = new Set<string>();
  const strictAssets = new Set<string>();
  let bytes = 0,
    count = 0;
  const load = (rel: string, allowBaselineRead = false) => {
    const norm = normalizePosix(rel),
      key = pathKey(norm);
    const abs = contentPath(root, norm, 'read', allowBaselineRead ? () => {} : authorize);
    const b = overrideByKey.has(key)
      ? overrideByKey.get(key) === null
        ? null
        : Buffer.from(overrideByKey.get(key)!)
      : readBytes(abs, 64 * 1024 * 1024);
    if (!b) return fail('missing_dependency', '依赖不存在：' + norm);
    let h = loadedHashes.get(key);
    if (!h) {
      bytes += b.length;
      count++;
      if (bytes > 64 * 1024 * 1024 || count > 512)
        fail('compile_budget', '依赖闭包超过 64 MiB 或 512 文件');
      h = contentHash(b);
      loadedHashes.set(key, h);
    }
    if (!Object.hasOwn(result.hashes, norm)) result.hashes[norm] = h;
    return b;
  };
  const asset = (rel: string, allowBaselineRead = false) => {
    const norm = normalizePosix(rel),
      key = pathKey(norm);
    if (!allowBaselineRead) contentPath(root, norm, 'read', authorize);
    const cached = visitedAssets.get(key);
    if (cached !== undefined && (allowBaselineRead || strictAssets.has(key))) {
      if (!Object.hasOwn(result.assets, norm)) result.assets[norm] = cached;
      result.hashes[norm] = loadedHashes.get(key)!;
      return norm;
    }
    const ext = path.posix.extname(norm).toLowerCase();
    if (!ASSET_MIME_MAP[ext]) fail('unsupported_asset', '暂不支持的素材格式：' + norm);
    const dataUri =
      'data:' + ASSET_MIME_MAP[ext] + ';base64,' + load(norm, allowBaselineRead).toString('base64');
    visitedAssets.set(key, dataUri);
    if (!allowBaselineRead) strictAssets.add(key);
    result.assets[norm] = dataUri;
    return norm;
  };
  const errorCode = (e: unknown): string =>
    e && typeof e === 'object' && 'code' in e && typeof e.code === 'string' ? e.code : '';
  const errorMessage = (e: unknown): string => (e instanceof Error ? e.message : String(e));
  const canRead = (rel: string) => {
    const allows = (
      authorize as CompositionAccess & {
        allows?: (file: string, action: 'read' | 'write') => boolean;
      }
    ).allows;
    if (typeof allows === 'function') return !!allows(rel, 'read');
    try {
      authorize(rel, 'read');
      return true;
    } catch (e: unknown) {
      if (errorCode(e) === 'access_denied') return false;
      throw e;
    }
  };
  const resolve = (
    from: string,
    spec: string,
    compRel: string,
    docExplicitSourceKeys: Set<string>,
    allowBaselineRead = false,
  ) => {
    if (ALLOWED_RUNTIME_PACKAGE_SET.has(spec)) return spec.startsWith('@') ? spec : '@' + spec;
    if (!spec.startsWith('./') && !spec.startsWith('../'))
      return fail(
        'missing_runtime',
        '尚未接入的运行依赖：' + spec + '（' + from + '）。' + MISSING_RUNTIME_HINT,
      );
    hasRelativeImports = true;
    const candidateTier = makeCompositionTier(
      provenance,
      explicitOwnersByKey,
      compRel,
      docExplicitSourceKeys,
    );
    const best = resolveImportCandidate(from, spec, (candidate) => {
      const normP = normalizePosix(candidate),
        keyP = pathKey(normP);
      if (
        !compositionPath(normP) ||
        normP
          .split('/')
          .some((part) => part.startsWith('.') || part.toLowerCase() === 'node_modules')
      ) {
        return fail('invalid_path', '合成文件须位于普通项目内容目录');
      }
      let abs: string;
      try {
        abs = contentPath(root, normP, 'read', () => {});
      } catch (e: unknown) {
        if (errorCode(e) === 'invalid_path' && errorMessage(e) === '路径的父级不是目录')
          return null;
        throw e;
      }
      const hasOverride = overrideByKey.has(keyP);
      const exists = hasOverride
        ? overrideByKey.get(keyP) !== null
        : !!fs.statSync(abs, { throwIfNoEntry: false })?.isFile();
      if (!exists) {
        options?.missingCandidates?.add(abs);
        return null;
      }
      const isOverride = hasOverride && overrideByKey.get(keyP) !== null;
      const tier = candidateTier(normP, keyP, isOverride);
      return { path: normP, tier };
    });
    if (best) {
      if (!allowBaselineRead && !canRead(best))
        return fail('missing_dependency', '找不到模块：' + from + ' → ' + spec);
      contentPath(root, best, 'read', allowBaselineRead ? () => {} : authorize);
      return best;
    }
    return fail('missing_dependency', '找不到模块：' + from + ' → ' + spec);
  };
  function module(
    rel: string,
    compRel: string,
    docExplicitSourceKeys: Set<string>,
    allowBaselineRead = false,
  ) {
    const norm = normalizePosix(rel),
      key = pathKey(norm);
    if (!allowBaselineRead) contentPath(root, norm, 'read', authorize);
    const cached = visitedModules.get(key);
    if (cached && (allowBaselineRead || strictModules.has(key))) {
      if (!Object.hasOwn(result.modules, norm)) result.modules[norm] = cached;
      result.hashes[norm] = loadedHashes.get(key)!;
      return;
    }
    const b = load(norm, allowBaselineRead),
      ext = path.posix.extname(norm).toLowerCase(),
      imports: Record<string, string> = { 'react/jsx-runtime': '@react/jsx-runtime' };
    const entryMod: NativeModule = { code: '', imports }; // 原生 CommonJS 的循环依赖由缓存处理。
    visitedModules.set(key, entryMod);
    if (!allowBaselineRead) strictModules.add(key);
    result.modules[norm] = entryMod;
    if (ASSET_MIME_MAP[ext]) {
      const assetPath = asset(norm, allowBaselineRead);
      entryMod.code = 'module.exports = ' + JSON.stringify(result.assets[assetPath]) + ';';
      return;
    }
    const text = b.toString('utf8');
    if (!Buffer.from(text).equals(b)) fail('invalid_source', '源码不是 UTF-8：' + norm);
    if (['.glsl', '.vert', '.frag', '.wgsl'].includes(ext)) {
      entryMod.code = 'module.exports = ' + JSON.stringify(text) + ';';
      return;
    }
    if (ext === '.json') {
      entryMod.code = 'module.exports = ' + JSON.stringify(JSON.parse(text)) + ';';
      return;
    }
    if (!sourceExtensions.has(ext)) fail('unsupported_module', '暂不支持的源码模块：' + norm);
    scanImports(
      norm,
      text,
      (spec) => {
        const target = resolve(norm, spec, compRel, docExplicitSourceKeys, allowBaselineRead);
        imports[spec] = target;
        if (!target.startsWith('@')) {
          const targetBaselineAllowed =
            allowBaselineRead && !options?.modifiedKeys?.has(pathKey(target));
          module(target, compRel, docExplicitSourceKeys, targetBaselineAllowed);
        }
      },
      { onDynamic: () => fail('dynamic_dependency', '模块路径必须为静态字符串：' + norm) },
    );
    entryMod.code = transpileCompositionModule(norm, text);
  }
  function document(rel: string, stack: string[], stackKeys: string[], allowBaselineRead = false) {
    const norm = normalizePosix(rel),
      key = pathKey(norm);
    if (stackKeys.includes(key))
      fail('composition_cycle', '合成循环引用：' + [...stack, norm].join(' → '));
    if (stack.length > 32) fail('compile_budget', '合成嵌套过深');
    if (!allowBaselineRead) contentPath(root, norm, 'read', authorize);
    const cached = visitedDocs.get(key);
    if (cached && (allowBaselineRead || strictDocs.has(key))) {
      if (!Object.hasOwn(result.documents, norm)) result.documents[norm] = cached;
      result.hashes[norm] = loadedHashes.get(key)!;
      return;
    }
    const doc = parseComposition(JSON.parse(load(norm, allowBaselineRead).toString('utf8')));
    visitedDocs.set(key, doc);
    if (!allowBaselineRead) strictDocs.add(key);
    result.documents[norm] = doc;
    const docExplicitSourceKeys = new Set<string>();
    for (const s of Object.values(doc.sources)) {
      if (s.kind === 'code') docExplicitSourceKeys.add(pathKey(s.path));
    }
    const baselineForDoc = options?.baselineSourcesByComp?.get(key);
    for (const [sid, s] of Object.entries(doc.sources)) {
      const sKey = pathKey(s.path);
      const isModified = !!options?.modifiedKeys?.has(sKey);
      const childBaselineAllowed =
        !isModified &&
        (allowBaselineRead ||
          (!!baselineForDoc && baselineForDoc.has(baselineSourceToken(sid, s))));
      if (s.kind === 'composition')
        document(s.path, [...stack, norm], [...stackKeys, key], childBaselineAllowed);
      else if (s.kind === 'code') module(s.path, norm, docExplicitSourceKeys, childBaselineAllowed);
      else asset(s.path, childBaselineAllowed);
    }
  }
  document(normEntry, [], []);
  const resolutionEpoch = hasRelativeImports ? epoch : '';
  if (options?.resolution) options.resolution.epoch = resolutionEpoch;
  result.hash = contentHash(JSON.stringify(result) + resolutionEpoch);
  return result;
}

export function readCompositionDocumentGraph(
  project: string,
  entry: string,
  authorize: CompositionAccess,
): {
  root: string;
  documents: Record<string, Composition>;
  docHashes: Record<string, string>;
} {
  const root = fs.realpathSync(project);
  const normEntry = normalizePosix(entry);
  const documents: Record<string, Composition> = {};
  const docHashes: Record<string, string> = {};
  const visited = new Set<string>();
  const walk = (rel: string, stack: string[], stackKeys: string[]) => {
    const norm = normalizePosix(rel);
    const key = pathKey(norm);
    if (stackKeys.includes(key))
      fail('composition_cycle', '合成循环引用：' + [...stack, norm].join(' → '));
    if (stack.length > 32) fail('compile_budget', '合成嵌套过深');
    const abs = contentPath(root, norm, 'read', authorize);
    if (visited.has(key)) return;
    const b = readBytes(abs, 64 * 1024 * 1024);
    if (!b) return fail('missing_dependency', '依赖不存在：' + norm);
    const doc = parseComposition(JSON.parse(b.toString('utf8')));
    visited.add(key);
    documents[norm] = doc;
    docHashes[norm] = contentHash(b);
    for (const s of Object.values(doc.sources)) {
      if (s.kind === 'composition') {
        walk(s.path, [...stack, norm], [...stackKeys, key]);
      } else {
        contentPath(root, normalizePosix(s.path), 'read', authorize);
      }
    }
  };
  walk(normEntry, [], []);
  return { root: normEntry, documents, docHashes };
}
