import fs from 'node:fs';
import type { WorkspaceStoragePort } from '../storage/workspace.ts';
import { createCompositionDocuments } from '../storage/documents.ts';
import { createCompositionTransactions } from '../storage/transactions.ts';
import {
  compileComposition,
  candidateResolutionEpoch,
  importCandidatesUnchanged,
  readCompositionDocumentGraph,
} from '../compile/compiler.ts';
import { saveCompositionRevision } from '../storage/revisions.ts';
import {
  openCompositionRenderer,
  renderDiagnostic,
  type RenderProgress,
  type CompositionRenderer,
  type CompositionRendererOptions,
  type FrameCaptureOptions,
} from './render.ts';
import { contentHash, contentPath, compositionError as fail } from '../storage/files.ts';
import type { CompositionAccess } from '../storage/files.ts';
import type { CompositionChange } from '../storage/transactions.ts';
import type { NativeCompositionBundle, NativeModule } from '../../shared/bundle.ts';
import {
  findLayer,
  layerVisualSignature,
  parseComposition,
  validCompositionId,
  type Composition,
} from '../../shared/document.ts';
import { normalizePosix } from '../compile/provenance.ts';

const FRAME_CACHE_MAX = 120;
const THUMB_CACHE_MAX = 240;
const PREVIEW_BUNDLE_CACHE_MAX = 8;

export interface PreviewBundleResult {
  ok: true;
  root: string;
  documents: Record<string, Composition>;
  hashes: Record<string, string>;
  documentHash: string;
  staticHash: string;
  bundleHash: string;
  unchangedStatic?: boolean;
  modules?: Record<string, NativeModule>;
  assets?: Record<string, string>;
}

export interface RenderedFrameResult {
  frame: number;
  hash: string;
  documentHash: string;
  mime: 'image/png' | 'image/jpeg';
  buffer: Buffer;
  width: number;
  height: number;
}

export interface RenderFrameOptions extends FrameCaptureOptions {
  coalesce?: boolean;
  signal?: AbortSignal;
  width?: number;
  height?: number;
  thumbHeight?: number;
  priority?: 'interactive' | 'background';
  authorize?: CompositionAccess;
}

export type CompositionEditorService = ReturnType<typeof createCompositionEditorService>;

/** 人的编辑入口。权限由宿主注入；项目源码绝不进入宿主 UI 的 JS 上下文。 */
export function createCompositionEditorService({
  storage,
  authorize,
  changed = () => {},
  openRenderer = openCompositionRenderer,
  idleMs = 30000,
}: {
  storage?: WorkspaceStoragePort;
  authorize: (project: string) => CompositionAccess;
  changed?: (project: string, files: string[]) => void;
  openRenderer?: (
    bundle: NativeCompositionBundle,
    opts?: CompositionRendererOptions,
  ) => Promise<CompositionRenderer>;
  idleMs?: number;
}) {
  let pending = 0,
    interactivePending = 0,
    backgroundPending = 0,
    disposed = false,
    busy = false;
  const interactiveQueue: Array<() => void> = [];
  const backgroundQueue: Array<() => void> = [];
  const idleWaiters: Array<() => void> = [];
  const hasInteractivePending = () => interactiveQueue.length > 0;
  const acquireTurn = (
    priority: 'interactive' | 'background' = 'interactive',
    signal?: AbortSignal,
  ) => {
    if (signal?.aborted) fail('preview_aborted', '预览请求已取消');
    if (!busy) {
      busy = true;
      return Promise.resolve();
    }
    const queue = priority === 'background' ? backgroundQueue : interactiveQueue;
    return new Promise<void>((resolve, reject) => {
      const grant = () => {
        signal?.removeEventListener('abort', abort);
        resolve();
      };
      const abort = () => {
        const index = queue.indexOf(grant);
        if (index >= 0) queue.splice(index, 1);
        reject(
          Object.assign(new Error('预览请求已取消'), { code: 'preview_aborted', status: 499 }),
        );
      };
      queue.push(grant);
      signal?.addEventListener('abort', abort, { once: true });
    });
  };
  const releaseTurn = () => {
    const next = interactiveQueue.shift() ?? backgroundQueue.shift();
    if (next) {
      next();
      return;
    }
    busy = false;
    while (idleWaiters.length) idleWaiters.shift()?.();
  };
  const waitIdle = () =>
    !busy && interactiveQueue.length === 0 && backgroundQueue.length === 0
      ? Promise.resolve()
      : new Promise<void>((resolve) => {
          idleWaiters.push(resolve);
        });
  let active: {
    sizeKey: string;
    bundleHash: string;
    renderer: CompositionRenderer;
    progress: RenderProgress;
  } | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const sessions = new Map<string, Set<string>>();
  type CachedFrameEntry = {
    buffer: Buffer;
    mime: 'image/png' | 'image/jpeg';
    hash: string;
    documentHash: string;
    width: number;
    height: number;
  };
  const frameCache = new Map<string, CachedFrameEntry>();
  const thumbCache = new Map<string, CachedFrameEntry>();
  interface CachedFileStat {
    abs: string;
    ino: bigint;
    mtimeNs: bigint;
    ctimeNs: bigint;
    size: bigint;
  }
  const MISSING_STAT_SENTINEL = (abs: string): CachedFileStat => ({
    abs,
    ino: -1n,
    mtimeNs: -1n,
    ctimeNs: -1n,
    size: -1n,
  });
  const readFileStat = (abs: string): CachedFileStat => {
    const st = fs.lstatSync(abs, { bigint: true, throwIfNoEntry: false });
    if (st?.isFile() && !st.isSymbolicLink() && st.nlink === 1n) {
      return { abs, ino: st.ino, mtimeNs: st.mtimeNs, ctimeNs: st.ctimeNs, size: st.size };
    }
    return MISSING_STAT_SENTINEL(abs);
  };
  const canAuthorizeAll = (rels: Iterable<string>, auth: CompositionAccess): boolean => {
    try {
      for (const rel of rels) auth(rel, 'read');
      return true;
    } catch {
      return false;
    }
  };
  const previewCache = new Map<
    string,
    {
      bundle: NativeCompositionBundle;
      staticHash: string;
      documentHash: string;
      sourceDepsKey: string;
      docHashes: Record<string, string>;
      nonDocHashes: Record<string, string>;
      fileStats: Map<string, CachedFileStat>;
      docFileStats: Map<string, CachedFileStat>;
      missingCandidates: Set<string>;
      resolutionEpoch: string;
    }
  >();
  const latestStreamTicket = new Map<string, number>();
  let streamSeq = 0;

  const computeStaticHash = (b: NativeCompositionBundle) =>
    contentHash(JSON.stringify({ root: b.root, modules: b.modules, assets: b.assets }));

  const sourceDepsSignature = (documents: Record<string, Composition>) => {
    const docKeys = Object.keys(documents).sort();
    const parts: string[] = [];
    for (const dk of docKeys) {
      const doc = documents[dk];
      const sids = Object.keys(doc.sources || {}).sort();
      for (const sid of sids) {
        const s = doc.sources[sid];
        parts.push(
          `${dk}\0${sid}\0${s.kind}\0${normalizePosix(s.path)}\0${s.kind === 'code' ? s.export : ''}`,
        );
      }
    }
    return parts.join('\n');
  };

  const sameRecords = (a: Record<string, string>, b: Record<string, string>) => {
    const ka = Object.keys(a);
    const kb = Object.keys(b);
    if (ka.length !== kb.length) return false;
    for (const k of ka) if (a[k] !== b[k]) return false;
    return true;
  };

  const putPreviewCache = (
    sk: string,
    entryVal: {
      bundle: NativeCompositionBundle;
      staticHash: string;
      documentHash: string;
      sourceDepsKey: string;
      docHashes: Record<string, string>;
      nonDocHashes: Record<string, string>;
      fileStats: Map<string, CachedFileStat>;
      docFileStats: Map<string, CachedFileStat>;
      missingCandidates: Set<string>;
      resolutionEpoch: string;
    },
  ) => {
    previewCache.delete(sk);
    previewCache.set(sk, entryVal);
    while (previewCache.size > PREVIEW_BUNDLE_CACHE_MAX) {
      const oldest = previewCache.keys().next().value;
      if (oldest === undefined) break;
      previewCache.delete(oldest);
    }
  };

  const statsMatchAll = (map: Map<string, CachedFileStat>) => {
    for (const [, info] of map) {
      if (info.ino < 0n) return false;
      const st = fs.lstatSync(info.abs, { bigint: true, throwIfNoEntry: false });
      if (
        !st ||
        !st.isFile() ||
        st.isSymbolicLink() ||
        st.nlink !== 1n ||
        st.ino !== info.ino ||
        st.mtimeNs !== info.mtimeNs ||
        st.ctimeNs !== info.ctimeNs ||
        st.size !== info.size
      ) {
        return false;
      }
    }
    return true;
  };

  const cacheCompiledBundle = (
    sk: string,
    project: string,
    auth: CompositionAccess,
    bundle: NativeCompositionBundle,
    documentHash: string,
    missingCandidates: Set<string>,
    resolutionEpoch: string,
  ) => {
    const staticHash = computeStaticHash(bundle);
    const realRoot = fs.realpathSync(project);
    const fileStats = new Map<string, CachedFileStat>();
    const docFileStats = new Map<string, CachedFileStat>();
    const docHashes: Record<string, string> = {};
    const nonDocHashes: Record<string, string> = {};
    for (const [rel, h] of Object.entries(bundle.hashes)) {
      const abs = contentPath(realRoot, rel, 'read', auth);
      const statInfo = readFileStat(abs);
      if (/\.composition\.json$/i.test(rel)) {
        docHashes[rel] = h;
        docFileStats.set(rel, statInfo);
      } else {
        nonDocHashes[rel] = h;
        fileStats.set(rel, statInfo);
      }
    }
    const entryVal = {
      bundle,
      staticHash,
      documentHash,
      sourceDepsKey: sourceDepsSignature(bundle.documents),
      resolutionEpoch,
      missingCandidates,
      docHashes,
      nonDocHashes,
      fileStats,
      docFileStats,
    };
    putPreviewCache(sk, entryVal);
    return entryVal;
  };

  function currentPreview(sk: string, project: string) {
    const cached = previewCache.get(sk);
    if (
      cached?.resolutionEpoch &&
      cached.resolutionEpoch !== candidateResolutionEpoch(project, storage)
    )
      return undefined;
    return cached;
  }

  const resolveFastBundleForRender = (
    project: string,
    entry: string,
    documentHash: string,
    customAuth?: CompositionAccess,
  ): { bundle: NativeCompositionBundle; staticHash: string } => {
    const sk = sessionKey(project, entry);
    const auth = customAuth ?? authorize(project);
    const cached = currentPreview(sk, project);
    if (
      cached &&
      cached.documentHash === documentHash &&
      importCandidatesUnchanged(cached.missingCandidates) &&
      statsMatchAll(cached.fileStats) &&
      statsMatchAll(cached.docFileStats) &&
      canAuthorizeAll(Object.keys(cached.bundle.hashes), auth)
    ) {
      return { bundle: cached.bundle, staticHash: cached.staticHash };
    }
    if (
      cached &&
      importCandidatesUnchanged(cached.missingCandidates) &&
      statsMatchAll(cached.fileStats) &&
      canAuthorizeAll(Object.keys(cached.nonDocHashes), auth)
    ) {
      const docGraph = createCompositionTransactions(project, auth, { storage }).consistent(() =>
        readCompositionDocumentGraph(project, entry, auth),
      );
      const nextSourceDepsKey = sourceDepsSignature(docGraph.documents);
      if (nextSourceDepsKey === cached.sourceDepsKey) {
        const hashes = { ...cached.nonDocHashes, ...docGraph.docHashes };
        const docsUnchanged = sameRecords(cached.docHashes, docGraph.docHashes);
        const nextBundle: NativeCompositionBundle = {
          root: cached.bundle.root,
          documents: docGraph.documents,
          modules: cached.bundle.modules,
          assets: cached.bundle.assets,
          hashes,
          hash: docsUnchanged ? cached.bundle.hash : '',
        };
        if (!docsUnchanged)
          nextBundle.hash = contentHash(JSON.stringify(nextBundle) + cached.resolutionEpoch);
        const realRoot = fs.realpathSync(project);
        const docFileStats = new Map<string, CachedFileStat>();
        for (const rel of Object.keys(docGraph.docHashes)) {
          const abs = contentPath(realRoot, rel, 'read', auth);
          docFileStats.set(rel, readFileStat(abs));
        }
        const nextDocHash = docGraph.docHashes[nextBundle.root] ?? documentHash;
        putPreviewCache(sk, {
          ...cached,
          bundle: nextBundle,
          documentHash: nextDocHash,
          docHashes: docGraph.docHashes,
          docFileStats,
        });
        return { bundle: nextBundle, staticHash: cached.staticHash };
      }
    }
    const missingCandidates = new Set<string>();
    const resolution = { epoch: '' };
    const compiled = compile(project, entry, auth, missingCandidates, resolution);
    const entryVal = cacheCompiledBundle(
      sk,
      project,
      auth,
      compiled,
      documentHash,
      missingCandidates,
      resolution.epoch,
    );
    return { bundle: compiled, staticHash: entryVal.staticHash };
  };

  const sessionKey = (project: string, entry: string) => JSON.stringify([project, entry]);
  const closeRendererSafe = async (
    r: CompositionRenderer | null | undefined,
    unrefTimer = false,
  ) => {
    if (!r) return;
    let closeTimer: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([
        Promise.resolve()
          .then(() => r.close())
          .catch(() => {}),
        new Promise<void>((resolve) => {
          closeTimer = setTimeout(resolve, 3500);
          if (unrefTimer) closeTimer.unref?.();
        }),
      ]);
    } finally {
      if (closeTimer) clearTimeout(closeTimer);
    }
  };
  async function release(unrefTimer = pending === 0) {
    const old = active;
    active = null;
    if (!old) return;
    await closeRendererSafe(old.renderer, unrefTimer);
  }
  function remember(project: string, entry: string, id: string) {
    const key = sessionKey(project, entry),
      ids = sessions.get(key) ?? new Set<string>();
    ids.add(id);
    sessions.set(key, ids);
  }
  function getCachedFrame(cacheKey: string, isThumb = false) {
    const store = isThumb ? thumbCache : frameCache;
    const hit = store.get(cacheKey);
    if (!hit) return null;
    store.delete(cacheKey);
    store.set(cacheKey, hit);
    return hit;
  }
  function putCachedFrame(cacheKey: string, entry: CachedFrameEntry, isThumb = false) {
    const store = isThumb ? thumbCache : frameCache;
    const max = isThumb ? THUMB_CACHE_MAX : FRAME_CACHE_MAX;
    store.delete(cacheKey);
    store.set(cacheKey, entry);
    while (store.size > max) {
      const oldest = store.keys().next().value;
      if (oldest === undefined) break;
      store.delete(oldest);
    }
  }
  function docs(project: string, customAuth?: CompositionAccess) {
    return createCompositionDocuments(project, customAuth ?? authorize(project), storage);
  }
  function compile(
    project: string,
    entry: string,
    customAuth?: CompositionAccess,
    missingCandidates?: Set<string>,
    resolution?: { epoch: string },
  ) {
    const auth = customAuth ?? authorize(project);
    return createCompositionTransactions(project, auth, { storage }).consistent(() =>
      compileComposition(project, entry, auth, {}, { storage, missingCandidates, resolution }),
    );
  }
  function read(project: string, entry: string, customAuth?: CompositionAccess) {
    return docs(project, customAuth).read(entry);
  }
  function source(project: string, entry: string, id: string, offset = 0) {
    return docs(project).source(entry, id, { offset, limit: 24000 });
  }
  function save(project: string, entry: string, id: string, changes: CompositionChange[]) {
    if (!Array.isArray(changes) || !changes.length || changes.length > 200)
      fail('invalid_revision', '需要 1–200 个文件修改');
    for (const c of changes) {
      if (!c || typeof c !== 'object' || Array.isArray(c) || typeof c.path !== 'string')
        fail('invalid_command', 'changes 每项必须是包含字符串 path 的对象');
    }
    // 编辑入口只接受当前合成、已引用源码及下一版直接引用的新源码；不能借此任意删除项目文件。
    const snapshot = read(project, entry),
      allowed = new Set([entry]);
    const documentChange = changes.find((c) => c.path === entry);
    if (!documentChange || typeof documentChange.text !== 'string' || !documentChange.text)
      return fail('invalid_revision', '修订必须包含当前合成');
    for (const s of Object.values(snapshot.document.sources))
      if (s.kind === 'code') allowed.add(s.path);
    const next = parseComposition(JSON.parse(documentChange.text));
    for (const s of Object.values(next.sources)) if (s.kind === 'code') allowed.add(s.path);
    for (const c of changes) {
      if (!allowed.has(c.path) || typeof c.text !== 'string')
        fail('invalid_revision', '只能保存当前合成及其直接引用源码');
      if (
        c.path !== entry &&
        !Object.values(snapshot.document.sources).some(
          (s) => s.kind === 'code' && s.path === c.path,
        )
      ) {
        if (
          c.expected !== null ||
          fs.existsSync(contentPath(project, c.path, 'read', authorize(project)))
        )
          fail('invalid_revision', '新源码不能覆盖已有项目文件');
      }
    }
    const { receipt } = saveCompositionRevision(project, entry, id, changes, authorize(project), {
      storage,
    });
    remember(project, entry, receipt.id);
    changed(project, Object.keys(receipt.hashes));
    return { snapshot: read(project, entry), receipt };
  }
  function undo(project: string, entry: string, id: string, nextId: string) {
    if (!sessions.get(sessionKey(project, entry))?.has(id))
      fail('invalid_undo', '只能撤销本次编辑会话的合成修订');
    const receipt = docs(project).undo(id, nextId);
    remember(project, entry, receipt.id);
    changed(project, Object.keys(receipt.hashes));
    return { snapshot: read(project, entry), receipt };
  }

  async function renderFramesInternal(
    project: string,
    entry: string,
    frames: readonly number[],
    expected?: string,
    opts: RenderFrameOptions = {},
  ): Promise<RenderedFrameResult[]> {
    if (disposed) fail('preview_closed', '预览服务已关闭');
    if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
    if (!frames.length) fail('bad_request', 'frames 不能为空');
    const format: 'png' | 'jpeg' = opts.format === 'jpeg' ? 'jpeg' : 'png';
    const rawQuality =
      typeof opts.quality === 'number' && Number.isFinite(opts.quality) ? opts.quality : 85;
    const quality =
      format === 'jpeg' ? Math.max(10, Math.min(100, Math.round(rawQuality))) : undefined;
    const mime: 'image/png' | 'image/jpeg' = format === 'jpeg' ? 'image/jpeg' : 'image/png';
    let targetLayerId: string | undefined;
    if (opts.layerId !== undefined && opts.layerId !== '') {
      if (typeof opts.layerId !== 'string' || !validCompositionId(opts.layerId.trim())) {
        fail('bad_request', 'layerId 无效');
      }
      targetLayerId = opts.layerId.trim();
    }
    const priority = opts.priority === 'background' ? 'background' : 'interactive';
    const isBackground = priority === 'background';
    const sk = sessionKey(project, entry);
    const ticket = ++streamSeq;
    if (opts.coalesce) latestStreamTicket.set(sk, ticket);
    else if (isBackground ? backgroundPending >= 8 : interactivePending >= 8) {
      fail('preview_busy', '预览正在处理，请稍后重试');
    }

    const withJobTimeout = async <T>(
      p: Promise<T>,
      progress: RenderProgress,
      deadline: number,
    ): Promise<T> => {
      if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
      const timeoutError = () =>
        Object.assign(Error('原生预览超过执行时限 ' + renderDiagnostic(progress)), {
          code: 'preview_timeout',
          status: 504,
        });
      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        throw timeoutError();
      }
      let jobTimer: ReturnType<typeof setTimeout> | undefined;
      let onAbort: (() => void) | undefined;
      try {
        return await Promise.race([
          p,
          new Promise<never>((_, reject) => {
            jobTimer = setTimeout(() => reject(timeoutError()), remaining);
            jobTimer.unref?.();
            if (opts.signal) {
              onAbort = () =>
                reject(
                  Object.assign(new Error('预览请求已取消'), {
                    code: 'preview_aborted',
                    status: 499,
                  }),
                );
              opts.signal.addEventListener('abort', onAbort, { once: true });
            }
          }),
        ]);
      } finally {
        if (jobTimer) clearTimeout(jobTimer);
        if (onAbort && opts.signal) opts.signal.removeEventListener('abort', onAbort);
      }
    };

    clearTimeout(timer);
    pending++;
    if (isBackground) backgroundPending++;
    else interactivePending++;
    const runBatch = async (): Promise<RenderedFrameResult[]> => {
      await acquireTurn(priority, opts.signal);
      let holdingTurn = true;
      const deadline = Date.now() + 40000;
      try {
        if (disposed) fail('preview_closed', '预览服务已关闭');
        if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
        if (opts.coalesce && latestStreamTicket.get(sk) !== ticket) {
          // Stale seek superseded by a newer frame request; fail gently before reading/compiling.
          fail('preview_superseded', '预览帧已被更新请求替代');
        }
        let snapshot = read(project, entry, opts.authorize);
        if (expected !== undefined && expected !== '' && snapshot.hash !== expected) {
          fail('revision_conflict', '合成已变化，请重新读取后预览');
        }
        if (targetLayerId && !findLayer(snapshot.document, targetLayerId)) {
          fail('missing_layer', `找不到图层：${targetLayerId}`);
        }
        const totalFrames = Math.ceil(snapshot.document.duration * snapshot.document.fps);
        for (const frame of frames) {
          if (!Number.isInteger(frame) || frame < 0 || frame >= totalFrames) {
            fail('invalid_frame', '帧号超出合成范围');
          }
        }
        if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
        const isThumb =
          typeof opts.thumbHeight === 'number' &&
          Number.isFinite(opts.thumbHeight) &&
          opts.thumbHeight > 0;
        let viewWidth =
          typeof opts.width === 'number' && Number.isFinite(opts.width) && opts.width > 0
            ? Math.round(opts.width)
            : snapshot.document.width;
        let viewHeight =
          typeof opts.height === 'number' && Number.isFinite(opts.height) && opts.height > 0
            ? Math.round(opts.height)
            : snapshot.document.height;
        if (isThumb) {
          const docH = Math.max(1, snapshot.document.height);
          const docW = Math.max(1, snapshot.document.width);
          const targetH = Math.max(16, Math.min(docH, Math.round(opts.thumbHeight!)));
          viewHeight = targetH;
          viewWidth = Math.max(1, Math.round((targetH * docW) / docH));
        }
        const rendererKey = JSON.stringify([project, entry, viewWidth, viewHeight]);
        let resolved = resolveFastBundleForRender(project, entry, snapshot.hash, opts.authorize);
        let bundle: NativeCompositionBundle = resolved.bundle;
        let staticHash: string = resolved.staticHash;

        const out: RenderedFrameResult[] = [];
        let didYield = false;
        for (let i = 0; i < frames.length; i++) {
          const frame = frames[i];
          if (didYield) {
            didYield = false;
            if (disposed) fail('preview_closed', '预览服务已关闭');
            if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
            snapshot = read(project, entry, opts.authorize);
            if (expected !== undefined && expected !== '' && snapshot.hash !== expected) {
              fail('revision_conflict', '合成已变化，请重新读取后预览');
            }
            if (targetLayerId && !findLayer(snapshot.document, targetLayerId)) {
              fail('missing_layer', `找不到图层：${targetLayerId}`);
            }
            resolved = resolveFastBundleForRender(project, entry, snapshot.hash, opts.authorize);
            bundle = resolved.bundle;
            staticHash = resolved.staticHash;
          }
          const visualKey =
            layerVisualSignature(
              bundle.root,
              (p) => bundle.documents[p] ?? bundle.documents[normalizePosix(p)],
              {
                layerId: targetLayerId,
                sourceHashes: bundle.hashes,
                externalTag: staticHash,
              },
            ) || bundle.hash;
          const cacheKey = `${visualKey}:${targetLayerId ?? ''}:${frame}:${format}:${quality ?? ''}:${viewWidth}x${viewHeight}`;
          const cached = getCachedFrame(cacheKey, isThumb);
          if (cached) {
            out.push({
              frame,
              hash: cached.hash,
              documentHash: snapshot.hash,
              mime: cached.mime,
              buffer: cached.buffer,
              width: cached.width,
              height: cached.height,
            });
          } else {
            try {
              if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
              const sameSession = active?.sizeKey === rendererKey;
              const reused =
                sameSession && active
                  ? active.bundleHash === bundle.hash
                    ? true
                    : typeof active.renderer.update === 'function'
                      ? await withJobTimeout(
                          active.renderer.update(bundle, opts.signal),
                          active.progress,
                          deadline,
                        )
                      : false
                  : false;
              if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
              if (reused && active) {
                active.bundleHash = bundle.hash;
              } else {
                await release();
                if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
                let openSettled = false;
                const progress: RenderProgress = { stage: 'launch-browser', frame };
                const opening = new AbortController();
                const openPromise = openRenderer(bundle, {
                  progress,
                  signal: opts.signal
                    ? AbortSignal.any([opts.signal, opening.signal])
                    : opening.signal,
                  width: viewWidth,
                  height: viewHeight,
                  timeoutMs: Math.max(15000, Math.min(35000, Math.floor(deadline - Date.now()))),
                }).then((r) => {
                  if (openSettled) void closeRendererSafe(r);
                  return r;
                });
                let opened: CompositionRenderer;
                try {
                  opened = await withJobTimeout(openPromise, progress, deadline);
                } catch (err) {
                  openSettled = true;
                  opening.abort();
                  openPromise.catch(() => {});
                  throw err;
                }
                if (opts.signal?.aborted || disposed) {
                  openSettled = true;
                  await closeRendererSafe(opened);
                  fail(
                    disposed ? 'preview_closed' : 'preview_aborted',
                    disposed ? '预览服务已关闭' : '预览请求已取消',
                  );
                }
                active = {
                  sizeKey: rendererKey,
                  bundleHash: bundle.hash,
                  renderer: opened,
                  progress,
                };
              }
              if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
              const buf = await withJobTimeout(
                active.renderer.frame(frame, {
                  signal: opts.signal,
                  format,
                  quality,
                  layerId: targetLayerId,
                }),
                active.progress,
                deadline,
              );
              putCachedFrame(
                cacheKey,
                {
                  buffer: buf,
                  mime,
                  hash: bundle.hash,
                  documentHash: snapshot.hash,
                  width: viewWidth,
                  height: viewHeight,
                },
                isThumb,
              );
              out.push({
                frame,
                hash: bundle.hash,
                documentHash: snapshot.hash,
                mime,
                buffer: buf,
                width: viewWidth,
                height: viewHeight,
              });
            } catch (e) {
              await release();
              throw e;
            }
          }
          if (priority === 'background' && i < frames.length - 1 && hasInteractivePending()) {
            holdingTurn = false;
            releaseTurn();
            await Promise.resolve();
            await acquireTurn('background', opts.signal);
            holdingTurn = true;
            didYield = true;
          }
        }
        return out;
      } finally {
        if (holdingTurn) releaseTurn();
      }
    };

    const job = runBatch();
    try {
      if (!opts.signal) return await job;
      if (opts.signal.aborted) fail('preview_aborted', '预览请求已取消');
      return await new Promise<RenderedFrameResult[]>((resolve, reject) => {
        const onAbort = () =>
          reject(
            Object.assign(new Error('预览请求已取消'), { code: 'preview_aborted', status: 499 }),
          );
        opts.signal!.addEventListener('abort', onAbort, { once: true });
        job.then(
          (val) => {
            opts.signal!.removeEventListener('abort', onAbort);
            resolve(val);
          },
          (err) => {
            opts.signal!.removeEventListener('abort', onAbort);
            reject(err);
          },
        );
      });
    } finally {
      pending--;
      if (isBackground) backgroundPending--;
      else interactivePending--;
      if (!pending && !disposed) {
        timer = setTimeout(() => {
          void acquireTurn('background')
            .then(() => release(true))
            .catch(() => {})
            .finally(() => releaseTurn());
        }, idleMs);
        timer.unref();
      }
    }
  }

  async function renderFrame(
    project: string,
    entry: string,
    frame: number,
    expected?: string,
    opts: RenderFrameOptions = {},
  ): Promise<RenderedFrameResult> {
    const [result] = await renderFramesInternal(project, entry, [frame], expected, opts);
    return result;
  }

  async function renderFrames(
    project: string,
    entry: string,
    frames: readonly number[],
    expected?: string,
    opts: Omit<RenderFrameOptions, 'coalesce'> = {},
  ): Promise<RenderedFrameResult[]> {
    return renderFramesInternal(project, entry, frames, expected, opts);
  }

  async function preview(project: string, entry: string, frame: number, expected?: string) {
    const res = await renderFrame(project, entry, frame, expected, { format: 'png' });
    return {
      frame: res.frame,
      hash: res.hash,
      documentHash: res.documentHash,
      image: 'data:image/png;base64,' + res.buffer.toString('base64'),
    };
  }

  function getPreviewBundle(
    project: string,
    entry: string,
    opts: { expected?: string; knownStaticHash?: string; signal?: AbortSignal } = {},
  ): PreviewBundleResult {
    if (disposed) fail('preview_closed', '预览服务已关闭');
    if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
    const auth = authorize(project);
    const snapshot = read(project, entry);
    if (opts.expected !== undefined && opts.expected !== '' && snapshot.hash !== opts.expected) {
      fail('revision_conflict', '合成已变化，请重新读取后预览');
    }
    const sk = sessionKey(project, entry);
    const cached = currentPreview(sk, project);
    let bundle: NativeCompositionBundle | null = null;
    let staticHash = '';
    let documentHash = snapshot.hash;

    if (
      cached &&
      importCandidatesUnchanged(cached.missingCandidates) &&
      statsMatchAll(cached.fileStats) &&
      canAuthorizeAll(Object.keys(cached.nonDocHashes), auth)
    ) {
      const docGraph = createCompositionTransactions(project, auth, { storage }).consistent(() =>
        readCompositionDocumentGraph(project, entry, auth),
      );
      if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
      const nextSourceDepsKey = sourceDepsSignature(docGraph.documents);
      if (nextSourceDepsKey === cached.sourceDepsKey) {
        const hashes = { ...cached.nonDocHashes, ...docGraph.docHashes };
        const docsUnchanged = sameRecords(cached.docHashes, docGraph.docHashes);
        const nextBundle: NativeCompositionBundle = {
          root: cached.bundle.root,
          documents: docGraph.documents,
          modules: cached.bundle.modules,
          assets: cached.bundle.assets,
          hashes,
          hash: docsUnchanged ? cached.bundle.hash : '',
        };
        if (!docsUnchanged)
          nextBundle.hash = contentHash(JSON.stringify(nextBundle) + cached.resolutionEpoch);
        staticHash = cached.staticHash;
        bundle = nextBundle;
        documentHash = docGraph.docHashes[nextBundle.root] ?? snapshot.hash;
        const realRoot = fs.realpathSync(project);
        const docFileStats = new Map<string, CachedFileStat>();
        for (const rel of Object.keys(docGraph.docHashes)) {
          const abs = contentPath(realRoot, rel, 'read', auth);
          docFileStats.set(rel, readFileStat(abs));
        }
        putPreviewCache(sk, {
          ...cached,
          bundle: nextBundle,
          documentHash,
          docHashes: docGraph.docHashes,
          docFileStats,
        });
      }
    }

    if (!bundle) {
      if (opts.signal?.aborted) fail('preview_aborted', '预览请求已取消');
      const missingCandidates = new Set<string>();
      const resolution = { epoch: '' };
      bundle = compile(project, entry, auth, missingCandidates, resolution);
      documentHash = bundle.hashes[bundle.root] ?? snapshot.hash;
      const entryVal = cacheCompiledBundle(
        sk,
        project,
        auth,
        bundle,
        documentHash,
        missingCandidates,
        resolution.epoch,
      );
      staticHash = entryVal.staticHash;
    }

    const omitStatic = Boolean(opts.knownStaticHash && opts.knownStaticHash === staticHash);
    return {
      ok: true,
      root: bundle.root,
      documents: bundle.documents,
      hashes: bundle.hashes,
      documentHash,
      staticHash,
      bundleHash: bundle.hash,
      ...(omitStatic
        ? { unchangedStatic: true }
        : { modules: bundle.modules, assets: bundle.assets }),
    };
  }

  async function dispose() {
    disposed = true;
    clearTimeout(timer);
    await waitIdle();
    await release();
    sessions.clear();
    frameCache.clear();
    thumbCache.clear();
    previewCache.clear();
    latestStreamTicket.clear();
  }
  return {
    read,
    source,
    save,
    remember,
    undo,
    preview,
    renderFrame,
    renderFrames,
    getPreviewBundle,
    dispose,
  };
}
