import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { parseComposition } from '../nodes/composition/shared/document.ts';
import { editVoice, timing, validateVoice } from '../nodes/voice/shared/voice.ts';
import {
  assertPathWithinRoot,
  PathGuardError,
  resolveSafeWorkspacePath,
} from '../src/path-guard.ts';
import {
  createRemotionExecutor,
  RenderOutputConflictError,
  RenderQueue,
} from '../src/render-queue.ts';
import { createWorkerDispatcher, resolveVideoLeaseKeys } from '../src/rpc.ts';

const WORKER_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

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

test('Exit Gate #1: zero @deepseek-ai/* or cordis references in slim video-node (src, nodes)', () => {
  const pkgRaw = fs.readFileSync(path.join(WORKER_ROOT, 'package.json'), 'utf8');
  assert.equal(pkgRaw.includes('@deepseek-ai/'), false);
  assert.equal(pkgRaw.includes('cordis'), false);

  const tsFiles = [
    ...collectTsFiles(path.join(WORKER_ROOT, 'src')),
    ...collectTsFiles(path.join(WORKER_ROOT, 'nodes')),
  ];
  assert.ok(tsFiles.length >= 50, `expected >= 50 ts files across src/nodes, got ${tsFiles.length}`);
  for (const file of tsFiles) {
    const content = fs.readFileSync(file, 'utf8');
    assert.equal(
      content.includes('@deepseek-ai/'),
      false,
      `found forbidden @deepseek-ai reference in ${file}`,
    );
    assert.equal(
      /\bcordis\b/i.test(content),
      false,
      `found forbidden cordis reference in ${file}`,
    );
  }
});

test('Preserved creative nodepacks, schemas, styles, Remotion runtime, and pruned dead backend dirs', () => {
  for (const packName of ['composition', 'generation', 'media', 'voice']) {
    const packPath = path.join(WORKER_ROOT, 'nodes', packName, 'pack.json');
    assert.equal(fs.existsSync(packPath), true, `missing pack.json for ${packName}`);
    const parsed = JSON.parse(fs.readFileSync(packPath, 'utf8')) as {
      label?: string;
      version?: string;
      apiVersion?: number;
    };
    assert.equal(typeof parsed.label, 'string');
    assert.equal(typeof parsed.version, 'string');
    assert.equal(parsed.apiVersion, 1);
  }

  for (const mediaFile of [
    'audio.json',
    'csv.json',
    'file.json',
    'html.json',
    'image.json',
    'md.json',
    'subtitle.json',
    'text.json',
    'video.json',
    'table.css',
    'table.ts',
    'table.js',
  ]) {
    assert.equal(
      fs.existsSync(path.join(WORKER_ROOT, 'nodes', 'media', mediaFile)),
      true,
      `missing preserved media asset ${mediaFile}`,
    );
  }

  assert.equal(
    fs.existsSync(path.join(WORKER_ROOT, 'nodes', 'composition', 'composition.json')),
    true,
  );
  assert.equal(
    fs.existsSync(path.join(WORKER_ROOT, 'nodes', 'voice', 'voice.json')),
    true,
  );
  assert.equal(
    fs.existsSync(path.join(WORKER_ROOT, 'src', 'host', 'export', 'remotion', 'runtime.ts')),
    true,
  );

  const compDoc = parseComposition({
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
  });
  assert.equal(compDoc.name, 'Main');
  assert.equal(compDoc.duration, 5);

  const voiceDoc = validateVoice({
    version: 1,
    title: 'Intro',
    voice: null,
    updatedAt: '2026-01-01T00:00:00Z',
    sentences: [{ id: 's1', text: 'Hello', state: 'empty' }],
  });
  const edited = editVoice(voiceDoc, { title: 'Intro v2' });
  assert.equal(edited.title, 'Intro v2');
  assert.equal(timing(edited).duration, 0);

  // Superseded backend directories must stay pruned
  for (const pruned of [
    'drivers',
    path.join('src', 'shared'),
    path.join('src', 'workspace-scanner.ts'),
    path.join('src', 'legacy-importer.ts'),
    path.join('src', 'qa-probe.ts'),
    path.join('nodes', 'generation', 'host'),
    path.join('nodes', 'media', 'host'),
    path.join('nodes', 'voice', 'host'),
  ]) {
    assert.equal(fs.existsSync(path.join(WORKER_ROOT, pruned)), false, `expected pruned: ${pruned}`);
  }
});

test('Gate 4: path guard accepts in-root paths and blocks traversal, NUL, UNC, and .meridian/.vw', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-pg-'));
  try {
    const okPath = assertPathWithinRoot(tmp, 'shots/scene-01.mp4');
    assert.ok(okPath.startsWith(fs.realpathSync.native(tmp)));

    const safe = resolveSafeWorkspacePath(tmp, 'exports/final.mp4');
    assert.equal(safe.relPath, 'exports/final.mp4');

    assert.throws(() => assertPathWithinRoot(tmp, '../escape.txt'), PathGuardError);
    assert.throws(() => assertPathWithinRoot(tmp, 'bad\0file.txt'), PathGuardError);
    assert.throws(() => assertPathWithinRoot(tmp, '\\\\server\\share\\file.mp4'), PathGuardError);
    assert.throws(() => resolveSafeWorkspacePath(tmp, '.meridian/state.mp4'), PathGuardError);
    assert.throws(() => resolveSafeWorkspacePath(tmp, 'nested/.vw/out.mp4'), PathGuardError);

    const entries = fs.readdirSync(tmp);
    assert.equal(entries.includes('.meridian'), false);
    assert.equal(entries.includes('.vw'), false);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('resolveVideoLeaseKeys resolves export lease keys accurately', () => {
  assert.deepEqual(resolveVideoLeaseKeys('vw_export_render', { output_rel_path: 'out/film.mp4' }), [
    'video:export:out/film.mp4',
  ]);
  assert.deepEqual(resolveVideoLeaseKeys('vw_render_export', { output_rel_path: 'out/film.mp4' }), [
    'video:export:out/film.mp4',
  ]);
  assert.deepEqual(resolveVideoLeaseKeys('vw_export_render', { node: 'comp_1', output_rel_path: 'out/film.mp4' }), [
    'video:node:comp_1',
  ]);
  assert.deepEqual(resolveVideoLeaseKeys('vw_export_status', {}), []);
});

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

test('RenderQueue default executor invokes Remotion runtime and reports descriptive failed state when renderer absent', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-remotion-'));
  try {
    const bundleDir = path.join(tmp, 'dist-bundle');
    fs.mkdirSync(bundleDir, { recursive: true });
    fs.writeFileSync(path.join(bundleDir, 'index.html'), '<html></html>');
    fs.writeFileSync(path.join(bundleDir, 'bundle.js'), 'console.log("ok");');
    fs.writeFileSync(path.join(bundleDir, 'vw-bundle.json'), JSON.stringify({ format: 1 }));

    const queue = new RenderQueue(2);
    const { record, completion } = queue.enqueue({
      job_id: 'ren_real_runtime',
      workspace_id: 'ws_rt',
      root_path: tmp,
      composition_id: 'dist-bundle',
      output_rel_path: 'out/final.mp4',
    });
    assert.equal(record.status, 'running');
    const finalRecord = await completion;
    assert.equal(finalRecord.status, 'failed');
    assert.ok(finalRecord.error && finalRecord.error.includes('@remotion/renderer'));
    assert.notEqual(finalRecord.error, 'remotion_renderer_not_attached');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('RenderQueue completes real MP4 artifact export via local bundle executor and vw_render_export alias', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-remotion-ok-'));
  try {
    const bundleDir = path.join(tmp, 'dist-bundle');
    fs.mkdirSync(bundleDir, { recursive: true });
    fs.writeFileSync(path.join(bundleDir, 'index.html'), '<html></html>');
    fs.writeFileSync(path.join(bundleDir, 'bundle.js'), 'console.log("ok");');
    fs.writeFileSync(path.join(bundleDir, 'vw-bundle.json'), JSON.stringify({ format: 1 }));

    const executor = createRemotionExecutor({
      loadRenderer: async () => ({
        selectComposition: async ({ id }) => ({
          id,
          width: 1280,
          height: 720,
          fps: 30,
          durationInFrames: 90,
        }),
        renderMedia: async ({ outputLocation }) => {
          fs.writeFileSync(outputLocation, Buffer.from('ftypmp42-rendered-artifact'));
        },
      }),
    });

    const queue = new RenderQueue(2, executor);
    const { completion } = queue.enqueue({
      job_id: 'ren_ok_1',
      workspace_id: 'ws_ok',
      root_path: tmp,
      composition_id: 'dist-bundle',
      output_rel_path: 'out/final.mp4',
    });
    const finalRecord = await completion;
    assert.equal(finalRecord.status, 'completed');
    assert.ok(finalRecord.output_path);
    assert.equal(fs.readFileSync(finalRecord.output_path, 'utf8'), 'ftypmp42-rendered-artifact');

    const dispatcher = createWorkerDispatcher({ renderLimit: 2, renderExecutor: executor });
    const ctx = {
      studio_id: 'video',
      workspace_id: 'ws_ok',
      root_path: tmp,
      thread_id: 'thr_1',
      role_id: 'director',
    };
    const aliasRes = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 1,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'c_alias',
          name: 'vw_render_export',
          arguments: {
            composition_id: 'dist-bundle',
            output_rel_path: 'out/alias-final.mp4',
            wait: true,
          },
        },
      },
    });
    assert.ok('result' in aliasRes);
    const aliasPayload = aliasRes.result as {
      ok: boolean;
      wrote_targets: string[];
      content: Array<{ job: { status: string; output_path: string } }>;
    };
    assert.equal(aliasPayload.ok, true);
    assert.deepEqual(aliasPayload.wrote_targets, ['out/alias-final.mp4']);
    assert.equal(aliasPayload.content[0].job.status, 'completed');
    assert.equal(fs.existsSync(aliasPayload.content[0].job.output_path), true);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('Gate 4: export path validation blocks symlinks escaping root, symlinks to .meridian/.vw, and TOCTOU parent swaps', async () => {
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

  const bundleDir = path.join(ws, 'dist-bundle');
  fs.mkdirSync(bundleDir, { recursive: true });
  fs.writeFileSync(path.join(bundleDir, 'index.html'), '<html></html>');
  fs.writeFileSync(path.join(bundleDir, 'bundle.js'), 'console.log("ok");');
  fs.writeFileSync(path.join(bundleDir, 'vw-bundle.json'), JSON.stringify({ format: 1 }));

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

    const dispatcher = createWorkerDispatcher();
    const ctx = {
      studio_id: 'video',
      workspace_id: 'ws_sym',
      root_path: ws,
      thread_id: 'thr_1',
      role_id: 'director',
    };
    const rpcHidden = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 1,
      method: 'render/enqueue',
      params: {
        workspace_id: 'ws_sym',
        root_path: ws,
        output_rel_path: 'exports/hidden-meridian/out.mp4',
      },
    });
    assert.ok('error' in rpcHidden);

    const rpcEscape = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 2,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'c_esc',
          name: 'vw_export_render',
          arguments: { output_rel_path: 'exports/escape/out.mp4' },
        },
      },
    });
    assert.ok('error' in rpcEscape);

    let renderMediaCalled = false;
    const toctouExecutor = createRemotionExecutor({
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
      composition_id: 'dist-bundle',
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

test('RenderQueue rejects concurrent duplicate outputPath and allows sequential re-render after completion', async () => {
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
          output_rel_path: './out/../out/final.mp4',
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

test('Slim stdio JSON-RPC subprocess handles health, render enqueue/status, vw_export_render/status, and error handling', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-stdio-'));
  const child = spawn(process.execPath, ['src/index.ts'], {
    cwd: WORKER_ROOT,
    env: { ...process.env, MERIDIAN_RENDER_LIMIT: '8' },
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  try {
    const stdoutChunks: string[] = [];
    const stderrChunks: string[] = [];
    child.stdout.on('data', (d) => stdoutChunks.push(String(d)));
    child.stderr.on('data', (d) => stderrChunks.push(String(d)));

    const ctx = {
      studio_id: 'video',
      workspace_id: 'ws_stdio',
      root_path: tmp,
      thread_id: 'thr_stdio',
      role_id: 'director',
    };

    const send = (payload: unknown) => {
      child.stdin.write(`${JSON.stringify(payload)}\n`);
    };

    const waitResponses = (expectedCount: number) =>
      new Promise<Array<Record<string, unknown>>>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('timeout waiting for stdio responses')), 10000);
        const check = () => {
          const text = stdoutChunks.join('');
          const lines = text
            .split(/\r?\n/)
            .map((l) => l.trim())
            .filter(Boolean);
          if (lines.length >= expectedCount) {
            clearTimeout(timer);
            child.stdout.off('data', check);
            resolve(lines.map((l) => JSON.parse(l) as Record<string, unknown>));
          }
        };
        child.stdout.on('data', check);
        check();
      });

    send({ jsonrpc: '2.0', id: 1, method: 'worker/health' });
    send({ jsonrpc: '2.0', id: 2, method: 'studio/list_tools' });
    child.stdin.write('{not valid json\n');
    send({ jsonrpc: '2.0', id: 3, method: 'unknown/method' });
    send({
      jsonrpc: '2.0',
      id: 4,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: { call_id: 'call_removed', name: 'vw_workspace_scan', arguments: {} },
      },
    });

    const initialBatch = await waitResponses(5);
    const byId = new Map(initialBatch.map((l) => [l.id, l]));

    const health = byId.get(1)?.result as { ok: boolean; worker: string; render: { limit: number } };
    assert.equal(health.ok, true);
    assert.equal(health.worker, '@meridian/video-node');
    assert.equal(health.render.limit, 2);

    const toolNames = ((byId.get(2)?.result as Array<{ name: string }>) || []).map((t) => t.name);
    assert.deepEqual(toolNames, ['vw_export_status', 'vw_export_render']);
    assert.equal((byId.get(null)?.error as { code: number }).code, -32700);
    assert.equal((byId.get(3)?.error as { code: number }).code, -32601);
    assert.equal((byId.get(4)?.error as { code: number }).code, -32602);

    send({
      jsonrpc: '2.0',
      id: 10,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'call_export_1',
          name: 'vw_export_render',
          arguments: { job_id: 'job_stdio_1', output_rel_path: 'exports/out1.mp4', wait: true },
        },
      },
    });
    const exportWaitBatch = await waitResponses(6);
    const export1 = new Map(exportWaitBatch.map((l) => [l.id, l])).get(10)?.result as {
      ok: boolean;
      content: Array<{ job: { job_id: string; status: string }; stats: { limit: number } }>;
    };
    assert.equal(export1.ok, false);
    assert.equal(export1.content[0].job.status, 'failed');
    assert.equal(export1.content[0].stats.limit, 2);

    send({
      jsonrpc: '2.0',
      id: 11,
      method: 'render/enqueue',
      params: {
        job_id: 'job_stdio_2',
        workspace_id: 'ws_stdio',
        root_path: tmp,
        output_rel_path: 'exports/out2.mp4',
      },
    });
    send({
      jsonrpc: '2.0',
      id: 12,
      method: 'render/status',
      params: { job_id: 'job_stdio_1' },
    });
    send({
      jsonrpc: '2.0',
      id: 13,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: { call_id: 'call_status_1', name: 'vw_export_status', arguments: { job_id: 'job_stdio_1' } },
      },
    });

    const exportBatch = await waitResponses(9);
    const exportById = new Map(exportBatch.map((l) => [l.id, l]));
    const enqueue2 = exportById.get(11)?.result as {
      job: { job_id: string; status: string };
      stats: { limit: number };
    };
    assert.equal(enqueue2.job.job_id, 'job_stdio_2');
    assert.equal(enqueue2.stats.limit, 2);

    const status1 = exportById.get(12)?.result as { job: { job_id: string; status: string } };
    assert.equal(status1.job.job_id, 'job_stdio_1');
    assert.equal(status1.job.status, 'failed');

    const toolStatus1 = exportById.get(13)?.result as {
      ok: boolean;
      content: Array<{ job: { job_id: string; status: string } }>;
    };
    assert.equal(toolStatus1.ok, true);
    assert.equal(toolStatus1.content[0].job.job_id, 'job_stdio_1');
    assert.equal(toolStatus1.content[0].job.status, 'failed');

    child.stdin.end();
    const exitCode = await new Promise<number | null>((resolve) => {
      child.on('close', resolve);
    });
    assert.equal(exitCode, 0);
    assert.equal(stderrChunks.join(''), '');

    const rootEntries = fs.readdirSync(tmp);
    assert.equal(rootEntries.includes('.meridian'), false);
    assert.equal(rootEntries.includes('.vw'), false);
  } finally {
    if (child && child.exitCode === null && !child.killed) {
      child.kill();
    }
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
