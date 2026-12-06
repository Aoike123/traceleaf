import fs from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import {
  compositionPath,
  findLayer,
  parseComposition,
  validCompositionId,
} from '../../shared/document.ts';
import type {
  Composition,
  CompositionLayer,
  CompositionSource,
  JsonValue,
  LayerTransform,
} from '../../shared/document.ts';
import { applyCompositionCommands } from '../../shared/commands.ts';
import type { CompositionCommand } from '../../shared/commands.ts';
import { createCompositionDocuments } from './documents.ts';
import { compileComposition } from '../compile/compiler.ts';
import type { CompositionSnapshot } from './documents.ts';
import { saveCompositionRevision } from './revisions.ts';
import { compositionError, contentHash, contentPath } from './files.ts';
import type { CompositionAccess } from './files.ts';
import {
  voiceHash,
  workspaceStorage,
  type VoiceRevisionFile,
  type WorkspaceStoragePort,
} from './workspace.ts';
import { timing, validateVoice } from '../../../voice/shared/voice.ts';
import { errorCode, errorMessage, errorStatus, type CompCoreApi } from '../types.ts';

const err = (status: number, message: string, extra: Record<string, unknown> = {}) =>
  Object.assign(new Error(message), { status }, extra);

export const DEFAULT_ROOT_COMPOSITION = 'main.composition.json';
const MAX_META_BYTES = 1024 * 1024;
const round3 = (n: number) => Math.round(n * 1000) / 1000;
const normalizePosix = (p: string) =>
  String(p || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '');
const pathKey = (p: string) => {
  const norm = normalizePosix(p);
  return process.platform === 'win32' ? norm.toLowerCase() : norm;
};

export type RootCompositionStatus = 'unbound' | 'ready' | 'missing' | 'invalid';

export interface RootCompositionState {
  bound: boolean;
  status: RootCompositionStatus;
  path: string | null;
  nodeId: string | null;
  diagnostic?: string;
  snapshot: CompositionSnapshot | null;
}

export interface EnsureRootCompositionOptions {
  dir: string;
  core: CompCoreApi;
  authorize: CompositionAccess;
  path?: string;
  name?: string;
  width?: number;
  height?: number;
  fps?: number;
  duration?: number;
  actor?: string;
}

export interface BuildInsertAssetInput {
  storage?: WorkspaceStoragePort;
  projectRoot: string;
  entryPath: string;
  doc: Composition;
  authorize: CompositionAccess;
  assetPath: string;
  layerId?: string;
  name?: string;
  start?: number;
  duration?: number;
  in?: number;
  rate?: number;
  parent?: string;
  index?: number;
  transform?: LayerTransform;
  props?: Record<string, JsonValue>;
  probeDuration?: (absPath: string) => number | null;
}

export interface InsertCompositionAssetOptions {
  dir: string;
  core: CompCoreApi;
  authorize: CompositionAccess;
  targetPath?: string;
  ensureRoot?: boolean;
  assetPath: string;
  layerId?: string;
  name?: string;
  start?: number;
  duration?: number;
  in?: number;
  rate?: number;
  parent?: string;
  index?: number;
  transform?: LayerTransform;
  props?: Record<string, JsonValue>;
  patchId?: string;
  expectedHash?: string;
  probeDuration?: (absPath: string) => number | null;
  actor?: string;
}

/** 按项目相对路径识别可直接加入合成的媒体、配音或子合成类型。 */
export function detectCompositionAssetKind(
  rel: string,
): 'composition' | 'image' | 'video' | 'audio' | 'voice' | null {
  const value = String(rel || '').trim();
  if (/\.composition\.json$/i.test(value)) return 'composition';
  if (/\.voice\.json$/i.test(value)) return 'voice';
  if (/\.(?:png|jpe?g|webp|gif|svg|avif)$/i.test(value)) return 'image';
  if (/\.(?:mp4|webm|mov)$/i.test(value)) return 'video';
  if (/\.(?:wav|mp3|flac|m4a|ogg)$/i.test(value)) return 'audio';
  return null;
}

/** 图层默认展示名不带文件扩展名。 */
export function defaultLayerName(rel: string): string {
  const base = path.posix.basename(String(rel || '').replace(/\\/g, '/'));
  if (/\.composition\.json$/i.test(base))
    return base.replace(/\.composition\.json$/i, '') || '合成';
  if (/\.voice\.json$/i.test(base)) return base.replace(/\.voice\.json$/i, '') || '配音';
  return base.replace(/\.[^.]+$/, '') || base || '素材';
}

function readSafeMetaJson(
  projectRoot: string,
  fileName: string,
  storage?: WorkspaceStoragePort,
): Record<string, unknown> | undefined {
  const vwDir = workspaceStorage(storage).lookupStateDir(projectRoot);
  if (!vwDir) return undefined;
  const dirStat = fs.lstatSync(vwDir, { throwIfNoEntry: false });
  if (!dirStat) return undefined;
  if (!dirStat.isDirectory() || dirStat.isSymbolicLink()) {
    throw compositionError('invalid_path', '工作区状态目录不是安全的普通目录');
  }
  const target = path.join(vwDir, fileName);
  const fileStat = fs.lstatSync(target, { throwIfNoEntry: false });
  if (!fileStat) return undefined;
  if (
    !fileStat.isFile() ||
    fileStat.isSymbolicLink() ||
    fileStat.nlink !== 1 ||
    fileStat.size > MAX_META_BYTES
  ) {
    throw compositionError('invalid_file', `项目配置文件 ${fileName} 不是安全的普通文件`);
  }
  const parsed: unknown = JSON.parse(fs.readFileSync(target, 'utf8'));
  return parsed && typeof parsed === 'object' && !Array.isArray(parsed)
    ? (parsed as Record<string, unknown>)
    : undefined;
}

function findCanvasNodeId(
  projectRoot: string,
  rel: string,
  storage?: WorkspaceStoragePort,
): string | null {
  try {
    const canvas = readSafeMetaJson(projectRoot, 'canvas.json', storage);
    const nodes = Array.isArray(canvas?.nodes)
      ? (canvas.nodes as Array<{ id?: unknown; asset?: unknown }>)
      : [];
    const targetKey = pathKey(rel);
    const hit = nodes.find(
      (node) => typeof node?.asset === 'string' && pathKey(node.asset) === targetKey,
    );
    return typeof hit?.id === 'string' ? hit.id : null;
  } catch {
    return null;
  }
}

/** 只读读取项目作品根合成绑定与快照；不登记工作区 或启动文件监听。 */
export function readRootComposition({
  dir,
  core,
  authorize,
}: {
  dir: string;
  core?: WorkspaceStoragePort;
  authorize: CompositionAccess;
}): RootCompositionState {
  const resolved = path.resolve(String(dir || ''));
  if (!dir || !fs.existsSync(resolved) || !fs.statSync(resolved).isDirectory()) {
    throw compositionError('invalid_path', `工作区不存在：${dir}`);
  }
  const projectRoot = fs.realpathSync(resolved);
  let settings: Record<string, unknown> | undefined;
  try {
    settings = readSafeMetaJson(projectRoot, 'settings.json', core);
  } catch (error: unknown) {
    return {
      bound: true,
      status: 'invalid',
      path: null,
      nodeId: null,
      diagnostic: errorMessage(error),
      snapshot: null,
    };
  }
  const binding = settings?.rootComposition;
  if (binding === undefined || binding === null) {
    return { bound: false, status: 'unbound', path: null, nodeId: null, snapshot: null };
  }
  if (
    !binding ||
    typeof binding !== 'object' ||
    Array.isArray(binding) ||
    !('path' in binding) ||
    typeof (binding as { path?: unknown }).path !== 'string'
  ) {
    return {
      bound: true,
      status: 'invalid',
      path: null,
      nodeId: null,
      diagnostic: '作品根合成绑定字段损坏',
      snapshot: null,
    };
  }
  const rel = (binding as { path: string }).path;
  const nodeId = findCanvasNodeId(projectRoot, rel, core);
  if (!compositionPath(rel) || !/\.composition\.json$/i.test(rel)) {
    return {
      bound: true,
      status: 'invalid',
      path: rel,
      nodeId,
      diagnostic: '作品根合成路径无效',
      snapshot: null,
    };
  }
  let abs: string;
  try {
    abs = contentPath(projectRoot, rel, 'read', authorize);
  } catch (error: unknown) {
    if (errorCode(error) === 'access_denied') throw error;
    return {
      bound: true,
      status: 'invalid',
      path: rel,
      nodeId,
      diagnostic: errorMessage(error),
      snapshot: null,
    };
  }
  if (!fs.existsSync(abs)) {
    return {
      bound: true,
      status: 'missing',
      path: rel,
      nodeId,
      diagnostic: '尚未找到主成片，可在画布或导演区重新创建',
      snapshot: null,
    };
  }
  try {
    const snapshot = createCompositionDocuments(projectRoot, authorize, core).read(rel);
    return { bound: true, status: 'ready', path: rel, nodeId, snapshot };
  } catch (error: unknown) {
    const code = errorCode(error);
    if (code === 'access_denied' || code === 'composition_busy') throw error;
    return {
      bound: true,
      status: 'invalid',
      path: rel,
      nodeId,
      diagnostic: errorMessage(error),
      snapshot: null,
    };
  }
}

async function ensureCanvasNode(
  dir: string,
  core: Pick<CompCoreApi, 'canvasOf' | 'updateCanvas'>,
  rel: string,
  label: string,
  actor: string,
): Promise<string | null> {
  const { canvas } = core.canvasOf(dir);
  const relKey = pathKey(rel);
  const existing = canvas.nodes.find(
    (n) => typeof n?.asset === 'string' && pathKey(n.asset) === relKey,
  );
  if (existing) return existing.id;
  const updated = await core.updateCanvas(
    dir,
    {
      addNodes: [{ asset: rel, label, role: 'product', productKind: 'picture' }],
    },
    { actor },
  );
  return (
    updated.canvas.nodes.find((n) => typeof n?.asset === 'string' && pathKey(n.asset) === relKey)
      ?.id ?? null
  );
}

/** 获取或创建项目作品根合成，并确保画布节点与 settings 绑定一致。 */
export async function ensureRootComposition(options: EnsureRootCompositionOptions): Promise<{
  created: boolean;
  bound: true;
  status: 'ready';
  path: string;
  nodeId: string | null;
  snapshot: CompositionSnapshot;
}> {
  const { dir, core, authorize, name, width, height, fps, duration, actor = 'human' } = options;
  const current = readRootComposition({ dir, core, authorize });
  const requested = options.path !== undefined ? String(options.path).trim() : undefined;

  if (
    current.bound &&
    (!requested || (current.path && pathKey(requested) === pathKey(current.path)))
  ) {
    if (current.status !== 'ready' || !current.path || !current.snapshot) {
      throw compositionError(
        'invalid_root',
        current.diagnostic || '作品根合成缺失或已损坏，请恢复或重新绑定',
      );
    }
    authorize(current.path, 'write');
    const nodeId = await ensureCanvasNode(
      dir,
      core,
      current.path,
      current.snapshot.document.name || defaultLayerName(current.path),
      actor,
    );
    if (nodeId && core.syncPendingRefs) {
      await core.syncPendingRefs({ dir, rootNodeId: nodeId, actor });
    }
    return {
      created: false,
      bound: true,
      status: 'ready',
      path: current.path,
      nodeId,
      snapshot: current.snapshot,
    };
  }

  const rel = requested || DEFAULT_ROOT_COMPOSITION;
  if (!/\.composition\.json$/i.test(rel)) {
    throw compositionError('invalid_path', '作品根合成须为 .composition.json 文件');
  }
  const projectRoot = fs.realpathSync(path.resolve(dir));
  const abs = contentPath(projectRoot, rel, 'write', authorize);
  const docs = createCompositionDocuments(projectRoot, authorize, core);
  let created = false;
  if (fs.existsSync(abs)) {
    docs.graph(rel);
  } else {
    const initial = parseComposition({
      version: 1,
      id: 'comp_root',
      name: (name !== undefined ? String(name).trim() : '') || '成片',
      width: width ?? 1920,
      height: height ?? 1080,
      fps: fps ?? 30,
      duration: duration ?? 10,
      sources: {},
      layers: [],
    });
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    contentPath(projectRoot, rel, 'write', authorize);
    saveCompositionRevision(
      projectRoot,
      rel,
      `root-init-${randomUUID()}`,
      [{ path: rel, expected: null, text: JSON.stringify(initial, null, 2) + '\n' }],
      authorize,
      { storage: core },
    );
    created = true;
  }

  const snapshot = docs.read(rel);
  const nodeId = await ensureCanvasNode(
    dir,
    core,
    rel,
    snapshot.document.name || defaultLayerName(rel),
    actor,
  );
  const space = core.spaceOf(dir);
  space.store.update(
    'settings',
    (settings: Record<string, unknown>) => {
      settings.rootComposition = { path: rel };
    },
    { actor, op: 'composition.root' },
  );
  if (nodeId && core.syncPendingRefs) {
    await core.syncPendingRefs({ dir, rootNodeId: nodeId, actor });
  }
  core.push('changed', {
    dir: space.dir,
    files: [rel, 'settings.json'],
    reason: 'composition-root',
  });
  return { created, bound: true, status: 'ready', path: rel, nodeId, snapshot };
}

function allocateSourceId(doc: Composition, kind: string, rel: string): string {
  const stem =
    path.posix
      .basename(rel)
      .replace(/\.composition\.json$/i, '')
      .replace(/\.[^.]+$/, '')
      .replace(/[^a-zA-Z0-9_.-]+/g, '_')
      .replace(/^[^a-zA-Z0-9]+/, '')
      .slice(0, 32) || 'asset';
  const digest = contentHash(`${kind}:${rel}`).slice(0, 6);
  let candidate = `src_${stem}_${digest}`;
  let i = 2;
  while (Object.hasOwn(doc.sources, candidate) || !validCompositionId(candidate)) {
    candidate = `src_${stem}_${digest}_${i++}`;
  }
  return candidate;
}

function allocateLayerId(doc: Composition, requested?: string): string {
  if (requested !== undefined) {
    if (!validCompositionId(requested))
      throw compositionError('invalid_command', `图层 ID 无效：${requested}`);
    if (findLayer(doc, requested))
      throw compositionError('invalid_command', `图层 ID 已存在：${requested}`);
    return requested;
  }
  let candidate = `l_${randomUUID().replace(/-/g, '').slice(0, 8)}`;
  while (findLayer(doc, candidate)) candidate = `l_${randomUUID().replace(/-/g, '').slice(0, 8)}`;
  return candidate;
}

/** 为单份素材或子合成生成原子插入命令（含复用来源与按需延展合成总时长）。 */
export function buildInsertAssetCommands(input: BuildInsertAssetInput): {
  commands: CompositionCommand[];
  sourceId: string;
  layerId: string;
  kind: 'composition' | 'image' | 'video' | 'audio';
  nextDocument: Composition;
} {
  const { projectRoot, entryPath, doc, authorize, assetPath, probeDuration } = input;
  const assetRel = normalizePosix(assetPath);
  const absAsset = contentPath(projectRoot, assetRel, 'read', authorize);
  const st = fs.lstatSync(absAsset, { throwIfNoEntry: false });
  if (!st || !st.isFile()) throw compositionError('missing_source', `素材文件不存在：${assetRel}`);
  const detected = detectCompositionAssetKind(assetRel);
  if (!detected)
    throw compositionError('invalid_source', `暂不支持直接加入合成的文件类型：${assetRel}`);
  if (detected === 'composition' && pathKey(assetRel) === pathKey(entryPath)) {
    throw compositionError('composition_cycle', `合成不能引用自身：${entryPath}`);
  }

  let kind: 'composition' | 'image' | 'video' | 'audio' = detected === 'voice' ? 'audio' : detected;
  let sourcePath = assetRel;
  let duration = input.duration;
  let resolvedName = input.name;
  let resolvedProps = input.props ? { ...input.props } : undefined;
  if (detected === 'voice') {
    let voiceDoc: ReturnType<typeof validateVoice>;
    try {
      voiceDoc = validateVoice(
        JSON.parse(fs.readFileSync(absAsset, 'utf8').replace(/^\uFEFF/, '')),
      );
    } catch (e: unknown) {
      throw compositionError('invalid_source', `配音文件无效（${assetRel}）：${errorMessage(e)}`);
    }
    if (!voiceDoc.audio?.file) {
      throw compositionError('invalid_source', '请先完成配音合成再加入成片');
    }
    const wavRel = normalizePosix(
      path.posix.join(path.posix.dirname(assetRel), voiceDoc.audio.file),
    );
    const absWav = contentPath(projectRoot, wavRel, 'read', authorize);
    const wavSt = fs.lstatSync(absWav, { throwIfNoEntry: false });
    if (!wavSt || !wavSt.isFile()) {
      throw compositionError('invalid_source', '请先完成配音合成再加入成片');
    }
    sourcePath = wavRel;
    if (duration === undefined) {
      const total = Number(timing(voiceDoc).duration) || Number(voiceDoc.audio.duration);
      duration = Number.isFinite(total) && total > 0 ? round3(total) : undefined;
    }
    if (resolvedName === undefined && voiceDoc.title?.trim()) {
      resolvedName = voiceDoc.title.trim();
    }
    resolvedProps = { ...(resolvedProps || {}), voiceNode: assetRel };
  }

  let sourceId = Object.entries(doc.sources).find(
    ([, s]) => s.kind === kind && pathKey(s.path) === pathKey(sourcePath),
  )?.[0];
  const commands: CompositionCommand[] = [];
  if (!sourceId) {
    sourceId = allocateSourceId(doc, kind, sourcePath);
    const source: CompositionSource = { kind, path: sourcePath };
    commands.push({ op: 'source', id: sourceId, value: source });
  }

  if (kind === 'composition') {
    const assetGraph = createCompositionDocuments(projectRoot, authorize, input.storage).graph(
      sourcePath,
    );
    if (assetGraph.documents.has(pathKey(entryPath))) {
      throw compositionError('composition_cycle', `合成循环引用：${entryPath} → ${sourcePath}`);
    }
    if (duration === undefined) {
      duration = assetGraph.documents.get(pathKey(sourcePath))!.document.duration;
    }
  } else if (duration === undefined) {
    if (kind === 'video' || kind === 'audio') {
      const probed = probeDuration?.(absAsset);
      duration = typeof probed === 'number' && Number.isFinite(probed) && probed > 0 ? probed : 5;
    } else {
      duration = 5;
    }
  }
  if (!Number.isFinite(duration) || duration <= 0) {
    throw compositionError('invalid_command', '图层时长须大于 0');
  }
  const start = input.start ?? 0;
  if (!Number.isFinite(start)) {
    throw compositionError('invalid_command', '图层起点须为有限秒数');
  }

  const layerId = allocateLayerId(doc, input.layerId);
  const layer: CompositionLayer = {
    id: layerId,
    name:
      (resolvedName !== undefined ? String(resolvedName).trim() : '') || defaultLayerName(assetRel),
    time: {
      start,
      duration,
      ...(input.in !== undefined ? { in: input.in } : {}),
      ...(input.rate !== undefined ? { rate: input.rate } : {}),
    },
    ...(input.transform !== undefined ? { transform: input.transform } : {}),
    ...(resolvedProps !== undefined ? { props: resolvedProps } : {}),
    source: sourceId,
  };
  commands.push({
    op: 'insert',
    layer,
    ...(input.parent !== undefined ? { parent: input.parent } : {}),
    ...(input.index !== undefined ? { index: input.index } : {}),
  });

  const endTime = round3(start + duration);
  if (endTime > doc.duration) {
    commands.push({ op: 'settings', patch: { duration: endTime } });
  }

  const nextDocument = applyCompositionCommands(doc, commands);
  return { commands, sourceId, layerId, kind, nextDocument };
}

function hasCanvasPath(
  edges: Array<{ from: string; to: string }>,
  from: string,
  to: string,
): boolean {
  const visited = new Set<string>([from]);
  const queue = [from];
  while (queue.length) {
    const cur = queue.shift()!;
    if (cur === to) return true;
    for (const e of edges) {
      if (e.from === cur && !visited.has(e.to)) {
        visited.add(e.to);
        queue.push(e.to);
      }
    }
  }
  return false;
}

/** 若素材节点和目标合成节点均在画布上且尚未连线，则补一条非成环的 depend/reference 关系边。 */
export async function linkCompositionAssetsOnCanvas({
  dir,
  core,
  compositionPath: entryPath,
  assetPaths,
  actor = 'human',
  guard = true,
}: {
  dir: string;
  core: Pick<CompCoreApi, 'spaceOf' | 'canvasOf' | 'updateCanvas'>;
  compositionPath: string;
  assetPaths: string[];
  actor?: string;
  guard?: boolean;
}) {
  const space = core.spaceOf(dir);
  const { canvas } = core.canvasOf(space.dir);
  const entryKey = pathKey(entryPath);
  const compNode = canvas.nodes.find(
    (n) => typeof n?.asset === 'string' && pathKey(n.asset) === entryKey,
  );
  if (!compNode) return;
  const rawRefs = space.store.read('refs').data.refs;
  const refs = new Set<string>(
    (Array.isArray(rawRefs) ? rawRefs : []).map((r) =>
      String((r as { node?: unknown })?.node || ''),
    ),
  );
  const links: Array<{ from: string; to: string; kind: 'depend' | 'reference' }> = [];
  const edges = [...canvas.edges];
  for (const rel of new Set(assetPaths)) {
    const relKey = pathKey(rel);
    const assetNode = canvas.nodes.find(
      (n) => typeof n?.asset === 'string' && pathKey(n.asset) === relKey,
    );
    if (!assetNode || assetNode.id === compNode.id) continue;
    if (edges.some((e) => e.from === assetNode.id && e.to === compNode.id)) continue;
    if (hasCanvasPath(edges, compNode.id, assetNode.id)) continue;
    const kind = refs.has(assetNode.id) ? 'reference' : 'depend';
    links.push({ from: assetNode.id, to: compNode.id, kind });
    edges.push({ id: 'pending', from: assetNode.id, to: compNode.id, kind });
  }
  if (!links.length) return;
  try {
    await core.updateCanvas(space.dir, { link: links }, { actor, guard });
  } catch (error: unknown) {
    // 若素材节点正被子 Agent 锁住，跳过可选连线更新，不影响合成文档写入本身。
    if (errorStatus(error) === 423) return;
    throw error;
  }
}

/** 将项目普通媒体或子合成直接插入目标合成（省略目标时自动使用或建立作品根合成）。 */
export async function insertAssetIntoComposition(options: InsertCompositionAssetOptions) {
  const {
    dir,
    core,
    authorize,
    targetPath,
    ensureRoot = true,
    expectedHash,
    patchId,
    actor = 'human',
  } = options;
  let entry: string;
  if (targetPath !== undefined && String(targetPath).trim() !== '') {
    entry = String(targetPath).trim();
    if (!/\.composition\.json$/i.test(entry)) {
      throw compositionError('invalid_path', '目标合成须为 .composition.json 文件');
    }
  } else {
    const current = readRootComposition({ dir, core, authorize });
    if (!current.bound) {
      if (!ensureRoot) throw compositionError('unbound_root', '项目尚未绑定作品根合成');
      entry = (await ensureRootComposition({ dir, core, authorize, actor })).path;
    } else if (current.status !== 'ready' || !current.path) {
      throw compositionError('invalid_root', current.diagnostic || '作品根合成不可用');
    } else {
      entry = current.path;
    }
  }

  const projectRoot = fs.realpathSync(path.resolve(dir));
  contentPath(projectRoot, entry, 'write', authorize);
  const docs = createCompositionDocuments(projectRoot, authorize, core);
  const snapshot = docs.read(entry);
  if (expectedHash !== undefined && snapshot.hash !== expectedHash) {
    throw compositionError('revision_conflict', '合成已变化，请重新读取');
  }

  const built = buildInsertAssetCommands({
    projectRoot,
    entryPath: entry,
    doc: snapshot.document,
    authorize,
    storage: core,
    assetPath: options.assetPath,
    layerId: options.layerId,
    name: options.name,
    start: options.start,
    duration: options.duration,
    in: options.in,
    rate: options.rate,
    parent: options.parent,
    index: options.index,
    transform: options.transform,
    props: options.props,
    probeDuration: options.probeDuration,
  });

  const nextText = JSON.stringify(built.nextDocument, null, 2) + '\n';
  const { receipt } = saveCompositionRevision(
    projectRoot,
    entry,
    patchId || `insert-${randomUUID()}`,
    [{ path: entry, expected: snapshot.hash, text: nextText }],
    authorize,
    { storage: core },
  );
  const space = core.spaceOf(projectRoot);
  core.markHandledFiles?.(projectRoot, [options.assetPath]);
  await linkCompositionAssetsOnCanvas({
    dir: projectRoot,
    core,
    compositionPath: entry,
    assetPaths: [
      String(options.assetPath || '')
        .trim()
        .replace(/\\/g, '/')
        .replace(/^\.\//, ''),
    ],
    actor,
  });
  core.push('changed', {
    dir: space.dir,
    files: [entry],
    reason: 'composition-insert',
  });
  return {
    path: entry,
    layerId: built.layerId,
    sourceId: built.sourceId,
    kind: built.kind,
    snapshot: docs.read(entry),
    receipt,
  };
}

function walkCompositionFiles(projectRoot: string): string[] {
  const out: string[] = [];
  const walk = (absDir: string, relPrefix: string) => {
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(absDir, { withFileTypes: true });
    } catch (cause) {
      throw err(409, '无法扫描关联合成目录：' + absDir, { cause });
    }
    for (const ent of entries) {
      if (ent.isSymbolicLink()) continue;
      if (ent.name.startsWith('.') || ent.name === 'node_modules') continue;
      const rel = relPrefix ? `${relPrefix}/${ent.name}` : ent.name;
      if (ent.isDirectory()) {
        if (!ent.name.endsWith('.voice')) walk(path.join(absDir, ent.name), rel);
      } else if (ent.isFile() && /\.composition\.json$/i.test(ent.name)) {
        if (out.length === 500)
          throw err(409, '工作区合成数量超出同步上限，无法保证关联配音一致性');
        out.push(rel);
      }
    }
  };
  walk(projectRoot, '');
  return out;
}

/** 当 *.voice.json 重新合成整段 WAV 时，同步更新引用该配音节点的 *.composition.json 音源路径与时长。 */
export function planVoiceAudioInCompositions(
  dir: string,
  voiceRel: string,
  wavRel: string | null,
  duration?: number,
  authorize: CompositionAccess = () => {},
  storage?: WorkspaceStoragePort,
): VoiceRevisionFile[] {
  if (!dir || !voiceRel || !wavRel || !Number.isFinite(duration) || (duration as number) <= 0)
    return [];
  let projectRoot: string;
  try {
    projectRoot = fs.realpathSync(path.resolve(dir));
  } catch (cause) {
    throw err(409, '无法定位关联合成的工作区：' + dir, { cause });
  }
  const targetVoice = normalizePosix(voiceRel);
  const nextWav = normalizePosix(wavRel);
  const nextDuration = round3(duration as number);
  const voiceKey = pathKey(targetVoice);
  const docs = createCompositionDocuments(projectRoot, authorize, storage);
  const updated: VoiceRevisionFile[] = [];

  for (const compRel of walkCompositionFiles(projectRoot)) {
    let snapshot: CompositionSnapshot;
    try {
      snapshot = docs.read(compRel);
    } catch (error) {
      // A malformed unrelated document has no usable bindings. Access and contention errors propagate.
      if (
        error instanceof SyntaxError ||
        ['invalid_document', 'ENOENT'].includes(errorCode(error) ?? '')
      )
        continue;
      throw error;
    }

    const doc = snapshot.document;
    const matching: CompositionLayer[] = [];
    const nonMatchingSourceIds = new Set<string>();
    const scan = (layers: CompositionLayer[]) => {
      for (const layer of layers) {
        const bound =
          typeof layer.props?.voiceNode === 'string' && pathKey(layer.props.voiceNode) === voiceKey;
        if (bound) matching.push(layer);
        else if (layer.source) nonMatchingSourceIds.add(layer.source);
        if (layer.children?.length) scan(layer.children);
      }
    };
    scan(doc.layers);
    if (!matching.length) continue;

    const commands: CompositionCommand[] = [];
    const updatedSources = new Set<string>();
    const workingDoc = structuredClone(doc);
    let maxEnd = doc.duration;

    for (const layer of matching) {
      let targetSourceId = layer.source;
      if (!targetSourceId || nonMatchingSourceIds.has(targetSourceId)) {
        targetSourceId = allocateSourceId(workingDoc, 'audio', nextWav);
        workingDoc.sources[targetSourceId] = { kind: 'audio', path: nextWav };
        commands.push({
          op: 'source',
          id: targetSourceId,
          value: { kind: 'audio', path: nextWav },
        });
        updatedSources.add(targetSourceId);
      } else {
        const curSource = doc.sources[targetSourceId];
        if (
          !updatedSources.has(targetSourceId) &&
          (!curSource || curSource.kind !== 'audio' || pathKey(curSource.path) !== pathKey(nextWav))
        ) {
          commands.push({
            op: 'source',
            id: targetSourceId,
            value: { kind: 'audio', path: nextWav },
          });
          updatedSources.add(targetSourceId);
        }
      }
      const needSourceUpdate = targetSourceId !== layer.source;
      const needDurUpdate = Math.abs(layer.time.duration - nextDuration) > 0.001;
      if (needSourceUpdate || needDurUpdate) {
        commands.push({
          op: 'update',
          id: layer.id,
          patch: {
            ...(needSourceUpdate ? { source: targetSourceId } : {}),
            ...(needDurUpdate ? { time: { ...layer.time, duration: nextDuration } } : {}),
          },
        });
      }
      maxEnd = Math.max(maxEnd, round3(layer.time.start + nextDuration));
    }

    if (!commands.length) continue;
    if (maxEnd > doc.duration) {
      commands.push({ op: 'settings', patch: { duration: maxEnd } });
    }
    const nextDoc = applyCompositionCommands(doc, commands);
    const nextText = JSON.stringify(nextDoc, null, 2) + '\n';
    authorize(compRel, 'write');
    compileComposition(projectRoot, compRel, authorize, { [compRel]: nextText }, { storage });
    updated.push({ path: compRel, text: nextText, expected: voiceHash(snapshot.text) });
  }
  return updated;
}
