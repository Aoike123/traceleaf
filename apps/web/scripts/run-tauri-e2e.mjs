/**
 * Real Tauri Desktop Kernel E2E harness (strict Tauri-Kernel-Only, zero repo pollution):
 * builds the embedded bundle + desktop binary, boots WebView2 CDP, seeds the real
 * SQLite kernel, runs Playwright per viewport project, and gates the merged zero-skip manifest.
 */
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { chromium } from '@playwright/test';
import { REQUIRED_PLAYWRIGHT_PROJECTS, verifyPlaywrightManifest } from './run-playwright-zero-skip.mjs';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(SCRIPT_DIR, '..');
const REPO_ROOT = path.resolve(WEB_ROOT, '..', '..');
const IS_WINDOWS = process.platform === 'win32';
const NPM_COMMAND = IS_WINDOWS ? 'npm.cmd' : 'npm';
const MANIFEST_PATH = path.join(WEB_ROOT, 'test-results', 'playwright-manifest.json');
const CDP_TARGET_TIMEOUT_MS = 60000;
const INVOKE_READY_TIMEOUT_MS = 30000;
const EXE_NAME = IS_WINDOWS ? 'meridian-desktop.exe' : 'meridian-desktop';

function log(message) {
  console.log(`[tauri-e2e] ${message}`);
}
function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}
function requireArtifact(filePath, hint) {
  if (!fs.existsSync(filePath)) throw new Error(`${hint} is missing: ${filePath}`);
}
function targetRoot() {
  const configured = process.env.CARGO_TARGET_DIR;
  if (!configured) return path.join(REPO_ROOT, 'target');
  return path.isAbsolute(configured) ? configured : path.resolve(REPO_ROOT, configured);
}
function writeTextFile(filePath, text) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, text, 'utf8');
}
function writeJsonFile(filePath, value) {
  writeTextFile(filePath, `${JSON.stringify(value, null, 2)}\n`);
}

function runCommand(command, args, options = {}) {
  log(`$ ${command} ${args.join(' ')}`);
  const windowsCmd = IS_WINDOWS && /\.(?:cmd|bat)$/i.test(command);
  const result = spawnSync(
    windowsCmd ? process.env.ComSpec || 'cmd.exe' : command,
    windowsCmd ? ['/d', '/s', '/c', command, ...args] : args,
    {
      cwd: options.cwd ?? REPO_ROOT,
      env: { ...process.env, ...(options.env ?? {}) },
      stdio: 'inherit',
      windowsHide: true,
    },
  );
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(`Command failed (${result.status}): ${command} ${args.join(' ')}`);
  }
}

function runGit(args, cwd) {
  const result = spawnSync('git', args, {
    cwd,
    env: { ...process.env, GIT_TERMINAL_PROMPT: '0' },
    encoding: 'utf8',
    windowsHide: true,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(
      `git ${args.join(' ')} failed in ${cwd}: ${(result.stderr || result.stdout || '').trim()}`,
    );
  }
}

const CODE_BASELINE_SOURCE = `/**
 * Seeded Meridian E2E code workspace.
 * The harness commits this baseline, then modifies it to exercise real diff state.
 */
export function greet(name: string): string {
  return \`Meridian \${name}\`;
}
`;

const CODE_MODIFIED_SOURCE = `${CODE_BASELINE_SOURCE}
// E2E working-tree modification: this line is intentionally uncommitted.
export const E2E_WORKING_TREE_CHANGE = true;
`;

function seedCodeWorkspace(codeRoot) {
  writeTextFile(
    path.join(codeRoot, 'README.md'),
    `# Meridian code-demo workspace

Real git repository seeded by the Tauri Kernel E2E harness.
`,
  );
  writeTextFile(path.join(codeRoot, 'src', 'app.ts'), CODE_BASELINE_SOURCE);

  runGit(['init', '--initial-branch=main'], codeRoot);
  runGit(['config', 'user.name', 'Meridian E2E'], codeRoot);
  runGit(['config', 'user.email', 'e2e@meridian.local'], codeRoot);
  runGit(['config', 'core.autocrlf', 'false'], codeRoot);
  runGit(['add', '--', 'README.md', 'src/app.ts'], codeRoot);
  runGit(['commit', '-m', 'seed: code-demo baseline'], codeRoot);

  // Leave one working-tree modification on top of the committed baseline.
  writeTextFile(path.join(codeRoot, 'src', 'app.ts'), CODE_MODIFIED_SOURCE);
}

const SCRIPT_DOC = `# 开场旁白脚本

城市在清晨醒来，光线沿着楼宇缓缓铺开。

我们把这一分钟的悸动，剪成一支短片，留给清晨的第一束光。

## 镜头提示

1. 开场：城市空镜，镜头缓慢向前推进。
2. 中段：人物剪影掠过玻璃幕墙。
3. 收尾：画面落到 Meridian 品牌标，光线收束。

## 配音情绪

克制、温暖、留白。每句之间保留约 0.2 秒呼吸。
`;

const CANVAS_DOCUMENT = {
  version: 1,
  projectId: 'video-demo',
  title: '视频导演 E2E 演示工程',
  rootComposition: 'main.composition.json',
  viewport: { x: 40, y: 40, k: 1 },
  nodes: [
    // 3 real nodes: markdown script (stale voice downstream), voice doc, root composition.
    { id: 'node_script', kind: 'md', asset: 'script/intro.md', label: '定稿脚本', x: 560, y: 80, w: 280, h: 180, summary: '开场城市空镜与旁白定稿', role: 'source', editable: true },
    { id: 'node_voice', kind: 'voice', asset: 'voice/intro.voice.json', label: '旁白配音', x: 560, y: 340, w: 280, h: 160, summary: '逐句旁白配音工作台，等待重新合成', role: 'source', freshness: 'stale', staleReason: '脚本已修订，配音待重新合成', editable: true },
    { id: 'node_main', kind: 'composition', asset: 'main.composition.json', label: '主成片', x: 1000, y: 200, w: 320, h: 210, summary: '主成片时间线 · 2 轨 2 层', role: 'product', freshness: 'fresh', editable: false },
  ],
  edges: [
    { id: 'edge_script_main', from: 'node_script', to: 'node_main', kind: 'derive', provenance: 'manual' },
    { id: 'edge_voice_main', from: 'node_voice', to: 'node_main', kind: 'derive', provenance: 'manual' },
  ],
  groups: [
    { id: 'grp_story', label: '叙事与配音', members: ['node_script', 'node_voice'], color: 'var(--accent)', collapsed: false, state: 'passed', criteria: ['旁白语气与定稿脚本一致'] },
  ],
  comments: [
    { id: 'cm_review_1', targets: [{ id: 'node_script', anchor: { kind: 'node' } }], text: '开场第一句需要更克制，等待导演确认。', author: '导演', at: '2026-01-15T08:10:00.000Z', resolved: false, replies: [] },
  ],
  references: [],
  productSources: {},
  updatedAt: '2026-01-15T08:00:00.000Z',
};

const COMPOSITION_DOCUMENT = {
  version: 1,
  id: 'comp_main_demo',
  name: '主成片',
  width: 1920,
  height: 1080,
  fps: 30,
  duration: 12,
  sources: {
    src_script: { kind: 'text', text: '城市在清晨醒来，光线沿着楼宇缓缓铺开。' },
    src_voice: { kind: 'voice', path: 'voice/intro.voice.json' },
  },
  tracks: [
    { id: 'trk_v1', label: '主画面 V1', kind: 'video', color: 'var(--muted)', order: 1 },
    { id: 'trk_a1', label: '旁白配音 A1', kind: 'voice', color: 'var(--ok)', order: 2 },
  ],
  // Exactly 2 clip layers over 2 tracks: one 6s text picture clip + one 4s voice clip.
  layers: [
    { id: 'lyr_script', name: '开场城市空镜', trackId: 'trk_v1', time: { start: 0, duration: 6, in: 0, rate: 1 }, transform: { x: 0, y: 0, scaleX: 1, scaleY: 1, rotation: 0, opacity: 1 }, transitionIn: { kind: 'fade', duration: 0.3 }, transitionOut: { kind: 'dissolve', duration: 0.3 }, source: 'src_script' },
    { id: 'lyr_voice', name: '开场旁白', trackId: 'trk_a1', time: { start: 0, duration: 4, in: 0, rate: 1 }, audio: { volume: 1, muted: false, fadeIn: 0.1, fadeOut: 0.2 }, source: 'src_voice' },
  ],
};

// Real 6-key voice document (version/title/voice/sentences/audio/updatedAt).
const VOICE_DOCUMENT = {
  version: 1,
  title: '开场旁白',
  voice: null,
  sentences: [
    { id: 's_intro_1', text: '城市在清晨醒来，光线沿着楼宇缓缓铺开。', gapAfter: 0.2, state: 'stale', audio: null },
    { id: 's_intro_2', text: '我们把这一分钟的悸动，剪成一支短片。', gapAfter: 0.2, state: 'empty', audio: null },
  ],
  audio: null,
  updatedAt: '2026-01-15T08:00:00.000Z',
};

function seedVideoWorkspace(videoRoot) {
  writeTextFile(path.join(videoRoot, 'script', 'intro.md'), SCRIPT_DOC);
  writeJsonFile(path.join(videoRoot, 'canvas.json'), CANVAS_DOCUMENT);
  writeJsonFile(path.join(videoRoot, 'main.composition.json'), COMPOSITION_DOCUMENT);
  writeJsonFile(path.join(videoRoot, 'voice', 'intro.voice.json'), VOICE_DOCUMENT);
}

function prepareTempWorkspace(tempRoot) {
  const dataDir = path.join(tempRoot, 'data');
  const wv2Dir = path.join(tempRoot, 'wv2');
  const workspacesDir = path.join(tempRoot, 'workspaces');
  const codeRoot = path.join(workspacesDir, 'code-demo');
  const videoRoot = path.join(workspacesDir, 'video-demo');

  fs.mkdirSync(dataDir, { recursive: true });
  fs.mkdirSync(wv2Dir, { recursive: true });
  fs.mkdirSync(codeRoot, { recursive: true });
  fs.mkdirSync(videoRoot, { recursive: true });

  seedCodeWorkspace(codeRoot);
  seedVideoWorkspace(videoRoot);

  return { dataDir, wv2Dir, codeRoot, videoRoot };
}

function allocateFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      const port = typeof address === 'object' && address ? address.port : 0;
      server.close((err) => {
        if (err) reject(err);
        else if (!port) reject(new Error('Failed to allocate an ephemeral TCP port'));
        else resolve(port);
      });
    });
  });
}

function readLogTail(logPath, maxChars = 8000) {
  try {
    const raw = fs.readFileSync(logPath, 'utf8');
    return raw.length <= maxChars ? raw : raw.slice(-maxChars);
  } catch {
    return '(desktop log unavailable)';
  }
}

async function waitForCdpTarget(port, state) {
  const deadline = Date.now() + CDP_TARGET_TIMEOUT_MS;
  const listUrl = `http://127.0.0.1:${port}/json/list`;
  let lastError = 'no CDP response yet';

  while (Date.now() < deadline) {
    if (state.desktopExit) {
      throw new Error(
        `meridian-desktop exited before CDP was ready (code=${state.desktopExit.code}, signal=${state.desktopExit.signal})\n` +
          readLogTail(state.logPath),
      );
    }
    try {
      const response = await fetch(listUrl, { signal: AbortSignal.timeout(1500) });
      if (response.ok) {
        const targets = await response.json();
        const pageTarget = targets.find(
          (target) =>
            target?.type === 'page' &&
            typeof target.url === 'string' &&
            target.url.includes('tauri.localhost'),
        );
        if (pageTarget) return pageTarget;
        lastError = `CDP page target not ready (${targets.length} target(s))`;
      } else {
        lastError = `HTTP ${response.status} from /json/list`;
      }
    } catch (error) {
      lastError = error instanceof Error ? error.message : String(error);
    }
    await sleep(250);
  }

  throw new Error(
    `Timed out waiting for WebView2 CDP on 127.0.0.1:${port} (${lastError})\n` +
      readLogTail(state.logPath),
  );
}

async function seedKernelThroughCdp(cdpUrl, workspaceRoots, state) {
  log(`connecting harness CDP client to ${cdpUrl}`);
  const browser = await chromium.connectOverCDP(cdpUrl);
  try {
    const context = browser.contexts()[0];
    if (!context) throw new Error('CDP browser context is unavailable');
    const pages = context.pages();
    const page =
      pages.find((entry) => entry.url().includes('tauri.localhost')) ?? pages[0] ?? null;
    if (!page) throw new Error('No WebView2 page target available for kernel seeding');

    await page.waitForFunction(
      () => Boolean(window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke),
      undefined,
      { timeout: INVOKE_READY_TIMEOUT_MS, polling: 100 },
    );
    const geometry = await page.evaluate(async () => {
      const visible = await window.__TAURI_INTERNALS__.invoke('plugin:window|is_visible', { label: 'main' });
      if (visible) throw new Error('E2E main window must remain hidden');
      const rect = document.documentElement.getBoundingClientRect();
      return `native window hidden, document=${document.visibilityState}, viewport=${rect.width}x${rect.height}`;
    });
    await page.waitForFunction(
      () => new Promise(resolve => requestAnimationFrame(() => resolve(true))),
      undefined,
      { timeout: 5000 },
    ).catch(error => { throw new Error(`WebView2 rAF probe failed (${geometry}): ${error.message}`); });
    log(`WebView2 rAF ready (${geometry})`);

    const seeded = await page.evaluate(async ({ codeRoot, videoRoot }) => {
      const internals = window.__TAURI_INTERNALS__;
      if (!internals || typeof internals.invoke !== 'function') {
        throw new Error('window.__TAURI_INTERNALS__.invoke is unavailable');
      }
      const invoke = internals.invoke.bind(internals);
      const call = async (command, args) => {
        try {
          return await invoke(command, args);
        } catch (error) {
          const message =
            error && typeof error === 'object'
              ? error.message || JSON.stringify(error)
              : String(error);
          throw new Error(`${command} failed: ${message}`);
        }
      };
      const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

      const codeWorkspace = await call('register_workspace', {
        studioId: 'code',
        rootPath: codeRoot,
        displayName: 'code-demo',
      });
      const videoWorkspace = await call('register_workspace', {
        studioId: 'video',
        rootPath: videoRoot,
        displayName: 'video-demo',
      });

      const upsertLlmEndpoint = (id, poolId, model) =>
        call('upsert_pool_endpoint', {
          request: {
            id,
            pool_id: poolId,
            endpoint_kind: {
              kind: 'llm_api',
              protocol: 'openai_completions',
              base_url: 'http://127.0.0.1:1/v1',
            },
            credential_ref: '',
            models: [model],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
          },
        });
      await upsertLlmEndpoint('ep_e2e_primary', 'pool_api_sticky', 'gpt-5.4');
      await upsertLlmEndpoint('ep_e2e_backup', 'pool_codex_oauth', 'gpt-5.4-mini');
      await call('upsert_pool_endpoint', {
        request: {
          id: 'ep_e2e_media_tts',
          pool_id: 'pool_media_tts',
          endpoint_kind: {
            kind: 'media_driver',
            driver_id: 'minimax',
            base_url: 'http://127.0.0.1:1',
          },
          credential_ref: '',
          models: ['speech-02-hd'],
          weight: 90,
          max_concurrency: 1,
          enabled: true,
        },
      });

      // The most recently updated thread becomes the initial active thread.
      // Create the video thread first, then the code thread, so the shell boots
      // into the default Code Studio exactly like the historical E2E baseline.
      const videoThread = await call('create_thread', {
        spec: {
          workspace_id: videoWorkspace.id,
          studio_id: 'video',
          role_id: 'video_director',
          title: 'video-demo · 成片工程',
          track: {
            track: 'native',
            pool_id: 'pool_api_sticky',
            model: 'gpt-5.4',
            reasoning_effort: null,
          },
          parent_thread_id: null,
          employee_id: 'emp_video_director',
        },
      });
      await wait(120);
      const codeThread = await call('create_thread', {
        spec: {
          workspace_id: codeWorkspace.id,
          studio_id: 'code',
          role_id: 'rust_architect',
          title: 'code-demo · 主分支',
          track: {
            track: 'native',
            pool_id: 'pool_api_sticky',
            model: 'gpt-5.4',
            reasoning_effort: null,
          },
          parent_thread_id: null,
          employee_id: 'emp_rust_architect',
        },
      });

      const asset = await call('upsert_global_asset', {
        request: {
          category: 'template',
          pack: '公共视觉',
          title: '暗房片头纹理',
          summary: 'Tauri 内核 E2E 预置模板资产',
          source_rel_path: null,
          preview_url: null,
          tags: ['e2e', 'template', '暗房'],
          duration_sec: null,
          metadata_json: { aspect: '16:9' },
        },
      });

      // One real role route with an ordered fallback, so the role-routing panel
      // has committed data plus a third candidate pool from the seeded endpoints.
      await call('set_role_route', {
        route: {
          role_id: 'video_director',
          studio_id: 'video',
          primary_pool_id: 'pool_api_sticky',
          fallback_pool_ids: ['pool_codex_oauth'],
        },
      });

      // Seed two genuine pending SOP rollback approvals through public IPC.
      // One is resolved by the pending-drawer keyboard test; the second keeps
      // the TitleBar pending trigger mounted for focus restoration.
      const seedPendingRollback = async (methodId, title) => {
        const request = {
          id: methodId,
          scope: 'code',
          title,
          summary: '验证回退审批队列与键盘焦点陷阱',
          steps_json: [{ id: 'step_verify', step_id: 'step_verify', title: '验证回退路径', owner_role: 'rust_architect', expected_outputs: [] }],
          gates_json: [],
        };
        await call('upsert_unified_method', { request });
        await call('upsert_unified_method', { request });
        return call('request_method_change', {
          methodId,
          action: 'rollback',
          version: 1,
        });
      };
      const firstApproval = await seedPendingRollback('e2e-rollback-method-a', 'E2E 回退审批 A');
      const secondApproval = await seedPendingRollback('e2e-rollback-method-b', 'E2E 回退审批 B');

      return {
        codeWorkspaceId: codeWorkspace.id,
        videoWorkspaceId: videoWorkspace.id,
        codeThreadId: codeThread.thread_id,
        videoThreadId: videoThread.thread_id,
        assetId: asset.id,
        approvalIds: [firstApproval.id, secondApproval.id],
      };
    }, workspaceRoots);

    log(
      `seeded kernel: workspaces=${seeded.codeWorkspaceId}/${seeded.videoWorkspaceId}, ` +
        `threads=${seeded.codeThreadId}/${seeded.videoThreadId}, asset=${seeded.assetId}, ` +
        `approvals=${seeded.approvalIds.length}`,
    );
    return { ...seeded, state };
  } finally {
    // Closing the CDP handle must never terminate the Tauri/WebView2 process.
    await browser.close().catch(() => {});
  }
}

function startDesktop({ exePath, port, tempRoot, dataDir, wv2Dir }) {
  const logPath = path.join(tempRoot, 'desktop.log');
  const logFd = fs.openSync(logPath, 'a');
  const env = {
    ...process.env,
    MERIDIAN_DATA_DIR: dataDir,
    MERIDIAN_E2E_OFFSCREEN: '1',
    WEBVIEW2_USER_DATA_FOLDER: wv2Dir,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    RUST_BACKTRACE: '1',
  };
  const child = spawn(exePath, [], {
    cwd: tempRoot,
    env,
    stdio: ['ignore', logFd, logFd],
    detached: !IS_WINDOWS,
    windowsHide: true,
  });
  const state = {
    child,
    logPath,
    logFd,
    desktopExit: null,
    seeded: null,
  };
  child.on('exit', (code, signal) => {
    state.desktopExit = { code, signal };
  });
  child.on('error', (error) => {
    state.desktopExit = { code: null, signal: String(error) };
  });
  log(`started meridian-desktop (pid=${child.pid ?? 'unknown'}) with CDP port ${port}`);
  return state;
}

function killDesktop(state) {
  if (!state?.child?.pid || state.desktopExit) return;
  if (IS_WINDOWS) {
    const result = spawnSync('taskkill', ['/F', '/T', '/PID', String(state.child.pid)], {
      stdio: 'ignore', windowsHide: true,
    });
    // Restricted Windows sessions can deny taskkill's process-tree lookup.
    if (result.status !== 0) state.child.kill();
    return;
  }
  try {
    process.kill(-state.child.pid, 'SIGKILL');
  } catch {
    try {
      state.child.kill('SIGKILL');
    } catch {
      // already gone
    }
  }
}

function removeTempRoot(tempRoot) {
  if (!tempRoot) return;
  try {
    fs.rmSync(tempRoot, { recursive: true, force: true, maxRetries: 12, retryDelay: 250 });
    log('cleaned isolated temp dir (zero repository pollution).');
  } catch (error) {
    console.warn(
      `[tauri-e2e] warning: could not fully remove temp dir ${tempRoot}: ${
        error instanceof Error ? error.message : String(error)
      }`,
    );
  }
}

async function seedQuotaTelemetry(dataDir) {
  // Quota-cycle history has no public IPC command, yet the real gated
  // `.cy-drill` transitions require real SQLite rows. `node:sqlite` writes a
  // small, deterministic history into the already-migrated kernel database.
  const { DatabaseSync } = await import('node:sqlite');
  const dbPath = path.join(dataDir, 'meridian.db');
  if (!fs.existsSync(dbPath)) throw new Error(`kernel database is missing: ${dbPath}`);
  const db = new DatabaseSync(dbPath);
  try {
    db.exec('PRAGMA busy_timeout = 5000; BEGIN IMMEDIATE;');
    const insertCycle = db.prepare(
      'INSERT INTO quota_cycles (id,pool_id,endpoint_id,window_kind,cycle_start_ms,resets_at_ms,ended_at_ms,peak_used_fraction,external_used_fraction,implied_value_usd,calibration_json,frozen) VALUES (?,?,?,?,?,?,?,?,?,?,?,?)',
    );
    const insertObservation = db.prepare(
      'INSERT INTO quota_observations (cycle_id, observed_at_ms, used_fraction, is_saturated) VALUES (?,?,?,?)',
    );
    const now = Date.now();
    const day = 86_400_000;
    const hour = 3_600_000;
    for (const [index, daysAgo] of [16, 9, 2].entries()) {
      const id = `qc_e2e_${index + 1}`;
      const resetsAt = now - daysAgo * day;
      const startsAt = resetsAt - 5 * hour;
      const peak = [0.35, 0.55, 0.15][index];
      insertCycle.run(
        id, 'pool_api_sticky', 'ep_e2e_primary', 'five_hour', startsAt, resetsAt, null,
        peak, 0.05, [24, 18, 12][index], null, 0,
      );
      insertObservation.run(id, startsAt + hour, 0.1, 0);
      insertObservation.run(id, startsAt + 2 * hour, 0.22, 0);
      insertObservation.run(id, startsAt + 3 * hour, peak, 0);
    }
    db.exec('COMMIT;');
  } catch (error) {
    try {
      db.exec('ROLLBACK;');
    } catch {
      // transaction may not have opened
    }
    throw error;
  } finally {
    db.close();
  }
}

function runPlaywright({ project, manifestPath, envOverrides }) {
  const require = createRequire(import.meta.url);
  const playwrightPkgDir = path.dirname(require.resolve('@playwright/test/package.json'));
  const playwrightCli = path.join(playwrightPkgDir, 'cli.js');
  if (fs.existsSync(manifestPath)) fs.unlinkSync(manifestPath);

  return new Promise((resolve, reject) => {
    const child = spawn(
      process.execPath,
      [playwrightCli, 'test', '--config=playwright.config.ts', `--project=${project}`],
      {
        cwd: WEB_ROOT,
        windowsHide: true,
        stdio: 'inherit',
        env: {
          ...process.env,
          ...envOverrides,
          PLAYWRIGHT_JSON_OUTPUT_FILE: manifestPath,
          PLAYWRIGHT_JSON_OUTPUT_NAME: 'test-results/playwright-manifest.json',
        },
      },
    );
    child.once('error', reject);
    child.once('exit', (code, signal) => resolve(signal ? 1 : (code ?? 1)));
  });
}

function mergePlaywrightReports(target, report) {
  const merged = target ?? { suites: [], errors: [] };
  merged.suites.push(...(report.suites ?? []));
  merged.errors.push(...(report.errors ?? []));
  return merged;
}

function validateManifest(statuses) {
  if (!fs.existsSync(MANIFEST_PATH)) {
    throw new Error(`Playwright JSON manifest was not written: ${MANIFEST_PATH}`);
  }
  const report = JSON.parse(fs.readFileSync(MANIFEST_PATH, 'utf8'));
  const verification = verifyPlaywrightManifest(report, {
    requiredProjects: REQUIRED_PLAYWRIGHT_PROJECTS,
  });

  log('project summary:');
  for (const [project, stat] of Object.entries(verification.projects)) {
    log(
      `  - ${project}: ${stat.passed}/${stat.planned} passed, ` +
        `skipped=${stat.skipped}, failed=${stat.failed}, ` +
        `timedOut=${stat.timedOut}, interrupted=${stat.interrupted}`,
    );
  }

  const failedProjects = statuses.filter((entry) => entry.code !== 0);
  if (failedProjects.length > 0) {
    for (const entry of failedProjects) {
      log(`FAIL: Playwright project '${entry.project}' exited with status ${entry.code}`);
    }
    throw new Error(`Playwright failed in project(s): ${failedProjects.map((e) => e.project).join(', ')}`);
  }
  if (!verification.ok) {
    for (const error of verification.errors) log(`FAIL: ${error}`);
    throw new Error(
      `Playwright manifest gate failed: ${verification.errors.length} error(s)`,
    );
  }
  log('zero-skip manifest gate passed across all required viewport projects.');
}

function closeDesktop(state) {
  if (!state) return;
  try {
    killDesktop(state);
  } catch (error) {
    console.warn(
      `[tauri-e2e] warning: failed to kill desktop process: ${
        error instanceof Error ? error.message : String(error)
      }`,
    );
  }
  if (state.logFd !== undefined) {
    try {
      fs.closeSync(state.logFd);
    } catch {
      // already closed
    }
    state.logFd = undefined;
  }
}

async function main() {
  const skipBuild = process.env.MERIDIAN_SKIP_BUILD === '1';
  const exePath = path.join(targetRoot(), 'debug', EXE_NAME);
  const webDistIndex = path.join(WEB_ROOT, 'dist', 'index.html');

  if (!skipBuild) {
    log('building embedded web bundle (npm run build:web)');
    runCommand(NPM_COMMAND, ['run', 'build:web'], { cwd: REPO_ROOT });
    log('building real Tauri desktop binary (cargo build -p meridian-desktop)');
    runCommand(
      'cargo',
      ['build', '-p', 'meridian-desktop', '--features', 'tauri/custom-protocol'],
      { cwd: REPO_ROOT },
    );
  } else {
    log('MERIDIAN_SKIP_BUILD=1: reusing existing build artifacts');
  }
  requireArtifact(webDistIndex, 'Embedded web bundle');
  requireArtifact(exePath, 'Tauri desktop binary');

  // Zero repo pollution: database, WebView2 profile, workspaces and logs all live here.
  const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-tauri-e2e-'));
  cleanupState.tempRoot = tempRoot;
  log(`isolated temp root: ${tempRoot}`);

  // Each Playwright viewport project boots isolated real-kernel state so the
  // stateful E2E mutations (approvals, endpoints, canvas/composition saves)
  // cannot leak into the next project. The per-project reports are merged into
  // the single zero-skip manifest that the parent gate consumes.
  let mergedReport = null;
  const statuses = [];
  for (const project of REQUIRED_PLAYWRIGHT_PROJECTS) {
    const projectRoot = path.join(tempRoot, project);
    const { dataDir, wv2Dir, codeRoot, videoRoot } = prepareTempWorkspace(projectRoot);
    const port = await allocateFreePort();
    const cdpUrl = `http://127.0.0.1:${port}`;
    const desktop = startDesktop({ exePath, port, tempRoot: projectRoot, dataDir, wv2Dir });
    cleanupState.desktop = desktop;
    try {
      await waitForCdpTarget(port, desktop);
      const seeded = await seedKernelThroughCdp(cdpUrl, { codeRoot, videoRoot }, desktop);
      desktop.seeded = seeded;
      await seedQuotaTelemetry(dataDir);
      const manifestPath = path.join(projectRoot, 'playwright-manifest.json');
      const code = await runPlaywright({
        project,
        manifestPath,
        envOverrides: {
          MERIDIAN_CDP_URL: cdpUrl,
          MERIDIAN_E2E_CODE_WS: codeRoot,
          MERIDIAN_E2E_VIDEO_WS: videoRoot,
          MERIDIAN_E2E_CODE_WS_ID: seeded.codeWorkspaceId,
          MERIDIAN_E2E_VIDEO_WS_ID: seeded.videoWorkspaceId,
        },
      });
      statuses.push({ project, code });
      log(`[${project}] Playwright exit status ${code}`);
      if (fs.existsSync(manifestPath)) {
        mergedReport = mergePlaywrightReports(
          mergedReport,
          JSON.parse(fs.readFileSync(manifestPath, 'utf8')),
        );
      }
    } finally {
      closeDesktop(desktop);
      desktop.child = null;
    }
  }

  if (!mergedReport) throw new Error('No Playwright project reports were produced');
  fs.mkdirSync(path.dirname(MANIFEST_PATH), { recursive: true });
  fs.writeFileSync(MANIFEST_PATH, `${JSON.stringify(mergedReport, null, 2)}\n`);
  log(`merged manifest: ${MANIFEST_PATH}`);
  validateManifest(statuses);
}

const cleanupState = {
  desktop: null,
  tempRoot: null,
  cleaned: false,
};

function cleanup() {
  if (cleanupState.cleaned) return;
  cleanupState.cleaned = true;
  closeDesktop(cleanupState.desktop);
  cleanupState.desktop = null;
  if (cleanupState.tempRoot) {
    removeTempRoot(cleanupState.tempRoot);
    cleanupState.tempRoot = null;
  }
}

function handleSignal(signal) {
  console.error(`\n[tauri-e2e] received ${signal}; tearing down...`);
  cleanup();
  process.exit(130);
}

for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(signal, () => handleSignal(signal));
}
if (IS_WINDOWS) {
  process.on('SIGBREAK', () => handleSignal('SIGBREAK'));
}

try {
  await main();
  cleanup();
  log('E2E finished successfully.');
} catch (error) {
  console.error(
    `[tauri-e2e] FAILED: ${error instanceof Error ? error.stack || error.message : String(error)}`,
  );
  if (cleanupState.desktop?.logPath) {
    console.error('[tauri-e2e] desktop log tail:');
    console.error(readLogTail(cleanupState.desktop.logPath));
  }
  cleanup();
  process.exit(1);
}
