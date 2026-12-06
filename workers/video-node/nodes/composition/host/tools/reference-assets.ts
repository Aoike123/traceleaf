import fs from 'node:fs';
import path from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import type {
  AssetActor,
  AssetContext,
  AssetItem,
  AssetType,
  CompCoreApi,
  CompExecContext,
  CompVw,
} from '../types.ts';
import { errorCode, errorMessage } from '../types.ts';
import type { Composition } from '../../shared/document.ts';
import {
  containsSensitiveCredential,
  isSafeReferenceRelPath,
  validateCompositionReferenceBundle,
  type CompositionReferenceAssetManifestItem,
  type CompositionReferenceBundleV1,
  type ReferenceAttachmentMeta,
} from '../../shared/reference.ts';
import { compileReferenceBundleUncached } from '../compile/reference-bundle.ts';
import { importCandidates, scanImports, sourceExtensions } from '../compile/source-imports.ts';
import { compileComposition } from '../compile/compiler.ts';
import {
  checkedPath,
  compositionError,
  contentHash,
  contentPath,
  durableFile,
  readBytes,
} from '../storage/files.ts';
import type { CompositionAccess } from '../storage/files.ts';
import { workspaceStorage, type WorkspaceStoragePort } from '../storage/workspace.ts';
import { saveCompositionRevision } from '../storage/revisions.ts';
import { createCompositionTransactions, type CompositionChange } from '../storage/transactions.ts';
import { openCompositionRenderer } from '../render/render.ts';
import type { NativeCompositionBundle } from '../../shared/bundle.ts';

const CONTENT_MAX = 1024 * 1024;
const ATTACHMENTS_MAX = 64 * 1024 * 1024;
const MAX_ATTACHMENTS = 256;
const normalizePosix = (p: string) =>
  String(p || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/)+/, '');
const assetKey = (p: string) =>
  process.platform === 'win32' ? normalizePosix(p).toLowerCase() : normalizePosix(p);

const MIME_MAP: Record<string, string> = {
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

function sanitizeSlug(name: string): string {
  const s = String(name || '')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9\u4e00-\u9fa5_-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 48);
  return s || 'comp-ref';
}

function previewCachePath(dataDir: string, sha256: string): string {
  if (!/^[a-f0-9]{64}$/.test(sha256)) {
    throw compositionError('invalid_path', '无效的预览哈希');
  }
  return path.join(dataDir, 'ref-previews', `${sha256}.bin`);
}

export function readCachedReferencePreview(dataDir: string, sha256: string): Buffer | null {
  if (!dataDir || !/^[a-f0-9]{64}$/.test(sha256)) return null;
  try {
    const abs = previewCachePath(dataDir, sha256);
    const st = fs.lstatSync(abs, { throwIfNoEntry: false });
    if (!st || !st.isFile() || st.isSymbolicLink() || st.nlink !== 1 || st.size > 16 * 1024 * 1024)
      return null;
    return fs.readFileSync(abs);
  } catch {
    return null;
  }
}

export function writeCachedReferencePreview(dataDir: string, sha256: string, bytes: Buffer): void {
  if (!dataDir || !/^[a-f0-9]{64}$/.test(sha256) || !bytes.length) return;
  try {
    const abs = previewCachePath(dataDir, sha256);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    durableFile(abs, bytes);
  } catch {
    /* 缓存写入失败不阻塞主保存流程 */
  }
}

export function createCompositionReferenceAssetType({ dataDir }: { dataDir: string }): AssetType {
  return {
    type: 'composition.reference',
    label: '合成参考',
    description: '完整可编辑的合成参考副本（含图层编排、动效与配套素材），复制进项目后可独立编辑。',
    assetClass: 'reference',
    sources: ['bundled', 'local', 'managed'],
    capture: true,
    input: {
      kind: 'json',
      accept: ['.json'],
      maxBytes: CONTENT_MAX,
      fields: [],
    },
    list(q, ctx: AssetContext) {
      return ctx.browse(ctx.managed(), q);
    },
    read() {
      throw Object.assign(new Error('合成参考不存在'), { status: 404 });
    },
    register(input) {
      if (input.content.kind !== 'json') {
        throw Object.assign(new Error('合成参考必须为 JSON 格式'), { status: 400 });
      }
      let parsed: unknown;
      try {
        parsed = JSON.parse(input.content.text);
      } catch {
        throw Object.assign(new Error('合成参考正文不是合法 JSON'), { status: 400 });
      }
      const bundle = validateCompositionReferenceBundle(parsed, input.content.attachments);
      let preview: AssetItem['preview'];
      if (bundle.previewAsset && input.content.attachments?.[bundle.previewAsset.sha256]) {
        const att = input.content.attachments[bundle.previewAsset.sha256];
        writeCachedReferencePreview(
          dataDir,
          bundle.previewAsset.sha256,
          Buffer.from(att.base64, 'base64'),
        );
        preview = {
          kind: 'image',
          url:
            '/vw-api/p/composition/asset-preview?' +
            new URLSearchParams({
              sha256: bundle.previewAsset.sha256,
              mime: bundle.previewAsset.mime,
            }),
        };
      } else {
        const countLayers = (layers: Composition['layers'] | undefined): number =>
          (layers || []).reduce((n, layer) => n + 1 + countLayers(layer.children), 0);
        const layerCount = Object.values(bundle.compositions).reduce(
          (n, comp) => n + countLayers(comp?.layers),
          0,
        );
        preview = {
          kind: 'text',
          text: `${bundle.width}×${bundle.height} · ${bundle.fps}fps · ${bundle.duration}s${layerCount > 0 ? ` · ${layerCount} 个图层` : ''}`,
        };
      }
      const versionKey = createHash('sha256')
        .update(input.content.text)
        .update(JSON.stringify(Object.keys(input.content.attachments || {}).sort()))
        .digest('hex');
      return { content: input.content, preview, versionKey };
    },
  };
}

export interface PackageCompositionReferenceOptions {
  storage?: WorkspaceStoragePort;
  projectRoot: string;
  entry: string;
  authorize: CompositionAccess;
  name?: string;
  summary?: string;
  includePreview?: boolean;
  signal?: AbortSignal;
  renderCover?: (
    bundle: NativeCompositionBundle,
    frame: number,
    signal?: AbortSignal,
  ) => Promise<Buffer | null>;
}

// 参考副本没有原项目的模块归属信息。遇到多个候选时，将已选模块写成明确的相对导入。
function pinAmbiguousImports(
  file: string,
  text: string,
  paths: Set<string>,
  imports: () => Record<string, string>,
) {
  if (!sourceExtensions.has(path.posix.extname(file).toLowerCase())) return text;
  const edits: Array<{ start: number; end: number; value: string }> = [];
  scanImports(file, text, (spec, start, end) => {
    if (!spec.startsWith('./') && !spec.startsWith('../')) return;
    const hits = importCandidates(file, spec).filter((p) => paths.has(assetKey(p)));
    if (hits.length < 2) return;
    const selected = imports()[spec];
    if (!selected) return;
    const relative = path.posix.relative(path.posix.dirname(file), selected);
    edits.push({
      start,
      end,
      value: JSON.stringify(relative.startsWith('.') ? relative : './' + relative),
    });
  });
  for (const { start, end, value } of edits.reverse())
    text = text.slice(0, start) + value + text.slice(end);
  return text;
}

export async function packageCompositionReference(
  options: PackageCompositionReferenceOptions,
): Promise<{
  label: string;
  description: string;
  bundle: CompositionReferenceBundleV1;
  attachments: Record<string, ReferenceAttachmentMeta>;
}> {
  const { projectRoot, authorize, includePreview = true, renderCover, signal } = options;
  signal?.throwIfAborted();
  const entry = normalizePosix(options.entry);
  if (!isSafeReferenceRelPath(entry) || !/\.composition\.json$/i.test(entry)) {
    throw compositionError('invalid_path', `合成参考入口路径无效：${entry}`);
  }
  const realRoot = fs.realpathSync(projectRoot);
  const compiled = createCompositionTransactions(realRoot, authorize, {
    storage: options.storage,
  }).consistent(() =>
    compileComposition(realRoot, entry, authorize, {}, { storage: options.storage }),
  );
  const rootDoc = compiled.documents[entry];
  if (!rootDoc) throw compositionError('missing_composition', `找不到合成：${entry}`);

  const label =
    typeof options.name === 'string' && options.name.trim()
      ? options.name.trim().slice(0, 160)
      : rootDoc.name;
  const summary =
    typeof options.summary === 'string' && options.summary.trim()
      ? options.summary.trim().slice(0, 4000)
      : undefined;
  if (summary && containsSensitiveCredential(summary)) {
    throw compositionError('bad_request', '参考摘要包含疑似凭据信息，已拒绝打包');
  }

  const compositions: Record<string, Composition> = {};
  for (const [compRel, compDoc] of Object.entries(compiled.documents)) {
    const normComp = normalizePosix(compRel);
    if (!isSafeReferenceRelPath(normComp)) {
      throw compositionError('invalid_path', `子合成路径不安全：${compRel}`);
    }
    const cleanDoc = structuredClone(compDoc);
    if (containsSensitiveCredential(JSON.stringify(cleanDoc))) {
      throw compositionError('bad_request', `合成文档 ${normComp} 包含疑似凭据信息，已拒绝打包`);
    }
    compositions[normComp] = cleanDoc;
  }

  const packedPaths = new Set(
    [...Object.keys(compiled.modules), ...Object.keys(compiled.assets)].map(assetKey),
  );
  const assetKeys = new Set(Object.keys(compiled.assets).map(assetKey));
  const sources: Record<string, string> = {};
  const normRootSlash = realRoot.replace(/\\/g, '/');

  for (const modRel of Object.keys(compiled.modules)) {
    const normMod = normalizePosix(modRel);
    if (assetKeys.has(assetKey(normMod))) continue;
    if (!isSafeReferenceRelPath(normMod)) {
      throw compositionError('invalid_path', `源码路径不安全：${modRel}`);
    }
    const abs = contentPath(realRoot, normMod, 'read', authorize);
    const bytes = readBytes(abs, 4 * 1024 * 1024);
    if (!bytes) throw compositionError('missing_source', `源码文件不存在：${normMod}`);
    if (contentHash(bytes) !== compiled.hashes[normMod])
      throw compositionError('revision_conflict', '参考源码在打包期间已变化：' + normMod);
    let text = pinAmbiguousImports(
      normMod,
      bytes.toString('utf8'),
      packedPaths,
      () => compiled.modules[modRel].imports,
    );
    if (containsSensitiveCredential(text)) {
      throw compositionError('bad_request', `源码 ${normMod} 包含疑似凭据或 API 密钥，已拒绝打包`);
    }
    // 剥离偶发写入的本机工作区绝对路径前缀，不携带私人宿主机路径
    if (text.includes(realRoot)) text = text.split(realRoot).join('.');
    if (text.includes(normRootSlash)) text = text.split(normRootSlash).join('.');
    sources[normMod] = text;
  }

  const attachments: Record<string, ReferenceAttachmentMeta> = {};
  const assetManifest: CompositionReferenceAssetManifestItem[] = [];
  let totalAttachBytes = 0;

  for (const assetRel of Object.keys(compiled.assets)) {
    const normAsset = normalizePosix(assetRel);
    if (!isSafeReferenceRelPath(normAsset)) {
      throw compositionError('invalid_path', `附件路径不安全：${assetRel}`);
    }
    const abs = contentPath(realRoot, normAsset, 'read', authorize);
    const bytes = readBytes(abs, ATTACHMENTS_MAX);
    if (!bytes || !bytes.length)
      throw compositionError('missing_source', `资源文件不存在或为空：${normAsset}`);
    const ext = path.posix.extname(normAsset).toLowerCase();
    const mime = MIME_MAP[ext] || 'application/octet-stream';
    const sha256 = contentHash(bytes);
    if (!Object.hasOwn(attachments, sha256)) {
      if (Object.keys(attachments).length >= MAX_ATTACHMENTS) {
        throw compositionError('composition_budget', `参考附件超过 ${MAX_ATTACHMENTS} 项上限`);
      }
      totalAttachBytes += bytes.length;
      if (totalAttachBytes > ATTACHMENTS_MAX) {
        throw compositionError('composition_budget', '参考附件合计超过 64 MiB 上限');
      }
      attachments[sha256] = { mime, base64: bytes.toString('base64') };
    }
    assetManifest.push({ path: normAsset, sha256, mime, size: bytes.length });
  }

  let previewAsset: { sha256: string; mime: string } | undefined;
  if (includePreview) {
    const maxFrame = Math.max(0, Math.floor(rootDoc.duration * rootDoc.fps) - 1);
    const coverFrame = Math.min(
      maxFrame,
      Math.floor(rootDoc.fps * Math.min(0.5, rootDoc.duration * 0.25)),
    );
    let coverBuf: Buffer | null = null;
    try {
      if (renderCover) {
        coverBuf = await renderCover(compiled, coverFrame, signal);
      } else {
        const renderer = await openCompositionRenderer(compiled, { timeoutMs: 12000, signal });
        try {
          coverBuf = await renderer.frame(coverFrame, { format: 'png', signal });
        } finally {
          await renderer.close();
        }
      }
    } catch (error) {
      signal?.throwIfAborted();
      if (error instanceof Error && error.name === 'AbortError') throw error;
      coverBuf = null;
    }
    signal?.throwIfAborted();
    if (
      coverBuf &&
      coverBuf.length > 0 &&
      coverBuf.length + totalAttachBytes <= ATTACHMENTS_MAX &&
      Object.keys(attachments).length < MAX_ATTACHMENTS
    ) {
      const sha256 = contentHash(coverBuf);
      if (!Object.hasOwn(attachments, sha256)) {
        attachments[sha256] = { mime: 'image/png', base64: coverBuf.toString('base64') };
      }
      previewAsset = { sha256, mime: 'image/png' };
    }
  }

  const refBundle: CompositionReferenceBundleV1 = {
    version: 1,
    name: label,
    entry,
    ...(summary ? { summary } : {}),
    width: rootDoc.width,
    height: rootDoc.height,
    fps: rootDoc.fps,
    duration: rootDoc.duration,
    compositions,
    sources,
    assetManifest,
    ...(previewAsset ? { previewAsset } : {}),
  };

  const validated = validateCompositionReferenceBundle(refBundle, attachments);
  const jsonText = JSON.stringify(validated);
  if (Buffer.byteLength(jsonText, 'utf8') > CONTENT_MAX) {
    throw compositionError('document_budget', '合成参考正文超过 1 MiB 上限');
  }
  const description =
    summary ||
    `${validated.width}×${validated.height} · ${validated.fps}fps · ${validated.duration}s`;
  return { label, description, bundle: validated, attachments };
}

export interface ApplyCompositionReferenceOptions {
  projectRoot: string;
  core: WorkspaceStoragePort &
    Pick<CompCoreApi, 'canvasOf' | 'updateCanvas' | 'push'> &
    Partial<Pick<CompCoreApi, 'spaceOf' | 'syncReferenceLink'>>;
  authorize: CompositionAccess;
  item: AssetItem;
  targetDir?: string;
  target?: string;
  purpose?: string;
  addNode?: boolean;
  actor?: string;
}

function allocateReferenceFolder(
  projectRoot: string,
  rawTargetDir: string | undefined,
  name: string,
): string {
  if (rawTargetDir && rawTargetDir.trim()) {
    const clean = normalizePosix(rawTargetDir.trim()).replace(/\/+$/, '');
    if (!isSafeReferenceRelPath(clean)) {
      throw compositionError('invalid_path', `目标目录无效：${rawTargetDir}`);
    }
    const abs = checkedPath(projectRoot, clean);
    if (fs.existsSync(abs)) {
      const st = fs.lstatSync(abs);
      if (!st.isDirectory())
        throw compositionError('invalid_path', `目标路径已存在且不是目录：${clean}`);
      if (fs.readdirSync(abs).length > 0) {
        throw compositionError('revision_conflict', `目标目录非空，请换一个目录：${clean}`);
      }
    }
    return clean;
  }
  const slug = sanitizeSlug(name);
  let candidate = `references/${slug}`;
  let idx = 2;
  while (fs.existsSync(path.join(projectRoot, candidate))) {
    candidate = `references/${slug}_${idx++}`;
  }
  return candidate;
}

export async function applyCompositionReference(
  options: ApplyCompositionReferenceOptions,
): Promise<{
  entry: string;
  targetDir: string;
  files: string[];
  nodeId: string | null;
  targetNodeId: string | null;
  linked: boolean;
  pending: boolean;
  registrationError?: string;
  bundle: CompositionReferenceBundleV1;
}> {
  const {
    projectRoot,
    core,
    authorize,
    item,
    targetDir,
    target,
    purpose,
    addNode = true,
    actor = 'agent',
  } = options;
  const content = item?.content;
  if (!content || content.kind !== 'json') {
    throw compositionError('invalid_reference', '合成参考条目缺少 JSON 正文');
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(content.text);
  } catch {
    throw compositionError('invalid_reference', '合成参考条目 JSON 解析失败');
  }
  const bundle = validateCompositionReferenceBundle(parsed, content.attachments);
  const realRoot = fs.realpathSync(projectRoot);
  const operation = contentHash(
    JSON.stringify([item.id, contentHash(content.text), targetDir || '', target || '']),
  );
  const locator = workspaceStorage(core);
  const receiptKey = 'reference-imports/' + operation + '.json';
  const state = locator.resolveStateDir(realRoot);
  const receipt = checkedPath(state, receiptKey);
  const { destDir, destEntry, writtenFiles } = locator.withVoicePublication(realRoot, state, () => {
    createCompositionTransactions(realRoot, authorize, { storage: core }).recover();
    const saved = addNode ? readBytes(receipt)?.toString('utf8') : undefined;
    // Old receipts contained just the destination. Recompute their digests from the reference.
    const record = saved?.startsWith('{') ? JSON.parse(saved) : undefined;
    const resumeDir: string | undefined = record ? record.destDir : saved;
    if (
      record &&
      (typeof resumeDir !== 'string' || !record.sha256 || typeof record.sha256 !== 'object')
    )
      throw compositionError('invalid_reference', '参考导入记录损坏');
    if (resumeDir && !isSafeReferenceRelPath(resumeDir))
      throw compositionError('invalid_path', '参考导入记录损坏');
    if (!resumeDir && addNode !== false && target && target.trim()) {
      const rawTarget = target.trim();
      const tKey = assetKey(rawTarget);
      const { canvas } = core.canvasOf(realRoot);
      const hit = canvas.nodes.find(
        (n) => n.id === rawTarget || (typeof n.asset === 'string' && assetKey(n.asset) === tKey),
      );
      if (!hit) {
        const cleanTarget = normalizePosix(rawTarget);
        const isSafeCompTarget =
          Boolean(cleanTarget) &&
          !cleanTarget.startsWith('/') &&
          !cleanTarget.split('/').some((seg) => seg === '..' || seg === '.') &&
          /\.composition\.json$/i.test(cleanTarget);
        let targetExists = false;
        if (isSafeCompTarget) {
          try {
            const absTarget = path.resolve(realRoot, cleanTarget);
            if (absTarget.startsWith(realRoot + path.sep)) {
              const st = fs.lstatSync(absTarget, { throwIfNoEntry: false });
              targetExists = Boolean(st && st.isFile() && !st.isSymbolicLink());
            }
          } catch {
            targetExists = false;
          }
        }
        if (!targetExists) {
          throw Object.assign(new Error(`找不到目标合成节点：${rawTarget}`), { status: 404 });
        }
      }
    }
    const destDir = resumeDir || allocateReferenceFolder(realRoot, targetDir, bundle.name);

    const pathMap = new Map<string, string>();
    const mapDest = (rel: string) => {
      const norm = normalizePosix(rel);
      const key = assetKey(norm);
      const existing = pathMap.get(key);
      if (existing) return existing;
      const dest = `${destDir}/${norm}`;
      if (!isSafeReferenceRelPath(dest)) {
        throw compositionError('invalid_path', `复制后路径超限或不安全：${dest}`);
      }
      pathMap.set(key, dest);
      return dest;
    };

    for (const p of Object.keys(bundle.compositions)) mapDest(p);
    for (const p of Object.keys(bundle.sources)) mapDest(p);
    for (const m of bundle.assetManifest) mapDest(m.path);

    const destEntry = pathMap.get(assetKey(bundle.entry))!;
    const writtenFiles: string[] = [];

    const textPaths = [...Object.keys(bundle.compositions), ...Object.keys(bundle.sources)].map(
      mapDest,
    );
    const missingText =
      resumeDir &&
      textPaths.some((file) => !fs.existsSync(contentPath(realRoot, file, 'write', authorize)));
    const sha256: Record<string, string> = {};
    const decodedAssets: Array<{ destPath: string; abs: string; bytes: Buffer }> = [];
    for (const m of bundle.assetManifest) {
      const destPath = mapDest(m.path);
      const abs = contentPath(realRoot, destPath, 'write', authorize);
      sha256[destPath] = m.sha256;
      if (fs.existsSync(abs)) {
        if (resumeDir && contentHash(readBytes(abs, ATTACHMENTS_MAX)!) === m.sha256) {
          writtenFiles.push(destPath);
          continue;
        }
        throw compositionError('revision_conflict', `目标文件已存在：${destPath}`);
      }
      if (resumeDir && !missingText)
        throw compositionError('missing_dependency', '待补登记副本缺少文件：' + destPath);
      const att = content.attachments?.[m.sha256];
      if (!att) throw compositionError('missing_dependency', `缺少附件正文：${m.path}`);
      const bytes = Buffer.from(att.base64, 'base64');
      if (contentHash(bytes) !== m.sha256) {
        throw compositionError('invalid_reference', `附件内容哈希校验失败：${m.path}`);
      }
      decodedAssets.push({ destPath, abs, bytes });
    }

    const textChanges: CompositionChange[] = [];
    for (const [compPath, compDoc] of Object.entries(bundle.compositions)) {
      const destPath = mapDest(compPath);
      const abs = contentPath(realRoot, destPath, 'write', authorize);
      const rewrittenDoc = structuredClone(compDoc);
      for (const s of Object.values(rewrittenDoc.sources)) {
        const mapped = pathMap.get(assetKey(s.path));
        if (mapped) s.path = mapped;
      }
      const text = JSON.stringify(rewrittenDoc, null, 2) + '\n';
      sha256[destPath] = contentHash(text);
      if (resumeDir && fs.existsSync(abs)) {
        if (contentHash(readBytes(abs)!) !== sha256[destPath])
          throw compositionError('revision_conflict', '待补登记合成已修改：' + destPath);
      } else {
        textChanges.push({ path: destPath, expected: null, text });
      }
      writtenFiles.push(destPath);
    }

    let reference: ReturnType<typeof compileReferenceBundleUncached> | undefined;
    const packedPaths = new Set(
      [...Object.keys(bundle.sources), ...bundle.assetManifest.map((m) => m.path)].map(assetKey),
    );
    for (const [srcPath, originalText] of Object.entries(bundle.sources)) {
      const srcText = pinAmbiguousImports(srcPath, originalText, packedPaths, () => {
        reference ??= compileReferenceBundleUncached(bundle, content.attachments);
        return reference.modules[srcPath]?.imports ?? {};
      });
      const destPath = mapDest(srcPath);
      const abs = contentPath(realRoot, destPath, 'write', authorize);
      sha256[destPath] = contentHash(srcText);
      if (resumeDir && fs.existsSync(abs)) {
        if (contentHash(readBytes(abs)!) !== sha256[destPath])
          throw compositionError('revision_conflict', '待补登记源码已修改：' + destPath);
      } else {
        textChanges.push({ path: destPath, expected: null, text: srcText });
      }
      writtenFiles.push(destPath);
    }

    if (
      record &&
      (Object.keys(record.sha256).length !== Object.keys(sha256).length ||
        Object.entries(sha256).some(([file, digest]) => record.sha256[file] !== digest))
    )
      throw compositionError('revision_conflict', '参考导入记录的文件摘要与来源不符');

    const createdDirs: string[] = [];
    const writtenAssetAbs: string[] = [];
    const ensureDirTracked = (dirAbs: string) => {
      const missing: string[] = [];
      let cur = dirAbs;
      while (cur && cur !== realRoot && !fs.existsSync(cur)) {
        missing.push(cur);
        const parent = path.dirname(cur);
        if (parent === cur) break;
        cur = parent;
      }
      if (missing.length) {
        fs.mkdirSync(dirAbs, { recursive: true });
        for (let i = missing.length - 1; i >= 0; i--) createdDirs.push(missing[i]);
      }
    };

    const txId = 'ref-apply-' + randomUUID();
    try {
      if (addNode) {
        fs.mkdirSync(path.dirname(receipt), { recursive: true });
        durableFile(receipt, JSON.stringify({ destDir, sha256 }));
      }
      for (const asset of decodedAssets) {
        ensureDirTracked(path.dirname(asset.abs));
        contentPath(realRoot, asset.destPath, 'write', authorize);
        durableFile(asset.abs, asset.bytes);
        writtenAssetAbs.push(asset.abs);
        writtenFiles.push(asset.destPath);
      }

      if (textChanges.length)
        saveCompositionRevision(realRoot, destEntry, txId, textChanges, authorize, {
          storage: core,
        });
    } catch (err) {
      const txReceipt = readBytes(
        checkedPath(state, 'composition-history/receipt-' + contentHash(txId) + '.json'),
      );
      if (txReceipt && JSON.parse(txReceipt.toString('utf8')).state === 'committed') throw err;
      if (addNode && !resumeDir) fs.rmSync(receipt, { force: true });
      for (const abs of writtenAssetAbs) {
        try {
          if (fs.existsSync(abs)) fs.unlinkSync(abs);
        } catch {
          /* ignore */
        }
      }
      for (let i = createdDirs.length - 1; i >= 0; i--) {
        const d = createdDirs[i];
        try {
          if (fs.existsSync(d) && fs.readdirSync(d).length === 0) fs.rmdirSync(d);
        } catch {
          /* ignore */
        }
      }
      throw err;
    }

    return { destDir, destEntry, writtenFiles };
  });

  let nodeId: string | null = null;
  let targetNodeId: string | null = null;
  let linked = false;
  let pending = false;
  let registrationError: string | undefined;
  if (addNode !== false) {
    try {
      if (core.syncReferenceLink) {
        const res = await core.syncReferenceLink({
          dir: realRoot,
          refAsset: destEntry,
          refLabel: bundle.name,
          target,
          purpose,
          addNode: true,
          actor,
        });
        nodeId = res.refNodeId;
        targetNodeId = res.targetNodeId;
        linked = res.linked;
        pending = res.pending;
      } else {
        const { canvas } = core.canvasOf(realRoot);
        const existingNode = canvas.nodes.find(
          (n) => typeof n?.asset === 'string' && assetKey(n.asset) === assetKey(destEntry),
        );
        if (existingNode) {
          nodeId = existingNode.id;
        } else {
          const updated = await core.updateCanvas(
            realRoot,
            {
              addNodes: [{ asset: destEntry, label: bundle.name, role: 'reference' }],
            },
            { actor },
          );
          nodeId =
            updated.canvas.nodes.find(
              (n) => typeof n?.asset === 'string' && assetKey(n.asset) === assetKey(destEntry),
            )?.id ?? null;
        }
      }
      if (!nodeId || (target && !linked)) throw new Error('画布节点或引用连线未登记');
      if (receipt) fs.rmSync(receipt, { force: true });
    } catch (e: unknown) {
      pending = true;
      registrationError = errorMessage(e);
    }
  }

  core.push('changed', { dir: realRoot, files: writtenFiles, reason: 'composition-ref-apply' });
  return {
    entry: destEntry,
    targetDir: destDir,
    files: writtenFiles,
    nodeId,
    targetNodeId,
    linked,
    pending,
    registrationError,
    bundle,
  };
}

export function createCompositionReferenceTools(deps: {
  vw: CompVw;
  core: WorkspaceStoragePort &
    Pick<CompCoreApi, 'canvasOf' | 'updateCanvas' | 'push'> &
    Partial<Pick<CompCoreApi, 'spaceOf' | 'syncReferenceLink'>>;
  resolveEntry: (dir: string, rawPath?: unknown) => string;
}) {
  const { vw, core, resolveEntry } = deps;
  const wsProp = {
    workspace: {
      type: 'string',
      description: '工作区绝对路径；缺省 = 当前会话工作区',
    },
  };
  const authorizeWrite = (dir: string) => (file: string, action: 'read' | 'write') => {
    if (action === 'write') vw.groups.guardAssets(dir, [file]);
  };
  const fail = (code: string, message: string) => ({
    ok: false as const,
    text: `${code}：${message}`,
  });

  return [
    {
      name: 'vw_composition_ref_save',
      group: 'edit',
      discoveryGroup: 'reference',
      role: 'main' as const,
      description:
        '将当前合成及其全部子合成、原生 TSX/GLSL 源码、依赖素材与封面缩略图打包保存为可复用的 composition.reference 参考资产（自动剥离私人批注与凭据）。',
      parameters: {
        type: 'object',
        properties: {
          ...wsProp,
          entry: {
            type: 'string',
            description: '待打包合成相对路径（*.composition.json）；省略则使用作品根合成',
          },
          name: { type: 'string', description: '参考名称（≤160 字符）；省略则使用合成名称' },
          description: { type: 'string', description: '参考说明（≤2000 字符）' },
          tags: { type: 'array', maxItems: 32, items: { type: 'string' }, description: '分类标签' },
          path: {
            type: 'array',
            maxItems: 16,
            items: { type: 'string' },
            description: '保存到参考库的路径层级',
          },
          include_preview: { type: 'boolean', description: '是否渲染封面缩略图（默认 true）' },
        },
        additionalProperties: false,
      },
      async execute(
        args: Record<string, unknown>,
        exec: CompExecContext & { signal?: AbortSignal },
      ) {
        try {
          if (vw.agents?.isSubagent?.(exec) || vw.agents?.recordOf?.(exec?.agent)) {
            return fail('access_denied', 'vw_composition_ref_save 仅限主 Agent 使用');
          }
          const dir = fs.realpathSync(String(args?.workspace || vw.workspace.open(undefined).dir));
          const entry = resolveEntry(dir, args?.entry);
          const packaged = await packageCompositionReference({
            storage: core,
            projectRoot: dir,
            entry,
            authorize: authorizeWrite(dir),
            name: typeof args?.name === 'string' ? args.name : undefined,
            summary: typeof args?.description === 'string' ? args.description : undefined,
            signal: exec?.signal,
            includePreview: args?.include_preview !== false,
          });
          exec?.signal?.throwIfAborted();
          if (!vw.assets?.captureForExecution) {
            return fail('unsupported', '当前宿主不支持保存参考资产');
          }
          const saved = await vw.assets.captureForExecution(exec, {
            type: 'composition.reference',
            label: packaged.label,
            description: packaged.description,
            tags: Array.isArray(args?.tags) ? args.tags : [],
            path: Array.isArray(args?.path) ? args.path : [],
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
          });
          return {
            ok: true,
            text: `已保存合成参考 ${saved.id}「${saved.label}」\n包含 ${Object.keys(packaged.bundle.compositions).length} 份合成、${Object.keys(packaged.bundle.sources).length} 份源码、${packaged.bundle.assetManifest.length} 个媒体附件${packaged.bundle.previewAsset ? '与封面预览' : ''}`,
          };
        } catch (error: unknown) {
          return fail(errorCode(error) || 'rejected', errorMessage(error));
        }
      },
    },
    {
      name: 'vw_composition_ref_apply',
      group: 'edit',
      discoveryGroup: 'reference',
      role: 'main' as const,
      description:
        '读取一条 composition.reference 参考资产，将其全部编排、源码和媒体依赖完整复制到当前项目独立子目录中（离线可编辑，不影响原参考）。',
      parameters: {
        type: 'object',
        properties: {
          ...wsProp,
          id: { type: 'string', description: '参考资产 ID（从 vw_assets list/read 取得）' },
          target_dir: {
            type: 'string',
            description: '项目内目标子目录（省略则自动分配 references/<slug>）',
          },
          target: {
            type: 'string',
            description:
              '目标合成路径或画布节点 ID（省略则自动匹配项目根合成；若尚未建根合成则先登记候选，建好后自动补连）',
          },
          purpose: {
            type: 'string',
            description: '本次借鉴用途（≤160 字符，记录于画布参考与 reference 连线备注）',
          },
          add_node: {
            type: 'boolean',
            description: '是否在画布自动添加 role=reference 节点并登记参考关系（默认 true）',
          },
        },
        required: ['id'],
        additionalProperties: false,
      },
      async execute(
        args: Record<string, unknown>,
        exec: CompExecContext & { signal?: AbortSignal },
      ) {
        try {
          if (vw.agents?.isSubagent?.(exec) || vw.agents?.recordOf?.(exec?.agent)) {
            return fail('access_denied', 'vw_composition_ref_apply 仅限主 Agent 使用');
          }
          const dir = fs.realpathSync(String(args?.workspace || vw.workspace.open(undefined).dir));
          const id = typeof args?.id === 'string' ? args.id.trim() : '';
          if (!id) return fail('bad_request', '缺少参考资产 id');
          if (!vw.assets?.readForExecution) {
            return fail('unsupported', '当前宿主不支持读取参考资产');
          }
          const item = await vw.assets.readForExecution(exec, {
            type: 'composition.reference',
            id,
          });
          const applied = await applyCompositionReference({
            projectRoot: dir,
            core,
            authorize: authorizeWrite(dir),
            item,
            targetDir: typeof args?.target_dir === 'string' ? args.target_dir : undefined,
            target: typeof args?.target === 'string' ? args.target : undefined,
            purpose: typeof args?.purpose === 'string' ? args.purpose : undefined,
            addNode: args?.add_node !== false,
            actor: 'agent',
          });
          if (applied.registrationError)
            return fail(
              'registration_pending',
              '文件已写入 ' +
                applied.targetDir +
                '，入口 ' +
                applied.entry +
                '；待补登记：' +
                applied.registrationError +
                '。以相同参数重试，仅补登记，不会重复复制。',
            );
          const linkSummary = applied.linked
            ? ` · 已连引用到 ${applied.targetNodeId}`
            : applied.pending
              ? ' · 已记为待补连候选参考（建根合成后自动补连）'
              : '';
          return {
            ok: true,
            text: `已复制参考「${applied.bundle.name}」到项目目录 ${applied.targetDir}\n入口合成：${applied.entry}${applied.nodeId ? ` · 画布节点：${applied.nodeId}` : ''}${linkSummary}\n已写入 ${applied.files.length} 个文件（可直接使用 vw_composition_read / vw_composition_source 独立编辑）`,
          };
        } catch (error: unknown) {
          return fail(errorCode(error) || 'rejected', errorMessage(error));
        }
      },
    },
  ];
}
