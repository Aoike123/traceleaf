import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { Worker } from 'node:worker_threads';
import { fileURLToPath } from 'node:url';
import { BUILTIN_DRIVERS } from '../drivers/index.ts';
import { resolveDataDir } from '../src/host/project/storage/data-dir.ts';
import { acquireFileLock, targetLockPath } from '../src/host/project/storage/store.ts';
import { assertPathWithinRoot, PathGuardError } from '../src/path-guard.ts';
import {
  createRemotionExecutor,
  RenderOutputConflictError,
  RenderQueue,
} from '../src/render-queue.ts';
import { createWorkerDispatcher, resolveVideoLeaseKeys } from '../src/rpc.ts';

const WORKER_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function collectTsFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...collectTsFiles(full));
    } else if (entry.isFile() && entry.name.endsWith('.ts')) {
      out.push(full);
    }
  }
  return out;
}

test('Exit Gate #1: zero @deepseek-ai/* or cordis references in video-node (src, drivers, nodes)', () => {
  const pkgRaw = fs.readFileSync(path.join(WORKER_ROOT, 'package.json'), 'utf8');
  assert.equal(pkgRaw.includes('@deepseek-ai/'), false);
  assert.equal(pkgRaw.includes('cordis'), false);

  const tsFiles = [
    ...collectTsFiles(path.join(WORKER_ROOT, 'src')),
    ...collectTsFiles(path.join(WORKER_ROOT, 'drivers')),
    ...collectTsFiles(path.join(WORKER_ROOT, 'nodes')),
  ];
  assert.ok(tsFiles.length >= 150, `expected >= 150 ts files across src/drivers/nodes, got ${tsFiles.length}`);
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

test('Loads all 8 migrated protocol drivers cleanly', () => {
  const ids = BUILTIN_DRIVERS.map((d) => d.id);
  assert.deepEqual(ids, [
    'custom',
    'openai-compatible',
    'openrouter',
    'fal',
    'replicate',
    'dashscope',
    'ark',
    'minimax',
  ]);
});

test('Path guard accepts in-root paths and blocks traversal, NUL, and UNC paths', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-pg-'));
  try {
    const okPath = assertPathWithinRoot(tmp, 'shots/scene-01.mp4');
    assert.ok(okPath.startsWith(fs.realpathSync.native(tmp)));

    assert.throws(() => assertPathWithinRoot(tmp, '../escape.txt'), PathGuardError);
    assert.throws(() => assertPathWithinRoot(tmp, 'bad\0file.txt'), PathGuardError);
    assert.throws(() => assertPathWithinRoot(tmp, '\\\\server\\share\\file.mp4'), PathGuardError);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('Exit Gate #4: workspace scan, node/voice writes, & render_context never write hidden state into user project dir', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-pure-'));
  try {
    fs.writeFileSync(path.join(tmp, 'canvas.json'), JSON.stringify({ nodes: [], edges: [] }));
    fs.mkdirSync(path.join(tmp, 'footage'));
    fs.writeFileSync(path.join(tmp, 'footage', 'clip.mp4'), 'stub');

    const dispatcher = createWorkerDispatcher();
    const ctx = {
      studio_id: 'video',
      workspace_id: 'ws_test',
      root_path: tmp,
      thread_id: 'thr_1',
      role_id: 'director',
    };

    const res1 = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 1,
      method: 'studio/render_context',
      params: { ctx },
    });
    assert.ok('result' in res1);
    const block1 = res1.result as { state_hash: string };

    const res2 = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 2,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: { call_id: 'c1', name: 'vw_workspace_scan', arguments: {} },
      },
    });
    assert.ok('result' in res2);
    const toolRes = res2.result as {
      ok: boolean;
      content: Array<{ scan: { state_hash: string; total_files: number } }>;
    };
    assert.equal(toolRes.ok, true);
    assert.equal(toolRes.content[0].scan.total_files, 2);
    assert.equal(toolRes.content[0].scan.state_hash, block1.state_hash);

    const nodeWriteRes = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 3,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'c2',
          name: 'vw_node_write',
          arguments: { path: 'scripts/narration.md', text: '# Opening\nHello Meridian\n' },
        },
      },
    });
    assert.ok('result' in nodeWriteRes);
    assert.equal((nodeWriteRes.result as { ok: boolean }).ok, true);

    const voiceRes = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 4,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'c3',
          name: 'vw_voice_update',
          arguments: {
            path: 'audio/intro.voice.json',
            patch: {
              title: 'Intro Voice',
              sentences: [{ id: 's1', text: 'Welcome to Meridian Video Studio.' }],
            },
          },
        },
      },
    });
    assert.ok('result' in voiceRes);
    assert.equal((voiceRes.result as { ok: boolean }).ok, true);

    // Attempts to write inside .meridian/ or .vw/ inside user project dir must be rejected.
    const blockedMeridian = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 5,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'c4',
          name: 'vw_node_write',
          arguments: { path: '.meridian/state.json', text: '{}' },
        },
      },
    });
    assert.ok('error' in blockedMeridian);

    const blockedVw = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 6,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'c5',
          name: 'vw_node_write',
          arguments: { path: '.vw/canvas.json', text: '{}' },
        },
      },
    });
    assert.ok('error' in blockedVw);

    const entries = fs.readdirSync(tmp);
    assert.equal(entries.includes('.meridian'), false);
    assert.equal(entries.includes('.vw'), false);

    // Default data dir lives under ~/.meridian/video (or MERIDIAN_DATA_DIR), outside workspaces.
    assert.ok(resolveDataDir().endsWith(path.join('.meridian', 'video')) || Boolean(process.env.MERIDIAN_DATA_DIR || process.env.VW_HOME));
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('resolveVideoLeaseKeys resolves file and export lease keys accurately', () => {
  assert.deepEqual(resolveVideoLeaseKeys('vw_node_write', { path: 'scripts/a.md' }), [
    'video:file:scripts/a.md',
  ]);
  assert.deepEqual(resolveVideoLeaseKeys('vw_voice_update', { path: 'audio/v.voice.json' }), [
    'video:file:audio/v.voice.json',
  ]);
  assert.deepEqual(resolveVideoLeaseKeys('vw_export_render', { output_rel_path: 'out/film.mp4' }), [
    'video:export:out/film.mp4',
  ]);
  assert.deepEqual(resolveVideoLeaseKeys('vw_render_export', { output_rel_path: 'out/film.mp4' }), [
    'video:export:out/film.mp4',
  ]);
});

test('RenderQueue clamps concurrency to 1..=2 and caps peak active jobs without deadlock', async () => {
  const clamped = new RenderQueue(10);
  assert.equal(clamped.limit, 2);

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
    // Provide a valid prebuilt bundle directory to exercise getBundle() + @remotion/renderer lookup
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
    assert.equal(fs.existsSync(finalRecord.output_path), true);
    assert.equal(fs.readFileSync(finalRecord.output_path, 'utf8'), 'ftypmp42-rendered-artifact');

    // Also verify dispatcher accepts both vw_export_render (canonical) and vw_render_export (alias)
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
    assert.throws(
      () =>
        queue.enqueue({
          workspace_id: 'ws_sym',
          root_path: ws,
          output_rel_path: 'exports/escape/out.mp4',
        }),
      PathGuardError,
    );
    assert.throws(
      () =>
        queue.enqueue({
          workspace_id: 'ws_sym',
          root_path: ws,
          output_rel_path: 'exports/hidden-meridian/out.mp4',
        }),
      PathGuardError,
    );
    assert.throws(
      () =>
        queue.enqueue({
          workspace_id: 'ws_sym',
          root_path: ws,
          output_rel_path: 'exports/hidden-vw/out.mp4',
        }),
      PathGuardError,
    );

    // Also test RPC endpoints render/enqueue and vw_export_render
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

    // TOCTOU test: swap parent dir after enqueue / selectComposition right before renderMedia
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

    // Same resolved output path via normalized/unnormalized form must be rejected concurrently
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

    // After first job finishes, sequential re-render to the same output path succeeds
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

test('vw_node_write & vw_voice_update fail closed on deleted target when concurrency guard is given, and enforce lock-guarded optimistic concurrency', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-lock-occ-'));
  const ws = path.join(base, 'ws');
  const dataDir = path.join(base, 'data');
  fs.mkdirSync(ws, { recursive: true });
  fs.mkdirSync(dataDir, { recursive: true });

  try {
    const dispatcher = createWorkerDispatcher({ dataDir });
    const ctx = {
      studio_id: 'video',
      workspace_id: 'ws_occ',
      root_path: ws,
      thread_id: 'thr_1',
      role_id: 'director',
    };

    // 1) Create node file, read mtime/hash, delete file on disk, then attempt write with base_mtime / expected_hash / revision
    const createNode = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 1,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'c1',
          name: 'vw_node_write',
          arguments: { path: 'scripts/scene.md', text: 'initial\n' },
        },
      },
    });
    assert.ok('result' in createNode);
    const createdMeta = (createNode.result as { content: Array<{ hash: string; mtime: number }> })
      .content[0];

    const sceneAbs = path.join(ws, 'scripts', 'scene.md');
    fs.unlinkSync(sceneAbs);

    for (const [idx, guard] of [
      { base_mtime: createdMeta.mtime },
      { expected_hash: createdMeta.hash },
      { revision: createdMeta.hash },
    ].entries()) {
      const res = await dispatcher.handleRequest({
        jsonrpc: '2.0',
        id: 10 + idx,
        method: 'studio/call_tool',
        params: {
          ctx,
          call: {
            call_id: `c_del_${idx}`,
            name: 'vw_node_write',
            arguments: { path: 'scripts/scene.md', text: 'recreated\n', ...guard },
          },
        },
      });
      assert.ok('error' in res, `expected conflict error for deleted file with ${JSON.stringify(guard)}`);
      assert.match((res.error as { message: string }).message, /409|conflict/i);
      assert.equal(fs.existsSync(sceneAbs), false, 'deleted file must not be recreated');
    }

    // 2) Create voice file, delete it, then verify vw_voice_update fails closed when revision/hash/base_mtime is provided
    const createVoice = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 20,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'cv1',
          name: 'vw_voice_update',
          arguments: {
            path: 'audio/line.voice.json',
            patch: {
              title: 'Line',
              sentences: [{ id: 's1', text: 'Hello' }],
            },
          },
        },
      },
    });
    assert.ok('result' in createVoice);
    const voiceMeta = (
      createVoice.result as { content: Array<{ revision: string; hash: string; mtime: number }> }
    ).content[0];

    // Also verify unified vw_voice_update contract: text + expected_hash + base_mtime + revision
    const updateVoiceRes = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 21,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'cv2',
          name: 'vw_voice_update',
          arguments: {
            path: 'audio/line.voice.json',
            revision: voiceMeta.revision,
            expected_hash: voiceMeta.hash,
            base_mtime: voiceMeta.mtime,
            text: JSON.stringify({
              version: 1,
              title: 'Updated Line',
              voice: null,
              sentences: [{ id: 's1', text: 'Updated Hello', state: 'empty' }],
              updatedAt: new Date().toISOString(),
            }),
          },
        },
      },
    });
    assert.ok('result' in updateVoiceRes);
    const updatedVoiceMeta = (
      updateVoiceRes.result as { content: Array<{ revision: string }> }
    ).content[0];

    const voiceAbs = path.join(ws, 'audio', 'line.voice.json');
    fs.unlinkSync(voiceAbs);

    const deletedVoiceRes = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 22,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'cv3',
          name: 'vw_voice_update',
          arguments: {
            path: 'audio/line.voice.json',
            revision: updatedVoiceMeta.revision,
            patch: { title: 'Should Fail' },
          },
        },
      },
    });
    assert.ok('error' in deletedVoiceRes);
    assert.equal(fs.existsSync(voiceAbs), false, 'deleted voice file must not be recreated');

    // 3) Lock-guarded optimistic concurrency: another worker thread holds acquireFileLock while updating the file;
    //    vw_node_write must wait on the lock and then detect the hash conflict inside the lock!
    await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 30,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'c_lock_init',
          name: 'vw_node_write',
          arguments: { path: 'scripts/concurrent.md', text: 'v1\n' },
        },
      },
    });
    const readRes = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 31,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'c_lock_read',
          name: 'vw_node_read',
          arguments: { path: 'scripts/concurrent.md' },
        },
      },
    });
    const staleHash = ((readRes as { result: { content: Array<{ hash: string }> } }).result)
      .content[0].hash;

    const targetAbs = assertPathWithinRoot(ws, 'scripts/concurrent.md');
    const lockFile = targetLockPath(targetAbs, dataDir);
    fs.mkdirSync(path.dirname(lockFile), { recursive: true });
    const release = acquireFileLock(lockFile, () => new Error('busy'));

    // Spawn worker thread to mutate the target file and release the lock after 80ms
    const workerCode = `
      const { workerData } = require('node:worker_threads');
      const fs = require('node:fs');
      setTimeout(() => {
        fs.writeFileSync(workerData.targetAbs, 'v2-from-peer\\n');
        fs.unlinkSync(workerData.lockFile);
      }, 80);
    `;
    const peer = new Worker(workerCode, {
      eval: true,
      workerData: { targetAbs, lockFile },
    });
    const peerDone = new Promise<void>((resolve, reject) => {
      peer.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`worker exit ${code}`))));
      peer.on('error', reject);
    });

    // Wait briefly to ensure release variable isn't complained about by TS; worker unlinks lockFile
    void release;
    const conflictRes = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 32,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'c_lock_write',
          name: 'vw_node_write',
          arguments: {
            path: 'scripts/concurrent.md',
            text: 'v2-stale-overwrite\n',
            revision: staleHash,
          },
        },
      },
    });
    await peerDone;
    assert.ok('error' in conflictRes);
    assert.match((conflictRes.error as { message: string }).message, /409|conflict/i);
    assert.equal(fs.readFileSync(targetAbs, 'utf8'), 'v2-from-peer\n');

    // Workspace must contain zero hidden .meridian/.vw/.lock files
    const wsEntries = fs.readdirSync(ws);
    assert.equal(wsEntries.includes('.meridian'), false);
    assert.equal(wsEntries.includes('.vw'), false);
    assert.equal(
      fs.readdirSync(path.join(ws, 'scripts')).some((name) => name.endsWith('.lock')),
      false,
    );
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('Stdio JSON-RPC subprocess handles node/voice tools, export render clamping, and error handling', async () => {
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
    send({ jsonrpc: '2.0', id: 2, method: 'drivers/list' });
    send({ jsonrpc: '2.0', id: 3, method: 'studio/list_tools' });
    child.stdin.write('{not valid json\n');
    send({ jsonrpc: '2.0', id: 4, method: 'unknown/method' });

    // 1) vw_node_write creates scripts/scene.md
    send({
      jsonrpc: '2.0',
      id: 10,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'call_write_1',
          name: 'vw_node_write',
          arguments: { path: 'scripts/scene.md', text: 'Line 1\nLine 2\n' },
        },
      },
    });
    const initialBatch = await waitResponses(6);
    const byId = new Map(initialBatch.map((l) => [l.id, l]));

    const health = byId.get(1)?.result as { ok: boolean; render: { limit: number } };
    assert.equal(health.ok, true);
    assert.equal(health.render.limit, 2); // MERIDIAN_RENDER_LIMIT=8 clamped to 2

    assert.equal((byId.get(2)?.result as unknown[]).length, 8);
    const toolNames = ((byId.get(3)?.result as Array<{ name: string }>) || []).map((t) => t.name);
    for (const requiredTool of ['vw_node_read', 'vw_node_write', 'vw_voice_update', 'vw_export_render']) {
      assert.ok(toolNames.includes(requiredTool), `missing tool ${requiredTool}`);
    }
    assert.equal((byId.get(null)?.error as { code: number }).code, -32700);
    assert.equal((byId.get(4)?.error as { code: number }).code, -32601);

    const write1 = byId.get(10)?.result as {
      ok: boolean;
      wrote_targets: string[];
      content: Array<{ hash: string; node_type: string; created: boolean }>;
    };
    assert.equal(write1.ok, true);
    assert.deepEqual(write1.wrote_targets, ['scripts/scene.md']);
    assert.equal(write1.content[0].node_type, 'md');
    assert.equal(write1.content[0].created, true);

    // 2) vw_node_read reads back with matching SHA1 hash
    send({
      jsonrpc: '2.0',
      id: 11,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: { call_id: 'call_read_1', name: 'vw_node_read', arguments: { path: 'scripts/scene.md' } },
      },
    });
    const readBatch = await waitResponses(7);
    const readRes = readBatch[6].result as {
      ok: boolean;
      content: Array<{ text: string; hash: string; editable: boolean; node_type: string }>;
    };
    assert.equal(readRes.ok, true);
    assert.equal(readRes.content[0].text, 'Line 1\nLine 2\n');
    assert.equal(readRes.content[0].hash, write1.content[0].hash);
    assert.equal(readRes.content[0].editable, true);

    // 3) vw_node_write patch with expected_hash updates file cleanly
    send({
      jsonrpc: '2.0',
      id: 12,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'call_write_2',
          name: 'vw_node_write',
          arguments: {
            path: 'scripts/scene.md',
            expected_hash: readRes.content[0].hash,
            patch: [{ oldText: 'Line 2', newText: 'Line 2 Updated' }],
          },
        },
      },
    });
    const patchBatch = await waitResponses(8);
    const patchRes = patchBatch[7].result as { ok: boolean; content: Array<{ hash: string }> };
    assert.equal(patchRes.ok, true);
    assert.notEqual(patchRes.content[0].hash, readRes.content[0].hash);

    // 4) vw_voice_update creates and updates audio/narration.voice.json
    send({
      jsonrpc: '2.0',
      id: 13,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'call_voice_1',
          name: 'vw_voice_update',
          arguments: {
            path: 'audio/narration.voice.json',
            patch: {
              title: 'Narration',
              sentences: [
                { id: 's1', text: 'First sentence.', gapAfter: 0.5 },
                { id: 's2', text: 'Second sentence.' },
              ],
            },
          },
        },
      },
    });
    const voiceBatch1 = await waitResponses(9);
    const voice1 = voiceBatch1[8].result as {
      ok: boolean;
      wrote_targets: string[];
      content: Array<{ revision: string; sentences: number }>;
    };
    assert.equal(voice1.ok, true);
    assert.deepEqual(voice1.wrote_targets, ['audio/narration.voice.json']);
    assert.equal(voice1.content[0].sentences, 2);

    send({
      jsonrpc: '2.0',
      id: 14,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'call_voice_2',
          name: 'vw_voice_update',
          arguments: {
            path: 'audio/narration.voice.json',
            revision: voice1.content[0].revision,
            patch: {
              sentences: [{ id: 's1', text: 'Updated first sentence.' }],
            },
          },
        },
      },
    });
    const voiceBatch2 = await waitResponses(10);
    const voice2 = voiceBatch2[9].result as {
      ok: boolean;
      content: Array<{ revision: string; sentences: number; document: { sentences: Array<{ text: string }> } }>;
    };
    assert.equal(voice2.ok, true);
    assert.equal(voice2.content[0].sentences, 1);
    assert.equal(voice2.content[0].document.sentences[0].text, 'Updated first sentence.');

    // 5) vw_export_render + render/enqueue + render/status with concurrency clamped to 2
    send({
      jsonrpc: '2.0',
      id: 15,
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
    const exportWaitBatch = await waitResponses(11);
    const exportWaitById = new Map(exportWaitBatch.map((l) => [l.id, l]));
    const export1 = exportWaitById.get(15)?.result as {
      ok: boolean;
      content: Array<{ job: { job_id: string; status: string; error?: string }; stats: { limit: number } }>;
    };
    assert.equal(export1.ok, false); // Remotion entry/renderer not present in tmp workspace
    assert.equal(export1.content[0].job.status, 'failed');
    assert.equal(export1.content[0].stats.limit, 2);

    send({
      jsonrpc: '2.0',
      id: 16,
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
      id: 17,
      method: 'render/status',
      params: { job_id: 'job_stdio_1' },
    });

    const exportBatch = await waitResponses(13);
    const exportById = new Map(exportBatch.map((l) => [l.id, l]));
    const enqueue2 = exportById.get(16)?.result as {
      job: { job_id: string; status: string };
      stats: { limit: number };
    };
    assert.equal(enqueue2.job.job_id, 'job_stdio_2');
    assert.equal(enqueue2.stats.limit, 2);

    const status1 = exportById.get(17)?.result as { job: { job_id: string; status: string } };
    assert.equal(status1.job.job_id, 'job_stdio_1');
    assert.equal(status1.job.status, 'failed');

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
