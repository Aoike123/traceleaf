import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  DEFAULT_COMPOSITION_ID,
  documentCompositionId,
  RENDER_ENCODINGS,
  readRenderOptions,
  type RenderCodec,
  type RenderFormat,
  type RenderJobRecord,
  type RenderJobSpec,
  type RenderQueueStats,
} from './protocol.ts';
import {
  assertNoSymlinkAncestors,
  isWithinNormalized,
  openVerifiedRegularFile,
  PathGuardError,
  resolveCanonicalPath,
  resolveSafeWorkspacePath,
} from './path-guard.ts';
import {
  assertLoopbackServeUrl,
  chromeExecutable,
  chromiumAttempts,
  createChromiumLauncherWrapper,
  getBundle,
  launchIsolatedBrowser,
  rendererFingerprint,
  startLoopbackIsolationProxy,
  type ChromiumOptions,
  type IsolatedBrowserInstance,
  type IsolatedBrowserLaunchResult,
} from './host/export/remotion/runtime.ts';
import {
  parseComposition,
  type Composition,
  type CompositionLayer,
} from '../nodes/composition/shared/document.ts';
import { compositionFrames } from '../nodes/composition/shared/clock.ts';

export type RenderJobExecutor = (job: RenderJobRecord) => Promise<{ outputPath: string }>;

export interface RemotionCompositionInfo {
  id: string;
  width: number;
  height: number;
  fps: number;
  durationInFrames: number;
  [key: string]: unknown;
}

export interface RemotionRendererModule {
  selectComposition: (opts: {
    serveUrl: string;
    id: string;
    inputProps?: Record<string, unknown>;
    chromiumOptions?: ChromiumOptions;
    browserExecutable?: string;
    puppeteerInstance?: IsolatedBrowserInstance;
  }) => Promise<RemotionCompositionInfo>;
  renderMedia: (opts: {
    composition: RemotionCompositionInfo;
    serveUrl: string;
    codec: RenderCodec;
    outputLocation: string;
    inputProps?: Record<string, unknown>;
    chromiumOptions?: ChromiumOptions;
    browserExecutable?: string;
    puppeteerInstance?: IsolatedBrowserInstance;
  }) => Promise<unknown>;
  RenderInternals?: {
    HeadlessBrowser?: {
      create: (args: {
        defaultViewport: { width: number; height: number; deviceScaleFactor: number };
        timeout: number;
        userDataDir: string;
        args: string[];
        executablePath: string;
        logLevel: string;
        indent: boolean;
      }) => Promise<IsolatedBrowserInstance>;
    };
    internalEnsureBrowser?: (opts: {
      browserExecutable: string | null;
      logLevel: string;
      indent: boolean;
      onBrowserDownload: () => { onProgress: () => void; version: null };
      chromeMode: string;
    }) => Promise<{ path?: string }>;
  };
}

export interface RemotionExecutorDeps {
  loadRenderer?: () => Promise<Partial<RemotionRendererModule>>;
  resolveBundle?: (entry?: string, sources?: string[]) => Promise<string>;
  allowUntrustedProjectBundles?: boolean;
  maxAssetBytes?: number;
  maxJobStagingBytes?: number;
  copyChunkBytes?: number;
  signal?: AbortSignal;
}

export const MAX_ASSET_FILE_BYTES = 256 * 1024 * 1024;
export const MAX_JOB_STAGING_BYTES = 512 * 1024 * 1024;
export const ASSET_COPY_CHUNK_BYTES = 64 * 1024;

export class RenderOutputConflictError extends Error {
  readonly code = 'RENDER_OUTPUT_CONFLICT';

  constructor(message: string) {
    super(message);
    this.name = 'RenderOutputConflictError';
  }
}

interface QueueItem {
  record: RenderJobRecord;
  resolvedOutputAbs: string;
  outputKey: string;
  executor: RenderJobExecutor;
  resolve: (record: RenderJobRecord) => void;
}

export function clampRenderLimit(limit: number | undefined): number {
  const n = typeof limit === 'number' && Number.isFinite(limit) ? Math.trunc(limit) : 2;
  return Math.max(1, Math.min(2, n));
}

export function resolveEncoding(spec: Pick<RenderJobSpec, 'format' | 'codec' | 'output_rel_path'>) {
  const formats = Object.keys(RENDER_ENCODINGS) as RenderFormat[];
  const extension = path.extname(spec.output_rel_path).slice(1).toLowerCase();
  const supports = (format: RenderFormat, codec: RenderCodec) =>
    (RENDER_ENCODINGS[format] as readonly RenderCodec[]).includes(codec);
  const format =
    spec.format ??
    formats.find((f) => f === extension) ??
    formats.find((f) => spec.codec && supports(f, spec.codec)) ??
    'mp4';
  if (!Object.hasOwn(RENDER_ENCODINGS, format))
    throw new Error(`unsupported render format: ${format}`);
  const codec = spec.codec ?? RENDER_ENCODINGS[format][0];
  if (!supports(format, codec)) throw new Error(`unsupported codec "${codec}" for ${format}`);
  return { format, codec };
}

export function createJobRecord(spec: RenderJobSpec, relPath: string): RenderJobRecord {
  return {
    ...spec,
    job_id: spec.job_id?.trim() || `ren_${crypto.randomUUID()}`,
    composition_id: spec.composition_id?.trim() || DEFAULT_COMPOSITION_ID,
    output_rel_path: relPath,
    status: 'queued',
    created_at_ms: Date.now(),
  };
}

export async function executeRecord(
  record: RenderJobRecord,
  resolvedOutput: string,
  executor: RenderJobExecutor,
) {
  record.status = 'running';
  record.started_at_ms = Date.now();
  try {
    verifyExportParentBeforeWrite(record.root_path, record.output_rel_path, resolvedOutput);
    record.output_path = (await executor({ ...record })).outputPath;
    record.status = 'completed';
  } catch (error) {
    record.status = 'failed';
    record.error = error instanceof Error && error.message ? error.message : String(error);
  }
  record.finished_at_ms = Date.now();
  return record;
}

function outputPathKey(absPath: string): string {
  const normalized = path.resolve(absPath);
  return process.platform === 'win32' || process.platform === 'darwin'
    ? normalized.toLowerCase()
    : normalized;
}

export function resolveSafeExportOutput(
  rootPath: string,
  outputRelPath: string,
): { realRoot: string; absPath: string; relPath: string } {
  return resolveSafeWorkspacePath(rootPath, outputRelPath, {
    allowRoot: false,
    allowSymlinkLeaf: false,
  });
}

function verifyExportParentBeforeWrite(
  rootPath: string,
  outputRelPath: string,
  expectedAbsPath: string,
): void {
  const parentDir = path.dirname(expectedAbsPath);
  const verifiedParent = resolveSafeWorkspacePath(rootPath, parentDir, {
    allowRoot: true,
    allowSymlinkLeaf: false,
  });
  const verifiedOut = resolveSafeExportOutput(rootPath, outputRelPath);
  if (
    verifiedOut.absPath !== expectedAbsPath ||
    path.dirname(verifiedOut.absPath) !== verifiedParent.absPath
  ) {
    throw new PathGuardError(
      `export path changed after validation (TOCTOU blocked): ${outputRelPath}`,
    );
  }
}

function isUntrustedWorkspaceExecutable(absPath: string): boolean {
  const stat = fs.lstatSync(absPath, { throwIfNoEntry: false });
  if (!stat) return false;
  if (stat.isDirectory()) {
    return (
      fs.existsSync(path.join(absPath, 'bundle.js')) ||
      fs.existsSync(path.join(absPath, 'vw-bundle.json')) ||
      fs.existsSync(path.join(absPath, 'index.html'))
    );
  }
  return /\.(tsx?|jsx?|mjs|cjs)$/i.test(absPath);
}

function resolveWorkspaceEntry(
  rootPath: string,
  compositionId: string,
  allowUntrustedProjectBundles: boolean,
):
  | { kind: 'composition'; abs: string; rel: string }
  | { kind: 'bundle-entry'; abs: string }
  | null {
  const declarativeCandidates = [
    ...(compositionId && /\.composition\.json$/i.test(compositionId) ? [compositionId] : []),
    ...(compositionId ? [`${compositionId}.composition.json`] : []),
    'main.composition.json',
  ];
  for (const candidate of declarativeCandidates) {
    try {
      const { absPath: abs, relPath: rel } = resolveSafeWorkspacePath(rootPath, candidate);
      if (!fs.existsSync(abs)) continue;
      if (/\.composition\.json$/i.test(abs)) {
        return { kind: 'composition', abs, rel };
      }
    } catch {
      // Ignore non-existent or out-of-root candidate names
    }
  }

  const executableCandidates = [
    compositionId,
    'entry.tsx',
    'src/index.tsx',
    'src/index.ts',
  ];
  for (const candidate of executableCandidates) {
    if (!candidate) continue;
    try {
      const { absPath: abs, relPath: rel } = resolveSafeWorkspacePath(rootPath, candidate);
      if (!fs.existsSync(abs)) continue;
      if (isUntrustedWorkspaceExecutable(abs) || candidate !== compositionId) {
        if (!allowUntrustedProjectBundles) {
          throw new Error(
            `Untrusted project executable entry or JS bundle "${rel}" is rejected by default; use a declarative .composition.json document or a host-trusted bundle`,
          );
        }
        return { kind: 'bundle-entry', abs };
      }
    } catch (err) {
      if (err instanceof Error && err.message.includes('Untrusted project executable')) {
        throw err;
      }
      // Ignore non-existent or out-of-root candidate names
    }
  }
  return null;
}

export function validateStagingOutputPath(
  rawStaging: string,
  rootPath: string,
  jobId: string,
): string {
  if (!path.isAbsolute(rawStaging)) {
    throw new PathGuardError('staging_output_path must be an absolute path');
  }
  const canonicalStaging = resolveCanonicalPath(rawStaging);
  const canonicalRoot = resolveCanonicalPath(rootPath);
  if (
    isWithinNormalized(canonicalRoot, canonicalStaging) ||
    isWithinNormalized(canonicalStaging, canonicalRoot)
  ) {
    throw new PathGuardError('staging_output_path must live outside workspace root');
  }
  const abs = path.resolve(rawStaging);
  assertNoSymlinkAncestors(abs);
  const parent = path.dirname(abs);
  const parentName = path.basename(parent);
  const cleanJobId = jobId.trim();
  const isJobPrivateDir =
    cleanJobId.length > 0 &&
    (parentName === cleanJobId ||
      parentName.startsWith(`${cleanJobId}-`) ||
      parentName.startsWith(`${cleanJobId}_`));
  if (!isJobPrivateDir) {
    throw new PathGuardError(
      `staging_output_path must reside inside a per-job private subdirectory for "${cleanJobId}"`,
    );
  }
  const parentStat = fs.lstatSync(parent, { throwIfNoEntry: false });
  if (parentStat?.isSymbolicLink()) {
    throw new PathGuardError(`Staging output parent must not be a symbolic link: "${abs}"`);
  }
  if (parentStat && !parentStat.isDirectory()) {
    throw new PathGuardError(`Staging output parent is not a directory: "${abs}"`);
  }
  const leafStat = fs.lstatSync(abs, { throwIfNoEntry: false });
  if (leafStat?.isSymbolicLink()) {
    throw new PathGuardError(`Staging output must not be a symbolic link: "${abs}"`);
  }
  if (leafStat && !leafStat.isFile()) {
    throw new PathGuardError(`Staging output is not a regular file: "${abs}"`);
  }
  return abs;
}

async function validateRenderedContainer(
  handle: fs.promises.FileHandle,
  format: RenderFormat,
  outputRelPath: string,
): Promise<void> {
  const header = Buffer.alloc(12);
  const { bytesRead } = await handle.read(header, 0, header.length, 0);
  if (format === 'mp4' || format === 'mov') {
    if (bytesRead < 12) {
      throw new Error(`Rendered ${format} output is too small for ISO BMFF header at "${outputRelPath}"`);
    }
    const boxSize = header.readUInt32BE(0);
    const boxType = header.subarray(4, 8).toString('ascii');
    if (boxSize < 8 || boxType !== 'ftyp') {
      throw new Error(`Rendered ${format} output has invalid ISO BMFF header at "${outputRelPath}"`);
    }
    return;
  }
  if (format === 'webm') {
    if (
      bytesRead < 4 ||
      header[0] !== 0x1a ||
      header[1] !== 0x45 ||
      header[2] !== 0xdf ||
      header[3] !== 0xa3
    ) {
      throw new Error(`Rendered webm output has invalid EBML header at "${outputRelPath}"`);
    }
  }
}

export async function copyFileChunkedCancellable(
  srcHandle: fs.promises.FileHandle,
  destPath: string,
  options: {
    signal?: AbortSignal;
    maxFileBytes: number;
    remainingJobBytes: number;
    chunkBytes?: number;
  },
): Promise<number> {
  const { signal, maxFileBytes, remainingJobBytes } = options;
  const chunkSize = Math.max(1, options.chunkBytes ?? ASSET_COPY_CHUNK_BYTES);
  const srcStat = await srcHandle.stat();
  if (srcStat.size > maxFileBytes) {
    throw new Error(`render asset exceeds per-file byte cap (${srcStat.size} > ${maxFileBytes})`);
  }
  if (srcStat.size > remainingJobBytes) {
    throw new Error(
      `render assets exceed per-job staging byte cap (${srcStat.size} > ${remainingJobBytes})`,
    );
  }

  let dstHandle: fs.promises.FileHandle | undefined;
  let totalCopied = 0;
  let completed = false;
  try {
    dstHandle = await fs.promises.open(
      destPath,
      fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_EXCL,
      0o600,
    );
    const buffer = Buffer.allocUnsafe(chunkSize);
    while (true) {
      if (signal?.aborted) {
        throw new Error('render asset staging cancelled');
      }
      const { bytesRead } = await srcHandle.read(buffer, 0, chunkSize, null);
      if (bytesRead === 0) {
        break;
      }
      totalCopied += bytesRead;
      if (totalCopied > maxFileBytes) {
        throw new Error(
          `render asset exceeds per-file byte cap (${totalCopied} > ${maxFileBytes})`,
        );
      }
      if (totalCopied > remainingJobBytes) {
        throw new Error(
          `render assets exceed per-job staging byte cap (${totalCopied} > ${remainingJobBytes})`,
        );
      }
      if (signal?.aborted) {
        throw new Error('render asset staging cancelled');
      }
      let offset = 0;
      while (offset < bytesRead) {
        const { bytesWritten } = await dstHandle.write(buffer, offset, bytesRead - offset, null);
        if (bytesWritten <= 0) {
          throw new Error('short write while staging render asset');
        }
        offset += bytesWritten;
      }
    }
    await dstHandle.sync();
    completed = true;
    return totalCopied;
  } finally {
    await dstHandle?.close().catch(() => {});
    if (!completed) {
      fs.rmSync(destPath, { force: true });
    }
  }
}

function syncDirBestEffort(dirPath: string): void {
  try {
    const fd = fs.openSync(dirPath, fs.constants.O_RDONLY);
    try {
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
  } catch (err) {
    const code = (err as NodeJS.ErrnoException)?.code;
    if (process.platform === 'win32' && (code === 'EPERM' || code === 'EACCES' || code === 'EISDIR')) {
      return;
    }
    throw err;
  }
}

function publishDirectOutputDurable(
  renderPath: string,
  outAbs: string,
  rootPath: string,
  outputRelPath: string,
): void {
  const intentPath = `${outAbs}.publish-intent.json`;
  const writeIntent = (state: 'staging' | 'replacing' | 'synced') => {
    const tmp = `${intentPath}.${process.pid}.tmp`;
    const payload = JSON.stringify({
      version: 1,
      state,
      staging_path: renderPath,
      target_path: outAbs,
      updated_at_ms: Date.now(),
    });
    const fd = fs.openSync(tmp, fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_TRUNC, 0o600);
    try {
      fs.writeSync(fd, payload);
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    fs.renameSync(tmp, intentPath);
  };

  writeIntent('staging');
  verifyExportParentBeforeWrite(rootPath, outputRelPath, outAbs);
  writeIntent('replacing');
  fs.renameSync(renderPath, outAbs);
  syncDirBestEffort(path.dirname(outAbs));
  writeIntent('synced');
  fs.rmSync(intentPath, { force: true });
}

// Remotion serves a bundle directory over HTTP. Give this job a private copy
// containing only the media it uses, even when the installed bundle is read-only.
async function withDocumentAssets<T>(
  bundle: string,
  doc: Composition | undefined,
  root: string,
  options: {
    maxAssetBytes: number;
    maxJobStagingBytes: number;
    copyChunkBytes: number;
    signal?: AbortSignal;
  },
  render: (serveUrl: string, inputProps?: Record<string, unknown>) => Promise<T>,
): Promise<T> {
  if (!doc) return render(bundle);
  const paths = new Set<string>();
  const sources = doc.sources;
  const hiddenTracks = new Set(doc.tracks?.filter((t) => t.hidden).map((t) => t.id));
  function collect(layers: CompositionLayer[]) {
    for (const layer of layers) {
      if (layer.hidden || (layer.trackId && hiddenTracks.has(layer.trackId))) continue;
      const source = layer.source && sources[layer.source];
      if (
        source &&
        (source.kind === 'image' || source.kind === 'audio' || source.kind === 'video')
      ) {
        paths.add(source.path);
      }
      if (layer.children) collect(layer.children);
    }
  }
  collect(doc.layers);
  if (!paths.size) return render(bundle, { composition: doc });

  const scratch = process.env.MERIDIAN_RENDER_SCRATCH || os.tmpdir();
  const dir = fs.mkdtempSync(path.join(scratch, 'meridian-render-assets-'));
  try {
    fs.cpSync(bundle, dir, { recursive: true, mode: fs.constants.COPYFILE_FICLONE });
    const media = fs.mkdtempSync(path.join(dir, 'media-'));
    const assets: Record<string, string> = Object.create(null);
    let index = 0;
    let remainingJobBytes = options.maxJobStagingBytes;
    for (const rel of paths) {
      const opened = await openVerifiedRegularFile(root, rel);
      const name = `${index++}${path.extname(rel)}`;
      const destPath = path.join(media, name);
      try {
        const copied = await copyFileChunkedCancellable(opened.handle, destPath, {
          signal: options.signal,
          maxFileBytes: options.maxAssetBytes,
          remainingJobBytes,
          chunkBytes: options.copyChunkBytes,
        });
        remainingJobBytes -= copied;
      } finally {
        await opened.handle.close().catch(() => {});
      }
      assets[rel] = `/${path.basename(media)}/${encodeURIComponent(name)}`;
    }
    return await render(dir, { composition: doc, assets });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

export function createRemotionExecutor(deps: RemotionExecutorDeps = {}): RenderJobExecutor {
  const resolveBundle = deps.resolveBundle ?? getBundle;
  const allowUntrusted = deps.allowUntrustedProjectBundles === true;
  const maxAssetBytes = deps.maxAssetBytes ?? MAX_ASSET_FILE_BYTES;
  const maxJobStagingBytes = deps.maxJobStagingBytes ?? MAX_JOB_STAGING_BYTES;
  const copyChunkBytes = deps.copyChunkBytes ?? ASSET_COPY_CHUNK_BYTES;
  const loadRenderer =
    deps.loadRenderer ??
    (async () => {
      const rendererPkg = '@remotion/renderer';
      return (await import(rendererPkg)) as Partial<RemotionRendererModule>;
    });

  return async (job) => {
    const initial = resolveSafeExportOutput(job.root_path, job.output_rel_path);
    const finalAbs = initial.absPath;
    const stagingAbs = job.staging_output_path
      ? validateStagingOutputPath(job.staging_output_path, job.root_path, job.job_id)
      : undefined;
    const outAbs = stagingAbs ?? finalAbs;
    const { format, codec } = resolveEncoding(job);

    const entry = resolveWorkspaceEntry(job.root_path, job.composition_id, allowUntrusted);
    if (!entry) {
      throw new Error(
        `Remotion composition or entry not found in workspace for "${job.composition_id}"`,
      );
    }

    let serveUrl: string;
    let targetCompositionId = job.composition_id;
    let doc: Composition | undefined;

    if (entry.kind === 'composition') {
      const openedComp = await openVerifiedRegularFile(job.root_path, entry.rel);
      let rawText: string;
      try {
        rawText = await openedComp.handle.readFile('utf8');
      } finally {
        await openedComp.handle.close().catch(() => {});
      }
      const raw = JSON.parse(rawText.replace(/^\uFEFF/, '')) as unknown;
      doc = parseComposition(raw);
      if (!(doc.duration > 0) || doc.layers.length === 0) {
        throw new Error(`Composition "${entry.rel}" has invalid duration or empty layers`);
      }
      if (job.width !== undefined) doc.width = job.width;
      if (job.height !== undefined) doc.height = job.height;
      if (job.fps !== undefined) doc.fps = job.fps;
      targetCompositionId = documentCompositionId(doc.name);
      serveUrl = await resolveBundle();
    } else {
      serveUrl = await resolveBundle(entry.abs);
    }

    const validatedOrigin = assertLoopbackServeUrl(serveUrl);
    if (!allowUntrusted && validatedOrigin === null) {
      const canonicalRoot = resolveCanonicalPath(job.root_path);
      const canonicalBundle = resolveCanonicalPath(serveUrl);
      if (isWithinNormalized(canonicalRoot, canonicalBundle)) {
        throw new Error(
          `Untrusted JS bundle inside project workspace "${serveUrl}" is rejected by default`,
        );
      }
    }

    const fp = rendererFingerprint();
    let renderer: Partial<RemotionRendererModule>;
    try {
      renderer = await loadRenderer();
    } catch (cause) {
      throw new Error(
        `Remotion renderer package "@remotion/renderer" is not installed (gl=${fp.gl}): ${
          cause instanceof Error ? cause.message : String(cause)
        }`,
      );
    }
    const { selectComposition, renderMedia } = renderer;
    if (typeof selectComposition !== 'function' || typeof renderMedia !== 'function') {
      throw new Error(
        'Remotion renderer package "@remotion/renderer" missing selectComposition/renderMedia exports',
      );
    }

    verifyExportParentBeforeWrite(job.root_path, job.output_rel_path, finalAbs);
    if (stagingAbs) {
      validateStagingOutputPath(stagingAbs, job.root_path, job.job_id);
      fs.mkdirSync(path.dirname(outAbs), { recursive: true });
      fs.rmSync(outAbs, { force: true });
    } else {
      fs.mkdirSync(path.dirname(outAbs), { recursive: true });
      verifyExportParentBeforeWrite(job.root_path, job.output_rel_path, finalAbs);
    }

    const rawBrowserExecutable = chromeExecutable();
    const attempts = chromiumAttempts(validatedOrigin ? validatedOrigin.origin : undefined);

    return withDocumentAssets(
      serveUrl,
      doc,
      job.root_path,
      {
        maxAssetBytes,
        maxJobStagingBytes,
        copyChunkBytes,
        signal: deps.signal,
      },
      async (serveUrl, inputProps) => {
        assertLoopbackServeUrl(serveUrl);
        // Older hosts pass a .tmp staging path. FFmpeg needs the actual container
        // extension; publish back to exactly the path specified in the request.
        const temp =
          path.extname(outAbs).toLowerCase() === `.${format}`
            ? undefined
            : fs.mkdtempSync(path.join(path.dirname(outAbs), '.render-'));
        const renderPath = temp ? path.join(temp, `output.${format}`) : outAbs;
        const proxy = await startLoopbackIsolationProxy(
          validatedOrigin ? validatedOrigin.origin : undefined,
        );
        const wrapperScratch = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-chrome-wrap-'));
        const wrappedBrowserExecutable = rawBrowserExecutable
          ? (createChromiumLauncherWrapper({
              targetExecutable: rawBrowserExecutable,
              allowedOriginUrl: validatedOrigin ? validatedOrigin.origin : undefined,
              proxyUrl: proxy.proxyUrl,
              scratchDir: wrapperScratch,
            }) ?? rawBrowserExecutable)
          : undefined;
        try {
          let lastError: unknown;
          for (const opts of attempts) {
            let isolatedBrowser: IsolatedBrowserLaunchResult | undefined;
            try {
              if (renderer.RenderInternals?.HeadlessBrowser?.create) {
                isolatedBrowser = await launchIsolatedBrowser({
                  rendererModule: renderer,
                  chromiumOptions: opts,
                  browserExecutable: rawBrowserExecutable,
                  allowedOriginUrl: validatedOrigin ? validatedOrigin.origin : undefined,
                  proxyUrl: proxy.proxyUrl,
                  width: doc?.width ?? job.width,
                  height: doc?.height ?? job.height,
                });
              }
              const effectiveExecutable = isolatedBrowser?.executablePath ?? wrappedBrowserExecutable;
              const selected = await selectComposition({
                serveUrl,
                id: targetCompositionId,
                ...(inputProps ? { inputProps } : {}),
                chromiumOptions: opts,
                ...(effectiveExecutable ? { browserExecutable: effectiveExecutable } : {}),
                ...(isolatedBrowser ? { puppeteerInstance: isolatedBrowser.browser } : {}),
              });
              // Re-verify resolved parent & output path immediately before invoking renderer.renderMedia
              verifyExportParentBeforeWrite(job.root_path, job.output_rel_path, finalAbs);
              const fps = doc?.fps ?? job.fps ?? selected.fps;
              let durationInFrames = selected.durationInFrames;
              if (doc) durationInFrames = compositionFrames(doc);
              else if (job.fps !== undefined) {
                durationInFrames = Math.max(
                  1,
                  Math.round((selected.durationInFrames * fps) / selected.fps),
                );
              }
              const composition = {
                ...selected,
                width: doc?.width ?? job.width ?? selected.width,
                height: doc?.height ?? job.height ?? selected.height,
                fps,
                durationInFrames,
              };
              await renderMedia({
                composition,
                serveUrl,
                codec,
                outputLocation: renderPath,
                ...(inputProps ? { inputProps } : {}),
                chromiumOptions: opts,
                ...(effectiveExecutable ? { browserExecutable: effectiveExecutable } : {}),
                ...(isolatedBrowser ? { puppeteerInstance: isolatedBrowser.browser } : {}),
              });
              const rawOutStat = fs.lstatSync(renderPath, { throwIfNoEntry: false });
              if (!rawOutStat || rawOutStat.isSymbolicLink() || !rawOutStat.isFile()) {
                throw new Error(`Rendered output missing or unsafe at "${job.output_rel_path}"`);
              }
              if (rawOutStat.size === 0) {
                throw new Error(`Rendered output is empty at "${job.output_rel_path}"`);
              }
              const noFollow = fs.constants.O_NOFOLLOW ?? 0;
              const outHandle = await fs.promises.open(renderPath, fs.constants.O_RDONLY | noFollow);
              try {
                const handleStat = await outHandle.stat();
                if (!handleStat.isFile() || handleStat.size === 0) {
                  throw new Error(`Rendered output invalid at "${job.output_rel_path}"`);
                }
                await validateRenderedContainer(outHandle, format, job.output_rel_path);
              } finally {
                await outHandle.close().catch(() => {});
              }
              if (temp) {
                if (stagingAbs) {
                  verifyExportParentBeforeWrite(job.root_path, job.output_rel_path, finalAbs);
                  fs.renameSync(renderPath, outAbs);
                } else {
                  publishDirectOutputDurable(renderPath, outAbs, job.root_path, job.output_rel_path);
                }
              }
              return { outputPath: outAbs };
            } catch (err) {
              if (err instanceof PathGuardError) {
                throw err;
              }
              lastError = err;
            } finally {
              await isolatedBrowser?.close();
            }
          }
          throw lastError instanceof Error ? lastError : new Error(String(lastError));
        } finally {
          await proxy.close();
          fs.rmSync(wrapperScratch, { recursive: true, force: true });
          if (temp) fs.rmSync(temp, { recursive: true, force: true });
        }
      },
    );
  };
}

export const defaultRemotionExecutor: RenderJobExecutor = createRemotionExecutor();

/**
 * Bounded Semaphore(1..=2) Remotion render queue.
 * Reserves output paths for queued and running renders.
 */
export class RenderQueue {
  readonly limit: number;
  private readonly defaultExecutor: RenderJobExecutor;
  private active = 0;
  private peakActive = 0;
  private completed = 0;
  private failed = 0;
  private readonly pending: QueueItem[] = [];
  private readonly jobs = new Map<string, RenderJobRecord>();
  private readonly inFlightOutputs = new Map<string, string>();

  constructor(limit = 2, defaultExecutor: RenderJobExecutor = defaultRemotionExecutor) {
    this.limit = clampRenderLimit(limit);
    this.defaultExecutor = defaultExecutor;
  }

  enqueue(
    spec: RenderJobSpec,
    executor: RenderJobExecutor = this.defaultExecutor,
  ): { record: RenderJobRecord; completion: Promise<RenderJobRecord> } {
    readRenderOptions(spec);
    resolveEncoding(spec);
    const { absPath, relPath } = resolveSafeExportOutput(spec.root_path, spec.output_rel_path);
    const outputKey = outputPathKey(absPath);

    const record = createJobRecord(spec, relPath);
    const jobId = record.job_id;
    if (this.jobs.has(jobId)) {
      throw new Error(`duplicate render job_id: ${jobId}`);
    }

    const existingOutputJob = this.inFlightOutputs.get(outputKey);
    if (existingOutputJob) {
      throw new RenderOutputConflictError(
        `concurrent render already queued or running for output path "${relPath}" (job ${existingOutputJob})`,
      );
    }

    this.jobs.set(jobId, record);
    this.inFlightOutputs.set(outputKey, jobId);

    const completion = new Promise<RenderJobRecord>((resolve) => {
      this.pending.push({
        record,
        resolvedOutputAbs: absPath,
        outputKey,
        executor,
        resolve,
      });
      this.pump();
    });

    return { record: { ...record }, completion };
  }

  get(jobId: string): RenderJobRecord | undefined {
    const rec = this.jobs.get(jobId);
    return rec ? { ...rec } : undefined;
  }

  list(): RenderJobRecord[] {
    return Array.from(this.jobs.values()).map((r) => ({ ...r }));
  }

  stats(): RenderQueueStats {
    return {
      limit: this.limit,
      active: this.active,
      queued: this.pending.length,
      completed: this.completed,
      failed: this.failed,
      peak_active: this.peakActive,
    };
  }

  private pump(): void {
    while (this.active < this.limit && this.pending.length > 0) {
      const next = this.pending.shift();
      if (!next) break;
      this.active += 1;
      if (this.active > this.peakActive) {
        this.peakActive = this.active;
      }
      void this.runItem(next);
    }
  }

  private async runItem(item: QueueItem): Promise<void> {
    await executeRecord(item.record, item.resolvedOutputAbs, item.executor);
    if (item.record.status === 'completed') this.completed += 1;
    else this.failed += 1;
    this.inFlightOutputs.delete(item.outputKey);
    this.active -= 1;
    item.resolve({ ...item.record });
    this.pump();
  }
}
