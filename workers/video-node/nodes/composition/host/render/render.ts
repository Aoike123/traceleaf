import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import { compositionPreviewHtml, COMPOSITION_CSP } from './preview.ts';
import type { NativeCompositionBundle } from '../../shared/bundle.ts';

export function chromeExecutable(): string | undefined {
  const explicit = process.env.VW_CHROME;
  if (explicit && fs.existsSync(explicit)) return explicit;
  return (
    [
      '/usr/bin/google-chrome',
      '/usr/bin/google-chrome-stable',
      '/usr/bin/chromium',
      '/usr/bin/chromium-browser',
      '/usr/bin/microsoft-edge',
    ].find((p) => fs.existsSync(p)) || undefined
  );
}

export function chromiumOptions() {
  const gl = (process.env.VW_GL || 'angle-egl').toLowerCase();
  return { gl, ignoreCertificateErrors: false, enableMultiProcessOnLinux: true };
}

export interface RendererBrowserPage {
  setViewport(opts: { width: number; height: number; deviceScaleFactor: number }): Promise<unknown>;
  goto(opts: { url: string; timeout?: number }): Promise<unknown>;
  evaluate<T, A = undefined>(fn: (arg: A) => T | Promise<T>, arg?: A): Promise<T>;
  _client(): {
    send(method: string, params?: Record<string, unknown>): Promise<unknown>;
    on(
      event: string,
      listener: (event: {
        requestId: string;
        request: { url: string };
        resourceType: string;
      }) => void,
    ): void;
  };
}

export interface RendererBrowser {
  connection?: unknown;
  newPage(opts: Record<string, unknown>): Promise<RendererBrowserPage>;
  close(opts?: { silent?: boolean }): Promise<void>;
}

export type OpenBrowserFn = (
  mode: 'chrome',
  opts: { browserExecutable?: string; chromiumOptions: ReturnType<typeof chromiumOptions> },
) => Promise<RendererBrowser>;

async function defaultOpenBrowser(
  mode: 'chrome',
  opts: { browserExecutable?: string; chromiumOptions: ReturnType<typeof chromiumOptions> },
): Promise<RendererBrowser> {
  const pkgName = '@remotion/renderer';
  const mod = (await import(pkgName)) as { openBrowser?: OpenBrowserFn };
  if (typeof mod.openBrowser !== 'function') {
    throw new Error('缺少浏览器渲染器：未安装 @remotion/renderer');
  }
  return mod.openBrowser(mode, opts);
}

export {
  computeSegmentCacheKey,
  createDiskRenderCache,
  createNoopRenderCache,
  type CachedRenderSegment,
  type CompositionRenderCache,
  type RenderCacheKeyInput,
  type RendererFingerprint,
} from './render-cache.ts';

export interface RenderProgress {
  stage: 'launch-browser' | 'new-page' | 'navigate' | 'wait-init' | 'seek-render' | 'capture';
  frame?: number;
  seq?: number;
}

export function renderDiagnostic(progress: RenderProgress) {
  return `stage=${progress.stage} frame=${progress.frame ?? '-'} seq=${progress.seq ?? '-'}`;
}

export interface CompositionRendererOptions {
  progress?: RenderProgress;
  timeoutMs?: number;
  signal?: AbortSignal;
  width?: number;
  height?: number;
}

export interface FrameCaptureOptions {
  signal?: AbortSignal;
  format?: 'png' | 'jpeg';
  quality?: number;
  layerId?: string;
}

export interface CompositionRenderer {
  frame: (frame: number, captureOpts?: FrameCaptureOptions) => Promise<Buffer>;
  update?: (nextBundle: NativeCompositionBundle, signal?: AbortSignal) => Promise<boolean>;
  close: () => Promise<void>;
}

function staticSig(b: NativeCompositionBundle): string {
  const rootDoc = b.documents[b.root];
  return createHash('sha256')
    .update(
      JSON.stringify({
        root: b.root,
        w: rootDoc?.width ?? 0,
        h: rootDoc?.height ?? 0,
        modules: b.modules,
        assets: b.assets,
      }),
    )
    .digest('hex');
}

/** 原生源码在独立浏览器内执行；不在 Host 使用 eval/import 执行项目代码。 */
export async function openCompositionRenderer(
  bundle: NativeCompositionBundle,
  {
    timeoutMs = 15000,
    width,
    height,
    signal,
    progress = { stage: 'launch-browser' },
  }: CompositionRendererOptions = {},
  launchBrowser: OpenBrowserFn = defaultOpenBrowser,
) {
  signal?.throwIfAborted();
  let currentHtml = compositionPreviewHtml(bundle);
  let currentDoc = bundle.documents[bundle.root];
  let currentSig = staticSig(bundle);
  const viewWidth = width && width > 0 ? Math.round(width) : currentDoc.width;
  const viewHeight = height && height > 0 ? Math.round(height) : currentDoc.height;
  const server = http.createServer((req, res) => {
    if (req.url !== '/') {
      res.writeHead(404);
      res.end();
      return;
    }
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    res.setHeader('Content-Security-Policy', 'sandbox allow-scripts; ' + COMPOSITION_CSP);
    res.end(currentHtml);
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  let browser: RendererBrowser | undefined,
    closed = false;
  let browserPid: number | undefined;
  const forceKillBrowser = () => {
    if (!browserPid || browserPid <= 0) return;
    if (process.platform === 'win32') {
      try {
        spawnSync('taskkill', ['/pid', String(browserPid), '/T', '/F'], {
          windowsHide: true,
          timeout: 2000,
        });
      } catch {
        /* ignore */
      }
      try {
        process.kill(browserPid, 'SIGKILL');
      } catch {
        /* ignore */
      }
    } else {
      try {
        process.kill(-browserPid, 'SIGKILL');
      } catch {
        /* ignore */
      }
      try {
        process.kill(browserPid, 'SIGKILL');
      } catch {
        /* ignore */
      }
    }
  };
  const onProcessExit = () => {
    closed = true;
    try {
      void browser?.close({ silent: true });
    } catch {
      /* ignore */
    }
    forceKillBrowser();
    try {
      server.closeAllConnections();
      server.close();
    } catch {
      /* ignore */
    }
  };
  process.once('exit', onProcessExit);
  async function close() {
    if (closed) return;
    closed = true;
    process.removeListener('exit', onProcessExit);
    try {
      if (browser) {
        let closeTimer: ReturnType<typeof setTimeout> | undefined;
        let timedOut = false;
        try {
          await Promise.race([
            browser.close({ silent: true }).catch(() => {}),
            new Promise<void>((r) => {
              closeTimer = setTimeout(() => {
                timedOut = true;
                r();
              }, 2500);
            }),
          ]);
        } finally {
          if (closeTimer) clearTimeout(closeTimer);
        }
        if (timedOut) forceKillBrowser();
        else if (browserPid && browserPid > 0) {
          try {
            process.kill(browserPid, 0);
            forceKillBrowser();
          } catch {
            /* already exited */
          }
        }
        try {
          (browser as unknown as { disconnect?: () => void }).disconnect?.();
        } catch {
          /* ignore */
        }
      }
    } finally {
      server.closeAllConnections();
      let srvTimer: ReturnType<typeof setTimeout> | undefined;
      try {
        await Promise.race([
          new Promise<void>((r) => server.close(() => r())),
          new Promise<void>((r) => {
            srvTimer = setTimeout(r, 1000);
          }),
        ]);
      } finally {
        if (srvTimer) clearTimeout(srvTimer);
      }
    }
  }
  async function bounded<T>(p: Promise<T>) {
    let timer: ReturnType<typeof setTimeout>;
    const activeSignal = signal;
    let abort: (() => void) | undefined;
    try {
      return await Promise.race([
        p,
        new Promise<never>((_, reject) => {
          timer = setTimeout(
            () => reject(Error('原生预览超过执行时限 ' + renderDiagnostic(progress))),
            timeoutMs,
          );
          abort = () =>
            reject(
              Object.assign(Error('预览请求已取消 ' + renderDiagnostic(progress)), {
                code: 'preview_aborted',
              }),
            );
          if (activeSignal?.aborted) abort();
          else activeSignal?.addEventListener('abort', abort, { once: true });
        }),
      ]);
    } catch (e) {
      await close();
      if (e instanceof Error && /timed?\s*out|timeout|原生预览未初始化/i.test(e.message))
        throw Error('原生预览超过执行时限 ' + renderDiagnostic(progress), { cause: e });
      throw e;
    } finally {
      clearTimeout(timer!);
      if (abort) activeSignal?.removeEventListener('abort', abort);
    }
  }
  try {
    // SystemInfo is a browser-level CDP command. Read the PID even when launch finishes late.
    const launching = launchBrowser('chrome', {
      browserExecutable: chromeExecutable(),
      chromiumOptions: chromiumOptions(),
    }).then(async (opened) => {
      let pidTimer: ReturnType<typeof setTimeout> | undefined;
      try {
        const connection = opened.connection as unknown as {
          send(
            method: string,
          ): Promise<{ value: { processInfo: Array<{ type: string; id: number }> } }>;
        };
        const info = await Promise.race([
          connection.send('SystemInfo.getProcessInfo'),
          new Promise<undefined>((resolve) => {
            pidTimer = setTimeout(() => resolve(undefined), 500);
          }),
        ]);
        browserPid = info?.value.processInfo.find((item) => item.type === 'browser')?.id;
      } catch {
        // Older browsers may not expose process info.
      } finally {
        clearTimeout(pidTimer);
      }
      browser = opened;
      if (closed) {
        try {
          void opened.close({ silent: true }).catch(() => {});
        } finally {
          forceKillBrowser();
        }
      }
      return opened;
    });
    browser = await bounded(launching);
    progress.stage = 'new-page';
    const page = await bounded(
      browser.newPage({
        context: () => null,
        logLevel: 'error',
        indent: false,
        pageIndex: 0,
        onBrowserLog: null,
        onLog: () => {},
      }),
    );
    await bounded(page.setViewport({ width: viewWidth, height: viewHeight, deviceScaleFactor: 1 }));
    const address = server.address();
    if (!address || typeof address === 'string') throw Error('预览服务没有启动');
    const url = `http://127.0.0.1:${address.port}/`;
    let admitted = false;
    const client = page._client();
    // 当前 renderer 的协议类型省略 Fetch 域；运行版本已用真实 Chrome 验证该域。
    const fetchCommand = (
      method: 'Fetch.continueRequest' | 'Fetch.failRequest' | 'Fetch.enable',
      params: Record<string, unknown>,
    ) =>
      (
        client.send as unknown as (
          method: string,
          params: Record<string, unknown>,
        ) => Promise<unknown>
      ).call(client, method, params);
    client.on('Fetch.requestPaused', (event) => {
      const allow = !admitted && event.request.url === url && event.resourceType === 'Document';
      if (allow) admitted = true;
      void fetchCommand(
        allow ? 'Fetch.continueRequest' : 'Fetch.failRequest',
        allow
          ? { requestId: event.requestId }
          : { requestId: event.requestId, errorReason: 'BlockedByClient' },
      ).catch(() => {});
    });
    await bounded(fetchCommand('Fetch.enable', { patterns: [{ urlPattern: '*' }] }));
    const applyScale = async (targetDoc: typeof currentDoc) => {
      if (viewWidth === targetDoc.width && viewHeight === targetDoc.height) return;
      const scale = Math.min(viewWidth / targetDoc.width, viewHeight / targetDoc.height);
      const offsetX = Math.round((viewWidth - targetDoc.width * scale) / 2);
      const offsetY = Math.round((viewHeight - targetDoc.height * scale) / 2);
      await bounded(
        page.evaluate(
          ({ scale, offsetX, offsetY }) => {
            const doc = (
              globalThis as unknown as {
                document?: {
                  getElementById(id: string): { style: Record<string, string> } | null;
                  body: { style: Record<string, string> };
                };
              }
            ).document;
            const root = doc?.getElementById('root');
            if (root) {
              root.style.transformOrigin = '0 0';
              root.style.transform = `translate(${offsetX}px, ${offsetY}px) scale(${scale})`;
            }
            if (doc?.body) doc.body.style.background = '#000';
          },
          { scale, offsetX, offsetY },
        ),
      );
    };
    progress.stage = 'navigate';
    await bounded(page.goto({ url, timeout: timeoutMs }));
    await applyScale(currentDoc);
    async function update(
      nextBundle: NativeCompositionBundle,
      updateSignal?: AbortSignal,
    ): Promise<boolean> {
      signal = updateSignal;
      progress.stage = 'navigate';
      if (closed) return false;
      const nextDoc = nextBundle.documents[nextBundle.root];
      if (!nextDoc || nextDoc.width !== currentDoc.width || nextDoc.height !== currentDoc.height)
        return false;
      const nextSig = staticSig(nextBundle);
      if (nextSig === currentSig) {
        const updated = await bounded(
          page.evaluate((docsJson) => {
            type CompositionUpdateWindow = {
              __compositionUpdateDocs?: (nextDocs: Record<string, unknown>) => boolean;
              __compositionResult?: { frame?: number; ready?: boolean; error?: string } | null;
            };
            const w = globalThis as unknown as CompositionUpdateWindow;
            if (typeof w.__compositionUpdateDocs !== 'function') return false;
            w.__compositionResult = null;
            return (
              w.__compositionUpdateDocs(JSON.parse(docsJson) as Record<string, unknown>) !== false
            );
          }, JSON.stringify(nextBundle.documents)),
        );
        if (!updated) return false;
        currentDoc = nextDoc;
        return true;
      }
      currentHtml = compositionPreviewHtml(nextBundle);
      currentDoc = nextDoc;
      currentSig = nextSig;
      admitted = false;
      await bounded(page.goto({ url, timeout: timeoutMs }));
      await applyScale(currentDoc);
      return true;
    }
    let frameSeq = 0;
    async function frame(frame: number, captureOpts: FrameCaptureOptions = {}) {
      if (closed) throw Error('预览已关闭');
      if (
        !Number.isInteger(frame) ||
        frame < 0 ||
        frame >= Math.ceil(currentDoc.duration * currentDoc.fps)
      )
        throw Error('帧号超出合成范围');
      const seq = ++frameSeq;
      signal = captureOpts.signal;
      progress.frame = frame;
      progress.seq = seq;
      progress.stage = 'wait-init';
      const format = captureOpts.format === 'jpeg' ? 'jpeg' : 'png';
      const rawQuality =
        typeof captureOpts.quality === 'number' && Number.isFinite(captureOpts.quality)
          ? captureOpts.quality
          : 85;
      const quality =
        format === 'jpeg' ? Math.max(10, Math.min(100, Math.round(rawQuality))) : undefined;
      const targetLayerId =
        typeof captureOpts.layerId === 'string' && captureOpts.layerId.trim()
          ? captureOpts.layerId.trim()
          : undefined;
      return bounded(
        (async () => {
          await page.evaluate(
            async ({ frame, seq, layerId }) => {
              type CompositionPageWindow = {
                __compositionSeek?: (frame: number, seq?: number, layerId?: string) => void;
                __compositionResult?: {
                  frame?: number;
                  seq?: number;
                  layerId?: string;
                  ready?: boolean;
                  error?: string;
                } | null;
              };
              const w = globalThis as unknown as CompositionPageWindow;
              for (let i = 0; i < 200 && !w.__compositionSeek; i++) {
                if (w.__compositionResult?.error) throw Error(w.__compositionResult.error);
                await new Promise((r) => setTimeout(r, 20));
              }
              if (!w.__compositionSeek) throw Error('原生预览未初始化');
              w.__compositionResult = null;
              w.__compositionSeek(frame, seq, layerId ?? undefined);
              // React 同值 setState 不重渲染，初始帧通过已经加载的结果恢复。
            },
            { frame, seq, layerId: targetLayerId ?? null },
          );
          progress.stage = 'seek-render';
          for (let i = 0; i < 500; i++) {
            if (closed) throw Error('预览已关闭');
            const state = await page.evaluate(() => {
              type CompositionPageWindow = {
                __compositionResult?: {
                  frame?: number;
                  seq?: number;
                  layerId?: string;
                  ready?: boolean;
                  error?: string;
                } | null;
              };
              return (globalThis as unknown as CompositionPageWindow).__compositionResult ?? null;
            });
            if (state?.error) throw Error(state.error);
            if (
              state?.ready &&
              state.frame === frame &&
              state.seq === seq &&
              (state.layerId ?? undefined) === targetLayerId
            ) {
              progress.stage = 'capture';
              const screenshotParams: Record<string, unknown> = { format };
              if (quality !== undefined) screenshotParams.quality = quality;
              const result = await (
                page._client().send as unknown as (
                  m: string,
                  p: Record<string, unknown>,
                ) => Promise<{ value: { data: string } }>
              )('Page.captureScreenshot', screenshotParams);
              return Buffer.from(result.value.data, 'base64');
            }
            await new Promise((r) => setTimeout(r, 20));
          }
          throw Error('原生预览超过执行时限 ' + renderDiagnostic(progress));
        })(),
      );
    }
    signal = undefined;
    return { frame, update, close };
  } catch (e) {
    await close();
    throw e;
  }
}
