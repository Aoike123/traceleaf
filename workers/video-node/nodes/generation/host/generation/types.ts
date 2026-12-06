import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import type {
  ProviderJobState,
  ProviderRuntime,
  ProviderRuntimeCapability,
  ProviderRuntimeInvocation,
  ProviderRuntimeJobResult,
} from '../../../../src/shared/provider-runtime.ts';

export const SEP = '__';
export const FILE = 'file';
export const PREFIXED = /^([a-z0-9][a-z0-9.-]{0,65})__((?:job|asset|artifact)_[A-Za-z0-9_-]+)$/;
export const RAW_ID = /^(job|asset|artifact)_[A-Za-z0-9_-]+$/;
export const CATALOG_TTL = 30 * 1000;
export const REFRESH_MS = 60 * 1000;
export const DEFAULT_DIR = '生成';
export const MAX_IMPORT = 128 * 2 ** 20;

export const GEN_CATEGORIES: ReadonlyArray<{
  id: string;
  label: string;
  summary: string;
}> = [
  { id: 'image', label: '图像', summary: '文生图，以及基于参考图的生成 / 编辑' },
  { id: 'video', label: '视频', summary: '文生视频、首帧 / 首尾帧生视频、参考生视频' },
  { id: 'audio', label: '音频', summary: '音频与音效生成' },
  { id: 'music', label: '音乐', summary: '音乐生成与编曲' },
];

export function categoryMetaOf(id: string): { id: string; label: string; summary: string } {
  return GEN_CATEGORIES.find((c) => c.id === id) || { id, label: id, summary: `${id} 生成能力` };
}

export const MIME_EXT: Record<string, string> = {
  'image/png': '.png',
  'image/jpeg': '.jpg',
  'image/webp': '.webp',
  'video/mp4': '.mp4',
  'video/quicktime': '.mov',
  'audio/wav': '.wav',
  'audio/x-wav': '.wav',
  'audio/mpeg': '.mp3',
  'audio/mp3': '.mp3',
  'audio/flac': '.flac',
  'application/json': '.json',
  'application/x-ndjson': '.jsonl',
  'text/plain': '.txt',
  'text/markdown': '.md',
  'text/csv': '.csv',
  'text/yaml': '.yaml',
  'application/yaml': '.yaml',
};

export const EXT_MIME: Record<string, string> = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.mp4': 'video/mp4',
  '.mov': 'video/quicktime',
  '.wav': 'audio/wav',
  '.mp3': 'audio/mpeg',
  '.flac': 'audio/flac',
  '.m4a': 'audio/mp4',
  '.json': 'application/json',
  '.jsonl': 'application/x-ndjson',
  '.txt': 'text/plain',
  '.md': 'text/markdown',
  '.csv': 'text/csv',
  '.yaml': 'text/yaml',
  '.yml': 'text/yaml',
};

export const KIND_EXT: Record<string, string> = {
  image: '.png',
  video: '.mp4',
  audio: '.mp3',
  text: '.txt',
  file: '.bin',
};
export const TERMINAL_STATES = new Set<ProviderJobState>(['succeeded', 'failed', 'canceled']);
export const GUIDE_META_FIELDS = [
  'guide',
  'guideName',
  'role',
  'group',
  'mode',
  'contract',
  'legacy',
  'capabilityOwner',
  'schemaHash',
  'outputSchema',
  'discoveryGroup',
  'loading',
];
const INFO_KEYS = new Set(['note', 'ignored', 'warnings', 'failed']);

export type CommitPhase = 'pending' | 'downloaded' | 'node_created' | 'committed';

export type SavedArtifact = {
  phase?: CommitPhase;
  publication?: { path: string; temporary: string; sha256: string };
  requestedPath?: string;
  path?: string;
  sha256?: string;
  node?: string | null;
  edgesLinked?: boolean;
  error?: string;
};

export type ArtifactSource = {
  kind?: string;
  mime?: string;
  ext?: string;
  url?: string;
  remoteId?: string;
};

export interface GenerationJob {
  id: string;
  provider?: string;
  tool: string;
  category?: string;
  model?: string | null;
  request_id?: string | null;
  digest?: string;
  reservationId?: string;
  handle?: string | null;
  prompt?: string | null;
  inputs?: string[];
  saveTo?: string | null;
  request?: ProviderRuntimeInvocation;
  at: number;
  state: ProviderJobState;
  ambiguous?: boolean;
  deliveryPending?: boolean;
  saved?: Record<string, SavedArtifact>;
  artifacts?: Record<string, ArtifactSource>;
  artifactIds?: string[];
  notes?: string[];
  error?: string | null;
}

export interface GenerationAsset {
  id: string;
  kind: string;
  path: string;
  at: number;
}

export interface GenerationData {
  jobs?: GenerationJob[];
  assets?: GenerationAsset[];
}

export interface ToolResult {
  ok: boolean;
  text: string;
  [key: string]: unknown;
}
export type ToolExecContext = { agent?: unknown; signal?: AbortSignal };

export interface GenerationSpace {
  dir: string;
  store: {
    read(name: 'gen'): { data: GenerationData };
    update(
      name: 'gen',
      update: (data: GenerationData) => unknown,
      options?: Record<string, unknown>,
    ): unknown;
  };
}

export interface CanvasDocument {
  nodes: Array<{ id: string; asset?: string; role?: string; [key: string]: unknown }>;
  edges?: Array<{ from: string; to: string; kind?: string; [key: string]: unknown }>;
}

export interface GenerationProductInput {
  id: string;
  pack: string;
  kind: string;
  file: string;
  name: string;
  productFileHash: string;
  nodeId: string;
  jobId: string;
  sourceAsset?: string;
  sourceNodeId?: string;
  specKey: string;
  specLabel: string;
  width?: number;
  height?: number;
  duration?: number;
}

export interface GenerationCore {
  lookupStateDir?(dir: string): string | null;
  resolveStateDir?(dir: string): string;
  spaceOf(dir?: string): GenerationSpace;
  canvasOf(dir: string): { canvas: CanvasDocument };
  updateCanvas(
    dir: string,
    patch: Record<string, unknown>,
    options?: Record<string, unknown>,
  ): Promise<{ created?: string[] }>;
  recordProduct?(dir: string, product: GenerationProductInput): unknown;
}

export interface GenerationContext {
  tools?: {
    register(
      definition: Record<string, unknown>,
      options?: { when?: (context: { agent?: unknown }) => boolean },
    ): () => void;
  };
}

export interface GenerationDispatcher {
  recordOf?(agent: unknown): { scope: { items: Array<{ asset: string }> } } | null | undefined;
}

export interface GenerationDependencies {
  ctx?: GenerationContext;
  core: GenerationCore;
  providers: ProviderRuntime;
  dispatcher?: GenerationDispatcher;
  output?: unknown;
  sessionCwd?: (exec: { agent?: unknown } | undefined) => Promise<string>;
  isSubagent?: ((agent: unknown) => boolean) | null;
  log?: (message: string) => void;
}

export type ProviderCapabilitiesView = Awaited<ReturnType<ProviderRuntime['capabilities']>>;
export type DiscoveredCapability = ProviderRuntimeCapability & { providerIds: string[] };
export interface DiscoveredDefs {
  canonical: Map<string, DiscoveredCapability>;
  extras: Map<string, DiscoveredCapability>;
}

export type StaticToolDefinition = {
  name: string;
  role?: string;
  group?: string;
  guide?: string;
  description: string;
  parameters: Record<string, unknown>;
  execute: (args: Record<string, unknown>, exec: ToolExecContext) => Promise<ToolResult>;
};

export const err = (status: number, message: string, extra: Record<string, unknown> = {}) =>
  Object.assign(new Error(message), { status }, extra);

export const stripGuideMeta = (def: Record<string, unknown>) => {
  const out = { ...def };
  for (const k of GUIDE_META_FIELDS) delete out[k];
  return out;
};

export const errorMessage = (e: unknown): string => (e instanceof Error ? e.message : String(e));

export function sniffTextExt(buf: unknown): string {
  let s: string;
  if (Buffer.isBuffer(buf)) s = buf.toString('utf8');
  else if (ArrayBuffer.isView(buf))
    s = Buffer.from(buf.buffer, buf.byteOffset, buf.byteLength).toString('utf8');
  else s = String(buf ?? '');
  if (s.length > 16 * 2 ** 20) return '';
  try {
    JSON.parse(s.replace(/^\uFEFF/, ''));
    return '.json';
  } catch {
    return '';
  }
}

export const hex = (n = 12) => crypto.randomBytes(n).toString('hex');
export const text = (v: unknown) => (typeof v === 'string' ? v : JSON.stringify(v));

export const split = (id: unknown) => {
  // Task and artifact IDs recorded in the ledger carry the driver's opaque ID.
  // The stricter PREFIXED pattern is reserved for recognizing asset references in user inputs.
  const m = typeof id === 'string' && /^([a-z0-9][a-z0-9.-]{0,65})__(.+)$/u.exec(id);
  if (!m) throw err(400, `id 要带服务商前缀：${id}`);
  return { pid: m[1], raw: m[2] };
};

export function prefixDeep(pid: string, v: unknown): unknown {
  if (Array.isArray(v)) return v.map((x) => prefixDeep(pid, x));
  if (v && typeof v === 'object')
    return Object.fromEntries(
      Object.entries(v as Record<string, unknown>).map(([k, x]) => [k, prefixDeep(pid, x)]),
    );
  return typeof v === 'string' && RAW_ID.test(v) ? `${pid}${SEP}${v}` : v;
}

export function infoText(pid: string, info: Record<string, unknown> | undefined): string {
  if (!info || typeof info !== 'object') return '';
  const pick = Object.fromEntries(Object.entries(info).filter(([k]) => INFO_KEYS.has(k)));
  if (!Object.keys(pick).length) return '';
  return `\n${text(prefixDeep(pid, pick))}`;
}

export function resultNotes(r: ProviderRuntimeJobResult): string[] {
  const out: string[] = [];
  if (r.degraded?.ignoredModel)
    out.push(`模型由项目设置选定，指定的「${r.degraded.ignoredModel}」已忽略`);
  if (r.degraded?.ignoredParameters?.length)
    out.push(`「${r.providerLabel}」不支持 ${r.degraded.ignoredParameters.join('、')}，已忽略`);
  if (r.degraded?.notes?.length) out.push(...r.degraded.notes);
  if (Array.isArray(r.warnings) && r.warnings.length) {
    for (const w of r.warnings) {
      if (!w) continue;
      out.push(
        w.detail ||
          `${w.code}:${w.field}${w.applied !== undefined ? ` -> ${String(w.applied)}` : ''}`,
      );
    }
  }
  const info = r.info;
  if (info && typeof info === 'object') {
    for (const k of ['note', 'ignored', 'warnings']) {
      const v = info[k];
      if (typeof v === 'string' && v) out.push(v);
      else if (Array.isArray(v) && v.length) out.push(v.map(String).join('、'));
    }
    if (Array.isArray(info.failed) && info.failed.length)
      out.push(`有 ${info.failed.length} 张没有生成出来`);
  }
  return [...new Set(out.filter(Boolean))];
}

export const notesText = (notes?: string[]) => (notes?.length ? `\n说明：${notes.join('；')}` : '');

export function pinsOf(v: unknown, acc = new Set<string>()): Set<string> {
  if (Array.isArray(v)) v.forEach((x) => pinsOf(x, acc));
  else if (v && typeof v === 'object')
    Object.values(v as Record<string, unknown>).forEach((x) => pinsOf(x, acc));
  else if (typeof v === 'string') {
    const m = PREFIXED.exec(v);
    if (m && m[1] !== FILE) acc.add(m[1]);
  }
  return acc;
}

export const savedText = (job: Pick<GenerationJob, 'saved'>) => {
  const s = Object.entries(job.saved || {});
  return s.length
    ? `\n已存进工作区：${s.map(([id, x]) => (x.error ? `${id} ${x.error}` : `${x.path || ''}${x.node ? `（节点 ${x.node}，作品 ${id}）` : `（作品 ${id}）`}`)).join('；')}`
    : '';
};

export function safeRel(
  dir: string,
  rel: string,
  lookupStateDir: (dir: string) => string | null = () => null,
) {
  // Validate project/machine isolation even on job recovery, which has no active tool execution.
  lookupStateDir(dir);
  const r = String(rel || '').replace(/^\/+/, '');
  const abs = path.resolve(dir, r);
  if (abs !== dir && !abs.startsWith(dir + path.sep)) throw err(400, `路径越出了工作区：${rel}`);
  let parent = dir;
  for (const segment of path.relative(dir, abs).split(path.sep)) {
    const low = segment.toLowerCase();
    if (low === '.vw' || low === '.meridian') throw err(400, '目标是受保护的工作台目录');
    parent = path.join(parent, segment);
    const stat = fs.lstatSync(parent, { throwIfNoEntry: false });
    if (stat?.isSymbolicLink() || (stat?.isFile() && stat.nlink !== 1)) {
      throw err(403, '素材路径不能通过链接访问');
    }
  }
  return abs;
}

export const uniquePath = (abs: string) => {
  if (!fs.existsSync(abs)) return abs;
  const { dir, name, ext } = path.parse(abs);
  for (let i = 2; ; i++) {
    const c = path.join(dir, `${name}-${i}${ext}`);
    if (!fs.existsSync(c)) return c;
  }
};

export const badArgs = (args: unknown) =>
  args !== undefined && (args === null || typeof args !== 'object' || Array.isArray(args))
    ? {
        ok: false,
        text: `工具参数不是合法的 JSON 对象，没有执行。请修正后重新调用。参数开头：${String(typeof args === 'string' ? args : JSON.stringify(args)).slice(0, 160)}`,
      }
    : null;

export const guard = async (fn: () => Promise<ToolResult> | ToolResult): Promise<ToolResult> => {
  try {
    return await fn();
  } catch (e: unknown) {
    return { ok: false, text: errorMessage(e) };
  }
};
