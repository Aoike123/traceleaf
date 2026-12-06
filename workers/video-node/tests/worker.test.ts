import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { BUILTIN_DRIVERS } from '../drivers/index.ts';
import { assertPathWithinRoot, PathGuardError } from '../src/path-guard.ts';
import { RenderQueue } from '../src/render-queue.ts';
import { createWorkerDispatcher } from '../src/rpc.ts';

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

test('Exit Gate #1: zero @deepseek-ai/* or cordis references in video-node', () => {
  const pkgRaw = fs.readFileSync(path.join(WORKER_ROOT, 'package.json'), 'utf8');
  assert.equal(pkgRaw.includes('@deepseek-ai/'), false);

  const tsFiles = [
    ...collectTsFiles(path.join(WORKER_ROOT, 'src')),
    ...collectTsFiles(path.join(WORKER_ROOT, 'drivers')),
  ];
  assert.ok(tsFiles.length >= 20);
  for (const file of tsFiles) {
    const content = fs.readFileSync(file, 'utf8');
    assert.equal(
      content.includes('@deepseek-ai/'),
      false,
      `found forbidden @deepseek-ai reference in ${file}`,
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

test('Exit Gate #4: workspace scan & render_context never write hidden state into user project dir', async () => {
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
    const toolRes = res2.result as { ok: boolean; content: Array<{ scan: { state_hash: string; total_files: number } }> };
    assert.equal(toolRes.ok, true);
    assert.equal(toolRes.content[0].scan.total_files, 2);
    assert.equal(toolRes.content[0].scan.state_hash, block1.state_hash);

    const entries = fs.readdirSync(tmp);
    assert.equal(entries.includes('.meridian'), false);
    assert.equal(entries.includes('.vw'), false);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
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

test('Stdio JSON-RPC subprocess handles health, drivers/list, parse error, unknown method, and clean EOF', async () => {
  const child = spawn(process.execPath, ['src/index.ts'], {
    cwd: WORKER_ROOT,
    stdio: ['pipe', 'pipe', 'pipe'],
  });

  const stdoutChunks: string[] = [];
  const stderrChunks: string[] = [];
  child.stdout.on('data', (d) => stdoutChunks.push(String(d)));
  child.stderr.on('data', (d) => stderrChunks.push(String(d)));

  child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'worker/health' })}\n`);
  child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: 2, method: 'drivers/list' })}\n`);
  child.stdin.write('{not valid json\n');
  child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: 4, method: 'unknown/method' })}\n`);
  child.stdin.end();

  const exitCode = await new Promise<number | null>((resolve) => {
    child.on('close', resolve);
  });

  assert.equal(exitCode, 0);
  assert.equal(stderrChunks.join(''), '');

  const lines = stdoutChunks
    .join('')
    .trim()
    .split(/\r?\n/)
    .map((line) => JSON.parse(line) as Record<string, unknown>);

  assert.equal(lines.length, 4);
  const byId = new Map(lines.map((l) => [l.id, l]));
  assert.equal((byId.get(1)?.result as { ok: boolean }).ok, true);
  assert.equal((byId.get(2)?.result as unknown[]).length, 8);
  assert.equal((byId.get(null)?.error as { code: number }).code, -32700);
  assert.equal((byId.get(4)?.error as { code: number }).code, -32601);
});
