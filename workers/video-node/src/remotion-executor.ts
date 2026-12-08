// Remotion-backed render executor. The renderer only ever receives a private temp
// output path; the final/staging path is published by an atomic rename after the
// render file has been validated and fsynced. Every Chromium launch (initial or
// Remotion crash replacement) is constrained by the isolated launcher/launch guard.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  assertLoopbackServeUrl,
  BrowserIsolationViolationError,
  chromeExecutable,
  chromiumAttempts,
  createChromiumLauncherWrapper,
  getBundle,
  launchIsolatedBrowser,
  rendererFingerprint,
  resolveChromiumSandboxPolicy,
  startLoopbackIsolationProxy,
  UnisolatedBrowserLaunchError,
  withChromiumLaunchGuard,
  type ChromiumLaunchGuardContext,
  type ChromiumOptions,
  type IsolatedBrowserInstance,
  type IsolatedBrowserLaunchResult,
} from './host/export/remotion/runtime.ts';
import { isWithinNormalized, openVerifiedRegularFile, PathGuardError, resolveCanonicalPath } from './path-guard.ts';
import { documentCompositionId, type RenderCodec } from './protocol.ts';
import { compositionFrames } from './remotion/clock.ts';
import { parseComposition, type Composition } from './remotion/document.ts';
import {
  ASSET_COPY_CHUNK_BYTES,
  MAX_ASSET_FILE_BYTES,
  MAX_JOB_STAGING_BYTES,
  publishDirectOutputDurable,
  publishStagingOutputDurable,
  resolveWorkspaceEntry,
  validateRenderedOutputFile,
  validateStagingOutputPath,
  withDocumentAssets,
} from './render-assets.ts';
import {
  resolveEncoding,
  resolveSafeExportOutput,
  verifyExportParentBeforeWrite,
  type RenderJobExecutor,
} from './render-job.ts';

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
    fs.mkdirSync(path.dirname(outAbs), { recursive: true });
    if (stagingAbs) validateStagingOutputPath(stagingAbs, job.root_path, job.job_id);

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
      async (assetsServeUrl, inputProps) => {
        assertLoopbackServeUrl(assetsServeUrl);
        const proxy = await startLoopbackIsolationProxy(
          validatedOrigin ? validatedOrigin.origin : undefined,
        );
        let wrapperScratch: string | undefined;
        let renderScratch: string | undefined;
        try {
          wrapperScratch = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-chrome-wrap-'));
          const wrappedBrowserExecutable = rawBrowserExecutable
            ? (createChromiumLauncherWrapper({
                targetExecutable: rawBrowserExecutable,
                allowedOriginUrl: validatedOrigin ? validatedOrigin.origin : undefined,
                proxyUrl: proxy.proxyUrl,
                scratchDir: wrapperScratch,
              }) ?? rawBrowserExecutable)
            : undefined;
          renderScratch = fs.mkdtempSync(path.join(path.dirname(outAbs), '.render-'));
          const renderPath = path.join(renderScratch, `output.${format}`);
          let lastError: unknown;
          for (const opts of attempts) {
            let isolatedBrowser: IsolatedBrowserLaunchResult | undefined;
            try {
              const guardContext: ChromiumLaunchGuardContext = {
                executablePaths: [rawBrowserExecutable, wrappedBrowserExecutable],
                allowedOriginUrl: validatedOrigin ? validatedOrigin.origin : undefined,
                proxyUrl: proxy.proxyUrl,
                sandboxPolicy: resolveChromiumSandboxPolicy(),
              };
              // The guard also covers the isolated launch itself: a concurrently active
              // render must never rewrite this render's Chromium args with a foreign policy.
              await withChromiumLaunchGuard(guardContext, async () => {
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
                  guardContext.sandboxPolicy = isolatedBrowser.sandboxPolicy;
                  guardContext.executablePaths?.push(isolatedBrowser.executablePath);
                } else if (renderer.RenderInternals) {
                  throw new Error(
                    'controlled isolated Chromium launcher unavailable (RenderInternals.HeadlessBrowser.create missing)',
                  );
                }
                const effectiveExecutable =
                  isolatedBrowser?.executablePath ?? wrappedBrowserExecutable;
                const selected = await selectComposition({
                  serveUrl: assetsServeUrl,
                  id: targetCompositionId,
                  ...(inputProps ? { inputProps } : {}),
                  chromiumOptions: opts,
                  ...(effectiveExecutable ? { browserExecutable: effectiveExecutable } : {}),
                  ...(isolatedBrowser ? { puppeteerInstance: isolatedBrowser.browser } : {}),
                });
                // Re-verify resolved parent & output path immediately before invoking renderMedia.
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
                fs.rmSync(renderPath, { force: true });
                await renderMedia({
                  composition,
                  serveUrl: assetsServeUrl,
                  codec,
                  outputLocation: renderPath,
                  ...(inputProps ? { inputProps } : {}),
                  chromiumOptions: opts,
                  ...(effectiveExecutable ? { browserExecutable: effectiveExecutable } : {}),
                  ...(isolatedBrowser ? { puppeteerInstance: isolatedBrowser.browser } : {}),
                });
                await validateRenderedOutputFile(renderPath, format, job.output_rel_path);
                if (stagingAbs) {
                  publishStagingOutputDurable(
                    renderPath,
                    stagingAbs,
                    job.job_id,
                    job.root_path,
                    job.output_rel_path,
                    finalAbs,
                  );
                } else {
                  publishDirectOutputDurable(
                    renderPath,
                    finalAbs,
                    job.root_path,
                    job.output_rel_path,
                  );
                }
              });
              return { outputPath: outAbs };
            } catch (err) {
              if (
                err instanceof PathGuardError ||
                err instanceof UnisolatedBrowserLaunchError ||
                err instanceof BrowserIsolationViolationError
              ) {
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
          if (wrapperScratch) fs.rmSync(wrapperScratch, { recursive: true, force: true });
          if (renderScratch) fs.rmSync(renderScratch, { recursive: true, force: true });
        }
      },
    );
  };
}

export const defaultRemotionExecutor: RenderJobExecutor = createRemotionExecutor();
