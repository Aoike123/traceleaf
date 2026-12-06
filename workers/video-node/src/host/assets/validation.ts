import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { err } from '../project/storage/store.ts';
import { errorCode } from '../adapter/errors.ts';
import type {
  AssetAttachment,
  AssetContent,
  AssetInput,
  AssetItem,
  AssetPage,
  AssetQuery,
  AssetSource,
} from './contracts.ts';
import { audioBytes, inspectAudio } from './audio.ts';

export const CONTENT_MAX = 1024 * 1024;
export const ATTACHMENTS_MAX = 64 * 1024 * 1024;
export const CONTENT_FILE_MAX = CONTENT_MAX * 6 + Math.ceil(ATTACHMENTS_MAX / 3) * 4 + 256 * 1024;
export const digest = (value: unknown) =>
  createHash('sha256').update(JSON.stringify(value)).digest('hex');
export const object = (v: unknown): Record<string, unknown> => {
  if (!v || typeof v !== 'object' || Array.isArray(v)) throw err(400, '参数必须是对象');
  return v as Record<string, unknown>;
};
export function text(v: unknown, field: string, max: number, empty = false): string {
  if (
    typeof v !== 'string' ||
    v.length > max ||
    (!empty && !v.trim()) ||
    /[\u0000-\u0008\u000b\u000c\u000e-\u001f]/.test(v)
  )
    throw err(400, `${field} 不是有效文本（最多 ${max} 字）`);
  return v;
}
export function assetPath(v: unknown = []): string[] {
  const parts = typeof v === 'string' ? (v ? v.split('/') : []) : v;
  if (!Array.isArray(parts) || parts.length > 16) throw err(400, 'path 最多 16 层');
  return parts.map((p) => {
    text(p, 'path', 100);
    if (
      p === '.' ||
      p === '..' ||
      /[<>:"/\\|?*\u0000-\u001f]/.test(p) ||
      /[. ]$/.test(p) ||
      /^(con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|$)/i.test(p)
    )
      throw err(400, 'path 含越界或非法层级');
    return p;
  });
}
export function content(v: unknown): AssetContent {
  const c = object(v);
  if (c.kind === 'binary') {
    if (typeof c.mime !== 'string' || typeof c.base64 !== 'string')
      throw err(400, '二进制资产需要 mime 与 base64');
    inspectAudio(audioBytes(c), c.mime);
    return { kind: 'binary', mime: c.mime, base64: c.base64 };
  }
  if ((c.kind !== 'text' && c.kind !== 'json') || typeof c.text !== 'string')
    throw err(400, 'content 需要 kind 与 text');
  if (Buffer.byteLength(c.text, 'utf8') > CONTENT_MAX) throw err(413, '资产正文最多 1 MiB');
  if (c.kind === 'json') {
    try {
      JSON.parse(c.text);
    } catch {
      throw err(400, '正文不是合法 JSON');
    }
  }
  if (c.attachments === undefined) return { kind: c.kind, text: c.text };
  if (c.kind !== 'json') throw err(400, '只有 JSON 资产可以包含附件');
  const files = object(c.attachments),
    attachments: Record<string, AssetAttachment> = Object.create(null);
  if (Object.keys(files).length > 256) throw err(413, '资产附件最多 256 项');
  let bytes = 0;
  for (const key of Object.keys(files).sort()) {
    const file = object(files[key]);
    if (
      !/^[a-f0-9]{64}$/.test(key) ||
      Object.keys(file).some((k) => !['mime', 'base64'].includes(k))
    )
      throw err(400, '附件需要内容哈希与 mime/base64');
    if (
      typeof file.mime !== 'string' ||
      !/^[a-z0-9.+-]+\/[a-z0-9.+-]+$/.test(file.mime) ||
      file.mime.length > 100
    )
      throw err(400, '附件 MIME 无效');
    if (
      typeof file.base64 !== 'string' ||
      file.base64.length > Math.ceil(ATTACHMENTS_MAX / 3) * 4 ||
      file.base64.length % 4 ||
      !/^[A-Za-z0-9+/]*={0,2}$/.test(file.base64)
    )
      throw err(400, '附件编码无效');
    const data = Buffer.from(file.base64, 'base64');
    bytes += data.length;
    if (!data.length || bytes > ATTACHMENTS_MAX) throw err(413, '附件为空或合计超过 64 MiB');
    if (
      data.toString('base64') !== file.base64 ||
      createHash('sha256').update(data).digest('hex') !== key
    )
      throw err(409, '附件内容哈希不符');
    attachments[key] = { mime: file.mime, base64: file.base64 };
  }
  return {
    kind: c.kind,
    text: c.text,
    ...(Object.keys(attachments).length ? { attachments } : {}),
  };
}
export function metadata(v: unknown) {
  const obj = object(v);
  const label = text(obj.label, 'label', 160),
    description = text(obj.description ?? '', 'description', 2000, true);
  const rawTags = obj.tags ?? [];
  if (!Array.isArray(rawTags) || rawTags.length > 32) throw err(400, 'tags 最多 32 个');
  const tags = [...new Set<string>(rawTags.map((t: unknown) => text(t, 'tag', 80)))];
  return { label, description, tags, path: assetPath(obj.path) };
}
export function extra(v: unknown = {}): Record<string, string> {
  const obj = object(v) as Record<string, unknown>;
  if (Object.keys(obj).length > 16) throw err(400, 'extra 最多 16 个字段');
  return Object.fromEntries(
    Object.entries(obj).map(([k, value]) => {
      if (!/^[a-z][a-zA-Z0-9_]{0,39}$/.test(k)) throw err(400, 'extra 字段无效');
      return [k, text(value, k, 20000, true)];
    }),
  );
}
export const input = (v: unknown): AssetInput => {
  const obj = object(v);
  return { ...metadata(obj), content: content(obj.content), extra: extra(obj.extra) };
};
const ASSET_SOURCES: readonly AssetSource[] = ['bundled', 'managed', 'local', 'remote'];
export function query(v: unknown, max = 100, fallback = 50): AssetQuery {
  const obj = object(v);
  const n = obj.limit === undefined || obj.limit === '' ? fallback : Number(obj.limit);
  if (!Number.isSafeInteger(n) || n < 1) throw err(400, 'limit 必须是正整数');
  const source = obj.source;
  if (
    source !== undefined &&
    (typeof source !== 'string' || !(ASSET_SOURCES as readonly string[]).includes(source))
  )
    throw err(400, 'source invalid');
  if (
    obj.recursive !== undefined &&
    obj.recursive !== true &&
    obj.recursive !== false &&
    obj.recursive !== 'true' &&
    obj.recursive !== 'false'
  )
    throw err(400, 'recursive 无效');
  return {
    path: assetPath(obj.path),
    q: text(obj.q ?? '', 'q', 300, true)
      .trim()
      .toLowerCase(),
    cursor: obj.cursor ? text(obj.cursor, 'cursor', 4096) : undefined,
    limit: Math.min(n, max),
    recursive: obj.recursive === true || obj.recursive === 'true',
    ...(source ? { source: source as AssetSource } : {}),
  };
}
export function cursorRead(cursor: string | undefined, scope: unknown): unknown {
  if (!cursor) return undefined;
  try {
    const c = JSON.parse(Buffer.from(cursor, 'base64url').toString('utf8'));
    if (c.scope !== digest(scope)) throw new Error();
    return c.value;
  } catch {
    throw err(400, 'cursor 无效或属于其它查询');
  }
}
export const cursorWrite = (value: unknown, scope: unknown) =>
  Buffer.from(JSON.stringify({ scope: digest(scope), value })).toString('base64url');

const synonymGroups = [
  'motion 动效 运动 运镜 转场 动画 动能',
  'transition cut 转场 切换 隐形切 划像 遮罩',
  'title text typography kinetic 标题 文字 排版 打字机 落版 字幕',
  'chart data graph infographic number counter 数据 信息图 图表 柱状图 折线 数字 指标 统计',
  'card ui interface mockup window browser 卡片 界面 窗口 弹窗 面板 列表',
  'effect glow blur particle light atmosphere vfx 特效 氛围 光效 粒子 模糊 聚光 胶片',
  'camera zoom pan 3d parallax 运镜 推拉 缩放 视差 镜头 空间',
  'intro hook opener outro ending 开场 钩子 片头 结尾 落版',
  'compare vs split timeline 对比 分屏 时间线 演进',
].map((group) => group.split(' '));

function fuzzyWord(token: string, word: string): boolean {
  // One substitution, insertion or deletion, or a subsequence with at most two gaps.
  if (word.length < token.length - 1 || word.length > token.length + 2) return false;
  let first = 0;
  while (first < token.length && token[first] === word[first]) first++;
  if (token.length === word.length) return token.slice(first + 1) === word.slice(first + 1);
  if (token.length > word.length) return token.slice(first + 1) === word.slice(first);
  let matched = 0;
  for (const char of word) if (char === token[matched]) matched++;
  return matched === token.length;
}

function fuzzyMatcher(token: string): (field: string) => boolean {
  if (/^[a-z0-9]{4,}$/.test(token))
    return (field) => (field.match(/[a-z0-9]+/g) || []).some((word) => fuzzyWord(token, word));
  if (!/^\p{Script=Han}{3,}$/u.test(token)) return () => false;
  const chars = Array.from(token);
  const grams = new Map<string, number>();
  for (let i = 1; i < chars.length; i++) {
    const gram = chars[i - 1] + chars[i];
    grams.set(gram, (grams.get(gram) ?? 0) + 1);
  }
  return (field) =>
    (field.match(/\p{Script=Han}{2,}/gu) || []).some((run) => {
      let hits = 0;
      for (const [gram, count] of grams) {
        let start = 0;
        for (let i = 0; i < count; i++) {
          const pos = run.indexOf(gram, start);
          if (pos < 0) break;
          hits++;
          start = pos + 1;
        }
      }
      return hits * 2 >= chars.length - 1;
    });
}

function assetScorer(phrase: string) {
  const tokens = [...new Set(phrase.split(/[\s/,、，·_-]+/).filter(Boolean))];
  const exactMatch = (token: string) => {
    if (/^[\x00-\x7f]{1,2}$/.test(token)) {
      const escaped = token.replace(/[.*+?^$()|[\]\\]/g, '\\$&');
      const boundary = new RegExp(`(?<![a-z0-9])${escaped}(?![a-z0-9])`);
      return (field: string) => boundary.test(field);
    }
    return (field: string) => field.includes(token);
  };
  const phraseMatch = exactMatch(phrase);
  const terms = tokens.map((token) => {
    const synonyms = [...new Set(synonymGroups.filter((g) => g.includes(token)).flat())];
    // Only the fixed vocabulary enters this regex; short English aliases match whole words.
    const pattern = synonyms
      .map((word) => (/^[a-z0-9]+$/.test(word) ? `(?<![a-z0-9])${word}(?![a-z0-9])` : word))
      .join('|');
    return {
      exactTest: exactMatch(token),
      relatedPattern: pattern ? new RegExp(pattern) : undefined,
      fuzzyTest: fuzzyMatcher(token),
    };
  });
  return (item: AssetItem) => {
    const fields: Array<[string, number]> = [];
    const add = (value: string | undefined, weight: number) => {
      if (value) fields.push([value.toLowerCase(), weight]);
    };
    add(item.label, 6);
    for (const tag of item.tags || []) add(tag, 5);
    add(item.path?.join('/'), 4);
    add(item.extra?.sourceId, 3);
    add(item.extra?.summary, 3);
    add(item.description, 1);
    const weightOf = (test: (field: string) => boolean) =>
      fields.reduce((best, [field, weight]) => (weight > best && test(field) ? weight : best), 0);
    const phraseWeight = weightOf(phraseMatch);
    if (phraseWeight) return 500000 + phraseWeight;
    let exact = 0,
      related = 0,
      fuzzy = 0,
      weight = 0;
    for (const { exactTest, relatedPattern, fuzzyTest } of terms) {
      let hit = weightOf(exactTest);
      if (hit) exact++;
      else {
        hit = relatedPattern ? weightOf((field) => relatedPattern.test(field)) : 0;
        if (hit) related++;
        else {
          hit = weightOf(fuzzyTest);
          if (hit) fuzzy++;
        }
      }
      weight += hit;
    }
    if (!weight) return 0;
    const tier = exact === terms.length ? 4 : exact ? 3 : related ? 2 : 1;
    return tier * 100000 + exact * 500 + related * 50 + fuzzy * 10 + weight;
  };
}

const byKey = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);

export function browse(items: AssetItem[], q: AssetQuery): AssetPage {
  const phrase = q.q.trim().toLowerCase();
  const scoreOf = phrase ? assetScorer(phrase) : undefined;
  const folders = new Map<string, { count: number; tags: Map<string, number> }>();
  const rows: Array<{ key: string; item?: AssetItem; folder?: AssetPage['folders'][number] }> = [];
  for (const item of items) {
    if (q.source && item.source !== q.source) continue;
    const p = item.path || [];
    if (!q.path.every((part, i) => p[i] === part)) continue;
    if (scoreOf) {
      const score = scoreOf(item);
      if (score)
        rows.push({
          key: `s:${String(999999 - Math.min(999999, Math.round(score))).padStart(6, '0')}:i:${item.id}`,
          item,
        });
    } else if (!q.recursive && p.length > q.path.length) {
      const name = p[q.path.length];
      const folder = folders.get(name) ?? { count: 0, tags: new Map<string, number>() };
      folder.count++;
      for (const tag of new Set(item.tags)) folder.tags.set(tag, (folder.tags.get(tag) || 0) + 1);
      folders.set(name, folder);
    } else rows.push({ key: 'i:' + item.id, item });
  }
  for (const [name, { count, tags }] of folders) {
    const sampleTags = [...tags]
      .sort(([a, n], [b, m]) => m - n || byKey(a, b))
      .slice(0, 5)
      .map(([tag]) => tag);
    rows.push({
      key: 'f:' + name,
      folder: { name, count, ...(sampleTags.length ? { sampleTags } : {}) },
    });
  }
  rows.sort((a, b) => byKey(a.key, b.key));
  const scope = [q.path, phrase, !!q.recursive, q.source],
    after = cursorRead(q.cursor, scope);
  if (after !== undefined && typeof after !== 'string') throw err(400, 'cursor 无效');
  const remaining = after ? rows.filter((r) => r.key > after) : rows,
    page = remaining.slice(0, q.limit);
  const lastRow = page.at(-1);
  return {
    folders: page.flatMap((r) => (r.folder ? [r.folder] : [])),
    items: page.flatMap((r) => (r.item ? [r.item] : [])),
    ...(remaining.length > page.length && lastRow ? { next: cursorWrite(lastRow.key, scope) } : {}),
  };
}

/** 逐级 lstat，避免父目录联接和硬链接把宿主存储引到另一个位置。 */
export function safePath(file: string, directory = false): boolean {
  let exists = false;
  for (let at = path.resolve(file); ; at = path.dirname(at)) {
    let st;
    try {
      st = fs.lstatSync(at);
    } catch (e: unknown) {
      if (errorCode(e) !== 'ENOENT') throw e;
    }
    if (st) {
      if (st.isSymbolicLink() || (!st.isDirectory() && (!st.isFile() || st.nlink !== 1)))
        throw err(403, '资产路径不允许链接或特殊文件');
      if (at === path.resolve(file)) {
        exists = true;
        if (directory ? !st.isDirectory() : !st.isFile()) throw err(403, '资产路径类型不符');
      } else if (!st.isDirectory()) throw err(403, '资产父路径不是目录');
    }
    if (path.dirname(at) === at) break;
  }
  return exists;
}
export function readPlain(file: string, max = CONTENT_MAX + 65536): string {
  if (!safePath(file)) throw err(404, '资产不存在');
  const fd = fs.openSync(file, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0));
  try {
    const st = fs.fstatSync(fd);
    if (!st.isFile() || st.nlink !== 1 || st.size > max) throw err(413, '资产文件不安全或过大');
    return fs.readFileSync(fd, 'utf8');
  } finally {
    fs.closeSync(fd);
  }
}
