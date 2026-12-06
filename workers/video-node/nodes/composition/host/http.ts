import {
  createCompositionEditorService,
  type CompositionEditorService,
} from './render/editor-service.ts';
import type { CompositionChange } from './storage/transactions.ts';
import { probeDuration, workspaceStorage } from './storage/workspace.ts';
import {
  validCompositionId,
  type Composition,
  type JsonValue,
  type LayerTransform,
} from '../shared/document.ts';
import {
  applyCompositionCommands,
  buildBatchAlignCommands,
  buildBatchAudioCommands,
  buildBatchDeleteCommands,
  buildBatchShiftCommands,
  buildBatchTransitionCommands,
  buildBatchTrimCommands,
  type CompositionCommand,
} from '../shared/commands.ts';
import {
  ensureRootComposition,
  insertAssetIntoComposition,
  readRootComposition,
} from './storage/root.ts';
import { extractExposedParamsForDocument } from './compile/exposed-params.ts';
import { getReferencePreviewBundle } from './compile/reference-bundle.ts';
import type { ReferenceAttachmentMeta } from '../shared/reference.ts';
import {
  applyCompositionReference,
  packageCompositionReference,
  readCachedReferencePreview,
} from './tools/reference-assets.ts';
import type { CompositionExportOptions, CompositionExporter } from './render/export.ts';
import { COMPOSITION_CSP, compositionSandboxShell } from './render/preview.ts';
import { errorCode, errorMessage, errorStatus, type CompCoreApi, type CompVw } from './types.ts';

interface ReferenceBundlePreview {
  entry?: string;
  summary?: string;
  previewAsset?: { sha256?: string; mime?: string };
}

interface AssetContentWithAttachments {
  kind?: string;
  text?: string;
  attachments?: Record<string, { base64: string; mime?: string }>;
}

// JSON 进入强类型构建器的边界；每个构建器校验自己的必填项、未知字段和生成的命令。
function batchAction<T>(builder: (doc: Composition, opts: T) => CompositionCommand[]) {
  return (doc: Composition, params: Record<string, unknown>) => builder(doc, params as T);
}
const batchActions = {
  shift: batchAction(buildBatchShiftCommands),
  delete: batchAction(buildBatchDeleteCommands),
  trim: batchAction(buildBatchTrimCommands),
  align: batchAction(buildBatchAlignCommands),
  audio: batchAction(buildBatchAudioCommands),
  transition: batchAction(buildBatchTransitionCommands),
};

export function registerCompositionRoutes(
  vw: CompVw,
  rootCoreApi: CompCoreApi,
  exporter?: CompositionExporter,
  editorService?: CompositionEditorService,
) {
  const compositionAuthorize = (dir: string) => (file: string, action: 'read' | 'write') => {
    if (action === 'write') vw.groups.guardAssets(dir, [file]);
  };

  const ownsEditorService = !editorService;
  const composition =
    editorService ??
    createCompositionEditorService({
      storage: rootCoreApi,
      authorize: compositionAuthorize,
      changed: (dir, files) => vw.workspace.changed(dir, files),
    });

  const isPlainObj = (v: unknown): v is Record<string, unknown> =>
    !!v && typeof v === 'object' && !Array.isArray(v);
  const mapCompositionErr = (
    e: unknown,
    entry: string,
    res?: { setHeader?: (k: string, v: string) => void; headersSent?: boolean },
  ) => {
    const status = errorStatus(e);
    const code = errorCode(e);
    if (
      code === 'composition_busy' &&
      res &&
      !res.headersSent &&
      typeof res.setHeader === 'function'
    ) {
      res.setHeader('retry-after', '1');
    }
    if (!status && (code === 'ENOENT' || code === 'missing_composition')) {
      return Object.assign(new Error(`合成文件不存在：${entry}`), {
        status: 404,
        code: 'missing_composition',
      });
    }
    if (!status && code === 'missing_layer') {
      return Object.assign(new Error(errorMessage(e) || '找不到指定图层'), {
        status: 404,
        code: 'missing_layer',
      });
    }
    if (!status && e instanceof SyntaxError) {
      return Object.assign(new Error(`合成 JSON 解析失败：${e.message}`), {
        status: 400,
        code: 'invalid_document',
      });
    }
    if (e && typeof e === 'object') {
      const errObj = e as { status?: number };
      if (code === 'composition_busy') {
        errObj.status = 409;
      } else if (!status) {
        if (
          [
            'invalid_path',
            'invalid_document',
            'invalid_composition',
            'invalid_command',
            'invalid_range',
            'invalid_source',
            'composition_budget',
            'bad_request',
            'invalid_frame',
          ].includes(code)
        ) {
          errObj.status = 400;
        } else if (['source_budget', 'document_budget'].includes(code)) {
          errObj.status = 413;
        } else if (
          ['composition_cycle', 'revision_conflict', 'preview_superseded'].includes(code)
        ) {
          errObj.status = 409;
        } else if (code === 'preview_aborted') {
          errObj.status = 499;
        }
      }
    }
    return e;
  };
  const attachAbortSignal = (req: unknown, res: unknown) => {
    const ctrl = new AbortController();
    const reqEv = req as {
      on?: (ev: string, fn: () => void) => void;
      off?: (ev: string, fn: () => void) => void;
      removeListener?: (ev: string, fn: () => void) => void;
      aborted?: boolean;
    };
    const resEv = res as {
      on?: (ev: string, fn: () => void) => void;
      off?: (ev: string, fn: () => void) => void;
      removeListener?: (ev: string, fn: () => void) => void;
      writableEnded?: boolean;
      destroyed?: boolean;
    };
    if (reqEv?.aborted || resEv?.destroyed) ctrl.abort();
    const onAborted = () => ctrl.abort();
    const onResClose = () => {
      if (!resEv?.writableEnded) ctrl.abort();
    };
    reqEv?.on?.('aborted', onAborted);
    resEv?.on?.('close', onResClose);
    const cleanup = () => {
      (reqEv?.off ?? reqEv?.removeListener)?.call(reqEv, 'aborted', onAborted);
      (resEv?.off ?? resEv?.removeListener)?.call(resEv, 'close', onResClose);
    };
    return { signal: ctrl.signal, cleanup };
  };
  const isResClosed = (res: unknown) => {
    const r = res as { writableEnded?: boolean; destroyed?: boolean } | null | undefined;
    return Boolean(r?.writableEnded || r?.destroyed);
  };

  const bindingQuery = (
    q: Record<string, string>,
    dirOverride?: string,
    body?: Record<string, unknown>,
  ): Record<string, string> => {
    const out: Record<string, string> = { ...q };
    if (dirOverride !== undefined) out.dir = dirOverride;
    if (body && body.expectedWorkspaceId !== undefined && out.expectedWorkspaceId === undefined) {
      out.expectedWorkspaceId = String(body.expectedWorkspaceId);
    }
    if (body && body.expectedGeneration !== undefined && out.expectedGeneration === undefined) {
      out.expectedGeneration = String(body.expectedGeneration);
    }
    return out;
  };
  const withBound = <T>(
    q: Record<string, string>,
    dir: string | undefined,
    body: Record<string, unknown> | undefined,
    run: () => T,
  ): T => {
    const bq = bindingQuery(q, dir, body);
    return rootCoreApi.withRequestBinding ? rootCoreApi.withRequestBinding(bq, run) : run();
  };
  const runBoundAsync = <T>(
    q: Record<string, string>,
    dir: string | undefined,
    body: Record<string, unknown> | undefined,
    run: () => Promise<T>,
  ): Promise<T> => {
    const bq = bindingQuery(q, dir, body);
    const runner = rootCoreApi.bindRequest ? rootCoreApi.bindRequest(bq) : <R>(fn: () => R) => fn();
    return runner(run);
  };

  vw.route('document', async (req, res, { q, body, json }) => {
    if (!q.dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    const dir = q.dir,
      entry = String(q.path || '');
    try {
      if (req.method === 'GET') {
        json(
          200,
          withBound(q, dir, undefined, () => composition.read(dir, entry)),
        );
        return;
      }
      if (req.method !== 'POST')
        throw Object.assign(new Error('仅接受 GET / POST'), { status: 405 });
      const b = await body();
      if (!isPlainObj(b)) throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
      const saved = withBound(q, dir, b, () =>
        composition.save(dir, entry, String(b.id || ''), b.changes as CompositionChange[]),
      );
      if (typeof rootCoreApi.resolveStateDir === 'function' && rootCoreApi.recordCompEdit) {
        try {
          rootCoreApi.recordCompEdit(rootCoreApi.resolveStateDir(dir), entry);
        } catch {
          /* ignore */
        }
      }
      rootCoreApi.push('changed', { dir, files: [entry], reason: 'composition-save' });
      json(200, saved);
    } catch (e: unknown) {
      throw mapCompositionErr(e, entry, res);
    }
  });
  vw.route('batch', async (req, res, { q, body, json }) => {
    const dir = q.dir,
      entry = q.path;
    try {
      if (req.method !== 'POST') throw Object.assign(new Error('仅接受 POST'), { status: 405 });
      if (!dir || !entry) throw Object.assign(new Error('缺少项目目录或合成路径'), { status: 400 });
      const b = await body();
      if (!isPlainObj(b)) throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
      const { id, action, expectedHash, expectedWorkspaceId, expectedGeneration, ...params } = b;
      if (typeof id !== 'string' || !/^[a-zA-Z0-9][\w-]{0,95}$/.test(id))
        throw Object.assign(new Error('无效的修订 ID'), { code: 'bad_request' });
      if (typeof action !== 'string' || !Object.hasOwn(batchActions, action))
        throw Object.assign(new Error('未知批量操作'), { code: 'bad_request' });
      if (
        expectedHash !== undefined &&
        (typeof expectedHash !== 'string' || !/^[a-f0-9]{64}$/.test(expectedHash))
      )
        throw Object.assign(new Error('无效的预期文档哈希'), { code: 'bad_request' });
      const saved = withBound(q, dir, b, () => {
        const snapshot = composition.read(dir, entry);
        if (expectedHash !== undefined && expectedHash !== snapshot.hash)
          throw Object.assign(new Error('合成已变化，请重新读取'), { code: 'revision_conflict' });
        const commands = batchActions[action as keyof typeof batchActions](
          snapshot.document,
          params,
        );
        const next = applyCompositionCommands(snapshot.document, commands);
        const result = composition.save(dir, entry, id, [
          {
            path: entry,
            expected: snapshot.hash,
            text: JSON.stringify(next, null, 2) + '\n',
          },
        ]);
        if (rootCoreApi.recordCompEdit) {
          try {
            rootCoreApi.recordCompEdit(workspaceStorage(rootCoreApi).resolveStateDir(dir), entry);
          } catch {
            /* 批量编辑已提交，工作流写锁不应阻断回执。 */
          }
        }
        rootCoreApi.push('changed', { dir, files: [entry], reason: 'composition-save' });
        return result;
      });
      json(200, saved);
    } catch (e: unknown) {
      throw mapCompositionErr(e, entry, res);
    }
  });
  vw.route('root', async (req, res, { q, body, json }) => {
    if (!q.dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    const dir = q.dir;
    try {
      if (req.method === 'GET') {
        json(
          200,
          withBound(q, dir, undefined, () =>
            readRootComposition({ dir, core: rootCoreApi, authorize: compositionAuthorize(dir) }),
          ),
        );
        return;
      }
      if (req.method !== 'POST')
        throw Object.assign(new Error('仅接受 GET / POST'), { status: 405 });
      const b = await body();
      if (!isPlainObj(b)) throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
      json(
        200,
        await runBoundAsync(q, dir, b, () =>
          ensureRootComposition({
            dir,
            core: rootCoreApi,
            authorize: compositionAuthorize(dir),
            path: typeof b.path === 'string' ? b.path : undefined,
            name: typeof b.name === 'string' ? b.name : undefined,
            width: typeof b.width === 'number' ? b.width : undefined,
            height: typeof b.height === 'number' ? b.height : undefined,
            fps: typeof b.fps === 'number' ? b.fps : undefined,
            duration: typeof b.duration === 'number' ? b.duration : undefined,
            actor: 'human',
          }),
        ),
      );
    } catch (e: unknown) {
      throw mapCompositionErr(e, '', res);
    }
  });
  vw.route('root-insert', async (req, res, { q, body, json }) => {
    if (!q.dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    if (req.method !== 'POST') throw Object.assign(new Error('仅接受 POST'), { status: 405 });
    const dir = q.dir;
    const b = await body();
    if (!isPlainObj(b)) throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
    if (typeof b.assetPath !== 'string' || !b.assetPath.trim()) {
      throw Object.assign(new Error('缺少 assetPath'), { status: 400 });
    }
    try {
      const inserted = await runBoundAsync(q, dir, b, () =>
        insertAssetIntoComposition({
          dir,
          core: rootCoreApi,
          authorize: compositionAuthorize(dir),
          targetPath: typeof b.targetPath === 'string' ? b.targetPath : undefined,
          ensureRoot: typeof b.ensureRoot === 'boolean' ? b.ensureRoot : undefined,
          assetPath: b.assetPath as string,
          layerId: typeof b.layerId === 'string' ? b.layerId : undefined,
          name: typeof b.name === 'string' ? b.name : undefined,
          start: typeof b.start === 'number' ? b.start : undefined,
          duration: typeof b.duration === 'number' ? b.duration : undefined,
          in: typeof b.in === 'number' ? b.in : undefined,
          rate: typeof b.rate === 'number' ? b.rate : undefined,
          parent: typeof b.parent === 'string' ? b.parent : undefined,
          index: typeof b.index === 'number' ? b.index : undefined,
          transform: isPlainObj(b.transform)
            ? (b.transform as unknown as LayerTransform)
            : undefined,
          props: isPlainObj(b.props) ? (b.props as Record<string, JsonValue>) : undefined,
          patchId: typeof b.patchId === 'string' ? b.patchId : undefined,
          expectedHash: typeof b.expectedHash === 'string' ? b.expectedHash : undefined,
          probeDuration,
          actor: 'human',
        }),
      );
      if (
        inserted?.path &&
        typeof rootCoreApi.resolveStateDir === 'function' &&
        rootCoreApi.recordCompEdit
      ) {
        try {
          rootCoreApi.recordCompEdit(rootCoreApi.resolveStateDir(dir), inserted.path);
        } catch {
          /* ignore */
        }
      }
      if (inserted?.path) {
        composition.remember(dir, inserted.path, inserted.receipt.id);
        rootCoreApi.push('changed', { dir, files: [inserted.path], reason: 'composition-save' });
      }
      json(200, inserted);
    } catch (e: unknown) {
      throw mapCompositionErr(e, '', res);
    }
  });
  vw.route('source', async (req, res, { q, json }) => {
    if (!q.dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    if (req.method !== 'GET') throw Object.assign(new Error('仅接受 GET'), { status: 405 });
    const entry = String(q.path || '');
    try {
      const offset = q.offset === undefined || q.offset === '' ? 0 : Number(q.offset);
      json(
        200,
        withBound(q, q.dir, undefined, () =>
          composition.source(q.dir, entry, String(q.source || ''), offset),
        ),
      );
    } catch (e: unknown) {
      throw mapCompositionErr(e, entry, res);
    }
  });
  vw.route('undo', async (req, res, { q, body, json }) => {
    if (!q.dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    if (req.method !== 'POST') throw Object.assign(new Error('仅接受 POST'), { status: 405 });
    const b = await body();
    if (!isPlainObj(b)) throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
    const entry = String(q.path || '');
    try {
      const undone = withBound(q, q.dir, b, () =>
        composition.undo(q.dir, entry, String(b.id || ''), String(b.nextId || '')),
      );
      if (typeof rootCoreApi.resolveStateDir === 'function' && rootCoreApi.recordCompEdit) {
        try {
          rootCoreApi.recordCompEdit(rootCoreApi.resolveStateDir(q.dir), entry);
        } catch {
          /* ignore */
        }
      }
      rootCoreApi.push('changed', { dir: q.dir, files: [entry], reason: 'composition-save' });
      json(200, undone);
    } catch (e: unknown) {
      throw mapCompositionErr(e, entry, res);
    }
  });
  vw.route('preview', async (req, res, { q, body, json }) => {
    if (!q.dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    if (req.method !== 'POST') throw Object.assign(new Error('仅接受 POST'), { status: 405 });
    const b = await body();
    if (!isPlainObj(b)) throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
    const entry = String(q.path || '');
    try {
      json(
        200,
        await runBoundAsync(q, q.dir, b, () =>
          composition.preview(
            q.dir,
            entry,
            Number(b.frame),
            typeof b.expected === 'string' ? b.expected : undefined,
          ),
        ),
      );
    } catch (e: unknown) {
      throw mapCompositionErr(e, entry, res);
    }
  });
  vw.route('frame', async (req, res, { q }) => {
    if (!q.dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    if (req.method !== 'GET') throw Object.assign(new Error('仅接受 GET'), { status: 405 });
    const entry = String(q.path || '');
    const frameNum = Number(q.frame);
    const format = q.format === 'jpeg' ? 'jpeg' : 'png';
    let quality: number | undefined;
    if (q.quality !== undefined && q.quality !== '') {
      const parsed = Number(q.quality);
      if (!Number.isFinite(parsed)) {
        throw Object.assign(new Error('quality 必须是有效数字'), {
          status: 400,
          code: 'bad_request',
        });
      }
      quality = parsed;
    }
    let thumbHeight: number | undefined;
    if (q.thumbHeight !== undefined && q.thumbHeight !== '') {
      const parsed = Number(q.thumbHeight);
      if (!Number.isFinite(parsed) || parsed <= 0) {
        throw Object.assign(new Error('thumbHeight 必须是大于 0 的有效数字'), {
          status: 400,
          code: 'bad_request',
        });
      }
      thumbHeight = Math.max(16, Math.min(480, Math.round(parsed)));
    }
    let layerId: string | undefined;
    if (q.layerId !== undefined && q.layerId !== '') {
      const trimmed = String(q.layerId).trim();
      if (!trimmed || !validCompositionId(trimmed)) {
        throw Object.assign(new Error('layerId 必须是有效的图层 ID'), {
          status: 400,
          code: 'bad_request',
        });
      }
      layerId = trimmed;
    }
    const expected = typeof q.expected === 'string' && q.expected ? q.expected : undefined;
    const { signal, cleanup } = attachAbortSignal(req, res);
    try {
      const rendered = await runBoundAsync(q, q.dir, undefined, () =>
        composition.renderFrame(q.dir, entry, frameNum, expected, {
          format,
          quality,
          ...(layerId ? { layerId } : {}),
          ...(thumbHeight !== undefined
            ? { thumbHeight, priority: 'background' as const, coalesce: false }
            : { priority: 'interactive' as const, coalesce: true }),
          signal,
        }),
      );
      if (signal.aborted || isResClosed(res)) return;
      res.statusCode = 200;
      res.setHeader('content-type', rendered.mime);
      res.setHeader('cache-control', 'no-store');
      res.setHeader('x-content-type-options', 'nosniff');
      res.setHeader('x-composition-frame', String(rendered.frame));
      if (layerId) res.setHeader('x-composition-layer', layerId);
      res.setHeader('x-composition-hash', rendered.hash);
      res.setHeader('x-composition-doc-hash', rendered.documentHash);
      res.setHeader('content-length', String(rendered.buffer.length));
      res.end(rendered.buffer);
    } catch (e: unknown) {
      if ((signal.aborted || errorCode(e) === 'preview_aborted') && isResClosed(res)) return;
      throw mapCompositionErr(e, entry, res);
    } finally {
      cleanup();
    }
  });
  vw.route('preview-shell', async (req, res) => {
    if (!['GET', 'HEAD'].includes(req.method || '')) {
      throw Object.assign(new Error('仅接受 GET / HEAD'), { status: 405 });
    }
    const { html, etag } = compositionSandboxShell();
    res.setHeader('content-security-policy', `sandbox allow-scripts; ${COMPOSITION_CSP}`);
    res.setHeader('x-content-type-options', 'nosniff');
    res.setHeader('cache-control', 'private, max-age=300');
    res.setHeader('etag', etag);
    const ifNoneMatch = String(req.headers?.['if-none-match'] || '').trim();
    if (ifNoneMatch && ifNoneMatch === etag) {
      res.statusCode = 304;
      res.end();
      return;
    }
    res.statusCode = 200;
    res.setHeader('content-type', 'text/html; charset=utf-8');
    res.setHeader('content-length', String(Buffer.byteLength(html)));
    res.end(req.method === 'HEAD' ? undefined : html);
  });
  vw.route('bundle', async (req, res, { q, json }) => {
    if (!q.dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    if (req.method !== 'GET') throw Object.assign(new Error('仅接受 GET'), { status: 405 });
    const entry = String(q.path || '');
    const expected = typeof q.expected === 'string' && q.expected ? q.expected : undefined;
    const knownStaticHash =
      typeof q.knownStaticHash === 'string' && q.knownStaticHash ? q.knownStaticHash : undefined;
    const { signal, cleanup } = attachAbortSignal(req, res);
    try {
      const payload = withBound(q, q.dir, undefined, () =>
        composition.getPreviewBundle(q.dir, entry, {
          expected,
          knownStaticHash,
          signal,
        }),
      );
      if (signal.aborted || isResClosed(res)) return;
      res.setHeader('cache-control', 'no-store');
      res.setHeader('x-content-type-options', 'nosniff');
      json(200, payload);
    } catch (e: unknown) {
      if ((signal.aborted || errorCode(e) === 'preview_aborted') && isResClosed(res)) return;
      throw mapCompositionErr(e, entry, res);
    } finally {
      cleanup();
    }
  });
  vw.route('reference-bundle', async (req, res, ctx) => {
    if (req.method !== 'GET') throw Object.assign(new Error('仅接受 GET'), { status: 405 });
    const id = typeof ctx.q.id === 'string' ? ctx.q.id.trim() : '';
    if (!id) {
      throw Object.assign(new Error('缺少参考资产 id'), { status: 400, code: 'bad_request' });
    }
    const knownStaticHash =
      typeof ctx.q.knownStaticHash === 'string' && ctx.q.knownStaticHash.trim()
        ? ctx.q.knownStaticHash.trim()
        : undefined;
    if (!ctx.assets?.read) {
      throw Object.assign(new Error('当前宿主不支持参考资产读取'), { status: 501 });
    }
    const { signal, cleanup } = attachAbortSignal(req, res);
    try {
      const item = await ctx.assets.read({ type: 'composition.reference', id });
      if (signal.aborted || isResClosed(res)) return;
      const content = item?.content as AssetContentWithAttachments | undefined;
      const rawText =
        content?.kind === 'json' && typeof content.text === 'string' ? content.text : '';
      let parsed: (ReferenceBundlePreview & Record<string, unknown>) | null = null;
      let parseErr: unknown = null;
      if (rawText) {
        try {
          parsed = JSON.parse(rawText) as ReferenceBundlePreview & Record<string, unknown>;
        } catch (e: unknown) {
          parseErr = e;
        }
      }
      let fallbackPreviewUrl: string | null =
        item?.preview?.kind === 'image' && typeof item.preview.url === 'string' && item.preview.url
          ? item.preview.url
          : null;
      if (!fallbackPreviewUrl && parsed?.previewAsset?.sha256) {
        const sha = String(parsed.previewAsset.sha256).trim();
        const mime = String(parsed.previewAsset.mime || 'image/png').trim();
        if (
          /^[a-f0-9]{64}$/.test(sha) &&
          /^image\/(png|jpeg|webp)$/i.test(mime) &&
          (content?.attachments?.[sha] || readCachedReferencePreview(vw.dataDir || '', sha))
        ) {
          fallbackPreviewUrl =
            '/vw-api/p/composition/asset-preview?' + new URLSearchParams({ sha256: sha, mime });
        }
      }
      try {
        if (content?.kind !== 'json' || typeof content.text !== 'string') {
          throw Object.assign(new Error('合成参考缺少 JSON 内容'), { code: 'invalid_reference' });
        }
        if (parseErr) throw parseErr;
        const payload = getReferencePreviewBundle({
          assetId: item.id || id,
          versionKey: String(item.revision || item.updatedAt || ''),
          rawText,
          bundle: parsed,
          attachments: content.attachments as Record<string, ReferenceAttachmentMeta> | undefined,
          knownStaticHash,
          signal,
        });
        if (signal.aborted || isResClosed(res)) return;
        res.setHeader('cache-control', 'no-store');
        res.setHeader('x-content-type-options', 'nosniff');
        ctx.json(200, payload);
      } catch (compileErr: unknown) {
        if ((signal.aborted || errorCode(compileErr) === 'preview_aborted') && isResClosed(res)) {
          return;
        }
        if (errorCode(compileErr) === 'preview_aborted') {
          throw Object.assign(
            compileErr instanceof Error ? compileErr : new Error(errorMessage(compileErr)),
            { status: 499, code: 'preview_aborted' },
          );
        }
        res.setHeader('cache-control', 'no-store');
        res.setHeader('x-content-type-options', 'nosniff');
        ctx.json(422, {
          ok: false,
          code: 'reference_compile_failed',
          error: errorMessage(compileErr),
          fallbackPreviewUrl,
        });
      }
    } finally {
      cleanup();
    }
  });
  vw.route('params', async (req, res, { q, json }) => {
    if (!q.dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    if (req.method !== 'GET') throw Object.assign(new Error('仅接受 GET'), { status: 405 });
    const dir = q.dir;
    let entry = typeof q.path === 'string' && q.path.trim() ? q.path.trim() : '';
    try {
      const result = withBound(q, dir, undefined, () => {
        if (!entry) {
          const root = readRootComposition({
            dir,
            core: rootCoreApi,
            authorize: compositionAuthorize(dir),
          });
          if (!root.bound || root.status !== 'ready' || !root.path) {
            throw Object.assign(new Error(root.diagnostic || '缺少合成 path'), { status: 400 });
          }
          entry = root.path;
        }
        const snap = composition.read(dir, entry);
        const { bySource, byLayer } = extractExposedParamsForDocument(
          dir,
          snap.document,
          compositionAuthorize(dir),
        );
        return { ok: true, path: entry, hash: snap.hash, bySource, byLayer };
      });
      json(200, result);
    } catch (e: unknown) {
      throw mapCompositionErr(e, entry, res);
    }
  });
  vw.route('asset-preview', async (req, res, { q, json }) => {
    if (!['GET', 'HEAD'].includes(req.method || ''))
      throw Object.assign(new Error('仅接受 GET / HEAD'), { status: 405 });
    const sha = typeof q.sha256 === 'string' ? q.sha256.trim() : '';
    if (sha) {
      const buf = readCachedReferencePreview(vw.dataDir || '', sha);
      if (!buf) throw Object.assign(new Error('找不到参考预览图'), { status: 404 });
      const mime = /^image\/(png|jpeg|webp)$/i.test(String(q.mime || ''))
        ? String(q.mime)
        : 'image/png';
      res.statusCode = 200;
      res.setHeader('content-type', mime);
      res.setHeader('cache-control', 'private, max-age=300');
      res.setHeader('x-content-type-options', 'nosniff');
      res.setHeader('content-length', String(buf.length));
      res.end(req.method === 'HEAD' ? undefined : buf);
      return;
    }
    const id = typeof q.id === 'string' ? q.id.trim() : '';
    if (!id) throw Object.assign(new Error('缺少 sha256 或 id'), { status: 400 });
    if (q.dir && vw.assets?.readForExecution) {
      const item = await runBoundAsync(q, q.dir, undefined, () =>
        vw.assets!.readForExecution!(
          { agent: { session: { header: { cwd: q.dir } } } },
          { type: 'composition.reference', id },
        ),
      );
      let parsed: ReferenceBundlePreview | null = null;
      const content = item?.content as AssetContentWithAttachments | undefined;
      if (content?.kind === 'json' && typeof content.text === 'string') {
        try {
          parsed = JSON.parse(content.text) as ReferenceBundlePreview;
        } catch {
          /* ignore */
        }
      }
      const previewSha = parsed?.previewAsset?.sha256;
      if (q.format !== 'json' && previewSha && content?.attachments?.[previewSha]) {
        const att = content.attachments[previewSha];
        const buf = Buffer.from(att.base64, 'base64');
        const rawMime = String(att.mime || parsed?.previewAsset?.mime || '');
        const mime = /^image\/(png|jpeg|webp)$/i.test(rawMime) ? rawMime : 'image/png';
        res.statusCode = 200;
        res.setHeader('content-type', mime);
        res.setHeader('cache-control', 'private, max-age=300');
        res.setHeader('x-content-type-options', 'nosniff');
        res.setHeader('content-length', String(buf.length));
        res.end(req.method === 'HEAD' ? undefined : buf);
        return;
      }
      json(200, {
        ok: true,
        id: item.id,
        label: item.label,
        description: item.description,
        preview: item.preview,
        bundle: parsed,
      });
      return;
    }
    if (vw.assets?.list) {
      let cursor: string | undefined;
      for (;;) {
        const page = await vw.assets.list(
          { type: 'composition.reference', limit: 100, ...(cursor ? { cursor } : {}) },
          { mode: 'human' },
        );
        const hit = (page.items || []).find((it) => it.id === id);
        if (hit) {
          if (q.format !== 'json' && hit.preview?.url) {
            const urlObj = new URL(hit.preview.url, 'http://x');
            const cachedSha = urlObj.searchParams.get('sha256') || '';
            const buf = cachedSha ? readCachedReferencePreview(vw.dataDir || '', cachedSha) : null;
            if (buf) {
              const mimeParam = urlObj.searchParams.get('mime') || '';
              const mime = /^image\/(png|jpeg|webp)$/i.test(mimeParam) ? mimeParam : 'image/png';
              res.statusCode = 200;
              res.setHeader('content-type', mime);
              res.setHeader('cache-control', 'private, max-age=300');
              res.setHeader('x-content-type-options', 'nosniff');
              res.setHeader('content-length', String(buf.length));
              res.end(req.method === 'HEAD' ? undefined : buf);
              return;
            }
          }
          json(200, {
            ok: true,
            id: hit.id,
            label: hit.label,
            description: hit.description,
            preview: hit.preview,
          });
          return;
        }
        if (!page.next) break;
        cursor = page.next;
      }
    }
    throw Object.assign(new Error('找不到指定的合成参考'), { status: 404 });
  });
  vw.route('asset-save', async (req, res, { q, body, json }) => {
    if (req.method !== 'POST') throw Object.assign(new Error('仅接受 POST'), { status: 405 });
    const b = await body();
    if (!isPlainObj(b)) throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
    const dir = String(q.dir || b.dir || '').trim();
    if (!dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    if (!vw.assets?.captureForExecution)
      throw Object.assign(new Error('当前宿主不支持参考资产保存'), { status: 501 });
    let entry = typeof b.entry === 'string' && b.entry.trim() ? b.entry.trim() : '';
    try {
      const saved = await runBoundAsync(q, dir, b, async () => {
        if (!entry) {
          const root = readRootComposition({
            dir,
            core: rootCoreApi,
            authorize: compositionAuthorize(dir),
          });
          if (!root.bound || root.status !== 'ready' || !root.path) {
            throw Object.assign(new Error(root.diagnostic || '缺少 entry 合成路径'), {
              status: 400,
            });
          }
          entry = root.path;
        }
        const packaged = await packageCompositionReference({
          storage: rootCoreApi,
          projectRoot: dir,
          entry,
          authorize: compositionAuthorize(dir),
          name: typeof b.name === 'string' ? b.name : undefined,
          summary: typeof b.description === 'string' ? b.description : undefined,
          includePreview: b.includePreview !== false,
        });
        return await vw.assets!.captureForExecution!(
          { agent: { session: { header: { cwd: dir } } } },
          {
            type: 'composition.reference',
            label: packaged.label,
            description: packaged.description,
            tags: Array.isArray(b.tags) ? b.tags : [],
            path: Array.isArray(b.path) ? b.path : [],
            content: {
              kind: 'json',
              text: JSON.stringify(packaged.bundle),
              ...(Object.keys(packaged.attachments).length
                ? { attachments: packaged.attachments }
                : {}),
            },
            extra: {
              entry: packaged.bundle.entry,
              ...(packaged.bundle.summary ? { summary: packaged.bundle.summary } : {}),
            },
          },
        );
      });
      json(200, { ok: true, item: saved });
    } catch (e: unknown) {
      throw mapCompositionErr(e, entry, res);
    }
  });
  vw.route('asset-apply', async (req, res, { q, body, json }) => {
    if (req.method !== 'POST') throw Object.assign(new Error('仅接受 POST'), { status: 405 });
    const b = await body();
    if (!isPlainObj(b)) throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
    const dir = String(q.dir || b.dir || '').trim();
    if (!dir) throw Object.assign(new Error('缺少项目目录'), { status: 400 });
    const id = typeof b.id === 'string' ? b.id.trim() : '';
    if (!id) throw Object.assign(new Error('缺少参考资产 id'), { status: 400 });
    if (!vw.assets?.readForExecution)
      throw Object.assign(new Error('当前宿主不支持参考资产读取'), { status: 501 });
    try {
      const applied = await runBoundAsync(q, dir, b, async () => {
        const item = await vw.assets!.readForExecution!(
          { agent: { session: { header: { cwd: dir } } } },
          { type: 'composition.reference', id },
        );
        return await applyCompositionReference({
          projectRoot: dir,
          core: rootCoreApi,
          authorize: compositionAuthorize(dir),
          item,
          targetDir: typeof b.targetDir === 'string' ? b.targetDir : undefined,
          target: typeof b.target === 'string' ? b.target : undefined,
          purpose: typeof b.purpose === 'string' ? b.purpose : undefined,
          addNode: b.addNode !== false,
          actor: 'human',
        });
      });
      json(200, {
        ok: true,
        entry: applied.entry,
        targetDir: applied.targetDir,
        files: applied.files,
        nodeId: applied.nodeId,
        targetNodeId: applied.targetNodeId,
        linked: applied.linked,
        pending: applied.pending,
      });
    } catch (e: unknown) {
      throw mapCompositionErr(e, '', res);
    }
  });

  if (exporter) {
    vw.route('export', async (req, _res, ctx) => {
      const { q, body, json } = ctx;
      if (req.method === 'POST') {
        const b = await body();
        if (!isPlainObj(b))
          throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
        const registerOnCanvas = b.registerOnCanvas !== false && b.register_on_canvas !== false;
        try {
          json(
            200,
            await runBoundAsync(q, q.dir, b, () => {
              const dir = ctx.space.dir;
              return exporter.start(dir, {
                ...(b as CompositionExportOptions),
                registerOnCanvas,
                actor: 'human',
              });
            }),
          );
        } catch (e: unknown) {
          if (errorCode(e) === 'stale_nodes_blocking') {
            const staleNodeIds =
              e && typeof e === 'object' && 'staleNodeIds' in e && Array.isArray(e.staleNodeIds)
                ? (e.staleNodeIds as string[])
                : [];
            json(409, {
              error: errorMessage(e),
              code: 'stale_nodes_blocking',
              staleNodeIds,
            });
            return;
          }
          throw e;
        }
        return;
      }
      if (req.method !== 'GET')
        throw Object.assign(new Error('仅接受 GET / POST'), { status: 405 });
      json(
        200,
        withBound(q, q.dir, undefined, () => {
          const dir = ctx.space.dir;
          return q.id ? { job: exporter.get(dir, String(q.id)) } : exporter.state(dir);
        }),
      );
    });
    vw.route('export-cancel', async (req, _res, ctx) => {
      if (req.method !== 'POST') throw Object.assign(new Error('仅接受 POST'), { status: 405 });
      const b = await ctx.body();
      if (!isPlainObj(b)) throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
      if (!b.id) throw Object.assign(new Error('缺少 id'), { status: 400 });
      ctx.json(
        200,
        withBound(ctx.q, ctx.q.dir, b, () => exporter.cancel(ctx.space.dir, String(b.id))),
      );
    });
    vw.route('exports', async (req, _res, ctx) => {
      if (req.method !== 'GET') throw Object.assign(new Error('仅接受 GET'), { status: 405 });
      ctx.json(
        200,
        withBound(ctx.q, ctx.q.dir, undefined, () => ({ exports: exporter.list(ctx.space.dir) })),
      );
    });
  }

  return {
    dispose: async () => {
      exporter?.dispose();
      if (ownsEditorService) await composition.dispose();
    },
  };
}
