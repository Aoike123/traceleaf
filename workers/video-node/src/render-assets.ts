// Render assets and output publication: staging path validation, cancellable asset
// copying, container header checks, and atomic publication of a private temp render
// file to the host staging path or the final export path.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  assertNoSymlinkAncestors,
  isWithinNormalized,
  openVerifiedRegularFile,
  PathGuardError,
  resolveCanonicalPath,
  resolveSafeWorkspacePath,
} from './path-guard.ts';
import type { Composition, CompositionLayer } from './remotion/document.ts';
import type { RenderFormat } from './protocol.ts';
import { verifyExportParentBeforeWrite } from './render-job.ts';

export const MAX_ASSET_FILE_BYTES = 256 * 1024 * 1024;
export const MAX_JOB_STAGING_BYTES = 512 * 1024 * 1024;
export const ASSET_COPY_CHUNK_BYTES = 64 * 1024;

export function isUntrustedWorkspaceExecutable(absPath: string): boolean {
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

export function resolveWorkspaceEntry(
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

  const executableCandidates = [compositionId, 'entry.tsx', 'src/index.tsx', 'src/index.ts'];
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

/** Validates the temp render file and fsyncs it before any rename publishes it. */
export async function validateRenderedOutputFile(
  renderPath: string,
  format: RenderFormat,
  outputRelPath: string,
): Promise<void> {
  const rawOutStat = fs.lstatSync(renderPath, { throwIfNoEntry: false });
  if (!rawOutStat || rawOutStat.isSymbolicLink() || !rawOutStat.isFile()) {
    throw new Error(`Rendered output missing or unsafe at "${outputRelPath}"`);
  }
  if (rawOutStat.size === 0) {
    throw new Error(`Rendered output is empty at "${outputRelPath}"`);
  }
  const noFollow = fs.constants.O_NOFOLLOW ?? 0;
  // O_RDWR (not O_RDONLY) so fsync can flush the freshly encoded bytes on Windows.
  const outHandle = await fs.promises.open(renderPath, fs.constants.O_RDWR | noFollow);
  try {
    const handleStat = await outHandle.stat();
    if (!handleStat.isFile() || handleStat.size === 0) {
      throw new Error(`Rendered output invalid at "${outputRelPath}"`);
    }
    await validateRenderedContainer(outHandle, format, outputRelPath);
    await outHandle.sync();
  } finally {
    await outHandle.close().catch(() => {});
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

export function syncDirBestEffort(dirPath: string): void {
  try {
    const fd = fs.openSync(dirPath, fs.constants.O_RDONLY);
    try {
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
  } catch {
    // The file itself is fsynced before the rename. Directory fsync is a durability
    // hardening step and is unsupported on some platforms; after the atomic rename it
    // must never turn a visible, completed output into a failed job.
    return;
  }
}

function fsyncPublishedFile(filePath: string): void {
  const fd = fs.openSync(filePath, fs.constants.O_RDWR);
  try {
    fs.fsyncSync(fd);
  } finally {
    fs.closeSync(fd);
  }
}

export function publishDirectOutputDurable(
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

  verifyExportParentBeforeWrite(rootPath, outputRelPath, outAbs);
  writeIntent('staging');
  fsyncPublishedFile(renderPath);
  writeIntent('replacing');
  fs.renameSync(renderPath, outAbs);
  syncDirBestEffort(path.dirname(outAbs));
  // The output is already visible and fsynced; journal bookkeeping must not report failure.
  try {
    writeIntent('synced');
  } catch {
    /* best-effort recovery journal cleanup */
  }
  try {
    fs.rmSync(intentPath, { force: true });
  } catch {
    /* best-effort recovery journal cleanup */
  }
}

export function publishStagingOutputDurable(
  renderPath: string,
  stagingAbs: string,
  jobId: string,
  rootPath: string,
  outputRelPath: string,
  finalAbs: string,
): void {
  verifyExportParentBeforeWrite(rootPath, outputRelPath, finalAbs);
  validateStagingOutputPath(stagingAbs, rootPath, jobId);
  fsyncPublishedFile(renderPath);
  // Atomic replace of the (already validated regular) staging leaf; no delete window.
  fs.renameSync(renderPath, stagingAbs);
  syncDirBestEffort(path.dirname(stagingAbs));
}

// Remotion serves a bundle directory over HTTP. Give this job a private copy
// containing only the media it uses, even when the installed bundle is read-only.
export async function withDocumentAssets<T>(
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
