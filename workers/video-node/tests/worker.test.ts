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

test('Exit Gate #1: zero @deepseek-ai/* or cordis references in slim video-node (src, nodes)', () => {
  const pkgRaw = fs.readFileSync(path.join(WORKER_ROOT, 'package.json'), 'utf8');
  assert.equal(pkgRaw.includes('@deepseek-ai/'), false);
  assert.equal(pkgRaw.includes('cordis'), false);

  const tsFiles = [
    ...collectTsFiles(path.join(WORKER_ROOT, 'src')),
    ...collectTsFiles(path.join(WORKER_ROOT, 'nodes')),
  ];
  assert.ok(tsFiles.length >= 5, `expected retained ts files, got ${tsFiles.length}`);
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

test('Red Line 1: zero symlinks/junctions, file: deps, /vw-api/, or .meridian-data in video-node', () => {
  const pkg = JSON.parse(fs.readFileSync(path.join(WORKER_ROOT, 'package.json'), 'utf8')) as Record<
    string,
    unknown
  >;
  for (const section of [
    'dependencies',
    'devDependencies',
    'optionalDependencies',
    'peerDependencies',
  ]) {
    const deps = pkg[section] as Record<string, string> | undefined;
    if (!deps) continue;
    for (const [name, version] of Object.entries(deps)) {
      assert.equal(
        String(version).startsWith('file:'),
        false,
        `forbidden local file: dependency ${name}: ${version} in ${section}`,
      );
    }
  }

  const realWorkerRoot = fs.realpathSync(WORKER_ROOT);
  const walk = (dir: string): string[] => {
    const out: string[] = [];
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (entry.name === 'node_modules' || entry.name === '.git') continue;
      const full = path.join(dir, entry.name);
      const stat = fs.lstatSync(full);
      assert.equal(stat.isSymbolicLink(), false, `forbidden symlink detected: ${full}`);
      const expectedReal = path.join(realWorkerRoot, path.relative(WORKER_ROOT, full));
      assert.equal(
        fs.realpathSync(full),
        expectedReal,
        `forbidden junction/reparse detected: ${full}`,
      );
      if (stat.isDirectory()) {
        out.push(...walk(full));
      } else if (/\.(ts|tsx|js|mjs|cjs|json)$/.test(entry.name)) {
        out.push(full);
      }
    }
    return out;
  };

  for (const dirName of ['src', 'nodes']) {
    for (const file of walk(path.join(WORKER_ROOT, dirName))) {
      const content = fs.readFileSync(file, 'utf8');
      for (const token of ['/vw-api/', '@deepseek-ai', '.meridian-data']) {
        assert.equal(
          content.includes(token),
          false,
          `forbidden token ${token} found in ${file}`,
        );
      }
    }
  }
  walk(path.join(WORKER_ROOT, 'tests'));
});

test('src has zero imports from nodes/composition/host/', () => {
  for (const file of collectTsFiles(path.join(WORKER_ROOT, 'src'))) {
    const content = fs.readFileSync(file, 'utf8');
    assert.equal(
      content.includes('nodes/composition/host'),
      false,
      `forbidden host import in ${file}`,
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
    'pack.json',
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

  for (const preserved of [
    path.join('nodes', 'composition', 'composition.json'),
    path.join('nodes', 'voice', 'voice.json'),
    path.join('nodes', 'composition', 'shared', 'document.ts'),
    path.join('src', 'host', 'export', 'remotion', 'runtime.ts'),
    path.join('src', 'path-guard.ts'),
    path.join('src', 'protocol.ts'),
    path.join('src', 'render-queue.ts'),
    path.join('src', 'remotion-runner.ts'),
  ]) {
    assert.equal(fs.existsSync(path.join(WORKER_ROOT, preserved)), true, `missing ${preserved}`);
  }

  const compDoc = parseComposition(compositionDocument);
  assert.equal(compDoc.name, 'Main');
  assert.equal(compDoc.duration, 5);
  assert.equal(compDoc.layers.length, 1);

  // Superseded backend directories and dead entry points must stay pruned.
  for (const pruned of [
    path.join('nodes', 'composition', 'host'),
    path.join('nodes', 'voice', 'shared', 'voice.ts'),
    path.join('src', 'rpc.ts'),
    path.join('src', 'index.ts'),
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
    assert.throws(() => assertPathWithinRoot(tmp, 'out/../out/final.mp4'), PathGuardError);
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

test('protocol_version, request validation, and staging parsing follow the Rust contract', () => {
  assert.throws(() => parseRunnerRequest(null), RunnerInputError);
  assert.throws(() => parseRunnerRequest({ workspace_id: 'ws' }), RunnerInputError);
  assert.throws(
    () =>
      parseRunnerRequest({
        protocol_version: 2,
        workspace_id: 'ws',
        root_path: '/tmp/ws',
        output_rel_path: 'out/film.mp4',
      }),
    RunnerInputError,
  );

  const valid = parseRunnerRequest({
    protocol_version: 1,
    job_id: 'job_1',
    workspace_id: 'ws_1',
    root_path: '/tmp/ws',
    output_rel_path: 'out/film.mp4',
    composition_id: 'Main',
    deliverable_id: 'deliv_1',
    staging_output_path: path.join(os.tmpdir(), 'staging', 'job_1.mp4.tmp'),
  });
  assert.equal(valid.protocol_version, 1);
  assert.equal(valid.job_id, 'job_1');
  assert.equal(valid.composition_id, 'Main');
  assert.ok(valid.staging_output_path?.endsWith('job_1.mp4.tmp'));
});

const MP4_INPUTPROPS = Buffer.concat([
  Buffer.from([0x00, 0x00, 0x00, 0x18]),
  Buffer.from('ftypmp42'),
  Buffer.from([0x00, 0x00, 0x00, 0x00]),
  Buffer.from('mp42isom-inputprops'),
]);
const WEBM_FIXTURE = Buffer.concat([
  Buffer.from([0x1a, 0x45, 0xdf, 0xa3, 0x9f, 0x42, 0x86, 0x81, 0x01]),
  Buffer.from('webm'),
]);
const MP4_STAGED = Buffer.concat([
  Buffer.from([0x00, 0x00, 0x00, 0x18]),
  Buffer.from('ftypmp42'),
  Buffer.from([0x00, 0x00, 0x00, 0x00]),
  Buffer.from('mp42isom-staged'),
]);

test('createRemotionExecutor passes { composition: doc } as inputProps to selectComposition and renderMedia', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-inputprops-'));
  const tmp = path.join(base, 'ws');
  fs.mkdirSync(tmp, { recursive: true });
  try {
    const bundleDir = createPrebuiltBundleDir(base, 'host-bundle');
    fs.mkdirSync(path.join(tmp, 'assets'));
    fs.writeFileSync(path.join(tmp, 'assets', 'bg.png'), 'fixture');
    fs.writeFileSync(
      path.join(tmp, 'main.composition.json'),
      JSON.stringify(compositionDocument),
    );
    let selected: Record<string, unknown> | undefined;
    let rendered: Record<string, unknown> | undefined;
    const executor = createRemotionExecutor({
      resolveBundle: async () => bundleDir,
      loadRenderer: async () => ({
        selectComposition: async (opts) => {
          selected = opts as unknown as Record<string, unknown>;
          return {
            id: String(opts.id),
            width: 1280,
            height: 720,
            fps: 30,
            durationInFrames: 90,
            inputProps: opts.inputProps,
          };
        },
        renderMedia: async (opts) => {
          rendered = opts as unknown as Record<string, unknown>;
          fs.writeFileSync(opts.outputLocation, MP4_INPUTPROPS);
        },
      }),
    });

    const queue = new RenderQueue(1, executor);
    const { completion } = queue.enqueue({
      job_id: 'inputprops',
      workspace_id: 'ws_input',
      root_path: tmp,
      composition_id: 'main',
      output_rel_path: 'out/main.mp4',
    });
    const record = await completion;
    assert.equal(record.status, 'completed');

    assert.ok(selected && rendered);
    const selectedProps = selected.inputProps as { composition: { name: string; duration: number } };
    const renderedProps = rendered.inputProps as { composition: { name: string; duration: number } };
    assert.equal(selectedProps.composition.name, 'Main');
    assert.equal(selectedProps.composition.duration, 5);
    assert.deepEqual(renderedProps, selectedProps);
    assert.deepEqual(fs.readFileSync(path.join(tmp, 'out', 'main.mp4')), MP4_INPUTPROPS);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('one-shot document export applies dimensions and fractional fps to both renderer calls', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-export-options-'));
  const root = path.join(base, 'ws');
  fs.mkdirSync(root, { recursive: true });
  try {
    const doc = {
      ...compositionDocument, name: '片头 / Title',
      sources: { title: { kind: 'text', text: 'Hello' } },
      tracks: [{ id: 'v1', label: 'Titles', kind: 'overlay', order: 1 }],
      layers: [{ id: 'title', name: 'Title', trackId: 'v1', source: 'title', time: { start: 0, duration: 5 } }],
    };
    fs.writeFileSync(path.join(root, 'main.composition.json'), JSON.stringify(doc));
    const options = { width: 854, height: 480, fps: 23.976 };
    const inputProps = { composition: { ...doc, ...options } };
    const executor = createRemotionExecutor({
      resolveBundle: async () => createPrebuiltBundleDir(base, 'host-bundle'),
      loadRenderer: async () => ({
        selectComposition: async (args) => {
          assert.equal(args.id, 'Main');
          assert.deepEqual(args.inputProps, inputProps);
          return { id: args.id, width: 1920, height: 1080, fps: 30, durationInFrames: 150 };
        },
        renderMedia: async (args) => {
          assert.deepEqual(args.inputProps, inputProps);
          assert.deepEqual(args.composition, { id: 'Main', ...options, durationInFrames: 120 });
          assert.equal(args.codec, 'vp8');
          assert.equal(path.extname(args.outputLocation), '.webm');
          fs.writeFileSync(args.outputLocation, WEBM_FIXTURE);
        },
      }),
    });
    const result = await runOneShotExport({
      protocol_version: 1, workspace_id: 'ws', root_path: root, output_rel_path: 'film.webm',
      ...options, format: 'webm', codec: 'vp8',
    }, { executor });
    assert.equal(result.ok, true, result.error);
    assert.deepEqual(JSON.parse(fs.readFileSync(path.join(root, 'main.composition.json'), 'utf8')), doc);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('container defaults, codec selection and invalid render parameters', () => {
  const base = { protocol_version: 1, root_path: 'ws', workspace_id: 'w', output_rel_path: 'export' };
  for (const [params, expected] of [
    [{}, ['mp4', 'h264']],
    [{ format: 'mov' }, ['mov', 'prores']],
    [{ output_rel_path: 'x.WEBM' }, ['webm', 'vp9']],
    [{ codec: 'vp8' }, ['webm', 'vp8']],
    [{ format: 'mov', codec: 'h264' }, ['mov', 'h264']],
    [{ format: 'mp4', codec: 'h265' }, ['mp4', 'h265']],
  ] as const) {
    const { format, codec } = resolveEncoding(parseRunnerRequest({ ...base, ...params }));
    assert.deepEqual([format, codec], expected);
  }
  for (const invalid of [
    { width: 15 }, { width: '16' }, { width: null }, { height: 16.5 }, { fps: 0 }, { fps: Infinity },
    { format: 'avi' }, { codec: 'av1' }, { format: 'webm', codec: 'h265' }, { output_rel_path: 'file.mov', codec: 'vp9' },
  ]) assert.throws(() => parseRunnerRequest({ ...base, ...invalid }), RunnerInputError);
});

test('runOneShotExport renders into staging_output_path and returns that path with protocol_version', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-staging-'));
  const ws = path.join(base, 'ws');
  const staging = path.join(base, '.meridian', 'render-staging', 'job_stage', 'job_stage.mp4.tmp');
  fs.mkdirSync(ws, { recursive: true });
  try {
    const hostBundle = createPrebuiltBundleDir(base, 'host-bundle');
    const doc = {
      ...compositionDocument,
      sources: { title: { kind: 'text', text: 'Stage' } },
      layers: [{ id: 'title', name: 'Title', time: { start: 0, duration: 1 }, source: 'title' }],
      duration: 1,
    };
    fs.writeFileSync(path.join(ws, 'main.composition.json'), JSON.stringify(doc));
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
        renderMedia: async ({ outputLocation, codec, composition }) => {
          assert.equal(path.extname(outputLocation), '.mov');
          assert.equal(codec, 'prores');
          assert.deepEqual(composition, { id: 'Main', width: 640, height: 1080, fps: 24, durationInFrames: 24 });
          fs.writeFileSync(outputLocation, MP4_STAGED);
        },
      }),
    });
    const res = await runOneShotExport(
      {
        protocol_version: 1,
        job_id: 'job_stage',
        workspace_id: 'ws_stage',
        root_path: ws,
        composition_id: 'main',
        output_rel_path: 'out/final.mp4',
        staging_output_path: staging,
        width: 640, fps: 24, format: 'mov',
      },
      { executor },
    );
    assert.equal(res.protocol_version, 1);
    assert.equal(res.ok, true, res.error);
    assert.equal(res.job?.status, 'completed');
    assert.equal(res.job?.output_path, staging);
    const stat = fs.lstatSync(staging);
    assert.equal(stat.isFile(), true);
    assert.equal(stat.isSymbolicLink(), false);
    assert.deepEqual(fs.readFileSync(staging), MP4_STAGED);
    assert.equal(fs.existsSync(path.join(ws, 'out', 'final.mp4')), false);
    assert.equal(fs.existsSync(path.join(ws, 'out')), false);
    assert.equal(fs.readdirSync(ws).includes('.meridian'), false);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('runOneShotExport rejects a symlinked staging leaf without writing the workspace', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-staging-link-'));
  const ws = path.join(base, 'ws');
  const outside = path.join(base, 'outside');
  const staging = path.join(base, 'staging', 'job_link', 'linked.mp4.tmp');
  fs.mkdirSync(ws, { recursive: true });
  fs.mkdirSync(path.dirname(staging), { recursive: true });
  fs.mkdirSync(outside, { recursive: true });
  fs.writeFileSync(path.join(outside, 'keep.txt'), 'outside');
  try {
    createPrebuiltBundleDir(ws);
    const linkType = process.platform === 'win32' ? 'junction' : 'dir';
    fs.symlinkSync(outside, staging, linkType);
    const res = await runOneShotExport({
      protocol_version: 1,
      job_id: 'job_link',
      workspace_id: 'ws_link',
      root_path: ws,
      composition_id: 'dist-bundle',
      output_rel_path: 'out/final.mp4',
      staging_output_path: staging,
    });
    assert.equal(res.ok, false);
    assert.equal(res.job, null);
    assert.ok(res.error && res.error.toLowerCase().includes('symlink'));
    assert.equal(fs.readFileSync(path.join(outside, 'keep.txt'), 'utf8'), 'outside');
    assert.equal(fs.existsSync(path.join(ws, 'out')), false);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('one-shot runner subprocess exits cleanly with a single protocol_version 1 line', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-runner-cli-'));
  const ws = path.join(base, 'ws');
  const staging = path.join(base, 'staging', 'ren_cli_stage', 'cli.mp4.tmp');
  fs.mkdirSync(ws, { recursive: true });
  try {
    const hostBundle = createPrebuiltBundleDir(base, 'host-bundle');
    const doc = {
      ...compositionDocument,
      sources: { title: { kind: 'text', text: 'CLI' } },
      layers: [{ id: 'title', name: 'Title', time: { start: 0, duration: 3 }, source: 'title' }],
      duration: 3,
    };
    fs.writeFileSync(path.join(ws, 'main.composition.json'), JSON.stringify(doc));
    const hookPath = path.join(base, 'remotion-fixture-hook.mjs');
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
        '          export async function selectComposition({ id, inputProps }) {',
        '            return { id, width: 1920, height: 1080, fps: 30, durationInFrames: 90, inputProps };',
        '          }',
        '          export async function renderMedia({ outputLocation }) {',
        "            const hdr = Buffer.concat([Buffer.from([0,0,0,24]), Buffer.from('ftypmp42'), Buffer.from([0,0,0,0]), Buffer.from('mp42isom-cli-staged')]);",
        "            fs.writeFileSync(outputLocation, hdr);",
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
      job_id: 'ren_cli_stage',
      workspace_id: 'ws_cli',
      root_path: ws,
      composition_id: 'main',
      output_rel_path: 'exports/cli-final.mp4',
      staging_output_path: staging,
    });
    const child = spawn(
      process.execPath,
      ['--import', pathToFileURL(hookPath).href, RUNNER_ENTRY, '--request', requestJson],
      {
        cwd: WORKER_ROOT,
        env: { ...process.env, VW_REMOTION_BUNDLE: hostBundle },
        stdio: ['pipe', 'pipe', 'pipe'],
      },
    );
    const stdout: Buffer[] = [];
    const stderr: Buffer[] = [];
    child.stdout?.on('data', (chunk: Buffer) => stdout.push(chunk));
    child.stderr?.on('data', (chunk: Buffer) => stderr.push(chunk));
    child.stdin?.end();
    const exitCode = await new Promise<number | null>((resolve) => child.on('close', resolve));
    assert.equal(exitCode, 0, Buffer.concat(stderr).toString('utf8'));

    const lines = Buffer.concat(stdout)
      .toString('utf8')
      .split(/\r?\n/)
      .filter((line) => line.trim().length > 0);
    assert.equal(lines.length, 1, 'the one-shot runner must print exactly one JSON line');
    const parsed = JSON.parse(lines[0]) as RemotionRunnerResult;
    assert.equal(parsed.protocol_version, 1);
    assert.equal(parsed.ok, true);
    assert.equal(parsed.job?.status, 'completed');
    assert.equal(parsed.job?.output_path, staging);
    assert.equal(fs.existsSync(staging), true);
    assert.equal(fs.existsSync(path.join(ws, 'exports', 'cli-final.mp4')), false);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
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
