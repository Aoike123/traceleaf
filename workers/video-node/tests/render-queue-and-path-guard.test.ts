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

test('RenderQueue clamps concurrency to 1..=2 and caps peak active jobs without deadlock', async () => {
  assert.equal(new RenderQueue(0).limit, 1);
  assert.equal(new RenderQueue(10).limit, 2);

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-rq-'));
  try {
    const queue = new RenderQueue(2);
    const gates: Array<() => void> = [];
    const startedIds: string[] = [];

    const makeExecutor = (id: string) => async () => {
      startedIds.push(id);
      await new Promise<void>((resolve) => gates.push(resolve));
      return { outputPath: path.join(tmp, `${id}.mp4`) };
    };

    const jobs = ['j1', 'j2', 'j3', 'j4'].map((id) =>
      queue.enqueue(
        {
          job_id: id,
          workspace_id: 'ws_1',
          root_path: tmp,
          output_rel_path: `${id}.mp4`,
        },
        makeExecutor(id),
      ),
    );

    await new Promise((r) => setTimeout(r, 20));
    assert.equal(queue.stats().active, 2);
    assert.equal(queue.stats().queued, 2);
    assert.equal(startedIds.length, 2);

    while (gates.length > 0 || queue.stats().active > 0) {
      const release = gates.shift();
      if (release) release();
      await new Promise((r) => setTimeout(r, 15));
    }

    const done = await Promise.all(jobs.map((j) => j.completion));
    assert.equal(done.every((r) => r.status === 'completed'), true);
    assert.equal(queue.stats().peak_active, 2);
    assert.equal(queue.stats().completed, 4);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('RenderQueue reports a descriptive failure when the renderer is absent', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-remotion-'));
  const tmp = path.join(base, 'ws');
  fs.mkdirSync(tmp, { recursive: true });
  try {
    const hostBundle = createPrebuiltBundleDir(base, 'host-bundle');
    const doc = {
      ...compositionDocument,
      sources: { title: { kind: 'text', text: 'Absent' } },
      layers: [{ id: 'title', name: 'Title', time: { start: 0, duration: 2 }, source: 'title' }],
      duration: 2,
    };
    fs.writeFileSync(path.join(tmp, 'main.composition.json'), JSON.stringify(doc));
    const queue = new RenderQueue(2, createRemotionExecutor({
      resolveBundle: async () => hostBundle,
      loadRenderer: async () => { throw new Error('fixture: missing renderer'); },
    }));
    const { completion } = queue.enqueue({
      job_id: 'ren_real_runtime',
      workspace_id: 'ws_rt',
      root_path: tmp,
      composition_id: 'main',
      output_rel_path: 'out/final.mp4',
    });
    const finalRecord = await completion;
    assert.equal(finalRecord.status, 'failed');
    assert.ok(finalRecord.error && finalRecord.error.includes('@remotion/renderer'));
    assert.notEqual(finalRecord.error, 'remotion_renderer_not_attached');
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('Gate 4: export path validation blocks symlinks escaping root and TOCTOU parent swaps', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-sym-'));
  const ws = path.join(base, 'ws');
  const outside = path.join(base, 'outside');
  fs.mkdirSync(ws, { recursive: true });
  fs.mkdirSync(outside, { recursive: true });
  fs.mkdirSync(path.join(ws, 'exports'), { recursive: true });
  fs.mkdirSync(path.join(ws, '.meridian'), { recursive: true });
  fs.mkdirSync(path.join(ws, '.vw'), { recursive: true });

  const dirLinkType = process.platform === 'win32' ? 'junction' : 'dir';
  fs.symlinkSync(outside, path.join(ws, 'exports', 'escape'), dirLinkType);
  fs.symlinkSync(path.join(ws, '.meridian'), path.join(ws, 'exports', 'hidden-meridian'), dirLinkType);
  fs.symlinkSync(path.join(ws, '.vw'), path.join(ws, 'exports', 'hidden-vw'), dirLinkType);

  const hostBundle = createPrebuiltBundleDir(base, 'host-bundle');
  const doc = {
    ...compositionDocument,
    sources: { title: { kind: 'text', text: 'TOCTOU' } },
    layers: [{ id: 'title', name: 'Title', time: { start: 0, duration: 1 }, source: 'title' }],
    duration: 1,
  };
  fs.writeFileSync(path.join(ws, 'main.composition.json'), JSON.stringify(doc));

  try {
    const queue = new RenderQueue(2);
    for (const badOut of [
      'exports/escape/out.mp4',
      'exports/hidden-meridian/out.mp4',
      'exports/hidden-vw/out.mp4',
    ]) {
      assert.throws(
        () =>
          queue.enqueue({
            workspace_id: 'ws_sym',
            root_path: ws,
            output_rel_path: badOut,
          }),
        PathGuardError,
      );
    }

    let renderMediaCalled = false;
    const toctouExecutor = createRemotionExecutor({
      resolveBundle: async () => hostBundle,
      loadRenderer: async () => ({
        selectComposition: async ({ id }) => {
          const toctouParent = path.join(ws, 'toctou-out');
          fs.rmSync(toctouParent, { recursive: true, force: true });
          fs.symlinkSync(outside, toctouParent, dirLinkType);
          return {
            id,
            width: 1280,
            height: 720,
            fps: 30,
            durationInFrames: 30,
          };
        },
        renderMedia: async () => {
          renderMediaCalled = true;
        },
      }),
    });

    const toctouQueue = new RenderQueue(1, toctouExecutor);
    const { completion } = toctouQueue.enqueue({
      job_id: 'ren_toctou',
      workspace_id: 'ws_sym',
      root_path: ws,
      composition_id: 'main',
      output_rel_path: 'toctou-out/film.mp4',
    });
    const toctouResult = await completion;
    assert.equal(toctouResult.status, 'failed');
    assert.equal(renderMediaCalled, false);
    assert.ok(
      toctouResult.error &&
        (toctouResult.error.includes('TOCTOU') || toctouResult.error.includes('symlink')),
    );
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('RenderQueue rejects concurrent duplicate outputPath and allows sequential re-render', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-dup-out-'));
  try {
    const queue = new RenderQueue(2);
    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });

    const { completion } = queue.enqueue(
      {
        job_id: 'job_first',
        workspace_id: 'ws_dup',
        root_path: tmp,
        output_rel_path: 'out/final.mp4',
      },
      async (job) => {
        await firstGate;
        const abs = path.join(job.root_path, job.output_rel_path);
        fs.mkdirSync(path.dirname(abs), { recursive: true });
        fs.writeFileSync(abs, 'first');
        return { outputPath: abs };
      },
    );

    assert.throws(
      () =>
        queue.enqueue({
          job_id: 'job_second',
          workspace_id: 'ws_dup',
          root_path: tmp,
          output_rel_path: './out/./final.mp4',
        }),
      RenderOutputConflictError,
    );

    releaseFirst();
    const done1 = await completion;
    assert.equal(done1.status, 'completed');

    const { completion: completion2 } = queue.enqueue(
      {
        job_id: 'job_third',
        workspace_id: 'ws_dup',
        root_path: tmp,
        output_rel_path: 'out/final.mp4',
      },
      async (job) => {
        const abs = path.join(job.root_path, job.output_rel_path);
        fs.writeFileSync(abs, 'second');
        return { outputPath: abs };
      },
    );
    const done2 = await completion2;
    assert.equal(done2.status, 'completed');
    assert.equal(fs.readFileSync(path.join(tmp, 'out', 'final.mp4'), 'utf8'), 'second');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('path guard rejects in-root symlink leaf on raw path before realpath and copies via verified handle', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-sym-leaf-'));
  const ws = path.join(base, 'ws');
  fs.mkdirSync(path.join(ws, 'assets'), { recursive: true });
  fs.writeFileSync(path.join(ws, 'assets', 'real.png'), 'real-png-bytes');
  const linkPath = path.join(ws, 'assets', 'leaf-link.png');
  try {
    try {
      fs.symlinkSync(path.join(ws, 'assets', 'real.png'), linkPath, 'file');
    } catch {
      // On Windows without Developer Mode, file symlinks may require elevated privilege;
      // fall back to directory junction inside root to still verify pre-realpath leaf check.
      const realDir = path.join(ws, 'assets', 'real-dir');
      fs.mkdirSync(realDir, { recursive: true });
      fs.symlinkSync(realDir, path.join(ws, 'assets', 'dir-leaf'), 'junction');
      assert.throws(
        () => resolveSafeWorkspacePath(ws, 'assets/dir-leaf', { allowSymlinkLeaf: false }),
        PathGuardError,
      );
      const opened = await openVerifiedRegularFile(ws, 'assets/real.png');
      try {
        assert.deepEqual(await opened.handle.readFile(), Buffer.from('real-png-bytes'));
      } finally {
        await opened.handle.close();
      }
      return;
    }

    // In-root symlink leaf MUST be rejected when allowSymlinkLeaf: false (default).
    assert.throws(
      () => resolveSafeWorkspacePath(ws, 'assets/leaf-link.png', { allowSymlinkLeaf: false }),
      PathGuardError,
    );
    await assert.rejects(() => openVerifiedRegularFile(ws, 'assets/leaf-link.png'), PathGuardError);

    const opened = await openVerifiedRegularFile(ws, 'assets/real.png');
    try {
      assert.deepEqual(await opened.handle.readFile(), Buffer.from('real-png-bytes'));
    } finally {
      await opened.handle.close();
    }
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});
