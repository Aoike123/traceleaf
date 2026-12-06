// 插件外的改名 / 移动 / 删除 → 画布绑定对账（事件形状是 M0③ 在 Linux 上实测的）。
//
// Linux 上 fs.watch recursive 的事件形状：
// - 改名 / 跨目录移动 = 一对 rename（新路径 + 旧路径），先后不定、间隔 ≤5ms、没有配对 cookie
// - 移动文件夹：报新文件夹和它的子项，旧的只报文件夹本身（不报子项）
// - 移出工作区 = 只有旧路径，和删除分不开
// 所以不信事件本身，只把它当「哪里可能变了」：攒一个批窗口，窗口结束时看磁盘现状。
//
//   消失 = 绑定过、现在不存在的路径（每批全量 stat，不靠旧路径的事件——见 reconcile() 里的说明）
//   出现 = 事件碰到、现在存在、没被绑定的文件（文件夹展开到里面的文件）
//   配对 = 大小 + mtime 相同（mv 保留 mtime）；多个候选时先比文件名，再比内容哈希（只对 ≤2MB 的文件预先记了哈希）
//   配不上 = 断链
import fs from 'node:fs';
import path from 'node:path';
import { hashOf } from '../storage/fsops.ts';
import type { CanvasData } from '../storage/types.ts';
import { errorMessage } from '../../adapter/errors.ts';

const IGNORE = /(^|\/)(node_modules|\.git|__pycache__)(\/|$)|^\.vw(\/|$)|\.tmp$/;
const HASH_MAX = 2 * 1024 * 1024;
const EXPAND_MAX = 5000;

interface IndexEntry {
  dir?: boolean;
  size?: number;
  mtime?: number;
  hash?: string;
}

export interface ReconcileResult {
  moves: Array<[string, string]>;
  broken: string[];
  fixed: string[];
}

interface ReconcileStore {
  dir: string;
  bound(): Map<string, string[]>;
  read(name: 'canvas'): { rev: number; data: CanvasData };
  rebind(from: string, to: string, options: { actor: string }): number;
  markBroken(paths: string[], options: { actor: string; reason: string; fix?: boolean }): string[];
}

export function createReconciler(
  store: ReconcileStore,
  {
    log = (_message: string) => {},
    onChange = (_result: ReconcileResult) => {},
    windowMs = 120,
    maxWaitMs = 600,
  }: {
    log?: (message: string) => void;
    onChange?: (result: ReconcileResult) => void;
    windowMs?: number;
    maxWaitMs?: number;
  } = {},
) {
  const dir = store.dir;
  const index = new Map<string, IndexEntry>(); // 已绑定文件的相对路径 → { size, mtime, hash? }
  const absOf = (rel: string) => path.join(dir, rel);
  const statOf = (rel: string) => {
    try {
      return fs.statSync(absOf(rel));
    } catch {
      return null;
    }
  };

  function remember(rel: string) {
    const s = statOf(rel);
    if (!s) return;
    if (s.isDirectory()) {
      index.set(rel, { dir: true });
      return;
    }
    const e: IndexEntry = { size: s.size, mtime: Math.round(s.mtimeMs) };
    if (s.size <= HASH_MAX) {
      try {
        e.hash = hashOf(fs.readFileSync(absOf(rel)));
      } catch {
        /* 读不了就不记 */
      }
    }
    index.set(rel, e);
  }
  /** 重建索引：所有绑定路径的大小 / mtime / 哈希。 */
  function rebuild() {
    index.clear();
    for (const rel of store.bound().keys()) remember(rel);
  }

  /** 列出一个文件夹下的所有文件（相对路径）。 */
  function expand(rel: string, out: string[] = []): string[] {
    let ents;
    try {
      ents = fs.readdirSync(absOf(rel), { withFileTypes: true });
    } catch {
      return out;
    }
    for (const e of ents) {
      if (out.length >= EXPAND_MAX) break;
      const r = `${rel}/${e.name}`;
      if (IGNORE.test(r)) continue;
      if (e.isDirectory()) expand(r, out);
      else out.push(r);
    }
    return out;
  }

  /**
   * 处理一批「可能变了」的路径。返回 { moves: [[from, to]], broken: [rel], fixed: [rel] }。
   * 可以直接调用（测试 / 启动时补一次全量对账），也由 watcher 定时调用。
   */
  function reconcile(touched: string[]): ReconcileResult {
    const t = [...new Set(touched)].filter((p) => p && !IGNORE.test(p));
    const bound = store.bound();
    const near = (p: string) => t.some((x) => p === x || p.startsWith(x + '/'));

    // 消失：每一批都把**所有**绑定路径 stat 一遍，不只看事件碰到的。
    // 原因（实测）：文件被「临时文件 + rename」覆盖过一次（编辑器保存、原子写）后 inode 换了，
    // Node 的 recursive watcher 就跟丢了它——之后再 mv 只报新路径，旧路径一个事件都没有。
    const c = store.read('canvas').data;
    const flagged = new Set(
      c.nodes.filter((n) => n.broken && typeof n.asset === 'string' && n.asset).map((n) => n.asset),
    );
    const gone = [...bound.keys()].filter((p) => !statOf(p));
    // 绑定过、标了断链、现在又在了（比如被移回来）→ 清断链；事件碰到的已绑定文件顺便刷新索引（原地编辑改了大小 / mtime）
    const back = [...bound.keys()].filter((p) => (flagged.has(p) || near(p)) && statOf(p));

    const appearedFiles = new Set<string>();
    for (const p of t) {
      const s = statOf(p);
      if (!s) continue;
      if (s.isDirectory()) {
        for (const f of expand(p)) appearedFiles.add(f);
      } else appearedFiles.add(p);
    }
    for (const p of bound.keys()) appearedFiles.delete(p);

    const proposals: Array<[string, string]> = [];
    const claims = new Map<string, number>();
    const cache = new Map<string, IndexEntry | null>();
    const look = (f: string) => {
      if (!cache.has(f)) {
        const s = statOf(f);
        cache.set(f, s?.isFile() ? { size: s.size, mtime: Math.round(s.mtimeMs) } : null);
      }
      return cache.get(f);
    };

    for (const g of gone) {
      const was = index.get(g);
      if (!was) continue;
      let cands = [...appearedFiles].filter((f) => {
        const info = look(f);
        if (!info || info.size !== was.size || info.mtime !== was.mtime) return false;
        if (!was.hash) return true;
        try {
          info.hash ??= hashOf(fs.readFileSync(absOf(f)));
          return info.hash === was.hash;
        } catch {
          return false;
        }
      });
      if (cands.length > 1) {
        const same = cands.filter((f) => path.posix.basename(f) === path.posix.basename(g));
        if (same.length) cands = same;
      }
      if (cands.length > 1 && was.hash) {
        // 内容相同的候选仍不止一个，优先使用相同的尾部路径。
        const tail = (f: string) => {
          const a = f.split('/'),
            b = g.split('/');
          let k = 0;
          while (k < a.length && k < b.length && a[a.length - 1 - k] === b[b.length - 1 - k]) k++;
          return k;
        };
        const best = Math.max(...cands.map(tail));
        cands = cands.filter((f) => tail(f) === best);
      }
      if (cands.length === 1) {
        proposals.push([g, cands[0]]);
        claims.set(cands[0], (claims.get(cands[0]) || 0) + 1);
      }
    }

    const moves = proposals.filter(([, to]) => claims.get(to) === 1);
    for (const [from, to] of moves) {
      store.rebind(from, to, { actor: 'watcher' });
    }
    const movedFrom = (p: unknown) =>
      typeof p === 'string' && moves.some(([from]) => p === from || p.startsWith(from + '/'));
    const missing = gone.filter((p) => !movedFrom(p));
    // 已经标过断链的不再报：只报这一批新断的
    const broken = missing.filter((p) => !flagged.has(p));
    if (broken.length) store.markBroken(broken, { actor: 'watcher', reason: 'missing' });
    const fixedPaths = back.filter((p) => flagged.has(p));
    if (fixedPaths.length)
      store.markBroken(fixedPaths, { actor: 'watcher', fix: true, reason: 'reappeared' });

    // 索引跟上
    for (const [from, to] of moves) {
      for (const k of [...index.keys()])
        if (k === from || k.startsWith(from + '/')) {
          const v = index.get(k);
          index.delete(k);
          if (v) index.set(to + k.slice(from.length), v);
        }
    }
    for (const p of back) remember(p);
    for (const p of store.bound().keys()) if (!index.has(p)) remember(p);

    const result = { moves, broken, fixed: fixedPaths };
    if (result.moves.length || broken.length || result.fixed.length) {
      log(`对账：搬家 ${result.moves.length}，断链 ${broken.length}，恢复 ${result.fixed.length}`);
      onChange(result);
    }
    return result;
  }

  // ── watcher ──
  let watcher: fs.FSWatcher | null = null,
    timer: NodeJS.Timeout | null = null,
    first = 0;
  const pending = new Set<string>();
  function flush() {
    if (timer) clearTimeout(timer);
    timer = null;
    first = 0;
    const batch = [...pending];
    pending.clear();
    if (batch.length) {
      try {
        reconcile(batch);
      } catch (e: unknown) {
        log(`对账失败：${errorMessage(e)}`);
      }
    }
  }
  function start() {
    if (watcher) return;
    rebuild();
    watcher = fs.watch(dir, { recursive: true }, (_ev, file) => {
      const f = String(file || '')
        .split(path.sep)
        .join('/');
      if (!f || IGNORE.test(f)) return;
      pending.add(f);
      const now = Date.now();
      if (!first) first = now;
      if (timer) clearTimeout(timer);
      // 安静 windowMs 就处理；一直有事件也最多等 maxWaitMs
      timer = setTimeout(flush, now - first >= maxWaitMs ? 0 : windowMs);
    });
    watcher.on('error', (e) => log(`watch 出错：${e.message}`));
  }
  function stop() {
    if (timer) clearTimeout(timer);
    timer = null;
    pending.clear();
    try {
      watcher?.close();
    } catch {
      /* 忽略 */
    }
    watcher = null;
  }

  return { start, stop, rebuild, reconcile, flush, remember, index };
}
export type ProjectReconciler = ReturnType<typeof createReconciler>;
