import { workspaceStorage, type WorkspaceStoragePort } from '../storage/workspace.ts';
import { checkedPath } from '../storage/files.ts';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { compositionFrames, frameAtTime, timeAtFrame } from '../../shared/clock.ts';
import { findLayer, validCompositionId } from '../../shared/document.ts';
import type { CompositionEditorService } from '../render/editor-service.ts';
import { createCompositionDocuments } from '../storage/documents.ts';
import { errorMessage, type CompExecContext } from '../types.ts';

export interface PreviewImageAttachmentRef {
  attachmentId: string;
  mimeType?: string;
  name?: string;
  [key: string]: unknown;
}

export interface PreviewToolExec {
  signal?: AbortSignal;
  attachments?: {
    isAvailable?(): boolean;
    supportsImages?(exec: unknown): Promise<boolean> | boolean;
    saveImage(input: {
      data: Buffer;
      mediaType: string;
      name: string;
    }): Promise<PreviewImageAttachmentRef>;
  };
}
import { createAuthHelpers, resolveEntryForRead } from './agent-tools/auth.ts';
import { wsProp } from './agent-tools/schemas.ts';
import {
  fail,
  normalizePosix,
  toToolFail,
  type CompositionToolsDeps,
  type ResolvedCompositionToolsDeps,
} from './agent-tools/types.ts';

const MAX_FAST_FRAMES = 6;
const MAX_CRISP_FRAMES = 2;
const MAX_FAST_EDGE = 960;
const MAX_CRISP_EDGE = 1920;
const FAST_JPEG_QUALITY = 80;
const MAX_TOTAL_PREVIEW_BYTES = Math.floor(2.5 * 1024 * 1024);

const PREVIEW_TMP_DIR = 'preview-tmp';
const PREVIEW_TMP_MAX_FILES = 32;
const PREVIEW_TMP_MAX_BYTES = 16 * 1024 * 1024;
const PREVIEW_TMP_TTL_MS = 24 * 60 * 60 * 1000;

export interface PreviewToolsDeps extends CompositionToolsDeps {
  editorService: CompositionEditorService;
}

export function sanitizePreviewSessionId(raw: unknown): string {
  const cleaned = String(raw || 'default')
    .replace(/[^a-zA-Z0-9_-]/g, '_')
    .slice(0, 64);
  return cleaned || 'default';
}

export function sweepExpiredPreviewTmp(
  projectRoot: string,
  currentTime: number,
  storage?: WorkspaceStoragePort,
): void {
  const state = workspaceStorage(storage).lookupStateDir(projectRoot);
  if (!state) return;
  const baseDir = checkedPath(state, PREVIEW_TMP_DIR);
  if (!fs.existsSync(baseDir)) return;
  let entries: fs.Dirent[];
  try {
    entries = fs.readdirSync(baseDir, { withFileTypes: true });
  } catch {
    return;
  }
  for (const ent of entries) {
    const abs = path.join(baseDir, ent.name);
    if (ent.isSymbolicLink()) {
      try {
        fs.rmSync(abs, { force: true });
      } catch {
        /* 忽略 */
      }
      continue;
    }
    if (ent.isDirectory()) {
      let inner: fs.Dirent[];
      try {
        inner = fs.readdirSync(abs, { withFileTypes: true });
      } catch {
        continue;
      }
      let remaining = 0;
      for (const f of inner) {
        const fAbs = path.join(abs, f.name);
        try {
          const st = fs.lstatSync(fAbs);
          if (currentTime - st.mtimeMs > PREVIEW_TMP_TTL_MS) {
            fs.rmSync(fAbs, { recursive: true, force: true });
          } else {
            remaining++;
          }
        } catch {
          /* 忽略 */
        }
      }
      if (remaining === 0) {
        try {
          const dirSt = fs.lstatSync(abs);
          if (inner.length === 0 || currentTime - dirSt.mtimeMs > PREVIEW_TMP_TTL_MS) {
            fs.rmSync(abs, { recursive: true, force: true });
          }
        } catch {
          /* 忽略 */
        }
      }
    } else {
      try {
        const st = fs.lstatSync(abs);
        if (currentTime - st.mtimeMs > PREVIEW_TMP_TTL_MS) {
          fs.rmSync(abs, { force: true });
        }
      } catch {
        /* 忽略 */
      }
    }
  }
}

export function pruneSessionPreviewTmp(sessionDir: string): void {
  let entries: fs.Dirent[];
  try {
    entries = fs.readdirSync(sessionDir, { withFileTypes: true });
  } catch {
    return;
  }
  const files: Array<{ abs: string; size: number; mtimeMs: number }> = [];
  let totalBytes = 0;
  for (const ent of entries) {
    if (!ent.isFile() || ent.isSymbolicLink()) continue;
    const abs = path.join(sessionDir, ent.name);
    try {
      const st = fs.lstatSync(abs);
      if (!st.isFile() || st.isSymbolicLink()) continue;
      files.push({ abs, size: st.size, mtimeMs: st.mtimeMs });
      totalBytes += st.size;
    } catch {
      /* 忽略 */
    }
  }
  if (files.length <= PREVIEW_TMP_MAX_FILES && totalBytes <= PREVIEW_TMP_MAX_BYTES) return;
  files.sort((a, b) => a.mtimeMs - b.mtimeMs);
  while (
    files.length > 0 &&
    (files.length > PREVIEW_TMP_MAX_FILES || totalBytes > PREVIEW_TMP_MAX_BYTES)
  ) {
    const oldest = files.shift()!;
    try {
      fs.rmSync(oldest.abs, { force: true });
      totalBytes -= oldest.size;
    } catch {
      /* 忽略 */
    }
  }
}

export function createCompositionPreviewTools(deps: PreviewToolsDeps) {
  const resolvedDeps: ResolvedCompositionToolsDeps = {
    core: deps.core,
    scopeOf: deps.scopeOf ?? (() => null),
    writeScopeOf: deps.writeScopeOf ?? deps.scopeOf ?? (() => null),
    isSubagent: deps.isSubagent,
    recordOf: deps.recordOf,
    acquireLease: deps.acquireLease,
    guardNodes: deps.guardNodes ?? (() => []),
    guardAssets: deps.guardAssets ?? (() => {}),
    denyScope: deps.denyScope ?? (() => {}),
    now: deps.now ?? (() => Date.now()),
  };
  const auth = createAuthHelpers(resolvedDeps);
  const { core, editorService } = deps;
  const sessionDirs = new Map<string, Set<string>>();

  const cleanupSessionPreviewTmp = (sessionId?: string, dir?: string) => {
    if (!sessionId) return;
    const safeSession = sanitizePreviewSessionId(sessionId);
    const dirs = new Set<string>();
    if (dir) dirs.add(dir);
    const tracked = sessionDirs.get(safeSession);
    if (tracked) {
      for (const d of tracked) dirs.add(d);
    }
    for (const d of dirs) {
      try {
        const state = workspaceStorage(core).lookupStateDir(d);
        if (!state) continue;
        fs.rmSync(checkedPath(state, PREVIEW_TMP_DIR + '/' + safeSession), {
          recursive: true,
          force: true,
        });
      } catch {
        /* 忽略 */
      }
      tracked?.delete(d);
    }
    if (tracked && tracked.size === 0) sessionDirs.delete(safeSession);
  };

  const tool = {
    name: 'vw_composition_preview',
    group: 'look',
    discoveryGroup: 'general',
    timeoutMs: 45000,
    guide:
      '检查构图、排版、图层遮挡或动画时序时优先用 vw_composition_preview 看单帧或 2–6 帧故事板（fast 默认 <=960px JPEG80；crisp <=1920px PNG 最多2帧）；禁止用 vw_export + ffmpeg 抽帧看效果。',
    description:
      '只读渲染并查看合成或指定图层的单帧/多帧预览图（返回多模态图像与帧元数据，不修改作品或触发成片导出）。支持 frame/time/frames/times/count+from/to/layer_id、fast/crisp 预设与可选 save_temp 临时落盘。',
    parameters: {
      type: 'object',
      properties: {
        ...wsProp,
        path: {
          type: 'string',
          description: '合成相对路径（*.composition.json）；省略则使用项目作品根合成',
        },
        frame: { type: 'integer', minimum: 0, description: '单帧帧号（从 0 开始）' },
        time: { type: 'number', minimum: 0, description: '单帧秒数（从 0 开始，按 fps 换算）' },
        frames: {
          type: 'array',
          minItems: 1,
          maxItems: 6,
          items: { type: 'integer', minimum: 0 },
          description: '指定多个帧号（fast 最多 6 帧，crisp 最多 2 帧）',
        },
        times: {
          type: 'array',
          minItems: 1,
          maxItems: 6,
          items: { type: 'number', minimum: 0 },
          description: '指定多个时间点秒数（fast 最多 6 帧，crisp 最多 2 帧）',
        },
        count: {
          type: 'integer',
          minimum: 2,
          maximum: 6,
          description: '在目标时间区间均匀抽取 2–6 帧故事板',
        },
        from: { type: 'number', minimum: 0, description: '配合 count 使用的采样起始秒数' },
        to: { type: 'number', minimum: 0, description: '配合 count 使用的采样结束秒数' },
        layer_id: {
          type: 'string',
          description: '可选目标图层 ID：用于自动定位该图层的可见时间窗或默认中点帧',
        },
        preset: {
          type: 'string',
          enum: ['fast', 'crisp'],
          description:
            '画质预设：fast（默认，长边<=960px JPEG80，最多6帧）| crisp（长边<=1920px PNG，最多2帧）',
        },
        save_temp: {
          type: 'boolean',
          description: '是否保存临时预览帧（默认 false 不写盘）',
        },
      },
      additionalProperties: false,
    },
    output: {
      schema: {
        type: 'object',
        properties: {
          ok: { type: 'boolean' },
          text: { type: 'string' },
          attachments: {
            type: 'array',
            items: {
              type: 'object',
              properties: {
                attachmentId: { type: 'string' },
                mediaType: {
                  type: 'string',
                  enum: ['image/png', 'image/jpeg', 'image/webp', 'image/gif'],
                },
                bytes: { type: 'integer' },
                width: { type: 'integer' },
                height: { type: 'integer' },
                name: { type: 'string' },
                originalDimensions: {
                  type: 'object',
                  properties: { width: { type: 'integer' }, height: { type: 'integer' } },
                  required: ['width', 'height'],
                  additionalProperties: false,
                },
              },
              required: ['attachmentId', 'mediaType', 'bytes', 'width', 'height'],
              additionalProperties: false,
            },
          },
          images: {
            type: 'array',
            items: {
              type: 'object',
              properties: {
                mimeType: { type: 'string' },
                data: { type: 'string' },
                frame: { type: 'integer' },
                time: { type: 'number' },
                width: { type: 'integer' },
                height: { type: 'integer' },
                bytes: { type: 'integer' },
                tempPath: { type: 'string' },
              },
              required: ['mimeType', 'data'],
              additionalProperties: false,
            },
          },
        },
        required: ['ok', 'text'],
        additionalProperties: false,
      },
      render(_args: Record<string, unknown>, value: unknown) {
        const val =
          value && typeof value === 'object'
            ? (value as {
                ok?: unknown;
                text?: unknown;
                images?: Array<{ mimeType?: unknown; data?: unknown }>;
                attachments?: PreviewImageAttachmentRef[];
              })
            : null;
        const blocks: Array<
          | { type: 'image'; mimeType: string; data: string }
          | { type: 'image'; attachment: PreviewImageAttachmentRef }
          | { type: 'text'; text: string }
        > = [];
        if (val?.ok === true && Array.isArray(val.attachments)) {
          for (const attachment of val.attachments) blocks.push({ type: 'image', attachment });
        } else if (val?.ok === true && Array.isArray(val.images)) {
          for (const img of val.images) {
            if (
              img &&
              typeof img.mimeType === 'string' &&
              typeof img.data === 'string' &&
              (img.mimeType === 'image/jpeg' || img.mimeType === 'image/png')
            ) {
              blocks.push({ type: 'image', mimeType: img.mimeType, data: img.data });
            }
          }
        }
        blocks.push({ type: 'text', text: String(val?.text || '') });
        return blocks;
      },
    },
    async execute(args: Record<string, unknown>, exec: CompExecContext & PreviewToolExec) {
      try {
        auth.assertAuthorizedSubagent(
          exec,
          typeof args?.path === 'string' ? args.path : 'root',
          false,
        );
        const projectRoot = auth.resolveDir(args.workspace, exec);
        const authorize = auth.authorizeFor(projectRoot, exec);
        const resolved = resolveEntryForRead(core, projectRoot, args.path, authorize);
        if (!resolved.entry) {
          return fail(
            'unbound_root',
            '项目尚未绑定作品根合成；请先传 ensure_root: true 初始化，或传 path 读取子合成',
          );
        }
        const entry = resolved.entry;
        const docs = createCompositionDocuments(projectRoot, authorize, core);
        const snap = docs.read(entry);
        const doc = snap.document;
        const totalFrames = compositionFrames(doc);

        if (args.preset !== undefined && args.preset !== 'fast' && args.preset !== 'crisp') {
          return fail('bad_request', 'preset 只能是 fast 或 crisp');
        }
        const preset: 'fast' | 'crisp' = args.preset === 'crisp' ? 'crisp' : 'fast';
        const maxFrames = preset === 'crisp' ? MAX_CRISP_FRAMES : MAX_FAST_FRAMES;

        if (args.save_temp !== undefined && typeof args.save_temp !== 'boolean') {
          return fail('bad_request', 'save_temp 必须是布尔值');
        }
        const saveTemp = args.save_temp === true;

        let targetLayer: ReturnType<typeof findLayer> = null;
        if (args.layer_id !== undefined) {
          if (typeof args.layer_id !== 'string' || !args.layer_id.trim()) {
            return fail('bad_request', 'layer_id 须为非空字符串');
          }
          const lid = args.layer_id.trim();
          if (!validCompositionId(lid)) {
            return fail('bad_request', 'layer_id 无效');
          }
          targetLayer = findLayer(doc, lid);
          if (!targetLayer) {
            return fail('not_found', `找不到图层：${lid}（当前合成 ${entry}）`);
          }
        }

        const primarySelectors = (['frame', 'time', 'frames', 'times', 'count'] as const).filter(
          (k) => args[k] !== undefined,
        );
        if (primarySelectors.length > 1) {
          return fail(
            'bad_request',
            `frame、time、frames、times、count 只能选一种传参，不能同时传：${primarySelectors.join('、')}`,
          );
        }
        if ((args.from !== undefined || args.to !== undefined) && args.count === undefined) {
          return fail('bad_request', 'from / to 须配合 count 使用');
        }

        let targetFrames: number[];
        if (args.frame !== undefined) {
          if (typeof args.frame !== 'number' || !Number.isInteger(args.frame)) {
            return fail('bad_request', 'frame 须为整数');
          }
          if (args.frame < 0 || args.frame >= totalFrames) {
            return fail('invalid_frame', `帧号 ${args.frame} 超出合成范围 [0, ${totalFrames - 1}]`);
          }
          targetFrames = [args.frame];
        } else if (args.time !== undefined) {
          if (typeof args.time !== 'number' || !Number.isFinite(args.time) || args.time < 0) {
            return fail('bad_request', 'time 须为非负有限秒数');
          }
          targetFrames = [frameAtTime(args.time, doc.fps, totalFrames)];
        } else if (args.frames !== undefined) {
          if (!Array.isArray(args.frames) || args.frames.length < 1) {
            return fail('bad_request', 'frames 须为至少包含 1 个帧号的数组');
          }
          if (args.frames.length > maxFrames) {
            return fail('bad_request', `${preset} 预设一次最多预览 ${maxFrames} 帧`);
          }
          const out: number[] = [];
          for (const f of args.frames) {
            if (typeof f !== 'number' || !Number.isInteger(f)) {
              return fail('bad_request', 'frames 每项须为整数');
            }
            if (f < 0 || f >= totalFrames) {
              return fail('invalid_frame', `帧号 ${f} 超出合成范围 [0, ${totalFrames - 1}]`);
            }
            out.push(f);
          }
          targetFrames = out;
        } else if (args.times !== undefined) {
          if (!Array.isArray(args.times) || args.times.length < 1) {
            return fail('bad_request', 'times 须为至少包含 1 个秒数的数组');
          }
          if (args.times.length > maxFrames) {
            return fail('bad_request', `${preset} 预设一次最多预览 ${maxFrames} 帧`);
          }
          const out: number[] = [];
          for (const t of args.times) {
            if (typeof t !== 'number' || !Number.isFinite(t) || t < 0) {
              return fail('bad_request', 'times 每项须为非负有限秒数');
            }
            out.push(frameAtTime(t, doc.fps, totalFrames));
          }
          targetFrames = out;
        } else if (args.count !== undefined) {
          if (
            typeof args.count !== 'number' ||
            !Number.isInteger(args.count) ||
            args.count < 2 ||
            args.count > MAX_FAST_FRAMES
          ) {
            return fail('bad_request', 'count 须为 2–6 的整数');
          }
          if (args.count > maxFrames) {
            return fail('bad_request', `${preset} 预设一次最多预览 ${maxFrames} 帧`);
          }
          let winStart = 0;
          let winEnd = doc.duration;
          if (targetLayer) {
            const ls = Math.max(0, Math.min(doc.duration, targetLayer.layer.time.start));
            const le = Math.max(
              0,
              Math.min(
                doc.duration,
                targetLayer.layer.time.start + targetLayer.layer.time.duration,
              ),
            );
            if (le > ls) {
              winStart = ls;
              winEnd = le;
            }
          }
          if (args.from !== undefined) {
            if (typeof args.from !== 'number' || !Number.isFinite(args.from) || args.from < 0) {
              return fail('bad_request', 'from 须为非负有限秒数');
            }
            winStart = Math.max(0, Math.min(doc.duration, args.from));
          }
          if (args.to !== undefined) {
            if (typeof args.to !== 'number' || !Number.isFinite(args.to) || args.to < 0) {
              return fail('bad_request', 'to 须为非负有限秒数');
            }
            winEnd = Math.max(0, Math.min(doc.duration, args.to));
          }
          if (winEnd <= winStart) {
            return fail('bad_request', `采样时间区间无效：to(${winEnd}) 须大于 from(${winStart})`);
          }
          const startFrame = frameAtTime(winStart, doc.fps, totalFrames);
          const endFrame = Math.max(
            startFrame,
            frameAtTime(Math.max(winStart, winEnd - 1e-4), doc.fps, totalFrames),
          );
          const sampled: number[] = [];
          for (let i = 0; i < args.count; i++) {
            const f = Math.round(startFrame + ((endFrame - startFrame) * i) / (args.count - 1));
            if (sampled.length === 0 || sampled[sampled.length - 1] !== f) sampled.push(f);
          }
          targetFrames = sampled;
        } else if (targetLayer) {
          const ls = Math.max(0, Math.min(doc.duration, targetLayer.layer.time.start));
          const le = Math.max(
            0,
            Math.min(doc.duration, targetLayer.layer.time.start + targetLayer.layer.time.duration),
          );
          const midTime = le > ls ? (ls + le) / 2 : ls;
          targetFrames = [frameAtTime(midTime, doc.fps, totalFrames)];
        } else {
          targetFrames = [0];
        }

        const maxEdge = preset === 'crisp' ? MAX_CRISP_EDGE : MAX_FAST_EDGE;
        const scale = Math.min(1, maxEdge / Math.max(doc.width, doc.height));
        const renderWidth = Math.max(1, Math.round(doc.width * scale));
        const renderHeight = Math.max(1, Math.round(doc.height * scale));
        const format = preset === 'crisp' ? ('png' as const) : ('jpeg' as const);
        const quality = preset === 'fast' ? FAST_JPEG_QUALITY : undefined;

        const rendered = await editorService.renderFrames(
          projectRoot,
          entry,
          targetFrames,
          snap.hash,
          {
            format,
            quality,
            width: renderWidth,
            height: renderHeight,
            priority: 'interactive',
            signal: exec?.signal,
            authorize,
          },
        );

        const totalBytes = rendered.reduce((sum, r) => sum + r.buffer.length, 0);
        if (totalBytes > MAX_TOTAL_PREVIEW_BYTES) {
          return fail(
            'preview_budget',
            `预览总编码体积（${totalBytes} bytes）超过 2.5 MiB 上限；请减少帧数或改用 preset: "fast"`,
          );
        }

        const nowMs = resolvedDeps.now();
        sweepExpiredPreviewTmp(projectRoot, nowMs, core);
        if (typeof core.resolveStateDir === 'function' && core.recordCompPreview) {
          try {
            const stateDir = core.resolveStateDir(projectRoot);
            const rec = core.recordCompPreview(stateDir, entry, snap.hash, nowMs) as
              | { changed?: boolean }
              | undefined;
            if (rec?.changed) {
              core.push('changed', {
                dir: projectRoot,
                files: ['workflow.json'],
                reason: 'workflow',
              });
            }
          } catch {
            /* 忽略预览工作流记录异常 */
          }
        }

        const store = exec?.attachments;
        const canSaveAttachment = store && (!store.isAvailable || store.isAvailable());
        const attachments: PreviewImageAttachmentRef[] = [];
        let fallback = '';
        if (canSaveAttachment) {
          try {
            const canSeeImages = store.supportsImages ? await store.supportsImages(exec) : true;
            if (!canSeeImages) fallback = '当前模型不支持视觉输入';
            else {
              for (const r of rendered) {
                const attachment = await store.saveImage({
                  data: r.buffer,
                  mediaType: r.mime,
                  name: `preview-f${r.frame}.${r.mime === 'image/png' ? 'png' : 'jpg'}`,
                });
                if (!attachment?.attachmentId) throw new Error('宿主未返回附件 ID');
                attachments.push(attachment);
              }
            }
          } catch (e) {
            fallback = `图片附件保存失败（${errorMessage(e)}）`;
          }
        }

        const tempPaths: string[] = [];
        if (saveTemp || fallback) {
          const rec = resolvedDeps.recordOf?.(exec?.agent);
          const rawSession =
            rec?.sessionId ||
            exec?.agent?.session?.id ||
            exec?.agent?.sessionId ||
            exec?.agent?.id ||
            rec?.id ||
            'default';
          const safeSession = sanitizePreviewSessionId(rawSession);
          const sessionDir = checkedPath(
            workspaceStorage(core).resolveStateDir(projectRoot),
            PREVIEW_TMP_DIR + '/' + safeSession,
          );
          fs.mkdirSync(sessionDir, { recursive: true });
          const ext = format === 'jpeg' ? 'jpg' : 'png';
          for (const r of rendered) {
            const fname = `f${r.frame}_${nowMs}_${randomUUID()}.${ext}`;
            const absOut = path.join(sessionDir, fname);
            fs.writeFileSync(absOut, r.buffer, { flag: 'wx' });
            tempPaths.push(normalizePosix(path.posix.join(PREVIEW_TMP_DIR, safeSession, fname)));
          }
          pruneSessionPreviewTmp(sessionDir);
          let tracked = sessionDirs.get(safeSession);
          if (!tracked) {
            tracked = new Set();
            sessionDirs.set(safeSession, tracked);
          }
          tracked.add(projectRoot);
        }

        const lines = [
          `path ${entry}${resolved.isRoot ? ' [作品根]' : ''} · document_hash ${snap.hash}`,
          `合成 ${doc.width}×${doc.height} · ${doc.fps} fps · ${doc.duration} s · preset ${preset} · 渲染 ${renderWidth}×${renderHeight}${targetLayer ? ` · 图层 ${targetLayer.layer.id}` : ''}`,
          `预览帧（${rendered.length}）：`,
          ...rendered.map((r, idx) => {
            const tSec = timeAtFrame(r.frame, doc.fps).toFixed(3);
            const tp = tempPaths[idx] ? ` · tempPath ${tempPaths[idx]}` : '';
            return `  - frame ${r.frame} (${tSec}s) · ${r.width}×${r.height} · ${r.mime} · ${r.buffer.length} bytes${tp}`;
          }),
          '提示：以上为临时预览帧（非最终成片）；正式成片交付请调用 vw_export。',
        ];

        if (fallback) {
          lines.push(`${fallback}；预览帧已保存到临时文件：${tempPaths.join('、')}`);
          return { ok: true, text: lines.join('\n') };
        }
        if (canSaveAttachment) return { ok: true, text: lines.join('\n'), attachments };
        return {
          ok: true,
          text: lines.join('\n'),
          images: rendered.map((r, idx) => ({
            mimeType: r.mime,
            data: r.buffer.toString('base64'),
            frame: r.frame,
            time: Number(timeAtFrame(r.frame, doc.fps).toFixed(4)),
            width: r.width,
            height: r.height,
            bytes: r.buffer.length,
            ...(tempPaths[idx] ? { tempPath: tempPaths[idx] } : {}),
          })),
        };
      } catch (error: unknown) {
        return toToolFail(error, typeof args?.path === 'string' ? args.path : undefined);
      }
    },
  };

  return { tool, cleanupSessionPreviewTmp };
}
