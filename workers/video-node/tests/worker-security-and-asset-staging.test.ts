import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseComposition } from '../nodes/composition/shared/document.ts';
import {
  assertPathWithinRoot,
  openVerifiedRegularFile,
  PathGuardError,
  resolveSafeWorkspacePath,
} from '../src/path-guard.ts';
import {
  assertLoopbackServeUrl,
  chromeExecutable,
  chromiumOptions,
  launchIsolatedBrowser,
  sanitizeChromiumArgs,
  startLoopbackIsolationProxy,
} from '../src/host/export/remotion/runtime.ts';
import {
  copyFileChunkedCancellable,
  createRemotionExecutor,
  RenderOutputConflictError,
  RenderQueue,
  resolveEncoding,
} from '../src/render-queue.ts';
import {
  parseRunnerRequest,
  runOneShotExport,
  RunnerInputError,
  type RemotionRunnerResult,
} from '../src/remotion-runner.ts';

const WORKER_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const RUNNER_ENTRY = path.join(WORKER_ROOT, 'src', 'remotion-runner.ts');

function collectTsFiles(dir: string): string[] {
  const out: string[] = [];
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...collectTsFiles(full));
    } else if (entry.isFile() && /\.(ts|tsx)$/.test(entry.name)) {
      out.push(full);
    }
  }
  return out;
}

function createPrebuiltBundleDir(rootDir: string, name = 'dist-bundle'): string {
  const bundleDir = path.join(rootDir, name);
  fs.mkdirSync(bundleDir, { recursive: true });
  fs.writeFileSync(path.join(bundleDir, 'index.html'), '<html></html>');
  fs.writeFileSync(path.join(bundleDir, 'bundle.js'), 'console.log("ok");');
  fs.writeFileSync(path.join(bundleDir, 'vw-bundle.json'), JSON.stringify({ format: 1 }));
  return bundleDir;
}

const compositionDocument = {
  version: 1,
  id: 'main',
  name: 'Main',
  width: 1920,
  height: 1080,
  fps: 30,
  duration: 5,
  sources: {
    bg: { kind: 'image', path: 'assets/bg.png' },
  },
  layers: [
    {
      id: 'bg',
      name: 'Background',
      time: { start: 0, duration: 5 },
      source: 'bg',
    },
  ],
};

test('remotion executor rejects non-per-job staging paths and invalid rendered container headers', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-stage-container-'));
  const ws = path.join(base, 'ws');
  fs.mkdirSync(ws, { recursive: true });
  try {
    const hostBundle = createPrebuiltBundleDir(base, 'host-bundle');
    const doc = {
      ...compositionDocument,
      sources: { title: { kind: 'text', text: 'Hdr' } },
      layers: [{ id: 'title', name: 'Title', time: { start: 0, duration: 1 }, source: 'title' }],
      duration: 1,
    };
    fs.writeFileSync(path.join(ws, 'main.composition.json'), JSON.stringify(doc));

    // Staging outside a per-job private subdir is rejected.
    const sharedStaging = await runOneShotExport({
      protocol_version: 1,
      job_id: 'job_priv',
      workspace_id: 'ws_priv',
      root_path: ws,
      composition_id: 'main',
      output_rel_path: 'out/final.mp4',
      staging_output_path: path.join(base, 'shared', 'job_priv.mp4'),
    });
    assert.equal(sharedStaging.ok, false);
    assert.ok(sharedStaging.error && sharedStaging.error.includes('per-job private'));

    // Non-container garbage bytes are rejected by container header validation.
    const garbageExecutor = createRemotionExecutor({
      resolveBundle: async () => hostBundle,
      loadRenderer: async () => ({
        selectComposition: async ({ id }) => ({
          id,
          width: 1280,
          height: 720,
          fps: 30,
          durationInFrames: 30,
        }),
        renderMedia: async ({ outputLocation }) => {
          fs.writeFileSync(outputLocation, 'not-a-valid-mp4-container');
        },
      }),
    });
    const invalidMedia = await runOneShotExport(
      {
        protocol_version: 1,
        job_id: 'job_bad_hdr',
        workspace_id: 'ws_bad_hdr',
        root_path: ws,
        composition_id: 'main',
        output_rel_path: 'out/bad.mp4',
      },
      { executor: garbageExecutor },
    );
    assert.equal(invalidMedia.ok, false);
    assert.ok(invalidMedia.error && invalidMedia.error.includes('ISO BMFF'));
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('worker rejects workspace-local JS bundles by default and hardens Chromium flags and serveUrl origins', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-sandbox-sec-'));
  const ws = path.join(base, 'ws');
  fs.mkdirSync(ws, { recursive: true });
  try {
    // 1. Chromium options and arg sanitization strip --no-sandbox / disable-web-security and lock host rules to loopback.
    const opts = chromiumOptions('http://127.0.0.1:43210');
    assert.equal(opts.ignoreCertificateErrors, false);
    assert.equal(opts.enableMultiProcessOnLinux, true);
    assert.equal(opts.disableWebSecurity, false);
    assert.equal(opts.allowFileAccessFromFiles, false);
    assert.ok(opts.hostResolverRules?.includes('MAP * ~NOTFOUND'));
    assert.ok(opts.hostResolverRules?.includes('EXCLUDE 127.0.0.1'));

    const sanitized = sanitizeChromiumArgs(
      ['--no-sandbox', '--disable-web-security', '--allow-file-access-from-files', '--headless=new'],
      'http://127.0.0.1:43210',
    );
    assert.equal(sanitized.some((a) => a.includes('--no-sandbox')), false);
    assert.equal(sanitized.some((a) => a.includes('--disable-web-security')), false);
    assert.equal(sanitized.some((a) => a.includes('--allow-file-access-from-files')), false);
    assert.ok(sanitized.includes('--headless=new'));
    assert.ok(sanitized.some((a) => a.startsWith('--host-resolver-rules=MAP * ~NOTFOUND')));

    assert.throws(() => assertLoopbackServeUrl('https://evil.example.com/bundle'), /non-loopback/);
    assert.throws(() => assertLoopbackServeUrl('file:///etc/passwd'), /disallowed serveUrl protocol/);
    assert.ok(assertLoopbackServeUrl('http://127.0.0.1:3000/index.html'));

    // 2. Project-local executable entries / bundles inside ws are rejected by default.
    const wsBundle = createPrebuiltBundleDir(ws, 'dist-bundle');
    const rejectedBundleExec = createRemotionExecutor({
      loadRenderer: async () => ({
        selectComposition: async ({ id }) => ({ id, width: 1280, height: 720, fps: 30, durationInFrames: 30 }),
        renderMedia: async () => {},
      }),
    });
    const queue = new RenderQueue(1, rejectedBundleExec);
    const { completion: c1 } = queue.enqueue({
      job_id: 'job_reject_ws_bundle',
      workspace_id: 'ws_sec',
      root_path: ws,
      composition_id: 'dist-bundle',
      output_rel_path: 'out/evil.mp4',
    });
    const r1 = await c1;
    assert.equal(r1.status, 'failed');
    assert.ok(r1.error?.includes('Untrusted project executable'));

    // Even with main.composition.json, a bundle path pointing inside ws is rejected unless explicitly authorized.
    const doc = {
      ...compositionDocument,
      sources: { title: { kind: 'text', text: 'Sec' } },
      layers: [{ id: 'title', name: 'Title', time: { start: 0, duration: 1 }, source: 'title' }],
      duration: 1,
    };
    fs.writeFileSync(path.join(ws, 'main.composition.json'), JSON.stringify(doc));
    const insideBundleExecutor = createRemotionExecutor({
      resolveBundle: async () => wsBundle,
      loadRenderer: async () => ({
        selectComposition: async ({ id }) => ({ id, width: 1280, height: 720, fps: 30, durationInFrames: 30 }),
        renderMedia: async () => {},
      }),
    });
    const { completion: c2 } = new RenderQueue(1, insideBundleExecutor).enqueue({
      job_id: 'job_reject_inside_bundle',
      workspace_id: 'ws_sec',
      root_path: ws,
      composition_id: 'main',
      output_rel_path: 'out/evil2.mp4',
    });
    const r2 = await c2;
    assert.equal(r2.status, 'failed');
    assert.ok(r2.error?.includes('inside project workspace'));
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('path guard blocks .git, .meridian, and .vw segments case-insensitively and with NTFS suffixes', () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-reserved-dirs-'));
  const ws = path.join(base, 'ws');
  fs.mkdirSync(ws, { recursive: true });
  try {
    for (const rel of [
      '.git/config',
      '.GIT/HEAD',
      'nested/.Git/hooks/pre-commit',
      '.git./config',
      '.git::$DATA/x',
      '.meridian/state.json',
      '.VW/cache.json',
    ]) {
      assert.throws(() => resolveSafeWorkspacePath(ws, rel), PathGuardError, `expected reject for ${rel}`);
    }
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('chunked asset staging enforces byte caps and aborts mid-transfer on AbortSignal', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-chunk-copy-'));
  const ws = path.join(base, 'ws');
  const stage = path.join(base, 'stage');
  fs.mkdirSync(ws, { recursive: true });
  fs.mkdirSync(stage, { recursive: true });
  try {
    const big = Buffer.alloc(128 * 1024, 0x42);
    fs.writeFileSync(path.join(ws, 'big.png'), big);

    // 1. Per-file byte cap rejects oversized media before buffering into memory.
    const openedCap = await openVerifiedRegularFile(ws, 'big.png');
    try {
      await assert.rejects(
        () =>
          copyFileChunkedCancellable(openedCap.handle, path.join(stage, '0.png'), {
            maxFileBytes: 32 * 1024,
            remainingJobBytes: 1024 * 1024,
            chunkBytes: 8 * 1024,
          }),
        /per-file byte cap/,
      );
      assert.equal(fs.existsSync(path.join(stage, '0.png')), false);
    } finally {
      await openedCap.handle.close();
    }

    // 2. AbortSignal cancels mid-transfer between chunks and cleans partial staging file.
    const ac = new AbortController();
    const openedAbort = await openVerifiedRegularFile(ws, 'big.png');
    const origRead = openedAbort.handle.read.bind(openedAbort.handle);
    let reads = 0;
    openedAbort.handle.read = (async (...args: Parameters<typeof origRead>) => {
      reads += 1;
      if (reads === 2) {
        ac.abort();
      }
      return origRead(...args);
    }) as typeof openedAbort.handle.read;
    try {
      await assert.rejects(
        () =>
          copyFileChunkedCancellable(openedAbort.handle, path.join(stage, '1.png'), {
            signal: ac.signal,
            maxFileBytes: 1024 * 1024,
            remainingJobBytes: 1024 * 1024,
            chunkBytes: 16 * 1024,
          }),
        /cancelled/,
      );
      assert.equal(reads, 2);
      assert.equal(fs.existsSync(path.join(stage, '1.png')), false);
    } finally {
      await openedAbort.handle.close();
    }
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('real Chromium launch via @remotion/renderer strips --no-sandbox, sets proxy/host rules, and blocks live non-loopback outbound requests', async () => {
  const renderer = (await import('@remotion/renderer')) as {
    selectComposition: (opts: any) => Promise<any>;
    RenderInternals?: any;
  };
  assert.ok(
    renderer.RenderInternals?.HeadlessBrowser?.create,
    'expected real @remotion/renderer RenderInternals.HeadlessBrowser.create',
  );

  // Start a local loopback bundle/test server for the real browser to visit.
  const server = http.createServer((req, res) => {
    if (req.url === '/ok') {
      res.writeHead(200, { 'Content-Type': 'text/html' });
      res.end('<html><body><div id="status">loopback-ok</div></body></html>');
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()));
  const addr = server.address();
  assert.ok(addr && typeof addr !== 'string');
  const originUrl = `http://127.0.0.1:${addr.port}`;

  const proxy = await startLoopbackIsolationProxy(originUrl);
  let launched: Awaited<ReturnType<typeof launchIsolatedBrowser>> | undefined;
  try {
    const execPath = chromeExecutable();
    assert.ok(execPath, 'expected a real Chromium/Chrome executable for live isolation verification');

    launched = await launchIsolatedBrowser({
      rendererModule: renderer,
      chromiumOptions: chromiumOptions(originUrl),
      browserExecutable: execPath,
      allowedOriginUrl: originUrl,
      proxyUrl: proxy.proxyUrl,
    });

    // Inspect BOTH the launcher argv and the live browser's actual command line via CDP.
    const cdpArgsRes = await launched.browser.connection?.send?.('Browser.getBrowserCommandLine');
    const actualArgs: string[] = Array.isArray(cdpArgsRes?.value?.arguments)
      ? cdpArgsRes.value.arguments
      : launched.spawnArgs;

    const joined = actualArgs.join(' ');
    assert.equal(
      actualArgs.some((a) => a === '--no-sandbox' || a === '--disable-setuid-sandbox' || a === '--no-zygote'),
      false,
      `insecure sandbox-disabling flag found in live Chromium args: ${joined}`,
    );
    assert.equal(
      actualArgs.some((a) => a === '--no-proxy-server' || a.includes('direct://') || a === '--proxy-bypass-list=*'),
      false,
      `proxy-bypass flag found in live Chromium args: ${joined}`,
    );
    assert.ok(
      actualArgs.some((a) => a.startsWith('--host-resolver-rules=MAP * ~NOTFOUND')),
      `missing host-resolver-rules in live Chromium args: ${joined}`,
    );
    assert.ok(
      actualArgs.includes(`--proxy-server=${proxy.proxyUrl}`),
      `missing loopback isolation --proxy-server in live Chromium args: ${joined}`,
    );

    const page = await launched.browser.newPage({
      context: () => null,
      logLevel: 'error',
      indent: false,
      pageIndex: 0,
      onBrowserLog: null,
      onLog: () => {},
    });
    try {
      await page.goto({ url: `${originUrl}/ok`, timeout: 10000 });
      const loopbackText = await page.evaluate(() => document.getElementById('status')?.textContent ?? '');
      assert.equal(loopbackText, 'loopback-ok');

      // Attempt live non-loopback outbound fetch from inside the Chromium renderer page.
      const outboundOutcome = await page.evaluate(async () => {
        try {
          const resp = await fetch('http://example.com:80/outbound-probe');
          return { blocked: !resp.ok, status: resp.status };
        } catch (err) {
          return { blocked: true, error: String(err) };
        }
      });
      assert.equal(
        outboundOutcome.blocked,
        true,
        `expected outbound fetch to be blocked, got ${JSON.stringify(outboundOutcome)}`,
      );
    } finally {
      await page.close().catch(() => {});
    }
  } finally {
    await launched?.close();
    await proxy.close();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});
