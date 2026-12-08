import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

function writeTextFile(filePath, text) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, text, 'utf8');
}
function writeJsonFile(filePath, value) {
  writeTextFile(filePath, `${JSON.stringify(value, null, 2)}\n`);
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

export function prepareTempWorkspace(tempRoot) {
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
