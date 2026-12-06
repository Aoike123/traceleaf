import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { importLegacyItem, scanLegacyLibrary } from '../src/legacy-importer.ts';
import { PathGuardError } from '../src/path-guard.ts';
import type {
  LegacyImportItemResult,
  LegacyLibraryScanResult,
  QaProbeMetrics,
} from '../src/protocol.ts';
import { probeQaMetrics } from '../src/qa-probe.ts';
import { createWorkerDispatcher, resolveVideoLeaseKeys } from '../src/rpc.ts';

function snapshotTreeState(
  dir: string,
): Map<string, { mtimeMs: number; size: number; sha256: string }> {
  const out = new Map<string, { mtimeMs: number; size: number; sha256: string }>();
  const walk = (cursor: string) => {
    const entries = fs
      .readdirSync(cursor, { withFileTypes: true })
      .sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      const full = path.join(cursor, entry.name);
      const rel = path.relative(dir, full).replaceAll('\\', '/');
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile()) {
        const stat = fs.statSync(full);
        const buf = fs.readFileSync(full);
        out.set(rel, {
          mtimeMs: stat.mtimeMs,
          size: stat.size,
          sha256: crypto.createHash('sha256').update(buf).digest('hex'),
        });
      }
    }
  };
  walk(dir);
  return out;
}

function makeIsoBox(type: string, payload: Buffer): Buffer {
  const header = Buffer.allocUnsafe(8);
  header.writeUInt32BE(8 + payload.length, 0);
  header.write(type, 4, 4, 'ascii');
  return Buffer.concat([header, payload]);
}

function buildMinimalMp4Buffer(opts: {
  width: number;
  height: number;
  durationSec: number;
  fps: number;
}): Buffer {
  const ftypPayload = Buffer.from('isom\0\0\x02\0isomiso2mp41', 'latin1');
  const ftyp = makeIsoBox('ftyp', ftypPayload);

  // mvhd v0 (100 bytes payload)
  const timescale = 1000;
  const mvhdPayload = Buffer.alloc(100);
  mvhdPayload.writeUInt8(0, 0);
  mvhdPayload.writeUInt32BE(timescale, 12);
  mvhdPayload.writeUInt32BE(Math.round(opts.durationSec * timescale), 16);
  const mvhd = makeIsoBox('mvhd', mvhdPayload);

  // tkhd v0 (84 bytes payload; width/height 16.16 fixed point at 76 and 80)
  const tkhdPayload = Buffer.alloc(84);
  tkhdPayload.writeUInt8(0, 0);
  tkhdPayload.writeUInt32BE(opts.width * 65536, 76);
  tkhdPayload.writeUInt32BE(opts.height * 65536, 80);
  const tkhd = makeIsoBox('tkhd', tkhdPayload);

  // mdhd v0 (24 bytes payload) + stts (16 bytes payload)
  const mdhdPayload = Buffer.alloc(24);
  mdhdPayload.writeUInt8(0, 0);
  const mediaTimescale = 90_000;
  mdhdPayload.writeUInt32BE(mediaTimescale, 12);
  const mdhd = makeIsoBox('mdhd', mdhdPayload);

  const sttsPayload = Buffer.alloc(16);
  sttsPayload.writeUInt32BE(1, 4);
  sttsPayload.writeUInt32BE(Math.round(opts.durationSec * opts.fps), 8);
  sttsPayload.writeUInt32BE(Math.round(mediaTimescale / opts.fps), 12);
  const stts = makeIsoBox('stts', sttsPayload);

  const stbl = makeIsoBox('stbl', stts);
  const minf = makeIsoBox('minf', stbl);
  const mdia = makeIsoBox('mdia', Buffer.concat([mdhd, minf]));
  const trak = makeIsoBox('trak', Buffer.concat([tkhd, mdia]));
  const moov = makeIsoBox('moov', Buffer.concat([mvhd, trak]));

  return Buffer.concat([ftyp, moov]);
}

function assertNoForbiddenTokens(serialized: string, label: string): void {
  assert.equal(serialized.includes('@deepseek-ai/'), false, `${label}: leaked @deepseek-ai/`);
  assert.equal(/\bdsh_[a-z0-9_]+/i.test(serialized), false, `${label}: leaked dsh_*`);
  assert.equal(/\bcordis_[a-z0-9_]+/i.test(serialized), false, `${label}: leaked cordis_*`);
  assert.equal(serialized.includes('127.0.0.1'), false, `${label}: leaked 127.0.0.1 endpoint`);
  assert.equal(serialized.includes('localhost:'), false, `${label}: leaked localhost endpoint`);
  assert.equal(serialized.includes('sk-secret-local-token'), false, `${label}: leaked secret token`);
  assert.equal(serialized.includes('Bearer abcdef'), false, `${label}: leaked bearer token`);
  assert.equal(serialized.includes('\\\\.\\pipe\\'), false, `${label}: leaked pipe token`);
}

function createTempLegacyFixture(baseDir: string): string {
  const legacyDir = path.join(baseDir, 'legacy-vw');
  const assetsDir = path.join(legacyDir, 'assets');
  const methodsDir = path.join(legacyDir, 'methods');
  fs.mkdirSync(path.join(assetsDir, 'motion'), { recursive: true });
  fs.mkdirSync(path.join(assetsDir, 'composition', 'composition.reference', 'entries', 'm_ref01'), {
    recursive: true,
  });
  fs.mkdirSync(methodsDir, { recursive: true });

  const asset1Payload = JSON.stringify(
    {
      id: 'slide-in-wipe',
      label: 'Slide In Wipe',
      description:
        'Transition preset powered by @deepseek-ai/dsh-runtime at http://127.0.0.1:4190/internal',
      dependencies: ['@deepseek-ai/dsh-runtime', '@deepseek-ai/cordis', 'remotion'],
      dsh_session_id: 'dsh_sess_999',
      cordis_context: { plugin: 'vw-motion' },
      endpoint_token: 'sk-secret-local-token-1234567890',
      local_endpoint: 'http://localhost:8787/rpc',
      easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
    },
    null,
    2,
  );
  fs.writeFileSync(path.join(assetsDir, 'motion', 'slide-in.json'), asset1Payload);
  fs.writeFileSync(path.join(assetsDir, 'motion', 'slide-in-duplicate.json'), asset1Payload);

  fs.writeFileSync(
    path.join(
      assetsDir,
      'composition',
      'composition.reference',
      'entries',
      'm_ref01',
      'record.json',
    ),
    JSON.stringify({
      version: 1,
      pack: 'composition',
      type: 'composition.reference',
      id: 'm_ref01',
      label: 'Hero Lower Third',
      tags: ['title', 'lower-third'],
      dsh_host: 'http://127.0.0.1:9001',
    }),
  );
  fs.writeFileSync(
    path.join(
      assetsDir,
      'composition',
      'composition.reference',
      'entries',
      'm_ref01',
      'content.bin',
    ),
    Buffer.from([0x01, 0x02, 0x03, 0x04, 0x05]),
  );

  const method1Payload = JSON.stringify(
    {
      id: 'tech-explainer-60s',
      title: '60s Tech Explainer',
      version: 2,
      dsh_workflow_id: 'dsh_wf_42',
      cordis_plugin: 'video-workbench-plugin',
      host_endpoint: 'ws://127.0.0.1:7788/ws',
      api_key: 'Bearer abcdef123456',
      steps: [
        { id: 'script', title: 'Write Script', owner_role: 'script_writer' },
        { id: 'voice', title: 'Synthesize Voice', owner_role: 'voice_worker' },
      ],
      gates: [{ id: 'qa-duration', maxDurationSec: 65 }],
      notes: 'Migrated from @deepseek-ai/dsh-core using dsh_runner_v1 and \\\\.\\pipe\\vw_ipc',
    },
    null,
    2,
  );
  fs.writeFileSync(path.join(methodsDir, 'tech-explainer.json'), method1Payload);
  fs.writeFileSync(path.join(methodsDir, 'tech-explainer-copy.json'), method1Payload);

  fs.writeFileSync(
    path.join(methodsDir, 'short-hook.md'),
    [
      '# Short Hook SOP',
      '',
      'Requires @deepseek-ai/dsh-cli and dsh_token_xyz at http://localhost:3100/v1',
      '1. Hook viewer in first 3 seconds.',
      '2. Verify LUFS between -16 and -12.',
    ].join('\n'),
  );

  return legacyDir;
}

test('scanLegacyLibrary is strictly read-only, deduplicates by SHA-256, and strips DSH/cordis/local endpoint metadata', () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-legacy-scan-'));
  try {
    const legacyDir = createTempLegacyFixture(base);
    const beforeSnapshot = snapshotTreeState(legacyDir);

    const dedupedScan = scanLegacyLibrary({ legacyRootDir: legacyDir, dedupeByHash: true });
    assert.equal(dedupedScan.exists, true);
    assert.equal(dedupedScan.assetsDirExists, true);
    assert.equal(dedupedScan.methodsDirExists, true);
    assert.equal(dedupedScan.dedupeByHash, true);
    assert.equal(dedupedScan.totalScanned, 6);
    assert.equal(dedupedScan.uniqueCount, 4);
    assert.equal(dedupedScan.duplicatesSkipped, 2);
    assert.equal(dedupedScan.assets.length, 2);
    assert.equal(dedupedScan.methods.length, 2);

    const slideIn = dedupedScan.assets.find((a) => a.id === 'slide-in-wipe');
    assert.ok(slideIn);
    assert.equal(slideIn.sha256.length, 64);
    assert.ok(slideIn.strippedMetadataKeys.length > 0);
    assert.deepEqual((slideIn.manifestEntry.metadata as { dependencies: string[] }).dependencies, [
      'remotion',
    ]);
    assertNoForbiddenTokens(JSON.stringify(slideIn.manifestEntry), 'slideIn.manifestEntry');

    const refAsset = dedupedScan.assets.find((a) => a.id === 'm_ref01');
    assert.ok(refAsset);
    assert.equal(
      refAsset.sha256,
      crypto.createHash('sha256').update(Buffer.from([1, 2, 3, 4, 5])).digest('hex'),
    );
    assertNoForbiddenTokens(JSON.stringify(refAsset.manifestEntry), 'refAsset.manifestEntry');

    const jsonMethod = dedupedScan.methods.find((m) => m.id === 'tech-explainer-60s');
    assert.ok(jsonMethod);
    assert.equal(jsonMethod.sopMethod.studio_id, 'video');
    assert.equal(jsonMethod.sopMethod.version, 2);
    assert.deepEqual(jsonMethod.sopMethod.gates, [{ id: 'qa-duration', maxDurationSec: 65 }]);
    assertNoForbiddenTokens(JSON.stringify(jsonMethod.sopMethod), 'jsonMethod.sopMethod');

    const mdMethod = dedupedScan.methods.find((m) => m.title === 'Short Hook SOP');
    assert.ok(mdMethod);
    assertNoForbiddenTokens(JSON.stringify(mdMethod.sopMethod), 'mdMethod.sopMethod');

    // Repeat scan with dedupeByHash: false returns all 6 items and marks duplicateOf
    const fullScan = scanLegacyLibrary({ legacyRootDir: legacyDir, dedupeByHash: false });
    assert.equal(fullScan.totalScanned, 6);
    assert.equal(fullScan.assets.length, 3);
    assert.equal(fullScan.methods.length, 3);
    assert.equal(fullScan.duplicatesSkipped, 2);
    const sameHashAssets = fullScan.assets.filter((a) => a.sha256 === slideIn.sha256);
    assert.equal(sameHashAssets.length, 2);
    assert.equal(sameHashAssets.filter((a) => a.duplicateOf === undefined).length, 1);
    assert.equal(sameHashAssets.filter((a) => a.duplicateOf === 'slide-in-wipe').length, 1);

    // Read-only guarantee: source files, sizes, hashes, and mtimes must be 100% untouched
    const afterSnapshot = snapshotTreeState(legacyDir);
    assert.deepEqual(afterSnapshot, beforeSnapshot);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('importLegacyItem copies sanitized entries to dedicated Meridian import dir, deduplicates by SHA-256, and enforces path purity', () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-legacy-import-'));
  try {
    const legacyDir = createTempLegacyFixture(base);
    const projectDir = path.join(base, 'user-video-project');
    fs.mkdirSync(projectDir, { recursive: true });
    fs.writeFileSync(path.join(projectDir, 'canvas.json'), JSON.stringify({ nodes: [] }));

    const dedicatedImportDir = path.join(base, 'meridian-data', 'imports');
    const beforeLegacy = snapshotTreeState(legacyDir);
    const beforeProject = snapshotTreeState(projectDir);

    // 1) Import method into dedicated import dir
    const firstImport = importLegacyItem({
      legacyRootDir: legacyDir,
      relPath: 'methods/tech-explainer.json',
      targetDir: dedicatedImportDir,
      projectRootDir: projectDir,
    });
    assert.equal(firstImport.imported, true);
    assert.equal(firstImport.skippedDuplicate, false);
    assert.ok(fs.existsSync(firstImport.targetPath));
    const importedMethodJson = fs.readFileSync(firstImport.targetPath, 'utf8');
    assertNoForbiddenTokens(importedMethodJson, 'imported method file');

    // 2) Re-importing the exact duplicate file (different path, identical SHA-256) skips cleanly
    const dupImport = importLegacyItem({
      legacyRootDir: legacyDir,
      relPath: 'methods/tech-explainer-copy.json',
      targetDir: dedicatedImportDir,
      projectRootDir: projectDir,
    });
    assert.equal(dupImport.imported, false);
    assert.equal(dupImport.skippedDuplicate, true);
    assert.equal(dupImport.reason, 'duplicate_sha256');
    assert.equal(dupImport.sha256, firstImport.sha256);

    // 3) Importing AssetStore binary entry copies binary payload & clean manifest
    const assetImport = importLegacyItem({
      legacyRootDir: legacyDir,
      itemId: 'm_ref01',
      targetDir: dedicatedImportDir,
      projectRootDir: projectDir,
    });
    assert.equal(assetImport.imported, true);
    const assetManifest = JSON.parse(fs.readFileSync(assetImport.targetPath, 'utf8')) as {
      payload_rel_path: string;
      sha256: string;
    };
    assert.ok(assetManifest.payload_rel_path);
    const copiedBin = fs.readFileSync(path.join(dedicatedImportDir, assetManifest.payload_rel_path));
    assert.deepEqual(copiedBin, Buffer.from([1, 2, 3, 4, 5]));

    // 4) Path purity: reject writing into project .meridian/, .vw/, projectRootDir, or legacyRootDir
    assert.throws(
      () =>
        importLegacyItem({
          legacyRootDir: legacyDir,
          relPath: 'methods/short-hook.md',
          targetDir: path.join(projectDir, '.meridian', 'imports'),
        }),
      PathGuardError,
    );
    assert.throws(
      () =>
        importLegacyItem({
          legacyRootDir: legacyDir,
          relPath: 'methods/short-hook.md',
          targetDir: path.join(projectDir, '.vw', 'imports'),
        }),
      PathGuardError,
    );
    assert.throws(
      () =>
        importLegacyItem({
          legacyRootDir: legacyDir,
          relPath: 'methods/short-hook.md',
          targetDir: path.join(projectDir, 'imported-methods'),
          projectRootDir: projectDir,
        }),
      PathGuardError,
    );
    assert.throws(
      () =>
        importLegacyItem({
          legacyRootDir: legacyDir,
          relPath: 'methods/short-hook.md',
          targetDir: path.join(legacyDir, 'imports'),
        }),
      PathGuardError,
    );
    assert.throws(
      () =>
        importLegacyItem({
          legacyRootDir: legacyDir,
          relPath: '../escape.json',
          targetDir: dedicatedImportDir,
        }),
      PathGuardError,
    );

    // Both legacy dir and user project dir remain 100% pure & untouched
    assert.deepEqual(snapshotTreeState(legacyDir), beforeLegacy);
    assert.deepEqual(snapshotTreeState(projectDir), beforeProject);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('probeQaMetrics evaluates ffprobe runner, sidecar metadata, MP4 header fallback, and missing files accurately', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-qa-probe-'));
  try {
    // 1) Missing file
    const missing = await probeQaMetrics(path.join(base, 'does-not-exist.mp4'), {
      useFfprobe: false,
    });
    assert.equal(missing.exists, false);
    assert.equal(missing.sizeBytes, 0);
    assert.equal(missing.resolutionOk, false);
    assert.equal(missing.probeSource, 'missing');

    // 2) Deterministic ISO BMFF MP4 buffer header inspection fallback (without ffprobe)
    const mp4Path = path.join(base, 'render-1080p.mp4');
    const mp4Buf = buildMinimalMp4Buffer({
      width: 1920,
      height: 1080,
      durationSec: 12.5,
      fps: 30,
    });
    fs.writeFileSync(mp4Path, mp4Buf);

    const headerProbe = await probeQaMetrics(mp4Path, { useFfprobe: false });
    assert.equal(headerProbe.exists, true);
    assert.equal(headerProbe.sizeBytes, mp4Buf.length);
    assert.equal(headerProbe.width, 1920);
    assert.equal(headerProbe.height, 1080);
    assert.equal(headerProbe.durationSec, 12.5);
    assert.equal(headerProbe.fps, 30);
    assert.equal(headerProbe.resolutionOk, true);
    assert.equal(headerProbe.probeSource, 'header_fallback');

    // Below expected resolution returns resolutionOk: false
    const lowResCheck = await probeQaMetrics(mp4Path, {
      useFfprobe: false,
      expectedWidth: 3840,
      expectedHeight: 2160,
    });
    assert.equal(lowResCheck.resolutionOk, false);

    // 3) Sidecar metadata fallback
    const sidecarMedia = path.join(base, 'with-sidecar.mp4');
    fs.writeFileSync(sidecarMedia, Buffer.from('stub-video-bytes'));
    fs.writeFileSync(
      `${sidecarMedia}.qa.json`,
      JSON.stringify({
        duration_sec: 45.2,
        width: 1080,
        height: 1920,
        fps: 60,
        lufs_integrated: -14.1,
        peak_db: -1.2,
        black_frame_ratio: 0.01,
        subtitle_coverage_ratio: 0.92,
      }),
    );
    const sidecarProbe = await probeQaMetrics(sidecarMedia, { useFfprobe: false });
    assert.equal(sidecarProbe.probeSource, 'sidecar');
    assert.equal(sidecarProbe.durationSec, 45.2);
    assert.equal(sidecarProbe.width, 1080);
    assert.equal(sidecarProbe.height, 1920);
    assert.equal(sidecarProbe.fps, 60);
    assert.equal(sidecarProbe.lufsIntegrated, -14.1);
    assert.equal(sidecarProbe.peakDb, -1.2);
    assert.equal(sidecarProbe.blackFrameRatio, 0.01);
    assert.equal(sidecarProbe.subtitleCoverageRatio, 0.92);
    assert.equal(sidecarProbe.resolutionOk, true);

    // 4) Injectable probeRunner (simulating ffprobe output) merged with sidecar QA fields
    const ffprobeResult = await probeQaMetrics(sidecarMedia, {
      probeRunner: async () => ({
        exitCode: 0,
        stderr: '',
        stdout: JSON.stringify({
          format: { duration: '45.500' },
          streams: [
            {
              codec_type: 'video',
              width: 1080,
              height: 1920,
              r_frame_rate: '60000/1001',
            },
          ],
        }),
      }),
    });
    assert.equal(ffprobeResult.probeSource, 'ffprobe');
    assert.equal(ffprobeResult.durationSec, 45.5);
    assert.equal(ffprobeResult.fps, 59.94);
    assert.equal(ffprobeResult.lufsIntegrated, -14.1);
    assert.equal(ffprobeResult.resolutionOk, true);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('RPC dispatcher wires vw_scan_legacy_library, vw_import_legacy_item, and vw_probe_qa_metrics via direct RPC and studio/call_tool', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-rpc-w3c-'));
  try {
    const legacyDir = createTempLegacyFixture(base);
    const projectDir = path.join(base, 'project');
    const dataDir = path.join(base, 'meridian-data');
    fs.mkdirSync(path.join(projectDir, 'exports'), { recursive: true });
    fs.writeFileSync(
      path.join(projectDir, 'exports', 'final.mp4'),
      buildMinimalMp4Buffer({ width: 1280, height: 720, durationSec: 8, fps: 24 }),
    );

    const dispatcher = createWorkerDispatcher({
      legacyHome: legacyDir,
      dataDir,
    });

    // 1) studio/list_tools exposes all 3 new tools
    const listRes = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 1,
      method: 'studio/list_tools',
    });
    assert.ok('result' in listRes);
    const toolNames = (listRes.result as Array<{ name: string }>).map((t) => t.name);
    for (const name of ['vw_scan_legacy_library', 'vw_import_legacy_item', 'vw_probe_qa_metrics']) {
      assert.ok(toolNames.includes(name), `missing tool ${name}`);
    }

    assert.deepEqual(
      resolveVideoLeaseKeys('vw_import_legacy_item', { item_id: 'tech-explainer-60s' }),
      ['video:import:tech-explainer-60s'],
    );

    // 2) Direct JSON-RPC: vw_scan_legacy_library
    const scanRpc = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 2,
      method: 'vw_scan_legacy_library',
      params: { dedupe_by_hash: true },
    });
    assert.ok('result' in scanRpc);
    const scanResult = scanRpc.result as LegacyLibraryScanResult;
    assert.equal(scanResult.uniqueCount, 4);
    assert.equal(scanResult.duplicatesSkipped, 2);

    // 3) Direct JSON-RPC: vw_import_legacy_item + duplicate skip
    const importRpc = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 3,
      method: 'vw_import_legacy_item',
      params: { item_id: 'slide-in-wipe' },
    });
    assert.ok('result' in importRpc);
    const importResult = importRpc.result as LegacyImportItemResult;
    assert.equal(importResult.imported, true);
    assert.ok(importResult.targetPath.startsWith(fs.realpathSync.native(dataDir)));

    const dupImportRpc = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 4,
      method: 'vw_import_legacy_item',
      params: { rel_path: 'assets/motion/slide-in-duplicate.json' },
    });
    assert.ok('result' in dupImportRpc);
    assert.equal((dupImportRpc.result as LegacyImportItemResult).skippedDuplicate, true);

    // 4) studio/call_tool enforces project path purity when attempting to write inside project .meridian/
    const ctx = {
      studio_id: 'video',
      workspace_id: 'ws_w3c',
      root_path: projectDir,
      thread_id: 'thr_w3c',
      role_id: 'director',
    };

    const blockedProjectImport = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 5,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'call_imp_bad',
          name: 'vw_import_legacy_item',
          arguments: {
            item_id: 'tech-explainer-60s',
            target_dir: path.join(projectDir, '.meridian', 'imports'),
          },
        },
      },
    });
    assert.ok('error' in blockedProjectImport);

    // 5) studio/call_tool: vw_probe_qa_metrics on workspace export
    const qaToolRes = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 6,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'call_qa_1',
          name: 'vw_probe_qa_metrics',
          arguments: { media_path: 'exports/final.mp4', use_ffprobe: false },
        },
      },
    });
    assert.ok('result' in qaToolRes);
    const toolPayload = qaToolRes.result as { ok: boolean; content: QaProbeMetrics[] };
    assert.equal(toolPayload.ok, true);
    assert.equal(toolPayload.content[0].exists, true);
    assert.equal(toolPayload.content[0].width, 1280);
    assert.equal(toolPayload.content[0].height, 720);
    assert.equal(toolPayload.content[0].durationSec, 8);
    assert.equal(toolPayload.content[0].fps, 24);
    assert.equal(toolPayload.content[0].resolutionOk, true);
    assert.equal(toolPayload.content[0].probeSource, 'header_fallback');

    // 6) Direct JSON-RPC: vw_probe_qa_metrics
    const qaDirectRes = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 7,
      method: 'vw_probe_qa_metrics',
      params: {
        media_path: path.join(projectDir, 'exports', 'final.mp4'),
        use_ffprobe: false,
      },
    });
    assert.ok('result' in qaDirectRes);
    const qaDirect = qaDirectRes.result as QaProbeMetrics;
    assert.equal(qaDirect.width, 1280);
    assert.equal(qaDirect.height, 720);

    // Project directory stays 100% pure (no .meridian/ or .vw/)
    const projectEntries = fs.readdirSync(projectDir);
    assert.equal(projectEntries.includes('.meridian'), false);
    assert.equal(projectEntries.includes('.vw'), false);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('vw_import_legacy_item binds strictly to ctx.root_path and rejects spoofed project_root_dir or root_path across studio/call_tool and direct RPC', async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-rpc-ctx-bind-'));
  try {
    const legacyDir = createTempLegacyFixture(base);
    const projectDir = path.join(base, 'project');
    const decoyDir = path.join(base, 'decoy-project');
    const dataDir = path.join(base, 'meridian-data');
    const dedicatedImportDir = path.join(base, 'dedicated-imports');
    fs.mkdirSync(path.join(projectDir, 'exports'), { recursive: true });
    fs.mkdirSync(decoyDir, { recursive: true });
    fs.writeFileSync(path.join(projectDir, 'canvas.json'), JSON.stringify({ nodes: [] }));

    const beforeLegacy = snapshotTreeState(legacyDir);
    const beforeProject = snapshotTreeState(projectDir);

    const dispatcher = createWorkerDispatcher({
      legacyHome: legacyDir,
      dataDir,
    });
    const ctx = {
      studio_id: 'video',
      workspace_id: 'ws_ctx_bind',
      root_path: projectDir,
      thread_id: 'thr_ctx_bind',
      role_id: 'director',
    };

    // 1) studio/call_tool blocks target_dir inside ctx.root_path even without .meridian/.vw
    const blockedInProject = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 1,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'call_in_proj',
          name: 'vw_import_legacy_item',
          arguments: {
            item_id: 'tech-explainer-60s',
            target_dir: path.join(projectDir, 'exports'),
          },
        },
      },
    });
    assert.ok('error' in blockedInProject);

    // 2) studio/call_tool rejects spoofed project_root_dir targeting inside ctx.root_path
    const blockedSpoofInProj = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 2,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'call_spoof_in_proj',
          name: 'vw_import_legacy_item',
          arguments: {
            item_id: 'tech-explainer-60s',
            target_dir: path.join(projectDir, 'exports'),
            project_root_dir: decoyDir,
          },
        },
      },
    });
    assert.ok('error' in blockedSpoofInProj);

    // 3) studio/call_tool rejects spoofed project_root_dir / root_path / narrowed subdir even with valid target_dir
    for (const [idx, spoofArgs] of [
      { project_root_dir: decoyDir, target_dir: dedicatedImportDir },
      { projectRootDir: decoyDir, target_dir: dedicatedImportDir },
      { root_path: decoyDir, target_dir: dedicatedImportDir },
      { project_root_dir: path.join(projectDir, 'exports'), target_dir: dedicatedImportDir },
    ].entries()) {
      const res = await dispatcher.handleRequest({
        jsonrpc: '2.0',
        id: 10 + idx,
        method: 'studio/call_tool',
        params: {
          ctx,
          call: {
            call_id: `call_spoof_${idx}`,
            name: 'vw_import_legacy_item',
            arguments: {
              item_id: 'tech-explainer-60s',
              ...spoofArgs,
            },
          },
        },
      });
      assert.ok('error' in res, `expected spoofed call #${idx} to fail`);
    }

    // 4) Direct RPC vw_import_legacy_item with ctx.root_path rejects spoofed project_root_dir
    const directWithCtxSpoof = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 20,
      method: 'vw_import_legacy_item',
      params: {
        ctx,
        item_id: 'tech-explainer-60s',
        project_root_dir: decoyDir,
        target_dir: path.join(projectDir, 'exports'),
      },
    });
    assert.ok('error' in directWithCtxSpoof);

    // 5) Direct RPC vw_import_legacy_item after session ctx.root_path is registered on dispatcher
    const sessionDispatcher = createWorkerDispatcher({
      legacyHome: legacyDir,
      dataDir,
    });
    const renderCtxRes = await sessionDispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 30,
      method: 'studio/render_context',
      params: { ctx },
    });
    assert.ok('result' in renderCtxRes);

    const directSpoofAfterRegister = await sessionDispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 31,
      method: 'vw_import_legacy_item',
      params: {
        item_id: 'tech-explainer-60s',
        project_root_dir: decoyDir,
        target_dir: path.join(projectDir, 'exports'),
      },
    });
    assert.ok('error' in directSpoofAfterRegister);

    const directTargetInProjectAfterRegister = await sessionDispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 32,
      method: 'vw_import_legacy_item',
      params: {
        item_id: 'tech-explainer-60s',
        target_dir: path.join(projectDir, 'exports'),
      },
    });
    assert.ok('error' in directTargetInProjectAfterRegister);

    // Valid import via studio/call_tool into dedicatedImportDir still succeeds
    const validCall = await dispatcher.handleRequest({
      jsonrpc: '2.0',
      id: 40,
      method: 'studio/call_tool',
      params: {
        ctx,
        call: {
          call_id: 'call_valid',
          name: 'vw_import_legacy_item',
          arguments: {
            item_id: 'tech-explainer-60s',
            target_dir: dedicatedImportDir,
          },
        },
      },
    });
    assert.ok('result' in validCall);
    assert.equal((validCall.result as { ok: boolean }).ok, true);

    assert.deepEqual(snapshotTreeState(legacyDir), beforeLegacy);
    assert.deepEqual(snapshotTreeState(projectDir), beforeProject);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test('importLegacyItem rejects destination paths, temp paths, and symlinks resolving into projectRootDir, legacyRootDir, .meridian/, or .vw/ at write time', () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-import-write-guard-'));
  const dirLinkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    const legacyDir = createTempLegacyFixture(base);
    const projectDir = path.join(base, 'project');
    const projectMeridian = path.join(projectDir, '.meridian');
    const projectVw = path.join(projectDir, '.vw');
    fs.mkdirSync(projectMeridian, { recursive: true });
    fs.mkdirSync(projectVw, { recursive: true });
    fs.writeFileSync(path.join(projectDir, 'canvas.json'), JSON.stringify({ nodes: [] }));

    const beforeLegacy = snapshotTreeState(legacyDir);
    const beforeProject = snapshotTreeState(projectDir);

    // 1) Symlinked methods/ subdirectory inside valid targetDir pointing to projectDir, legacyDir, .meridian/, or .vw/
    for (const [label, linkTarget] of [
      ['projectDir', projectDir],
      ['legacyDir', legacyDir],
      ['projectMeridian', projectMeridian],
      ['projectVw', projectVw],
    ] as const) {
      const targetDir = path.join(base, `imp-methods-link-${label}`);
      fs.mkdirSync(targetDir, { recursive: true });
      fs.symlinkSync(linkTarget, path.join(targetDir, 'methods'), dirLinkType);

      assert.throws(
        () =>
          importLegacyItem({
            legacyRootDir: legacyDir,
            relPath: 'methods/short-hook.md',
            targetDir,
            projectRootDir: projectDir,
          }),
        PathGuardError,
        `expected symlinked methods/ -> ${label} to be rejected`,
      );
      assert.deepEqual(snapshotTreeState(projectDir), beforeProject);
      assert.deepEqual(snapshotTreeState(legacyDir), beforeLegacy);
    }

    // 2) Symlinked asset entry dir inside valid targetDir pointing to projectDir / .vw/
    const fullScan = scanLegacyLibrary({ legacyRootDir: legacyDir, dedupeByHash: false });
    const refAsset = fullScan.assets.find((a) => a.id === 'm_ref01');
    assert.ok(refAsset);
    const assetSubdirName = `m_ref01-${refAsset.sha256.slice(0, 12)}`;
    for (const [label, linkTarget] of [
      ['projectDir', projectDir],
      ['projectVw', projectVw],
    ] as const) {
      const targetDir = path.join(base, `imp-asset-link-${label}`);
      fs.mkdirSync(path.join(targetDir, 'assets'), { recursive: true });
      fs.symlinkSync(linkTarget, path.join(targetDir, 'assets', assetSubdirName), dirLinkType);

      assert.throws(
        () =>
          importLegacyItem({
            legacyRootDir: legacyDir,
            itemId: 'm_ref01',
            targetDir,
            projectRootDir: projectDir,
          }),
        PathGuardError,
        `expected symlinked asset dir -> ${label} to be rejected`,
      );
      assert.deepEqual(snapshotTreeState(projectDir), beforeProject);
    }

    // 3) Symlinked import-manifest.json pointing into .meridian/ or projectDir
    const targetWithManifestLink = path.join(base, 'imp-manifest-link');
    fs.mkdirSync(targetWithManifestLink, { recursive: true });
    fs.symlinkSync(
      projectMeridian,
      path.join(targetWithManifestLink, 'import-manifest.json'),
      dirLinkType,
    );
    assert.throws(
      () =>
        importLegacyItem({
          legacyRootDir: legacyDir,
          relPath: 'methods/short-hook.md',
          targetDir: targetWithManifestLink,
          projectRootDir: projectDir,
        }),
      PathGuardError,
    );
    assert.deepEqual(snapshotTreeState(projectDir), beforeProject);

    // 4) targetDir passes root check (not inside projectRootDir), but destPath/tempPath land inside projectRootDir
    const parentOfProject = path.join(base, 'shared-parent');
    const nestedProject = path.join(parentOfProject, 'methods');
    fs.mkdirSync(nestedProject, { recursive: true });
    const beforeNestedProject = snapshotTreeState(nestedProject);
    assert.throws(
      () =>
        importLegacyItem({
          legacyRootDir: legacyDir,
          relPath: 'methods/short-hook.md',
          targetDir: parentOfProject,
          projectRootDir: nestedProject,
        }),
      PathGuardError,
    );
    assert.deepEqual(snapshotTreeState(nestedProject), beforeNestedProject);

    // 5) targetDir passes root check (not inside legacyRootDir), but destPath/tempPath land inside legacyRootDir
    const parentOfLegacy = path.join(base, 'legacy-overlap');
    const nestedLegacy = path.join(parentOfLegacy, 'methods');
    fs.mkdirSync(path.join(nestedLegacy, 'methods'), { recursive: true });
    fs.writeFileSync(path.join(nestedLegacy, 'methods', 'nested-hook.md'), '# Nested Hook\n');
    const beforeNestedLegacy = snapshotTreeState(nestedLegacy);
    assert.throws(
      () =>
        importLegacyItem({
          legacyRootDir: nestedLegacy,
          relPath: 'methods/nested-hook.md',
          targetDir: parentOfLegacy,
          projectRootDir: projectDir,
        }),
      PathGuardError,
    );
    assert.deepEqual(snapshotTreeState(nestedLegacy), beforeNestedLegacy);

    // 6) Poisoned import-manifest.json entry pointing outside targetDir (into projectDir) is rejected
    const poisonedTarget = path.join(base, 'imp-poisoned-manifest');
    fs.mkdirSync(poisonedTarget, { recursive: true });
    const shortHook = fullScan.methods.find((m) => m.relPath === 'methods/short-hook.md');
    assert.ok(shortHook);
    fs.writeFileSync(
      path.join(poisonedTarget, 'import-manifest.json'),
      JSON.stringify({
        version: 1,
        items: {
          [shortHook.sha256]: {
            sha256: shortHook.sha256,
            kind: 'method',
            id: shortHook.id,
            sourceRelPath: shortHook.relPath,
            targetPath: path.join(projectDir, 'canvas.json'),
            importedAtMs: Date.now(),
          },
        },
      }),
    );
    assert.throws(
      () =>
        importLegacyItem({
          legacyRootDir: legacyDir,
          relPath: 'methods/short-hook.md',
          targetDir: poisonedTarget,
          projectRootDir: projectDir,
        }),
      PathGuardError,
    );

    assert.deepEqual(snapshotTreeState(legacyDir), beforeLegacy);
    assert.deepEqual(snapshotTreeState(projectDir), beforeProject);
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});
