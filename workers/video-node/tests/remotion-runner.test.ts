import assert from 'node:assert/strict';
import { spawn, type ChildProcess } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRemotionExecutor } from '../src/render-queue.ts';
import {
  parseRunnerCliArgs,
  parseRunnerRequest,
  RunnerInputError,
  runOneShotExport,
  type RemotionRunnerResult,
} from '../src/remotion-runner.ts';

const WORKER_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const RUNNER_ENTRY = path.join(WORKER_ROOT, 'src', 'remotion-runner.ts');

const COMP_FIXTURE = {
  version: 1,
  id: 'main',
  name: 'Main',
  width: 1280,
  height: 720,
  fps: 30,
  duration: 2,
  sources: {
    title: { kind: 'text', text: 'Hello' },
  },
  layers: [
    {
      id: 'title',
      name: 'Title',
      time: { start: 0, duration: 2 },
      source: 'title',
    },
  ],
};

function createPrebuiltBundleDir(rootDir: string, name = 'dist-bundle'): string {
  const bundleDir = path.join(rootDir, name);
  fs.mkdirSync(bundleDir, { recursive: true });
  fs.writeFileSync(path.join(bundleDir, 'index.html'), '<html></html>');
  fs.writeFileSync(path.join(bundleDir, 'bundle.js'), 'console.log("ok");');
  fs.writeFileSync(path.join(bundleDir, 'vw-bundle.json'), JSON.stringify({ format: 1 }));
  return bundleDir;
}

interface SubprocessOutcome {
  exitCode: number | null;
  signal: NodeJS.Signals | null;
  stdout: string;
  stderr: string;
}

async function runRunnerSubprocess(
  args: string[],
  options: {
    stdinText?: string;
    closeStdinImmediately?: boolean;
    timeoutMs?: number;
    env?: NodeJS.ProcessEnv;
  } = {},
): Promise<SubprocessOutcome> {
  const child: ChildProcess = spawn(process.execPath, args, {
    cwd: WORKER_ROOT,
    env: options.env ? { ...process.env, ...options.env } : process.env,
    stdio: ['pipe', 'pipe', 'pipe'],
  });

  const stdoutChunks: Buffer[] = [];
  const stderrChunks: Buffer[] = [];
  child.stdout?.on('data', (chunk: Buffer) => stdoutChunks.push(chunk));
  child.stderr?.on('data', (chunk: Buffer) => stderrChunks.push(chunk));

  const closePromise = new Promise<{ exitCode: number | null; signal: NodeJS.Signals | null }>(
    (resolve, reject) => {
      child.once('error', reject);
      child.once('close', (exitCode, signal) => resolve({ exitCode, signal }));
    },
  );

  const timeoutMs = options.timeoutMs ?? 8000;
  let timer: NodeJS.Timeout | undefined;
  const timeoutPromise = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error(`remotion-runner subprocess timed out after ${timeoutMs}ms`));
    }, timeoutMs);
  });

  try {
    if (options.stdinText !== undefined && child.stdin) {
      child.stdin.write(options.stdinText);
      if (options.closeStdinImmediately !== false) {
        child.stdin.end();
      }
    } else if (options.closeStdinImmediately !== false && child.stdin) {
      child.stdin.end();
    }

    const { exitCode, signal } = await Promise.race([closePromise, timeoutPromise]);
    return {
      exitCode,
      signal,
      stdout: Buffer.concat(stdoutChunks).toString('utf8'),
      stderr: Buffer.concat(stderrChunks).toString('utf8'),
    };
  } finally {
    if (timer) clearTimeout(timer);
    if (child.exitCode === null && child.signalCode === null) {
      child.kill('SIGKILL');
      await closePromise.catch(() => {});
    }
  }
}

function parseSingleStdoutJsonLine(stdout: string): RemotionRunnerResult {
  const lines = stdout
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.length > 0);
  assert.equal(lines.length, 1, `expected exactly 1 JSON line on stdout, got ${lines.length}: ${stdout}`);
  return JSON.parse(lines[0]) as RemotionRunnerResult;
}

test('parseRunnerCliArgs & parseRunnerRequest validate CLI modes and input fields', () => {
  assert.deepEqual(parseRunnerCliArgs([]), { mode: 'stdin' });
  assert.deepEqual(parseRunnerCliArgs(['--request', '{"a":1}']), {
    mode: 'arg',
    rawJson: '{"a":1}',
  });
  assert.deepEqual(parseRunnerCliArgs(['--request={"a":1}']), {
    mode: 'arg',
    rawJson: '{"a":1}',
  });

  assert.throws(() => parseRunnerCliArgs(['--unknown']), RunnerInputError);
  assert.throws(() => parseRunnerCliArgs(['--request']), RunnerInputError);
  assert.throws(() => parseRunnerRequest(null), RunnerInputError);
  assert.throws(() => parseRunnerRequest({ workspace_id: 'ws' }), RunnerInputError);

  const valid = parseRunnerRequest({
    protocol_version: 1,
    job_id: 'job_1',
    workspace_id: 'ws_1',
    root_path: '/tmp/ws',
    output_rel_path: 'out/film.mp4',
    composition_id: 'Main',
    deliverable_id: 'deliv_1',
  });
  assert.equal(valid.job_id, 'job_1');
  assert.equal(valid.composition_id, 'Main');
});

const MP4_INPROC_FIXTURE = Buffer.concat([
  Buffer.from([0x00, 0x00, 0x00, 0x18]),
  Buffer.from('ftypmp42'),
  Buffer.from([0x00, 0x00, 0x00, 0x00]),
  Buffer.from('mp42isom-oneshot-inproc'),
]);

test('runOneShotExport completes declarative export via host-trusted bundle fixture (limit=1)', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-runner-inproc-'));
  const ws = path.join(tmp, 'ws');
  fs.mkdirSync(ws, { recursive: true });
  try {
    const hostBundle = createPrebuiltBundleDir(tmp, 'host-bundle');
    fs.writeFileSync(path.join(ws, 'main.composition.json'), JSON.stringify(COMP_FIXTURE));

    const executor = createRemotionExecutor({
      resolveBundle: async () => hostBundle,
      loadRenderer: async () => ({
        selectComposition: async ({ id }) => ({
          id,
          width: 1280,
          height: 720,
          fps: 30,
          durationInFrames: 60,
        }),
        renderMedia: async ({ outputLocation }) => {
          fs.writeFileSync(outputLocation, MP4_INPROC_FIXTURE);
        },
      }),
    });

    const res = await runOneShotExport(
      {
        protocol_version: 1,
        job_id: 'ren_inproc_1',
        workspace_id: 'ws_inproc',
        root_path: ws,
        composition_id: 'main',
        output_rel_path: 'exports/final.mp4',
        deliverable_id: 'deliv_inproc',
      },
      { executor },
    );

    assert.equal(res.protocol_version, 1);
    assert.equal(res.ok, true);
    assert.ok(res.job);
    assert.equal(res.job.job_id, 'ren_inproc_1');
    assert.equal(res.job.status, 'completed');
    assert.equal(res.job.deliverable_id, 'deliv_inproc');
    assert.equal(res.stats?.limit, 1);
    assert.equal(res.stats?.completed, 1);
    assert.equal(res.stats?.peak_active, 1);
    assert.ok(res.job.output_path);
    assert.deepEqual(fs.readFileSync(res.job.output_path), MP4_INPROC_FIXTURE);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('subprocess CLI completes declarative export via host-trusted bundle fixture and exits cleanly', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-runner-cli-ok-'));
  const ws = path.join(tmp, 'ws');
  fs.mkdirSync(ws, { recursive: true });
  const expectedCliBytes = Buffer.concat([
    Buffer.from([0, 0, 0, 24]),
    Buffer.from('ftypmp42'),
    Buffer.from([0, 0, 0, 0]),
    Buffer.from('mp42isom-cli-fixture'),
  ]);
  try {
    const hostBundle = createPrebuiltBundleDir(tmp, 'host-bundle');
    fs.writeFileSync(path.join(ws, 'main.composition.json'), JSON.stringify(COMP_FIXTURE));

    const hookPath = path.join(tmp, 'remotion-fixture-hook.mjs');
    fs.writeFileSync(
      hookPath,
      [
        "import fs from 'node:fs';",
        "import { registerHooks } from 'node:module';",
        'registerHooks({',
        '  resolve(specifier, context, nextResolve) {',
        "    if (specifier === '@remotion/renderer') {",
        "      return { url: 'meridian-fixture://remotion-renderer', shortCircuit: true };",
        '    }',
        '    return nextResolve(specifier, context);',
        '  },',
        '  load(url, context, nextLoad) {',
        "    if (url === 'meridian-fixture://remotion-renderer') {",
        '      return {',
        "        format: 'module',",
        '        shortCircuit: true,',
        '        source: `',
        "          import fs from 'node:fs';",
        '          export async function selectComposition({ id }) {',
        '            return { id, width: 1920, height: 1080, fps: 30, durationInFrames: 90 };',
        '          }',
        '          export async function renderMedia({ outputLocation }) {',
        "            const hdr = Buffer.concat([Buffer.from([0,0,0,24]), Buffer.from(\'ftypmp42\'), Buffer.from([0,0,0,0]), Buffer.from(\'mp42isom-cli-fixture\')]);",
        '            fs.writeFileSync(outputLocation, hdr);',
        '          }',
        '        `,',
        '      };',
        '    }',
        '    return nextLoad(url, context);',
        '  },',
        '});',
      ].join('\n'),
    );

    const requestJson = JSON.stringify({
      protocol_version: 1,
      job_id: 'ren_cli_ok',
      workspace_id: 'ws_cli',
      root_path: ws,
      composition_id: 'main',
      output_rel_path: 'exports/cli-final.mp4',
    });

    const outcome = await runRunnerSubprocess(
      ['--import', pathToFileURL(hookPath).href, RUNNER_ENTRY, '--request', requestJson],
      { env: { VW_REMOTION_BUNDLE: hostBundle } },
    );

    assert.equal(outcome.exitCode, 0, `expected exit 0, stderr=${outcome.stderr}`);
    const parsed = parseSingleStdoutJsonLine(outcome.stdout);
    assert.equal(parsed.protocol_version, 1);
    assert.equal(parsed.ok, true);
    assert.equal(parsed.job?.status, 'completed');
    assert.equal(parsed.stats?.limit, 1);
    assert.equal(parsed.stats?.completed, 1);
    assert.deepEqual(
      fs.readFileSync(path.join(ws, 'exports', 'cli-final.mp4')),
      expectedCliBytes,
    );
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('in-process and subprocess CLI report clean structured failed state when Remotion renderer is absent', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-runner-absent-'));
  const ws = path.join(tmp, 'ws');
  fs.mkdirSync(ws, { recursive: true });
  try {
    const hostBundle = createPrebuiltBundleDir(tmp, 'host-bundle');
    fs.writeFileSync(path.join(ws, 'main.composition.json'), JSON.stringify(COMP_FIXTURE));

    const inProc = await runOneShotExport({
      protocol_version: 1,
      job_id: 'ren_absent_inproc',
      workspace_id: 'ws_abs',
      root_path: ws,
      composition_id: 'main',
      output_rel_path: 'out/final.mp4',
    }, { executor: createRemotionExecutor({
      resolveBundle: async () => hostBundle,
      loadRenderer: async () => { throw new Error('fixture: missing renderer'); },
    }) });
    assert.equal(inProc.ok, false);
    assert.equal(inProc.job?.status, 'failed');
    assert.equal(inProc.stats?.limit, 1);
    assert.equal(inProc.stats?.failed, 1);
    assert.ok(inProc.error && inProc.error.includes('@remotion/renderer'));

    // Subprocess via stdin NDJSON without immediate EOF: runner must NOT stay alive as a daemon.
    const stdinPayload =
      JSON.stringify({
        protocol_version: 1,
        job_id: 'ren_absent_cli',
        workspace_id: 'ws_abs',
        root_path: ws,
        composition_id: 'main',
        output_rel_path: 'out/cli-absent.mp4',
      }) + '\n';

    const hook = path.join(tmp, 'missing-renderer.mjs');
    fs.writeFileSync(hook, `
      import { registerHooks } from 'node:module';
      registerHooks({ resolve(specifier, context, next) {
        if (specifier === '@remotion/renderer') throw new Error('fixture: missing renderer');
        return next(specifier, context);
      } });
    `);
    const outcome = await runRunnerSubprocess(['--import', pathToFileURL(hook).href, RUNNER_ENTRY], {
      stdinText: stdinPayload,
      closeStdinImmediately: false,
      env: { VW_REMOTION_BUNDLE: hostBundle },
    });
    assert.equal(outcome.exitCode, 0, `expected exit 0, stderr=${outcome.stderr}`);
    const parsed = parseSingleStdoutJsonLine(outcome.stdout);
    assert.equal(parsed.ok, false);
    assert.equal(parsed.job?.job_id, 'ren_absent_cli');
    assert.equal(parsed.job?.status, 'failed');
    assert.equal(parsed.stats?.limit, 1);
    assert.equal(parsed.stats?.failed, 1);
    assert.ok(parsed.error && parsed.error.includes('@remotion/renderer'));
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('Exit Gate #4: rejects traversal, .meridian/, and .vw/ output paths without creating hidden dirs', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-runner-guard-'));
  const ws = path.join(base, 'ws');
  const outside = path.join(base, 'outside');
  fs.mkdirSync(ws, { recursive: true });
  fs.mkdirSync(outside, { recursive: true });

  const dirLinkType = process.platform === 'win32' ? 'junction' : 'dir';
  fs.symlinkSync(outside, path.join(ws, 'escape-link'), dirLinkType);

  try {
    const blockedTargets = [
      '../outside/evil.mp4',
      '.meridian/state.mp4',
      'nested/.meridian/out.mp4',
      '.vw/cache.mp4',
      'escape-link/out.mp4',
    ];

    for (const target of blockedTargets) {
      const res = await runOneShotExport({
        protocol_version: 1,
        workspace_id: 'ws_guard',
        root_path: ws,
        output_rel_path: target,
      });
      assert.equal(res.ok, false, `expected guard failure for ${target}`);
      assert.equal(res.job, null);
      assert.ok(res.error && res.error.length > 0);
    }

    // Subprocess CLI verification for traversal and .meridian/.vw rejection
    for (const target of ['../outside/cli.mp4', '.meridian/cli.mp4', '.vw/cli.mp4']) {
      const outcome = await runRunnerSubprocess([
        RUNNER_ENTRY,
        '--request',
        JSON.stringify({
          protocol_version: 1,
          workspace_id: 'ws_guard',
          root_path: ws,
          output_rel_path: target,
        }),
      ]);
      assert.equal(outcome.exitCode, 0, `expected handled exit 0 for ${target}, stderr=${outcome.stderr}`);
      const parsed = parseSingleStdoutJsonLine(outcome.stdout);
      assert.equal(parsed.ok, false);
      assert.equal(parsed.job, null);
      assert.ok(parsed.error && parsed.error.length > 0);
    }

    const entries = fs.readdirSync(ws);
    assert.equal(entries.includes('.meridian'), false);
    assert.equal(entries.includes('.vw'), false);
    assert.equal(fs.readdirSync(outside).length, 0);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('subprocess CLI exits non-zero on invalid CLI arguments, malformed JSON, or empty stdin', async () => {
  const badArgs = await runRunnerSubprocess([RUNNER_ENTRY, '--bogus']);
  assert.notEqual(badArgs.exitCode, 0);
  const badArgsJson = parseSingleStdoutJsonLine(badArgs.stdout);
  assert.equal(badArgsJson.ok, false);

  const badJson = await runRunnerSubprocess([RUNNER_ENTRY, '--request', '{not-json']);
  assert.notEqual(badJson.exitCode, 0);
  const badJsonParsed = parseSingleStdoutJsonLine(badJson.stdout);
  assert.equal(badJsonParsed.ok, false);

  const emptyStdin = await runRunnerSubprocess([RUNNER_ENTRY], {
    stdinText: '   \n',
    closeStdinImmediately: true,
  });
  assert.notEqual(emptyStdin.exitCode, 0);
  const emptyStdinParsed = parseSingleStdoutJsonLine(emptyStdin.stdout);
  assert.equal(emptyStdinParsed.ok, false);
});

test('rejects untrusted executable workspace JS entries and workspace JS bundles by default', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-runner-untrusted-'));
  const ws = path.join(tmp, 'ws');
  fs.mkdirSync(ws, { recursive: true });
  try {
    createPrebuiltBundleDir(ws, 'dist-bundle');
    fs.writeFileSync(path.join(ws, 'entry.tsx'), 'export const Root = () => null;');

    const resBundle = await runOneShotExport({
      protocol_version: 1,
      job_id: 'ren_untrusted_bundle',
      workspace_id: 'ws_untrusted',
      root_path: ws,
      composition_id: 'dist-bundle',
      output_rel_path: 'out/evil.mp4',
    });
    assert.equal(resBundle.ok, false);
    assert.ok(resBundle.error && resBundle.error.includes('Untrusted project executable'));

    const resEntry = await runOneShotExport({
      protocol_version: 1,
      job_id: 'ren_untrusted_entry',
      workspace_id: 'ws_untrusted',
      root_path: ws,
      composition_id: 'entry.tsx',
      output_rel_path: 'out/evil.mp4',
    });
    assert.equal(resEntry.ok, false);
    assert.ok(resEntry.error && resEntry.error.includes('untrusted executable composition_id'));
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
