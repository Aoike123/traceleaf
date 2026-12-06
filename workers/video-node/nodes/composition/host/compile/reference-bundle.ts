import path from 'node:path';
import { compositionPath } from '../../shared/document.ts';
import type { Composition } from '../../shared/document.ts';
import type { NativeCompositionBundle, NativeModule } from '../../shared/bundle.ts';
import {
  validateCompositionReferenceBundle,
  type CompositionReferenceAssetManifestItem,
  type CompositionReferenceBundleV1,
  type ReferenceAttachmentMeta,
} from '../../shared/reference.ts';
import { contentHash, compositionError as fail } from '../storage/files.ts';
import type { PreviewBundleResult } from '../render/editor-service.ts';
import { ASSET_MIME_MAP, transpileCompositionModule } from './compiler.ts';
import { makeCompositionTier, normalizePosix, pathKey } from './provenance.ts';
import { ALLOWED_RUNTIME_PACKAGE_SET, MISSING_RUNTIME_HINT } from './runtime-contract.ts';
import { resolveImportCandidate, scanImports, sourceExtensions } from './source-imports.ts';

const MAX_CLOSURE_BYTES = 64 * 1024 * 1024;
const MAX_CLOSURE_FILES = 512;
const DEFAULT_CACHE_MAX_ENTRIES = 16;
const DEFAULT_CACHE_MAX_BYTES = 64 * 1024 * 1024;

export interface CompiledReferenceBundle extends NativeCompositionBundle {
  staticHash: string;
  documentHash: string;
  bundleHash: string;
}

export interface CompileReferenceBundleOptions {
  cacheKey?: string;
  rawText?: string;
  signal?: AbortSignal;
}

export interface ReferencePreviewBundleOptions {
  assetId?: string;
  versionKey?: string;
  rawText?: string;
  bundle: unknown;
  attachments?: Record<string, ReferenceAttachmentMeta>;
  knownStaticHash?: string;
  signal?: AbortSignal;
}

export interface ReferenceBundleCacheStats {
  entries: number;
  totalBytes: number;
  maxEntries: number;
  maxBytes: number;
}

function isSafePath(norm: string): boolean {
  return (
    !!norm &&
    compositionPath(norm) &&
    !norm.split('/').some((part) => part.startsWith('.') || part.toLowerCase() === 'node_modules')
  );
}

function computeInputDigest(
  bundle: unknown,
  attachments?: Record<string, ReferenceAttachmentMeta>,
  rawText?: string,
): string {
  const bundleText = typeof rawText === 'string' ? rawText : JSON.stringify(bundle);
  const attParts = attachments
    ? Object.keys(attachments)
        .sort()
        .map((k) => {
          const att = attachments[k];
          const b64 = typeof att?.base64 === 'string' ? att.base64 : '';
          return `${k}:${att?.mime || ''}:${b64.length}:${contentHash(b64)}`;
        })
    : [];
  return contentHash(bundleText + '\n' + attParts.join('\n'));
}

export function compileReferenceBundleUncached(
  bundle: unknown,
  attachments?: Record<string, ReferenceAttachmentMeta>,
  signal?: AbortSignal,
): CompiledReferenceBundle {
  if (signal?.aborted) fail('preview_aborted', '预览请求已取消');

  const validated: CompositionReferenceBundleV1 = validateCompositionReferenceBundle(
    bundle,
    attachments,
  );
  const normEntry = normalizePosix(validated.entry);
  const result: NativeCompositionBundle = {
    root: normEntry,
    documents: {},
    modules: {},
    assets: {},
    hashes: {},
    hash: '',
  };

  const compositionsByKey = new Map<string, { norm: string; doc: Composition }>();
  for (const [rawPath, doc] of Object.entries(validated.compositions)) {
    const norm = normalizePosix(rawPath);
    if (!isSafePath(norm)) fail('invalid_path', '合成文件须位于普通项目内容目录');
    compositionsByKey.set(pathKey(norm), { norm, doc });
  }

  const sourcesByKey = new Map<string, { norm: string; text: string }>();
  for (const [rawPath, text] of Object.entries(validated.sources)) {
    const norm = normalizePosix(rawPath);
    if (!isSafePath(norm)) fail('invalid_path', '合成文件须位于普通项目内容目录');
    sourcesByKey.set(pathKey(norm), { norm, text });
  }

  const manifestByKey = new Map<
    string,
    { norm: string; item: CompositionReferenceAssetManifestItem }
  >();
  for (const item of validated.assetManifest) {
    const norm = normalizePosix(item.path);
    if (!isSafePath(norm)) fail('invalid_path', '合成文件须位于普通项目内容目录');
    manifestByKey.set(pathKey(norm), { norm, item });
  }

  const loadedHashes = new Map<string, string>();
  const visitedDocs = new Map<string, Composition>();
  const visitedModules = new Map<string, NativeModule>();
  const visitedAssets = new Map<string, string>();
  let bytes = 0;
  let count = 0;

  const trackBudget = (norm: string, rawBytes: Buffer): string => {
    const key = pathKey(norm);
    let h = loadedHashes.get(key);
    if (!h) {
      bytes += rawBytes.length;
      count++;
      if (bytes > MAX_CLOSURE_BYTES || count > MAX_CLOSURE_FILES) {
        fail('compile_budget', '依赖闭包超过 64 MiB 或 512 文件');
      }
      h = contentHash(rawBytes);
      loadedHashes.set(key, h);
    }
    if (!Object.hasOwn(result.hashes, norm)) result.hashes[norm] = h;
    return h;
  };

  const asset = (rel: string): string => {
    if (signal?.aborted) fail('preview_aborted', '预览请求已取消');
    const norm = normalizePosix(rel);
    const key = pathKey(norm);
    if (!isSafePath(norm)) fail('invalid_path', '合成文件须位于普通项目内容目录');
    const cached = visitedAssets.get(key);
    if (cached !== undefined) {
      if (!Object.hasOwn(result.assets, norm)) result.assets[norm] = cached;
      return norm;
    }
    const ext = path.posix.extname(norm).toLowerCase();
    const resolvedMime = ASSET_MIME_MAP[ext];
    if (!resolvedMime) fail('unsupported_asset', '暂不支持的素材格式：' + norm);

    const manifestEntry = manifestByKey.get(key);
    let dataUri: string;
    if (manifestEntry) {
      const sha = manifestEntry.item.sha256;
      const att = attachments && Object.hasOwn(attachments, sha) ? attachments[sha] : undefined;
      if (!att || typeof att.base64 !== 'string') {
        return fail('missing_dependency', '依赖不存在：' + norm);
      }
      const rawBytes = Buffer.from(att.base64, 'base64');
      if (!rawBytes.length || contentHash(rawBytes) !== sha) {
        fail('invalid_reference', '合成参考附件校验失败：' + norm);
      }
      trackBudget(manifestEntry.norm, rawBytes);
      dataUri = 'data:' + resolvedMime + ';base64,' + rawBytes.toString('base64');
    } else {
      const sourceEntry = sourcesByKey.get(key);
      if (!sourceEntry) return fail('missing_dependency', '依赖不存在：' + norm);
      const rawBytes = Buffer.from(sourceEntry.text, 'utf8');
      trackBudget(sourceEntry.norm, rawBytes);
      dataUri = 'data:' + resolvedMime + ';base64,' + rawBytes.toString('base64');
    }

    visitedAssets.set(key, dataUri);
    result.assets[norm] = dataUri;
    return norm;
  };

  const owners = new Map<string, Set<string>>();
  for (const [comp, { doc }] of compositionsByKey) {
    for (const source of Object.values(doc.sources)) {
      if (source.kind !== 'code') continue;
      const key = pathKey(source.path);
      const set = owners.get(key) ?? new Set<string>();
      set.add(comp);
      owners.set(key, set);
    }
  }
  type CandidateTier = ReturnType<typeof makeCompositionTier>;
  const resolve = (from: string, spec: string, tierOf: CandidateTier): string => {
    if (ALLOWED_RUNTIME_PACKAGE_SET.has(spec)) return spec.startsWith('@') ? spec : '@' + spec;
    if (!spec.startsWith('./') && !spec.startsWith('../')) {
      return fail(
        'missing_runtime',
        '尚未接入的运行依赖：' + spec + '（' + from + '）。' + MISSING_RUNTIME_HINT,
      );
    }
    const best = resolveImportCandidate(from, spec, (candidate) => {
      const normP = normalizePosix(candidate);
      const keyP = pathKey(normP);
      if (!isSafePath(normP)) {
        return fail('invalid_path', '合成文件须位于普通项目内容目录');
      }
      const hit = sourcesByKey.get(keyP)?.norm ?? manifestByKey.get(keyP)?.norm;
      return hit ? { path: hit, tier: tierOf(hit, keyP) } : null;
    });
    if (best) return best;
    return fail('missing_dependency', '找不到模块：' + from + ' → ' + spec);
  };

  function module(rel: string, tierOf: CandidateTier): void {
    if (signal?.aborted) fail('preview_aborted', '预览请求已取消');
    const norm = normalizePosix(rel);
    const key = pathKey(norm);
    if (!isSafePath(norm)) fail('invalid_path', '合成文件须位于普通项目内容目录');
    const cached = visitedModules.get(key);
    if (cached) {
      if (!Object.hasOwn(result.modules, norm)) result.modules[norm] = cached;
      return;
    }

    const ext = path.posix.extname(norm).toLowerCase();
    const imports: Record<string, string> = { 'react/jsx-runtime': '@react/jsx-runtime' };
    const entryMod: NativeModule = { code: '', imports };
    visitedModules.set(key, entryMod);
    result.modules[norm] = entryMod;

    if (ASSET_MIME_MAP[ext]) {
      const assetPath = asset(norm);
      entryMod.code = 'module.exports = ' + JSON.stringify(result.assets[assetPath]) + ';';
      return;
    }

    const srcEntry = sourcesByKey.get(key);
    if (!srcEntry) fail('missing_dependency', '依赖不存在：' + norm);
    const text = srcEntry!.text;
    const rawBytes = Buffer.from(text, 'utf8');
    trackBudget(srcEntry!.norm, rawBytes);

    if (['.glsl', '.vert', '.frag', '.wgsl'].includes(ext)) {
      entryMod.code = 'module.exports = ' + JSON.stringify(text) + ';';
      return;
    }
    if (ext === '.json') {
      let parsedJson: unknown;
      try {
        parsedJson = JSON.parse(text);
      } catch {
        fail('invalid_source', 'JSON 模块解析失败：' + norm);
      }
      entryMod.code = 'module.exports = ' + JSON.stringify(parsedJson) + ';';
      return;
    }
    if (!sourceExtensions.has(ext)) {
      fail('unsupported_module', '暂不支持的源码模块：' + norm);
    }

    scanImports(
      srcEntry!.norm,
      text,
      (spec) => {
        const target = resolve(srcEntry!.norm, spec, tierOf);
        imports[spec] = target;
        if (!target.startsWith('@')) {
          module(target, tierOf);
        }
      },
      { onDynamic: () => fail('dynamic_dependency', '模块路径必须为静态字符串：' + norm) },
    );

    entryMod.code = transpileCompositionModule(srcEntry!.norm, text);
  }

  function document(rel: string, stack: string[], stackKeys: string[]): void {
    if (signal?.aborted) fail('preview_aborted', '预览请求已取消');
    const norm = normalizePosix(rel);
    const key = pathKey(norm);
    if (stackKeys.includes(key)) {
      fail('composition_cycle', '合成循环引用：' + [...stack, norm].join(' → '));
    }
    if (stack.length > 32) fail('compile_budget', '合成嵌套过深');

    const cached = visitedDocs.get(key);
    if (cached) {
      if (!Object.hasOwn(result.documents, norm)) result.documents[norm] = cached;
      return;
    }

    const compEntry = compositionsByKey.get(key);
    if (!compEntry) fail('missing_dependency', '依赖不存在：' + norm);
    const doc = compEntry!.doc;
    trackBudget(compEntry!.norm, Buffer.from(JSON.stringify(doc), 'utf8'));
    visitedDocs.set(key, doc);
    result.documents[compEntry!.norm] = doc;

    const explicit = new Set(
      Object.values(doc.sources)
        .filter((s) => s.kind === 'code')
        .map((s) => pathKey(s.path)),
    );
    const tierOf = makeCompositionTier({ version: 1, owners: {} }, owners, norm, explicit);
    for (const s of Object.values(doc.sources)) {
      if (s.kind === 'composition') {
        document(s.path, [...stack, compEntry!.norm], [...stackKeys, key]);
      } else if (s.kind === 'code') {
        module(s.path, tierOf);
      } else {
        asset(s.path);
      }
    }
  }

  document(normEntry, [], []);
  result.hash = contentHash(JSON.stringify(result));
  const staticHash = contentHash(
    JSON.stringify({ root: result.root, modules: result.modules, assets: result.assets }),
  );
  const documentHash =
    result.hashes[result.root] ?? contentHash(JSON.stringify(result.documents[result.root]));
  return {
    ...result,
    staticHash,
    documentHash,
    bundleHash: result.hash,
  };
}

export function createReferenceBundleCompiler(limits?: { maxEntries?: number; maxBytes?: number }) {
  const maxEntries = Math.max(1, limits?.maxEntries ?? DEFAULT_CACHE_MAX_ENTRIES);
  const maxBytes = Math.max(1, limits?.maxBytes ?? DEFAULT_CACHE_MAX_BYTES);
  const cache = new Map<string, { compiled: CompiledReferenceBundle; byteSize: number }>();
  let totalBytes = 0;

  const evictOldest = () => {
    while (cache.size > maxEntries || totalBytes > maxBytes) {
      const oldestKey = cache.keys().next().value;
      if (oldestKey === undefined) break;
      const oldest = cache.get(oldestKey);
      cache.delete(oldestKey);
      if (oldest) totalBytes -= oldest.byteSize;
    }
  };

  function compileReferenceBundle(
    bundle: unknown,
    attachments?: Record<string, ReferenceAttachmentMeta>,
    options?: CompileReferenceBundleOptions,
  ): CompiledReferenceBundle {
    if (options?.signal?.aborted) fail('preview_aborted', '预览请求已取消');

    const digest = computeInputDigest(bundle, attachments, options?.rawText);
    const fullKey = `${options?.cacheKey || 'anon'}\0${digest}`;
    const hit = cache.get(fullKey);
    if (hit) {
      cache.delete(fullKey);
      cache.set(fullKey, hit);
      return hit.compiled;
    }

    const compiled = compileReferenceBundleUncached(bundle, attachments, options?.signal);
    const byteSize = Buffer.byteLength(JSON.stringify(compiled), 'utf8');
    if (byteSize <= maxBytes) {
      cache.set(fullKey, { compiled, byteSize });
      totalBytes += byteSize;
      evictOldest();
    }
    return compiled;
  }

  function getReferencePreviewBundle(opts: ReferencePreviewBundleOptions): PreviewBundleResult {
    const cacheKey = opts.assetId ? `${opts.assetId}:${opts.versionKey || ''}` : undefined;
    const compiled = compileReferenceBundle(opts.bundle, opts.attachments, {
      cacheKey,
      rawText: opts.rawText,
      signal: opts.signal,
    });
    const omitStatic = Boolean(
      opts.knownStaticHash && opts.knownStaticHash === compiled.staticHash,
    );
    return {
      ok: true,
      root: compiled.root,
      documents: compiled.documents,
      hashes: compiled.hashes,
      documentHash: compiled.documentHash,
      staticHash: compiled.staticHash,
      bundleHash: compiled.bundleHash,
      ...(omitStatic
        ? { unchangedStatic: true }
        : { modules: compiled.modules, assets: compiled.assets }),
    };
  }

  function clearCache(): void {
    cache.clear();
    totalBytes = 0;
  }

  function cacheStats(): ReferenceBundleCacheStats {
    return { entries: cache.size, totalBytes, maxEntries, maxBytes };
  }

  return {
    compileReferenceBundle,
    getReferencePreviewBundle,
    clearCache,
    cacheStats,
  };
}

const defaultCompiler = createReferenceBundleCompiler();

export const compileReferenceBundle = defaultCompiler.compileReferenceBundle;
export const getReferencePreviewBundle = defaultCompiler.getReferencePreviewBundle;
export const clearReferenceBundleCache = defaultCompiler.clearCache;
export const getReferenceBundleCacheStats = defaultCompiler.cacheStats;
