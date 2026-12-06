import { workspaceStorage, type WorkspaceStoragePort } from '../storage/workspace.ts';
import { createCompositionTransactions } from '../storage/transactions.ts';
import { checkedPath } from '../storage/files.ts';
import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { collectAudioSpans, type AudioSpan } from '../../shared/audio.ts';
import type { NativeCompositionBundle } from '../../shared/bundle.ts';
import {
  candidateResolutionEpoch,
  compileComposition,
  importCandidatesUnchanged,
} from '../compile/compiler.ts';
import { contentHash, type CompositionAccess } from '../storage/files.ts';
import { chromeExecutable, chromiumOptions, openCompositionRenderer } from './render.ts';
import {
  computeSegmentCacheKey,
  createDiskRenderCache,
  type CompositionRenderCache,
  type RendererFingerprint,
} from './render-cache.ts';
import { readRootComposition } from '../storage/root.ts';
import {
  errorMessage,
  errorStatus,
  type CompSpace,
  type CompStore,
  type ExportCurrentHashes,
  type ExportGateCheckResult,
  type ExportProductSyncChanges,
  type ProductRecord,
} from '../types.ts';

type ErrorFactory = (
  status: number,
  message: string,
  extra?: Record<string, unknown>,
) => Error & { status: number; [key: string]: unknown };
const err: ErrorFactory = (status, message, extra = {}) =>
  Object.assign(new Error(message), { status, ...extra }) as Error & {
    status: number;
    [key: string]: unknown;
  };
const uid = (prefix: string) => `${prefix}_${crypto.randomBytes(4).toString('hex')}`;

interface ExportCancelSignal {
  aborted: boolean;
  signal: AbortSignal;
}

function makeCancelSignal(): { cancelSignal: ExportCancelSignal; cancel: () => void } {
  const controller = new AbortController();
  const cancelSignal: ExportCancelSignal = {
    get aborted() {
      return controller.signal.aborted;
    },
    signal: controller.signal,
  };
  return { cancelSignal, cancel: () => controller.abort() };
}

async function callFf(opts: {
  bin: 'ffmpeg' | 'ffprobe';
  binariesDirectory?: string | null;
  cancelSignal: ExportCancelSignal;
  indent?: boolean;
  logLevel?: string;
  args: string[];
}): Promise<{ stdout: string; stderr: string }> {
  opts.cancelSignal.signal.throwIfAborted();
  return new Promise((resolve, reject) => {
    const child = spawn(opts.bin, opts.args, {
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const out: Buffer[] = [];
    const errChunks: Buffer[] = [];
    const onAbort = () => {
      try {
        child.kill();
      } catch {
        /* ignore */
      }
    };
    opts.cancelSignal.signal.addEventListener('abort', onAbort, { once: true });
    child.stdout.on('data', (c: Buffer) => out.push(c));
    child.stderr.on('data', (c: Buffer) => errChunks.push(c));
    child.on('error', (e) => {
      opts.cancelSignal.signal.removeEventListener('abort', onAbort);
      reject(e);
    });
    child.on('close', (code) => {
      opts.cancelSignal.signal.removeEventListener('abort', onAbort);
      const stdout = Buffer.concat(out).toString('utf8');
      const stderr = Buffer.concat(errChunks).toString('utf8');
      if (opts.cancelSignal.aborted) {
        reject(new Error('导出已取消'));
      } else if (code !== 0) {
        reject(new Error(`${opts.bin} exited with code ${code}: ${stderr.trim() || stdout.trim()}`));
      } else {
        resolve({ stdout, stderr });
      }
    });
  });
}

function rendererFingerprint(): RendererFingerprint {
  return {
    remotion: '?',
    renderer: '?',
    cacheKeyVersion: 1,
    chrome: chromeExecutable() || '(auto)',
    gl: chromiumOptions().gl,
    cpus: Math.max(
      1,
      typeof os.availableParallelism === 'function' ? os.availableParallelism() : os.cpus().length,
    ),
  };
}

export type ExportStatus = 'running' | 'done' | 'failed' | 'canceled';

export interface CompositionExportOptions {
  path?: string;
  res?: string;
  name?: string;
  width?: number | string;
  height?: number | string;
  fps?: number | string;
  registerOnCanvas?: boolean;
  actor?: string;
}

export interface ExportProgress {
  percent: number;
  seconds: number;
  total: number;
  frame: number;
  speed: string | null;
  stage?: string;
}

export interface PublicExportJob {
  id: string;
  dir: string;
  status: ExportStatus;
  startedAt: number;
  finishedAt: number | null;
  width: number;
  height: number;
  fps: number;
  name: string;
  composition: string;
  compositionName?: string;
  customName?: boolean;
  file: string | null;
  size: number | null;
  error: string | null;
  progress: ExportProgress;
}

interface InternalExportJob extends PublicExportJob {
  canceled: boolean;
  cancelFns: Array<() => void>;
  onCancel?: () => void;
}

const RES: Record<string, [number, number]> = {
  '1080p': [1920, 1080],
  '720p': [1280, 720],
  '4k': [3840, 2160],
  square: [1080, 1080],
};
const OUT_DIR = '成片';
const MAX_ERROR = 4000;

const round3 = (v: number) => Math.round(v * 1000) / 1000;
const evenDim = (v: number) => Math.max(2, Math.round(v / 2) * 2);
const pad2 = (n: number) => String(n).padStart(2, '0');
const stamp = () => {
  const d = new Date();
  return `${d.getFullYear()}${pad2(d.getMonth() + 1)}${pad2(d.getDate())}-${pad2(d.getHours())}${pad2(d.getMinutes())}${pad2(d.getSeconds())}`;
};
const safeName = (s: unknown) =>
  String(s || '')
    .replace(/[\\/:*?"<>|\u0000-\u001f]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 80);

const dirKey = (dir: string) => {
  const resolved = path.resolve(String(dir || ''));
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
};
const sameDir = (a: string, b: string) => {
  if (!a || !b) return false;
  try {
    return dirKey(a) === dirKey(b);
  } catch {
    return false;
  }
};

function sanitizeJobError(raw: unknown): string {
  const text = raw instanceof Error ? raw.message : String(raw || '');
  const lines = text
    .replace(/\r\n/g, '\n')
    .split('\n')
    .map((l) => l.trimEnd())
    .filter((l) => l.trim() && !/^\s+at\s+/.test(l))
    .map((l) => l.replace(/^(?:\s*(?:[A-Za-z]*Error|错误)\s*[:：]\s*)+/i, '').trim())
    .filter(Boolean);
  const joined = lines.join('\n').trim() || '导出失败';
  return joined.length > MAX_ERROR ? `${joined.slice(0, MAX_ERROR - 1)}…` : joined;
}

function publicJob(j: InternalExportJob): PublicExportJob {
  return {
    id: j.id,
    dir: j.dir,
    status: j.status,
    startedAt: j.startedAt,
    finishedAt: j.finishedAt,
    width: j.width,
    height: j.height,
    fps: j.fps,
    name: j.name,
    composition: j.composition,
    ...(j.compositionName ? { compositionName: j.compositionName } : {}),
    ...(j.customName !== undefined ? { customName: j.customName } : {}),
    file: j.file || null,
    size: j.size || null,
    error: j.error || null,
    progress: { ...j.progress },
  };
}

function atempoFilters(rate: number): string[] {
  let r = Math.abs(rate);
  if (!Number.isFinite(r) || r <= 0 || Math.abs(r - 1) <= 1e-3) return [];
  const out: string[] = [];
  while (r > 2.0) {
    out.push('atempo=2.0');
    r /= 2.0;
  }
  while (r < 0.5) {
    out.push('atempo=0.5');
    r /= 0.5;
  }
  if (Math.abs(r - 1) > 1e-3) out.push(`atempo=${r.toFixed(6)}`);
  return out;
}

interface ProbedAudioInfo {
  hasAudio: boolean;
  duration: number;
}

async function probeMediaFile(
  absPath: string,
  cancelSignal: ExportCancelSignal,
): Promise<ProbedAudioInfo> {
  const res = await callFf({
    bin: 'ffprobe',
    binariesDirectory: null,
    cancelSignal,
    indent: false,
    logLevel: 'error',
    args: [
      '-v',
      'error',
      '-show_entries',
      'stream=codec_type:format=duration',
      '-of',
      'json',
      absPath,
    ],
  });
  const parsed = JSON.parse(String(res.stdout || '{}')) as {
    streams?: Array<{ codec_type?: string }>;
    format?: { duration?: unknown };
  };
  const streams = Array.isArray(parsed?.streams) ? parsed.streams : [];
  const hasAudio = streams.some((s) => s?.codec_type === 'audio');
  const duration = Number(parsed?.format?.duration) || 0;
  return { hasAudio, duration };
}

interface PreparedAudioSpan {
  absPath: string;
  trimStart: number;
  trimEnd: number;
  delayMs: number;
  rate: number;
  volume: number;
  fadeIn: number;
  fadeOut: number;
  outputDuration: number;
}

const normalizeEntryKey = (rel: string) => {
  const norm = String(rel || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/)+/, '');
  return process.platform === 'win32' ? norm.toLowerCase() : norm;
};

const computeBundleStaticHash = (b: NativeCompositionBundle) =>
  contentHash(
    JSON.stringify({ root: b.root, documents: b.documents, modules: b.modules, assets: b.assets }),
  );

interface HashFileStat {
  abs: string;
  ino: bigint;
  mtimeNs: bigint;
  ctimeNs: bigint;
  size: bigint;
}

const readHashFileStat = (abs: string): HashFileStat | null => {
  const st = fs.lstatSync(abs, { bigint: true, throwIfNoEntry: false });
  if (!st || !st.isFile() || st.isSymbolicLink() || st.nlink !== 1n) return null;
  return { abs, ino: st.ino, mtimeNs: st.mtimeNs, ctimeNs: st.ctimeNs, size: st.size };
};

type ExportSyncResult = Partial<ExportProductSyncChanges> & {
  sourceNodeId?: string;
  productNodeId?: string;
  supersedesExportId?: string;
};

const MAX_EXPORT_FRAMES = 36_000;
const MAX_STAGED_PNG_BYTES = 8 * 1024 ** 3;

function cleanDeadExports(stateDir: string, projectDir: string) {
  const root = checkedPath(stateDir, 'export-tmp');
  if (!fs.existsSync(root)) return;
  const dirs = fs.readdirSync(root, { withFileTypes: true });
  for (const dir of dirs) {
    const match = /^(ex_[0-9a-f]{8})-([1-9]\d*)$/.exec(dir.name);
    if (!match || !dir.isDirectory()) continue;
    try {
      process.kill(Number(match[2]), 0);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ESRCH') {
        const target = checkedPath(stateDir, 'export-tmp/' + dir.name);
        const out = path.join(projectDir, OUT_DIR);
        try {
          if (
            fs.lstatSync(projectDir, { throwIfNoEntry: false })?.isDirectory() &&
            fs.lstatSync(out, { throwIfNoEntry: false })?.isDirectory()
          ) {
            const temp = path.join(out, '.' + match[1] + '.tmp');
            const stat = fs.lstatSync(temp, { throwIfNoEntry: false });
            if (
              stat?.isFile() &&
              stat.nlink === 1 &&
              !dirs.some((other) => other !== dir && other.name.startsWith(match[1] + '-'))
            )
              fs.rmSync(temp, { force: true });
          }
        } catch {
          continue; // Keep the dead job directory so cleanup can retry a busy output file.
        }
        fs.rmSync(target, { recursive: true, force: true });
      }
    }
  }
}

export function createCompositionExporter({
  storage,
  spaceOf,
  authorize = () => () => {},
  push = () => {},
  log = () => {},
  renderCacheFor = (dir: string) => createDiskRenderCache(dir, storage),
  openRenderer = openCompositionRenderer,
  listWorkspaceDirs = () => [],
  recordProduct: recordProductPort,
  removeProductRecord: removeProductPort,
  onExported,
  onExportRollback,
  checkExportGate,
}: {
  storage?: WorkspaceStoragePort;
  spaceOf: (dir: string) => CompSpace;
  authorize?: (dir: string) => CompositionAccess;
  push?: (event: string, data: unknown) => void;
  log?: (message: string) => void;
  renderCacheFor?: (dir: string) => CompositionRenderCache;
  openRenderer?: (
    bundle: NativeCompositionBundle,
    opts?: { timeoutMs?: number; width?: number; height?: number },
  ) => Promise<{
    frame: (
      frame: number,
      captureOpts?: { format?: 'png' | 'jpeg'; quality?: number },
    ) => Promise<Buffer>;
    close: () => Promise<void>;
  }>;
  listWorkspaceDirs?: () => string[];
  recordProduct?: (
    store: CompStore,
    dir: string,
    input: Record<string, unknown>,
  ) => { record: ProductRecord };
  removeProductRecord?: (store: CompStore, id: string) => void;
  onExported?: (input: {
    dir: string;
    exportRecord: ProductRecord;
    compositionPath: string;
    compositionName?: string;
    actor?: string;
    changes: ExportProductSyncChanges;
  }) => Promise<ExportSyncResult | void> | ExportSyncResult | void;
  onExportRollback?: (dir: string, changes: ExportProductSyncChanges) => Promise<void> | void;
  checkExportGate?: (dir: string) => ExportGateCheckResult;
}) {
  const locator = workspaceStorage(storage);
  try {
    for (const dir of listWorkspaceDirs()) {
      const stateDir = locator.lookupStateDir(dir);
      if (stateDir) cleanDeadExports(stateDir, dir);
    }
  } catch (error) {
    log('导出临时目录清理失败：' + errorMessage(error));
  }
  const jobs = new Map<string, InternalExportJob>();
  const runningDir = new Map<string, string>();
  type HashCacheEntry = {
    docHash: string;
    codeHash: string;
    stats: HashFileStat[];
    missingCandidates: Set<string>;
    resolutionEpoch: string;
  };
  const hashCache = new Map<string, HashCacheEntry>();

  function sourceHashes(dirArg: string, entryPath: string): ExportCurrentHashes | null {
    const cleanRel = String(entryPath || '')
      .trim()
      .replace(/\\/g, '/')
      .replace(/^(\.\/)+/, '');
    if (!cleanRel || !/\.composition\.json$/i.test(cleanRel)) return null;
    const dir = spaceOf(dirArg).dir;
    const cacheKey = `${dirKey(dir)}::${normalizeEntryKey(cleanRel)}`;
    const access = authorize(dir);
    try {
      const entry = createCompositionTransactions(dir, access, { storage }).consistent(() => {
        const abs = path.resolve(dir, cleanRel);
        if (!abs.startsWith(path.resolve(dir) + path.sep) || !fs.existsSync(abs)) return null;
        const cached = hashCache.get(cacheKey);
        if (
          cached &&
          (!cached.resolutionEpoch ||
            cached.resolutionEpoch === candidateResolutionEpoch(dir, storage)) &&
          importCandidatesUnchanged(cached.missingCandidates) &&
          cached.stats.every((prev) => {
            const cur = readHashFileStat(prev.abs);
            return (
              cur &&
              cur.ino === prev.ino &&
              cur.mtimeNs === prev.mtimeNs &&
              cur.ctimeNs === prev.ctimeNs &&
              cur.size === prev.size
            );
          })
        )
          return cached;
        const missingCandidates = new Set<string>();
        const resolution = { epoch: '' };
        const bundle = compileComposition(
          dir,
          cleanRel,
          access,
          {},
          { storage, missingCandidates, resolution },
        );
        const stats = Object.keys(bundle.hashes).map((rel) => {
          const st = readHashFileStat(path.resolve(dir, rel));
          if (!st) throw Error('导出依赖已变化：' + rel);
          return st;
        });
        return {
          docHash: bundle.hashes[bundle.root],
          codeHash: computeBundleStaticHash(bundle),
          stats,
          missingCandidates,
          resolutionEpoch: resolution.epoch,
        };
      });
      if (!entry) return { sourceExists: false };
      hashCache.set(cacheKey, entry);
      if (hashCache.size > 64) hashCache.delete(hashCache.keys().next().value!);
      return { docHash: entry.docHash, codeHash: entry.codeHash, sourceExists: true };
    } catch {
      return null;
    }
  }

  const closeRendererBounded = async (
    r: { close: () => Promise<void> } | null,
    timeoutMs = 3500,
  ) => {
    if (!r) return;
    let t: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([
        Promise.resolve()
          .then(() => r.close())
          .catch(() => {}),
        new Promise<void>((resolve) => {
          t = setTimeout(resolve, timeoutMs);
          t.unref?.();
        }),
      ]);
    } finally {
      if (t) clearTimeout(t);
    }
  };

  function state(dir: string) {
    const id = runningDir.get(dirKey(dir));
    const running = id ? jobs.get(id) : undefined;
    return {
      running: running ? publicJob(running) : null,
      jobs: [...jobs.values()]
        .filter((j) => sameDir(j.dir, dir))
        .slice(-10)
        .reverse()
        .map(publicJob),
    };
  }

  function get(dir: string, id: string) {
    const j = jobs.get(id);
    if (!j || !sameDir(j.dir, dir)) throw err(404, `没有这个导出任务：${id}`);
    return publicJob(j);
  }

  function list(dirArg: string) {
    const space = spaceOf(dirArg);
    const rows = (space.store.read('products').data.products || []) as ProductRecord[];
    return rows
      .filter((x) => x && x.pack === 'composition' && x.file)
      .map((x) => ({
        ...x,
        composition: x.sourceAsset,
        at: x.createdAt,
        exists: fs.existsSync(path.join(space.dir, String(x.file))),
      }));
  }

  function resolveTargetPath(dir: string, requestedPath?: string): string {
    const access = authorize(dir);
    if (requestedPath !== undefined && String(requestedPath).trim() !== '') {
      const rel = String(requestedPath).trim().replace(/\\/g, '/').replace(/^\.\//, '');
      if (!/\.composition\.json$/i.test(rel)) {
        throw err(400, '导出的合成文件必须是 .composition.json');
      }
      return rel;
    }
    const root = readRootComposition({ dir, core: storage, authorize: access });
    if (!root.bound) {
      throw err(409, '项目尚未绑定主成片：请先创建主成片后再导出');
    }
    if (root.status !== 'ready' || !root.path) {
      throw err(409, root.diagnostic || '主成片不可用，请检查成片配置');
    }
    return root.path;
  }

  async function start(dirArg: string, opts: CompositionExportOptions = {}) {
    const space = spaceOf(dirArg);
    const dir = space.dir;
    const dk = dirKey(dir);
    const rid = runningDir.get(dk);
    if (rid) throw err(409, '这个工作区已经有一个导出在跑', { id: rid });

    const gate = checkExportGate?.(dir);
    if (gate && !gate.ok) {
      throw err(409, gate.message, { code: gate.code, staleNodeIds: gate.staleNodeIds });
    }

    const entryPath = resolveTargetPath(dir, opts.path);
    const access = authorize(dir);
    let bundle: NativeCompositionBundle;
    try {
      bundle = createCompositionTransactions(dir, access, { storage }).consistent(() =>
        compileComposition(dir, entryPath, access, {}, { storage }),
      );
    } catch (e: unknown) {
      throw err(errorStatus(e) || 400, errorMessage(e));
    }
    const doc = bundle.documents[bundle.root];
    if (!doc || !(doc.duration > 0)) throw err(400, '合成时长无效');
    if (!Array.isArray(doc.layers) || doc.layers.length === 0) {
      throw err(400, '合成里还没有图层：请先加入画面或声音再导出成片。');
    }
    const sourceDocHash = bundle.hashes[bundle.root] || '';
    const sourceCodeHash = computeBundleStaticHash(bundle);
    const sourceFileHashes = { ...bundle.hashes };
    const registerOnCanvas = opts.registerOnCanvas !== false;
    const exportActor = opts.actor || 'human';

    const resPreset = opts.res ? RES[String(opts.res)] : undefined;
    const rawW = resPreset
      ? resPreset[0]
      : opts.width !== undefined
        ? Number(opts.width)
        : doc.width;
    const rawH = resPreset
      ? resPreset[1]
      : opts.height !== undefined
        ? Number(opts.height)
        : doc.height;
    const width = evenDim(rawW || 1920);
    const height = evenDim(rawH || 1080);
    if (!(width >= 160 && width <= 4096 && height >= 160 && height <= 4096)) {
      throw err(400, '分辨率要在 160–4096 之间');
    }
    const fps =
      opts.fps !== undefined && String(opts.fps).trim() !== '' ? Number(opts.fps) : doc.fps;
    if (!Number.isFinite(fps) || fps <= 0 || fps > 240) {
      throw err(400, '帧率须在 1–240 之间');
    }

    const totalFrames = Math.max(1, Math.ceil(doc.duration * fps));
    if (!Number.isSafeInteger(totalFrames) || totalFrames > MAX_EXPORT_FRAMES)
      throw err(413, '导出超过 ' + MAX_EXPORT_FRAMES + ' 帧上限');

    const hasCustomName = Boolean(safeName(opts.name));
    const base = safeName(opts.name) || `${safeName(path.basename(dir)) || '成片'}_${stamp()}`;
    const stem = base.replace(/\.mp4$/i, '') || '成片';
    const outDir = path.join(dir, OUT_DIR);
    fs.mkdirSync(outDir, { recursive: true });
    let outAbs = path.join(outDir, `${stem}.mp4`);
    for (let n = 2; fs.existsSync(outAbs) && n < 1000; n++)
      outAbs = path.join(outDir, `${stem}-${n}.mp4`);
    const rel = path.relative(dir, outAbs).split(path.sep).join('/');

    const job: InternalExportJob = {
      id: uid('ex'),
      dir,
      status: 'running',
      startedAt: Date.now(),
      finishedAt: null,
      width,
      height,
      fps,
      name: path.basename(outAbs),
      composition: entryPath,
      compositionName: (doc.name || '').trim() || undefined,
      customName: hasCustomName,
      file: null,
      size: null,
      error: null,
      progress: {
        percent: 0,
        seconds: 0,
        total: round3(doc.duration),
        frame: 0,
        speed: null,
        stage: 'preparing',
      },
      canceled: false,
      cancelFns: [],
    };
    jobs.set(job.id, job);
    runningDir.set(dk, job.id);

    const emit = () => push('export', publicJob(job));
    const checkCanceled = () => {
      if (job.canceled || job.status !== 'running') throw new Error('导出已取消');
    };

    const finish = (status: ExportStatus, message?: unknown) => {
      if (job.status !== 'running') return;
      job.status = status;
      job.finishedAt = Date.now();
      if (status === 'done') job.progress.percent = 100;
      delete job.progress.stage;
      if (status === 'failed') job.error = sanitizeJobError(message);
      if (runningDir.get(dirKey(job.dir)) === job.id) {
        runningDir.delete(dirKey(job.dir));
      }
      log(
        `导出 ${job.id} ${job.status}${job.file ? `：${job.file}` : ''}${job.error ? `（${job.error.split('\n')[0]}）` : ''}`,
      );
      emit();
      if (jobs.size > 40) {
        for (const [id, old] of jobs) {
          if (old.status !== 'running') {
            jobs.delete(id);
            if (jobs.size <= 40) break;
          }
        }
      }
    };
    const completeDone = async (staged: string) => {
      if (job.canceled || job.status !== 'running') return;
      try {
        const st = fs.statSync(staged);
        const finishedAt = Date.now();
        const recId = job.id;
        const changes: ExportProductSyncChanges = { createdEdgeIds: [] };
        let publishedFile: { dev: number; ino: number } | null = null;
        let inserted = false;
        const store = space.store;
        const fallbackRecordProduct = (
          targetStore: Pick<CompStore, 'update'>,
          _dir: string,
          input: Record<string, unknown>,
        ): { record: ProductRecord } => {
          const pub = fs.lstatSync(outAbs);
          const rec: ProductRecord = {
            id: String(input.id || recId),
            pack: String(input.pack || 'composition'),
            kind: String(input.kind || 'video'),
            file: String(input.file || rel),
            name: String(input.name || job.name),
            productFileHash: contentHash(fs.readFileSync(outAbs)),
            productFileSize: st.size,
            productMtimeMs: pub.mtimeMs,
            specKey: String(input.specKey || ''),
            at: Number(input.createdAt || finishedAt),
            ...input,
          };
          targetStore.update(
            'products',
            (data) => {
              const list = (data.products ||= []) as ProductRecord[];
              list.push(rec);
            },
            { actor: 'human', op: 'export' },
          );
          return { record: rec };
        };
        try {
          checkCanceled();
          try {
            fs.linkSync(staged, outAbs);
            fs.rmSync(staged, { force: true });
          } catch (err) {
            const code = (err as NodeJS.ErrnoException).code;
            if (code === 'EEXIST') throw new Error('成片目标已被占用');
            if (code !== 'EXDEV') throw err;
            try {
              fs.copyFileSync(staged, outAbs, fs.constants.COPYFILE_EXCL);
            } catch (copyErr) {
              if ((copyErr as NodeJS.ErrnoException).code === 'EEXIST')
                throw new Error('成片目标已被占用');
              throw copyErr;
            }
            fs.rmSync(staged, { force: true });
          }
          const pubStat = fs.lstatSync(outAbs);
          publishedFile = { dev: pubStat.dev, ino: pubStat.ino };
          // 发布期间的取消必须等回滚完成后才能释放工作区和报告终态。
          job.onCancel = undefined;
          const recordFn = recordProductPort ?? fallbackRecordProduct;
          const { record: rec } = recordFn(
            {
              read: (name) => store.read(name),
              // store.update 可能在提交后抛错，在锁内标记本次新增的产物。
              update: (name, insert, opts) =>
                store.update(
                  name,
                  (data) => {
                    const exists = ((data.products as ProductRecord[] | undefined) || []).some(
                      (row) => row.id === recId,
                    );
                    if (exists) throw new Error('导出编号已被占用');
                    const result = insert(data);
                    inserted = true;
                    return result;
                  },
                  opts,
                ),
            },
            dir,
            {
              id: recId,
              pack: 'composition',
              kind: 'video',
              file: rel,
              name: job.name,
              sourceAsset: entryPath,
              sourceDocHash,
              sourceCodeHash,
              sourceFileHashes,
              specKey: `${job.width}x${job.height}@${job.fps}fps`,
              specLabel: `${job.width}x${job.height} ${job.fps}fps`,
              exportId: job.id,
              registerOnCanvas,
              width: job.width,
              height: job.height,
              fps: job.fps,
              duration: round3(doc.duration),
              size: st.size,
              createdAt: finishedAt,
            },
          );
          checkCanceled();
          if (registerOnCanvas && onExported) {
            const synced = await onExported({
              dir,
              exportRecord: rec,
              compositionPath: entryPath,
              compositionName: job.compositionName,
              actor: exportActor,
              changes,
            });
            if (synced) Object.assign(changes, synced);
            checkCanceled();
            if (synced?.sourceNodeId || synced?.productNodeId || synced?.supersedesExportId) {
              store.update(
                'products',
                (data) => {
                  const products = (data.products as ProductRecord[] | undefined) || [];
                  const row = products.find((e) => e.id === recId);
                  if (!row) throw new Error('导出记录已不存在');
                  if (synced.sourceNodeId) row.sourceNodeId = synced.sourceNodeId;
                  if (synced.productNodeId) row.nodeId = synced.productNodeId;
                  if (synced.supersedesExportId) row.supersedesExportId = synced.supersedesExportId;
                },
                { actor: 'human', op: 'export' },
              );
              checkCanceled();
            }
          }
        } catch (error) {
          if (!publishedFile) throw error;
          try {
            if (registerOnCanvas) await onExportRollback?.(dir, changes);
          } finally {
            try {
              if (inserted) {
                if (removeProductPort) {
                  removeProductPort(store, recId);
                } else {
                  store.update(
                    'products',
                    (data) => {
                      const list = (data.products as ProductRecord[] | undefined) || [];
                      data.products = list.filter((row) => row.id !== recId);
                    },
                    { actor: 'human', op: 'export-rollback' },
                  );
                }
              }
            } finally {
              const cur = fs.lstatSync(outAbs, { throwIfNoEntry: false });
              if (cur && cur.dev === publishedFile.dev && cur.ino === publishedFile.ino) {
                fs.rmSync(outAbs, { force: true });
              }
            }
          }
          throw error;
        }
        job.file = rel;
        job.size = st.size;
        job.status = 'done';
        job.finishedAt = finishedAt;
        job.progress.percent = 100;
        delete job.progress.stage;
        if (runningDir.get(dirKey(job.dir)) === job.id) {
          runningDir.delete(dirKey(job.dir));
        }
        log(`导出 ${job.id} done：${job.file}`);
        emit();
        if (jobs.size > 40) {
          for (const [id, old] of jobs) {
            if (old.status !== 'running') {
              jobs.delete(id);
              if (jobs.size <= 40) break;
            }
          }
        }
      } catch (e: unknown) {
        if (job.canceled) finish('canceled');
        else finish('failed', `成片发布失败：${errorMessage(e)}`);
      }
    };
    job.onCancel = () => finish('canceled');
    try {
      emit();
    } catch (e) {
      finish('failed', e);
      throw e;
    }

    void (async () => {
      let tmpDir: string | undefined;
      let publicationTemp: string | undefined;
      let renderer: {
        frame: (
          frame: number,
          captureOpts?: { format?: 'png' | 'jpeg'; quality?: number },
        ) => Promise<Buffer>;
        close: () => Promise<void>;
      } | null = null;
      const { cancelSignal, cancel } = makeCancelSignal();
      job.cancelFns.push(cancel);

      try {
        const stateDir = locator.resolveStateDir(dir);
        cleanDeadExports(stateDir, dir);
        tmpDir = checkedPath(stateDir, 'export-tmp/' + job.id + '-' + process.pid);
        fs.mkdirSync(path.dirname(tmpDir), { recursive: true });
        fs.mkdirSync(tmpDir);
        const mixedMp4 = path.join(tmpDir, 'mixed.mp4');
        const renderCache = renderCacheFor(dir);
        const cacheKey = computeSegmentCacheKey({
          compositionPath: entryPath,
          bundleHash: bundle.hash,
          width,
          height,
          fps,
          startFrame: 0,
          endFrame: totalFrames,
          fingerprint: rendererFingerprint(),
        });

        let videoOnlyMp4 = path.join(tmpDir, 'cached-video.mp4');
        const cached = await renderCache.get(cacheKey);
        checkCanceled();

        if (cached) {
          try {
            await fs.promises.copyFile(cached.videoPath, videoOnlyMp4);
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
          }
          checkCanceled();
        }
        if (fs.existsSync(videoOnlyMp4)) {
          job.progress.percent = 85;
          job.progress.frame = totalFrames;
          job.progress.seconds = round3(doc.duration);
          job.progress.stage = 'encoding';
          emit();
        } else {
          const renderBundle: NativeCompositionBundle = {
            ...bundle,
            documents: { ...bundle.documents, [bundle.root]: { ...doc, fps } },
          };
          const opened = await openRenderer(renderBundle, { width, height, timeoutMs: 30000 });
          if (job.canceled || job.status !== 'running') {
            await closeRendererBounded(opened);
            checkCanceled();
          }
          renderer = opened;
          job.cancelFns.push(() => {
            void closeRendererBounded(opened);
          });
          checkCanceled();

          job.progress.stage = 'rendering';
          emit();
          let lastEmitAt = 0;
          let stagedBytes = 0;
          for (let f = 0; f < totalFrames; f++) {
            checkCanceled();
            const png = await renderer.frame(f, { format: 'png' });
            checkCanceled();
            if (f === 0 && png.byteLength * totalFrames > MAX_STAGED_PNG_BYTES)
              throw err(413, '按首帧大小估算，导出 PNG 临时文件将超过 8 GiB 上限');
            stagedBytes += png.byteLength;
            if (stagedBytes > MAX_STAGED_PNG_BYTES)
              throw err(413, '导出 PNG 临时文件超过 8 GiB 上限');
            await fs.promises.writeFile(
              path.join(tmpDir, `f${String(f).padStart(6, '0')}.png`),
              png,
            );
            checkCanceled();
            const pct = Math.max(1, Math.min(82, Math.floor(((f + 1) / totalFrames) * 82)));
            const now = Date.now();
            if (pct !== job.progress.percent || f === totalFrames - 1 || now - lastEmitAt > 400) {
              job.progress.percent = pct;
              job.progress.frame = f + 1;
              job.progress.seconds = round3(((f + 1) / totalFrames) * doc.duration);
              lastEmitAt = now;
              emit();
            }
          }
          const r = renderer;
          renderer = null;
          await closeRendererBounded(r);
          checkCanceled();

          job.progress.stage = 'encoding';
          job.progress.percent = 85;
          emit();

          videoOnlyMp4 = path.join(tmpDir, 'video-only.mp4');
          await callFf({
            bin: 'ffmpeg',
            binariesDirectory: null,
            cancelSignal,
            indent: false,
            logLevel: 'error',
            args: [
              '-y',
              '-framerate',
              String(fps),
              '-i',
              path.join(tmpDir, 'f%06d.png'),
              '-c:v',
              'libx264',
              '-pix_fmt',
              'yuv420p',
              '-movflags',
              '+faststart',
              videoOnlyMp4,
            ],
          });
          checkCanceled();
          await renderCache.put(cacheKey, videoOnlyMp4, {
            durationSec: round3(doc.duration),
            frameCount: totalFrames,
            createdAt: Date.now(),
          });
        }

        // 收集并混合所有层（audio / video / nested composition）的音轨
        job.progress.stage = 'mixing';
        job.progress.percent = 90;
        emit();

        const rawSpans: AudioSpan[] = collectAudioSpans(entryPath, (p) => bundle.documents[p]);
        const probedByPath = new Map<string, ProbedAudioInfo & { absPath: string }>();
        for (const span of rawSpans) {
          if (probedByPath.has(span.path)) continue;
          checkCanceled();
          access(span.path, 'read');
          const data = bundle.assets[span.path];
          const bytes = Buffer.from(data.slice(data.indexOf(',') + 1), 'base64');
          if (contentHash(bytes) !== sourceFileHashes[span.path])
            throw new Error('导出媒体快照哈希不匹配：' + span.path);
          const abs = path.join(tmpDir, 'audio-' + probedByPath.size + path.extname(span.path));
          fs.writeFileSync(abs, bytes);
          const info = await probeMediaFile(abs, cancelSignal);
          probedByPath.set(span.path, { ...info, absPath: abs });
        }

        const prepared: PreparedAudioSpan[] = [];
        for (const span of rawSpans) {
          const info = probedByPath.get(span.path);
          if (!info?.hasAudio || !(info.duration > 0)) continue;
          const t0 = (0 - span.in) / span.rate + span.start;
          const t1 = (info.duration - span.in) / span.rate + span.start;
          const effStart = Math.max(span.start, Math.min(t0, t1));
          const effEnd = Math.min(span.end, Math.max(t0, t1));
          if (effEnd - effStart <= 0.01) continue;
          const mA = span.in + (effStart - span.start) * span.rate;
          const mB = span.in + (effEnd - span.start) * span.rate;
          const trimStart = Math.max(0, Math.min(mA, mB));
          const trimEnd = Math.min(info.duration, Math.max(mA, mB));
          if (trimEnd - trimStart <= 0.01) continue;
          const outputDuration = (trimEnd - trimStart) / Math.abs(span.rate);
          const retained = Math.min(1, outputDuration / (span.end - span.start));
          prepared.push({
            absPath: info.absPath,
            trimStart,
            trimEnd,
            delayMs: Math.max(0, Math.round(effStart * 1000)),
            rate: span.rate,
            volume: span.volume,
            fadeIn: Math.min(outputDuration, span.fadeIn * retained),
            fadeOut: Math.min(outputDuration, span.fadeOut * retained),
            outputDuration,
          });
        }

        checkCanceled();
        if (prepared.length === 0) {
          await callFf({
            bin: 'ffmpeg',
            binariesDirectory: null,
            cancelSignal,
            indent: false,
            logLevel: 'error',
            args: [
              '-y',
              '-i',
              videoOnlyMp4,
              '-map',
              '0:v:0',
              '-c:v',
              'copy',
              '-an',
              '-movflags',
              '+faststart',
              mixedMp4,
            ],
          });
        } else {
          const spanInputs: Array<{ path: string; preTrimmed: boolean; sp: PreparedAudioSpan }> =
            [];
          for (let idx = 0; idx < prepared.length; idx++) {
            const sp = prepared[idx];
            if (sp.rate < 0) {
              checkCanceled();
              const srcWavPath = path.join(tmpDir, `fwd_${idx}.wav`);
              const revWavPath = path.join(tmpDir, `rev_${idx}.wav`);
              await callFf({
                bin: 'ffmpeg',
                binariesDirectory: null,
                cancelSignal,
                indent: false,
                logLevel: 'error',
                args: [
                  '-y',
                  '-i',
                  sp.absPath,
                  '-af',
                  `atrim=start=${sp.trimStart.toFixed(4)}:end=${sp.trimEnd.toFixed(4)},asetpts=PTS-STARTPTS,aresample=48000,aformat=sample_fmts=s16:channel_layouts=stereo`,
                  '-f',
                  'wav',
                  '-acodec',
                  'pcm_s16le',
                  '-ar',
                  '48000',
                  '-ac',
                  '2',
                  srcWavPath,
                ],
              });
              const srcWav = fs.readFileSync(srcWavPath);
              let dataOffset = 44;
              let dataSize = Math.max(0, srcWav.length - 44);
              if (
                srcWav.length >= 12 &&
                srcWav.toString('ascii', 0, 4) === 'RIFF' &&
                srcWav.toString('ascii', 8, 12) === 'WAVE'
              ) {
                let off = 12;
                while (off + 8 <= srcWav.length) {
                  const id = srcWav.toString('ascii', off, off + 4);
                  const sz = srcWav.readUInt32LE(off + 4);
                  if (id === 'data') {
                    dataOffset = off + 8;
                    dataSize = Math.min(sz, Math.max(0, srcWav.length - dataOffset));
                    break;
                  }
                  off += 8 + sz + (sz & 1);
                }
              }
              const rawPcm = srcWav.subarray(dataOffset, dataOffset + dataSize);
              const frameBytes = 4; // 2 channels * 16-bit
              const totalSmpFrames = Math.floor(rawPcm.length / frameBytes);
              const outWav = Buffer.alloc(44 + totalSmpFrames * frameBytes);
              outWav.write('RIFF', 0);
              outWav.writeUInt32LE(36 + totalSmpFrames * frameBytes, 4);
              outWav.write('WAVE', 8);
              outWav.write('fmt ', 12);
              outWav.writeUInt32LE(16, 16);
              outWav.writeUInt16LE(1, 20);
              outWav.writeUInt16LE(2, 22);
              outWav.writeUInt32LE(48000, 24);
              outWav.writeUInt32LE(48000 * frameBytes, 28);
              outWav.writeUInt16LE(frameBytes, 32);
              outWav.writeUInt16LE(16, 34);
              outWav.write('data', 36);
              outWav.writeUInt32LE(totalSmpFrames * frameBytes, 40);
              for (let f = 0; f < totalSmpFrames; f++) {
                const srcOff = (totalSmpFrames - 1 - f) * frameBytes;
                rawPcm.copy(outWav, 44 + f * frameBytes, srcOff, srcOff + frameBytes);
              }
              fs.writeFileSync(revWavPath, outWav);
              spanInputs.push({ path: revWavPath, preTrimmed: true, sp });
            } else {
              spanInputs.push({ path: sp.absPath, preTrimmed: false, sp });
            }
          }

          const filterParts: string[] = [];
          const mixLabels: string[] = ['[1:a]'];
          spanInputs.forEach(({ preTrimmed, sp }, idx) => {
            const inIdx = 2 + idx;
            const chain: string[] = preTrimmed
              ? [`[${inIdx}:a]asetpts=PTS-STARTPTS`]
              : [
                  `[${inIdx}:a]atrim=start=${sp.trimStart.toFixed(4)}:end=${sp.trimEnd.toFixed(4)}`,
                  'asetpts=PTS-STARTPTS',
                ];
            chain.push(...atempoFilters(sp.rate));
            if (Math.abs(sp.volume - 1) > 1e-3) chain.push(`volume=${sp.volume.toFixed(4)}`);
            if (sp.fadeIn > 0) chain.push(`afade=t=in:st=0:d=${sp.fadeIn.toFixed(6)}`);
            if (sp.fadeOut > 0) {
              const start = sp.outputDuration - sp.fadeOut;
              chain.push(`afade=t=out:st=${start.toFixed(6)}:d=${sp.fadeOut.toFixed(6)}`);
            }
            chain.push('aresample=48000', 'aformat=sample_fmts=fltp:channel_layouts=stereo');
            if (sp.delayMs > 0) chain.push(`adelay=${sp.delayMs}|${sp.delayMs}`);
            filterParts.push(`${chain.join(',')}[a${idx}]`);
            mixLabels.push(`[a${idx}]`);
          });

          filterParts.push(
            `${mixLabels.join('')}amix=inputs=${mixLabels.length}:duration=first:dropout_transition=0:normalize=0[aout]`,
          );

          const ffArgs: string[] = [
            '-y',
            '-i',
            videoOnlyMp4,
            '-f',
            'lavfi',
            '-t',
            doc.duration.toFixed(4),
            '-i',
            'anullsrc=channel_layout=stereo:sample_rate=48000',
            ...spanInputs.flatMap((it) => ['-i', it.path]),
            '-filter_complex',
            filterParts.join(';'),
            '-map',
            '0:v:0',
            '-map',
            '[aout]',
            '-c:v',
            'copy',
            '-c:a',
            'aac',
            '-b:a',
            '192k',
            '-ar',
            '48000',
            '-ac',
            '2',
            '-shortest',
            '-movflags',
            '+faststart',
            mixedMp4,
          ];
          await callFf({
            bin: 'ffmpeg',
            binariesDirectory: null,
            cancelSignal,
            indent: false,
            logLevel: 'error',
            args: ffArgs,
          });
        }

        checkCanceled();
        let staged = mixedMp4;
        // 状态目录可位于另一卷，发布前先在输出卷暂存。
        if (fs.statSync(tmpDir).dev !== fs.statSync(outDir).dev) {
          const temp = path.join(outDir, '.' + job.id + '.tmp');
          checkCanceled();
          await fs.promises.copyFile(staged, temp, fs.constants.COPYFILE_EXCL);
          publicationTemp = temp; // 取消检查抛错时，finally 仍须清理本次复制的文件。
          checkCanceled();
          staged = temp;
        }
        await completeDone(staged);
      } catch (e: unknown) {
        if (job.canceled) finish('canceled');
        else finish('failed', sanitizeJobError(e));
      } finally {
        const r = renderer;
        renderer = null;
        await closeRendererBounded(r);
        if (job.status === 'running') {
          finish(job.canceled ? 'canceled' : 'failed', '导出意外中断');
        }
        try {
          if (publicationTemp) fs.rmSync(publicationTemp, { force: true });
          if (tmpDir) fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 3 });
        } catch {
          /* ignore */
        }
      }
    })();

    return publicJob(job);
  }

  function cancel(dir: string, id: string) {
    const j = jobs.get(id);
    if (!j || !sameDir(j.dir, dir)) throw err(404, `没有这个导出任务：${id}`);
    if (j.status !== 'running') return publicJob(j);
    j.canceled = true;
    for (const fn of j.cancelFns) {
      try {
        fn();
      } catch {
        /* ignore */
      }
    }
    j.onCancel?.();
    return publicJob(j);
  }

  function dispose() {
    for (const j of jobs.values()) {
      if (j.status === 'running') {
        j.canceled = true;
        for (const fn of j.cancelFns) {
          try {
            fn();
          } catch {
            /* ignore */
          }
        }
      }
    }
    jobs.clear();
    runningDir.clear();
  }

  return { start, get, state, list, cancel, sourceHashes, dispose };
}

export type CompositionExporter = ReturnType<typeof createCompositionExporter>;
