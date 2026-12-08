import assert from 'node:assert/strict';
import * as nodeChildProcess from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import { createRequire, syncBuiltinESMExports } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { parseComposition } from '../src/remotion/document.ts';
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
  readBrowserCommandLine,
  sanitizeChromiumArgs,
  startLoopbackIsolationProxy,
  UnisolatedBrowserLaunchError,
  withChromiumLaunchGuard,
} from '../src/host/export/remotion/runtime.ts';
import {
  copyFileChunkedCancellable,
  createRemotionExecutor,
  RenderOutputConflictError,
  RenderQueue,
  resolveEncoding,
} from '../src/render-queue.ts';
import { runOneShotExport } from '../src/remotion-runner.ts';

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

const MP4_FIXTURE = Buffer.concat([
  Buffer.from([0x00, 0x00, 0x00, 0x18]),
  Buffer.from('ftypmp42'),
  Buffer.from([0x00, 0x00, 0x00, 0x00]),
  Buffer.from('mp42isom-temp-output'),
]);

function writeTextComposition(ws: string): void {
  fs.writeFileSync(
    path.join(ws, 'main.composition.json'),
    JSON.stringify({
      ...compositionDocument,
      sources: { title: { kind: 'text', text: 'Temp' } },
      layers: [{ id: 'title', name: 'Title', time: { start: 0, duration: 1 }, source: 'title' }],
      duration: 1,
    }),
  );
}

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

test('standalone export renders to a private temp file and preserves an existing export on render failure', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-standalone-fail-'));
  const ws = path.join(base, 'ws');
  fs.mkdirSync(path.join(ws, 'out'), { recursive: true });
  try {
    const hostBundle = createPrebuiltBundleDir(base, 'host-bundle');
    writeTextComposition(ws);
    const finalPath = path.join(ws, 'out', 'final.mp4');
    fs.writeFileSync(finalPath, 'existing-export');
    let renderedTo: string | undefined;
    let renderCalls = 0;
    const executor = createRemotionExecutor({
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
          renderCalls += 1;
          renderedTo = outputLocation;
          assert.notEqual(
            path.resolve(outputLocation),
            path.resolve(finalPath),
            'renderer must never receive the existing final export path',
          );
          assert.match(path.basename(path.dirname(outputLocation)), /^\.render-/);
          fs.writeFileSync(outputLocation, 'partial-invalid-bytes');
          throw new Error('fixture: renderer crashed mid-write');
        },
      }),
    });

    const result = await runOneShotExport(
      {
        protocol_version: 1,
        job_id: 'job_standalone_fail',
        workspace_id: 'ws_standalone_fail',
        root_path: ws,
        composition_id: 'main',
        output_rel_path: 'out/final.mp4',
      },
      { executor },
    );

    assert.equal(result.ok, false);
    assert.match(result.error ?? '', /renderer crashed mid-write/);
    assert.ok(renderCalls >= 1, 'renderer attempts must use the private temp path');
    assert.equal(fs.readFileSync(finalPath, 'utf8'), 'existing-export');
    assert.ok(renderedTo);
    const failedRenderPath = renderedTo as string;
    assert.equal(fs.existsSync(path.dirname(failedRenderPath)), false, 'temp render dir must be cleaned');
    const leftovers = fs.readdirSync(path.join(ws, 'out')).filter((name) => name.startsWith('.render-'));
    assert.deepEqual(leftovers, []);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('standalone export atomically publishes a completed temp render over the final output', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-standalone-ok-'));
  const ws = path.join(base, 'ws');
  fs.mkdirSync(path.join(ws, 'out'), { recursive: true });
  try {
    const hostBundle = createPrebuiltBundleDir(base, 'host-bundle');
    writeTextComposition(ws);
    const finalPath = path.join(ws, 'out', 'final.mp4');
    fs.writeFileSync(finalPath, 'existing-export');
    let renderedTo: string | undefined;
    const executor = createRemotionExecutor({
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
          renderedTo = outputLocation;
          assert.notEqual(path.resolve(outputLocation), path.resolve(finalPath));
          assert.equal(
            fs.readFileSync(finalPath, 'utf8'),
            'existing-export',
            'existing export must stay untouched until the atomic rename',
          );
          fs.writeFileSync(outputLocation, MP4_FIXTURE);
        },
      }),
    });

    const result = await runOneShotExport(
      {
        protocol_version: 1,
        job_id: 'job_standalone_ok',
        workspace_id: 'ws_standalone_ok',
        root_path: ws,
        composition_id: 'main',
        output_rel_path: 'out/final.mp4',
      },
      { executor },
    );

    assert.equal(result.ok, true, result.error);
    assert.deepEqual(fs.readFileSync(finalPath), MP4_FIXTURE);
    assert.ok(renderedTo);
    const successfulRenderPath = renderedTo as string;
    assert.equal(fs.existsSync(path.dirname(successfulRenderPath)), false);
    const leftovers = fs.readdirSync(path.join(ws, 'out')).filter((name) => name.startsWith('.render-'));
    assert.deepEqual(leftovers, []);
    const journals = fs.readdirSync(path.join(ws, 'out')).filter((name) => name.includes('publish-intent'));
    assert.deepEqual(journals, []);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('staging export renders to a private temp file before renaming to staging_output_path', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-staging-temp-'));
  const ws = path.join(base, 'ws');
  const staging = path.join(base, 'render-staging', 'job_temp_stage', 'job_temp_stage.mp4');
  fs.mkdirSync(ws, { recursive: true });
  try {
    const hostBundle = createPrebuiltBundleDir(base, 'host-bundle');
    writeTextComposition(ws);
    let renderedTo: string | undefined;
    const executor = createRemotionExecutor({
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
          renderedTo = outputLocation;
          assert.notEqual(path.resolve(outputLocation), path.resolve(staging));
          assert.equal(fs.existsSync(staging), false, 'staging leaf must not exist during render');
          assert.match(path.basename(path.dirname(outputLocation)), /^\.render-/);
          fs.writeFileSync(outputLocation, MP4_FIXTURE);
        },
      }),
    });

    const result = await runOneShotExport(
      {
        protocol_version: 1,
        job_id: 'job_temp_stage',
        workspace_id: 'ws_temp_stage',
        root_path: ws,
        composition_id: 'main',
        output_rel_path: 'out/final.mp4',
        staging_output_path: staging,
      },
      { executor },
    );

    assert.equal(result.ok, true, result.error);
    assert.equal(result.job?.output_path, staging);
    assert.deepEqual(fs.readFileSync(staging), MP4_FIXTURE);
    assert.equal(fs.existsSync(path.join(ws, 'out')), false);
    assert.ok(renderedTo);
    const stagedRenderPath = renderedTo as string;
    assert.equal(fs.existsSync(path.dirname(stagedRenderPath)), false);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('crash-relaunch guard rewrites raw Remotion Chromium argv and aborts unisolated launches', async () => {
  const proxy = await startLoopbackIsolationProxy('http://127.0.0.1:9');
  const requireForTest = createRequire(import.meta.url);
  const cjsChildProcess = requireForTest('node:child_process') as {
    spawn: (...args: any[]) => any;
  };
  const originalSpawn = cjsChildProcess.spawn;
  const captured: Array<{ command: string; args: string[] }> = [];
  const fakeChild: any = { pid: 424242, on: () => fakeChild, once: () => fakeChild, kill: () => true, unref: () => fakeChild };
  const fakeChrome = path.join(os.tmpdir(), 'chrome.exe');
  const rawRemotionRelaunchArgs = [
    'about:blank',
    '--disable-dev-shm-usage',
    '--no-proxy-server',
    "--proxy-server='direct://'",
    '--proxy-bypass-list=*',
    '--no-sandbox',
    '--disable-setuid-sandbox',
    '--disable-web-security',
    '--allow-running-insecure-content',
    '--ignore-certificate-errors',
    '--host-resolver-rules=MAP * ~NOTFOUND',
    '--disable-features=Translate,LocalNetworkAccessChecks',
    '--headless=old',
    '--remote-debugging-port=0',
    '--user-data-dir=C:\\temp\\relaunch-profile',
  ];
  try {
    cjsChildProcess.spawn = ((command: string, args?: readonly string[]) => {
      captured.push({ command, args: [...(args ?? [])] });
      return fakeChild;
    }) as any;
    syncBuiltinESMExports();

    await withChromiumLaunchGuard(
      {
        allowedOriginUrl: 'http://127.0.0.1:9',
        proxyUrl: proxy.proxyUrl,
        sandboxPolicy: { sandboxEnabled: true, fallbackLogged: false },
      },
      async () => {
        // Simulate Remotion's crash-replacement launcher going through its ESM import.
        nodeChildProcess.spawn(fakeChrome, rawRemotionRelaunchArgs, { stdio: 'ignore' });
        // Remotion 4.0.541 wraps Chromium with setpriv on Linux; the guard must inspect argv.
        const setprivCommand = process.platform === 'win32' ? 'setpriv.exe' : '/usr/bin/setpriv';
        nodeChildProcess.spawn(
          setprivCommand,
          ['--pdeathsig', 'SIGKILL', fakeChrome, ...rawRemotionRelaunchArgs],
          { stdio: 'ignore' },
        );
      },
    );

    assert.equal(captured.length, 2);
    assert.equal(captured[0].command, fakeChrome);
    const args = captured[0].args;
    const joined = args.join(' ');
    for (const forbidden of ['--no-sandbox', '--disable-setuid-sandbox', '--no-proxy-server', '--disable-web-security', '--allow-running-insecure-content', '--ignore-certificate-errors']) {
      assert.equal(args.includes(forbidden), false, `${forbidden} leaked into ${joined}`);
    }
    assert.equal(args.some((arg) => arg.includes('direct://')), false, joined);
    assert.equal(args.includes('--proxy-bypass-list=*'), false, joined);
    assert.ok(args.includes(`--proxy-server=${proxy.proxyUrl}`), joined);
    assert.ok(args.includes('--proxy-bypass-list=127.0.0.1;localhost;[::1]'), joined);
    assert.ok(
      args.some((arg) => arg.startsWith('--host-resolver-rules=MAP * ~NOTFOUND')),
      joined,
    );

    const wrapped = captured[1];
    const wrappedJoined = wrapped.args.join(' ');
    assert.deepEqual(wrapped.args.slice(0, 3), ['--pdeathsig', 'SIGKILL', fakeChrome]);
    const wrappedChromeIndex = wrapped.args.indexOf(fakeChrome);
    assert.ok(wrapped.args.indexOf(`--proxy-server=${proxy.proxyUrl}`) > wrappedChromeIndex);
    assert.ok(wrapped.args.findIndex((arg) => arg.startsWith('--host-resolver-rules=')) > wrappedChromeIndex);
    assert.equal(wrapped.command, process.platform === 'win32' ? 'setpriv.exe' : '/usr/bin/setpriv');
    assert.ok(wrapped.args.includes(fakeChrome) && !wrappedJoined.includes('--no-sandbox'), wrappedJoined);
    assert.equal(wrappedJoined.includes('direct://'), false);
    assert.ok(wrappedJoined.includes(`--proxy-server=${proxy.proxyUrl}`));
    assert.ok(wrappedJoined.includes('--host-resolver-rules=MAP * ~NOTFOUND'));

    await assert.rejects(
      withChromiumLaunchGuard({ proxyUrl: 'http://203.0.113.5:9' }, async () => {
        nodeChildProcess.spawn(fakeChrome, ['--no-sandbox'], { stdio: 'ignore' });
      }),
      (error: unknown) => error instanceof UnisolatedBrowserLaunchError,
      'a launch that cannot satisfy the isolation policy must abort instead of spawning',
    );
    assert.equal(captured.length, 2, 'aborted launch must never reach the raw spawner');
  } finally {
    cjsChildProcess.spawn = originalSpawn;
    syncBuiltinESMExports();
    await proxy.close();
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

    // Read the live browser's actual argv through CDP. The pre-constructed spawnArgs
    // are not evidence: if the pinned browser cannot report its command line, fail.
    const actualArgs = await readBrowserCommandLine(launched.browser);
    if (!actualArgs || actualArgs.length === 0) {
      assert.fail(
        'Browser.getBrowserCommandLine did not return the live Chromium argv; refusing to fall back to spawnArgs',
      );
    }
    const liveArgs = actualArgs as string[];

    const joined = liveArgs.join(' ');
    assert.equal(
      liveArgs.some((a) => a === '--no-sandbox' || a === '--disable-setuid-sandbox' || a === '--no-zygote'),
      false,
      `insecure sandbox-disabling flag found in live Chromium args: ${joined}`,
    );
    assert.equal(
      liveArgs.some((a) => a === '--no-proxy-server' || a.includes('direct://') || a === '--proxy-bypass-list=*'),
      false,
      `proxy-bypass flag found in live Chromium args: ${joined}`,
    );
    assert.ok(
      liveArgs.some((a) => a.startsWith('--host-resolver-rules=MAP * ~NOTFOUND')),
      `missing host-resolver-rules in live Chromium args: ${joined}`,
    );
    assert.ok(
      liveArgs.includes(`--proxy-server=${proxy.proxyUrl}`),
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

      // Attempt live non-loopback outbound traffic from inside the renderer page.
      // An HTTP proxy request must produce a real 403 response recorded by the proxy;
      // a DNS/network exception alone is never accepted as proof of isolation.
      const outboundIp = '203.0.113.10';
      const outboundUrl = `http://${outboundIp}/outbound-probe`;
      const httpOutcome = await page.evaluate(async (url: string) => {
        try {
          const response = await fetch(url, { mode: 'no-cors' });
          return {
            threw: false,
            type: response.type,
            status: response.status,
            ok: response.ok,
            error: '',
          };
        } catch (error) {
          return {
            threw: true,
            type: '',
            status: -1,
            ok: false,
            error: String(error),
          };
        }
      }, outboundUrl);
      assert.equal(
        httpOutcome.threw,
        false,
        `browser must receive the isolation proxy 403 instead of an arbitrary network exception: ${JSON.stringify(httpOutcome)}`,
      );
      assert.equal(httpOutcome.type, 'opaque');
      assert.equal(httpOutcome.status, 0);
      assert.equal(httpOutcome.ok, false);
      const httpDenial = proxy.blockedAttempts.find(
        (attempt) => attempt.method === 'GET' && attempt.target.includes(outboundIp),
      );
      assert.ok(
        httpDenial,
        `expected a recorded non-loopback proxy denial, got ${JSON.stringify(proxy.blockedAttempts)}`,
      );
      assert.equal(httpDenial.reason, 'non-loopback outbound HTTP blocked');

      // A CONNECT tunnel must be recorded as a denial before the socket is destroyed;
      // the fetch rejection is only corroboration, not the isolation proof.
      const httpsOutcome = await page.evaluate(async (url: string) => {
        try {
          await fetch(url, { mode: 'no-cors' });
          return { threw: false, error: '' };
        } catch (error) {
          return { threw: true, error: String(error) };
        }
      }, `https://${outboundIp}/outbound-probe`);
      assert.equal(
        httpsOutcome.threw,
        true,
        `expected the CONNECT tunnel to be destroyed, got ${JSON.stringify(httpsOutcome)}`,
      );
      const connectDenial = proxy.blockedAttempts.find(
        (attempt) => attempt.method === 'CONNECT' && attempt.target.startsWith(`${outboundIp}:`),
      );
      assert.ok(
        connectDenial,
        `expected a recorded CONNECT denial, got ${JSON.stringify(proxy.blockedAttempts)}`,
      );
      assert.equal(connectDenial.reason, 'outbound CONNECT tunnel blocked');
    } finally {
      await page.close().catch(() => {});
    }
  } finally {
    await launched?.close();
    await proxy.close();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});
