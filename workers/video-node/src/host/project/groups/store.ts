import { err } from '../storage/store.ts';
import { pruneComments } from '../model/annotations.ts';
import type { ProjectGroup } from '../storage/types.ts';
import { errorMessage } from '../../adapter/errors.ts';
import {
  GROUP_STATES,
  LABEL_MAX,
  MEMBERS_MAX,
  SKIP,
  TEXT_MAX,
  leaseConflictErr,
  lockedErr,
  move,
  normalizeGroup,
  say,
  stateLabel,
  text,
} from './types.ts';
import type {
  GroupCreateInput,
  GroupMutateFn,
  GroupReviewInput,
  GroupUpdateInput,
  GroupsCorePort,
} from './types.ts';
import type { LockRegistry } from './locks.ts';

export function createGroupStore({
  core,
  mutate,
  log,
  registry,
}: {
  core: GroupsCorePort;
  mutate: GroupMutateFn;
  log: (message: string) => void;
  registry: LockRegistry;
}) {
  const { get, lockedBy, assertUnlocked } = registry;

  const checkMembers = (dir: string, members: unknown = [], field = 'members') => {
    if (!Array.isArray(members)) throw err(400, `${field} 必须是数组`);
    if (members.some((m) => typeof m !== 'string')) throw err(400, `${field} 每项必须是字符串`);
    const { canvas } = core.canvasOf(dir);
    const ids = new Set(canvas.nodes.map((n) => n.id));
    const byAsset = new Map(
      canvas.nodes
        .filter((n) => typeof n.asset === 'string' && n.asset)
        .map((n) => [n.asset, n.id]),
    );
    const out: string[] = [];
    const bad: string[] = [];
    for (const m of members) {
      const id = ids.has(m) ? m : byAsset.get(m);
      if (id) out.push(id);
      else bad.push(m);
    }
    if (bad.length)
      throw err(400, `这些不是画布上的节点：${bad.join('、')}（组成员要用节点 id 或资产路径）`);
    return [...new Set(out)];
  };

  const checkCriteria = (criteria: unknown, field = 'criteria') => {
    if (!Array.isArray(criteria)) throw err(400, `${field} 必须是数组`);
    if (
      criteria.some(
        (c) => typeof c !== 'string' && (!c || typeof c !== 'object' || Array.isArray(c)),
      )
    ) {
      throw err(400, `${field} 每项必须是字符串或对象`);
    }
  };

  function create(dirArg: string, input: GroupCreateInput = {}, actor = 'human') {
    if (!input || typeof input !== 'object' || Array.isArray(input))
      throw err(400, '建组参数必须是对象');
    const { label, members = [], criteria = [] } = input;
    const dir = core.spaceOf(dirArg).dir;
    const ids = checkMembers(dir, members);
    checkCriteria(criteria);
    const name = text(label, LABEL_MAX);
    const g = mutate(
      dir,
      (gs, now) => {
        if (name && gs.some((x) => x.label === name)) throw err(409, `已经有叫「${name}」的组了`);
        const x = normalizeGroup({
          label: name,
          members: ids,
          criteria,
          state: 'idle',
          actor,
          createdAt: now,
          updatedAt: now,
        });
        gs.push(x);
        say(
          x,
          actor,
          `建组${name ? `「${x.label}」` : ''}：${x.members.length} 个成员${x.criteria.length ? `，验收条件 ${x.criteria.length} 条` : ''}`,
          'system',
        );
        return x;
      },
      { actor, op: 'groups:create' },
    );
    return get(dir, g.id).group;
  }

  /**
   * 从文件夹建组：把文件夹第一层的文件放上画布（已有的节点复用、重排成网格），再把这些节点固化成成员。
   * 一次性快照——之后文件夹里增删文件、改路径都不影响成员。空文件夹也建组（0 成员，只在组管理里可见）。
   * @returns 当前组、新建节点及空文件夹标志。
   */
  function createFromFolder(
    dirArg: string,
    input: GroupCreateInput & { folder: string; x?: number; y?: number } = { folder: '' },
    actor = 'human',
  ) {
    if (!input || typeof input !== 'object' || Array.isArray(input))
      throw err(400, '建组参数必须是对象');
    const { folder, label, x, y, members = [], criteria = [] } = input;
    const space = core.spaceOf(dirArg);
    const dir = space.dir;
    checkMembers(dir, members);
    checkCriteria(criteria);
    const files = space.fs;
    if (!files) throw err(500, '工作区文件系统不可用');
    const rel = files.norm(folder);
    if (!rel) throw err(400, '要选工作区里的一个文件夹（工作区根不能直接建组）');
    if (!files.exists(rel)) throw err(404, `文件夹不存在：${folder}`);
    if (!files.statOf(rel).dir) throw err(400, `不是文件夹：${folder}`);
    const count = files.list(rel).filter((e) => !e.dir && !SKIP.test(e.name)).length;
    if (count > 200)
      throw err(400, `文件夹「${rel}」第一层有 ${count} 个文件，一次最多放 200 个上画布`);

    // 会被重新排版的节点不能属于正在进行的子 agent 的组
    const pre = `${rel}/`;
    const { canvas } = core.canvasOf(dir);
    const before = canvas.nodes
      .filter((n) => typeof n.asset === 'string' && (n.asset === rel || n.asset.startsWith(pre)))
      .map(({ id, x, y }) => ({ id, x, y }));
    const locked = lockedBy(
      dir,
      before.map((n) => n.id),
    );
    if (locked.length) {
      const first = locked[0];
      if (first.holder)
        throw leaseConflictErr(first.holder, first.nodes, first.lease?.preemptable ?? true);
      throw lockedErr(first.group, first.group?.lock);
    }

    // 文件夹里的文件都已在画布上时，这次建组的成员集合就是现在这些节点：先查重，别白排一遍再回滚
    const sigOf = (list: string[]) => [...list].sort().join('\n');
    const have = new Set(
      canvas.nodes.map((n) => n.asset).filter((a): a is string => typeof a === 'string' && !!a),
    );
    const firstLevel = files
      .list(rel)
      .filter((e) => !e.dir && !SKIP.test(e.name))
      .map((e) => e.path);
    if (firstLevel.every((p) => have.has(p))) {
      const preIds = [...new Set([...before.map((n) => n.id), ...checkMembers(dir, members)])];
      const same = (space.store.read('groups').data.groups || []).find(
        (x) => Array.isArray(x?.members) && x.members.length && sigOf(x.members) === sigOf(preIds),
      );
      if (same) throw err(409, `这些节点已经在组「${same.label}」里了`);
    }

    // 组名：显式给的必须唯一；没给就用文件夹名，重名自动加「（2）」
    const names = new Set(
      (space.store.read('groups').data.groups || []).map((g) => String(g.label || '')),
    );
    let finalLabel = text(label, LABEL_MAX);
    if (finalLabel) {
      if (names.has(finalLabel)) throw err(409, `已经有叫「${finalLabel}」的组了`);
    } else {
      const base = rel.split('/').pop() || '工作区';
      finalLabel = base;
      for (let i = 2; names.has(finalLabel); i++) finalLabel = `${base}（${i}）`;
    }

    const r = core.applyCanvasPatch(
      dir,
      { addFolderNodes: [{ asset: rel, x, y }] },
      { actor: 'human' },
    );
    const created = r.created || [];
    const restore = () => {
      if (!created.length && !before.length) return;
      try {
        core.applyCanvasPatch(dir, { remove: created, update: before }, { actor: 'human' });
      } catch (e: unknown) {
        log(`从文件夹建组失败后回滚画布失败：${errorMessage(e)}`);
      }
    };

    let ids: string[] = [];
    let g!: ProjectGroup;
    try {
      space.store.withCanvasTransaction(() => {
        const after = core.canvasOf(dir).canvas;
        const own = after.nodes
          .filter(
            (n) => typeof n.asset === 'string' && (n.asset === rel || n.asset.startsWith(pre)),
          )
          .sort((a, b) => (a.asset < b.asset ? -1 : a.asset > b.asset ? 1 : 0))
          .map((n) => n.id);
        ids = [...new Set([...own, ...checkMembers(dir, members)])];
        const same = (space.store.read('groups').data.groups || []).find(
          (x) => Array.isArray(x?.members) && x.members.length && sigOf(x.members) === sigOf(ids),
        );
        if (same) throw err(409, `这些节点已经在组「${same.label}」里了`);
        g = mutate(
          dir,
          (gs, now) => {
            if (gs.some((x) => x.label === finalLabel))
              throw err(409, `已经有叫「${finalLabel}」的组了`);
            const gr = normalizeGroup({
              label: finalLabel,
              members: ids,
              criteria,
              state: 'idle',
              actor,
              createdAt: now,
              updatedAt: now,
            });
            gs.push(gr);
            const extra = ids.length - own.length;
            say(
              gr,
              actor,
              `从文件夹「${rel}」建组：${own.length} 个节点${extra ? `，另加 ${extra} 个指定成员` : ''}（一次性快照，之后不跟文件夹同步）`,
              'system',
            );
            return gr;
          },
          { actor, op: 'groups:create' },
        );
      });
    } catch (e: unknown) {
      if ((e as { code?: string })?.code === 'WORKSPACE_BINDING_STALE') throw e;
      restore();
      throw e;
    }
    return { group: get(dir, g.id).group, created, empty: !ids.length };
  }

  function update(dirArg: string, id: string, patch: GroupUpdateInput = {}, actor = 'human') {
    const dir = core.spaceOf(dirArg).dir;
    if (!patch || typeof patch !== 'object' || Array.isArray(patch))
      throw err(400, '更新补丁必须是对象');
    const add =
      patch.addMembers !== undefined ? checkMembers(dir, patch.addMembers, 'addMembers') : [];
    const set = patch.members !== undefined ? checkMembers(dir, patch.members, 'members') : null;
    if (patch.removeMembers !== undefined) {
      if (!Array.isArray(patch.removeMembers)) throw err(400, 'removeMembers 必须是数组');
      if (patch.removeMembers.some((m) => typeof m !== 'string'))
        throw err(400, 'removeMembers 每项必须是字符串');
    }
    if (patch.criteria !== undefined) checkCriteria(patch.criteria);
    mutate(
      dir,
      (gs, now) => {
        const g = gs.find((x) => x.id === id);
        if (!g) throw err(404, `没有这个组：${id}`);
        assertUnlocked(dir, g, [...add, ...(set ?? [])]);
        if (patch.label !== undefined) {
          const v = text(patch.label, LABEL_MAX);
          if (v) {
            if (gs.some((x) => x.id !== g.id && x.label === v))
              throw err(409, `已经有叫「${v}」的组了`);
            g.label = v;
          }
        }
        if (set) g.members = set;
        if (add.length) g.members = [...new Set([...g.members, ...add])];
        if (patch.removeMembers !== undefined) {
          const rm = new Set(patch.removeMembers);
          g.members = g.members.filter((m) => !rm.has(m));
        }
        g.members = g.members.slice(0, MEMBERS_MAX);
        if (patch.criteria !== undefined)
          g.criteria = normalizeGroup({ criteria: patch.criteria }).criteria;
        g.updatedAt = now;
        return g;
      },
      { actor, op: 'groups:update' },
    );
    return get(dir, id).group;
  }

  /** 状态迁移（不含 running / review：那两个只由派活进出）。 */
  function setState(dirArg: string, id: string, to: string, actor = 'human', reason = '') {
    if (to === 'running' || to === 'review')
      throw err(400, `「${stateLabel(to)}」只能由派活进入 / 结束，不能手动设`);
    if (typeof to !== 'string' || !Object.hasOwn(GROUP_STATES, to))
      throw err(400, `不认识的状态：${to}`);
    const dir = core.spaceOf(dirArg).dir;
    return mutate(
      dir,
      (gs) => {
        const g = gs.find((x) => x.id === id);
        if (!g) throw err(404, `没有这个组：${id}`);
        assertUnlocked(dir, g);
        if (to === 'queued' && !g.criteria.length)
          throw err(400, `组「${g.label}」还没有验收条件：派活前必须写清楚怎么算做完（criteria）`);
        if (to === 'queued' && !g.members.length) throw err(400, `组「${g.label}」还没有成员`);
        move(g, to, actor, reason);
        say(g, actor, `${stateLabel(to)}${reason ? `：${reason}` : ''}`, 'state');
        return g;
      },
      { actor, op: `groups:${to}` },
    );
  }

  /** 验收：只在「待验收」时；逐条给结果。通过 → passed；退回 → returned（原因进线程，作为下一轮输入）。 */
  function review(dirArg: string, id: string, input: GroupReviewInput = {}, actor = 'agent') {
    if (!input || typeof input !== 'object' || Array.isArray(input))
      throw err(400, '验收参数必须是对象');
    const { verdict, items = [], reason = '' } = input;
    if (verdict !== 'pass' && verdict !== 'return')
      throw err(400, 'verdict 只能是 pass（通过）或 return（退回）');
    const dir = core.spaceOf(dirArg).dir;
    return mutate(
      dir,
      (gs, now) => {
        const g = gs.find((x) => x.id === id);
        if (!g) throw err(404, `没有这个组：${id}`);
        if (g.state !== 'review')
          throw err(
            409,
            `组「${g.label}」现在是「${stateLabel(g.state)}」，只有「待验收」才能验收`,
          );
        const got = new Map(
          (Array.isArray(items) ? items : []).map((x) => [String(x?.criterion || ''), x]),
        );
        const missing = g.criteria.filter((c) => !got.has(c.id));
        if (missing.length)
          throw err(
            400,
            `每条验收条件都要给结论；还缺：${missing.map((c) => `${c.id}「${c.text}」`).join('、')}`,
          );
        const judged = g.criteria.map((c) => {
          const item = got.get(c.id);
          return { criterion: c.id, ok: !!item?.ok, note: text(item?.note, 500) };
        });
        const failed = judged.filter((x) => !x.ok);
        if (verdict === 'pass' && failed.length)
          throw err(
            400,
            `还有 ${failed.length} 条没通过（${failed.map((x) => x.criterion).join('、')}），不能判通过`,
          );
        if (verdict === 'return' && !failed.length && !text(reason, 10))
          throw err(400, '退回要写原因：标出没通过的条目，或给 reason');
        g.review = { verdict, items: judged, reason: text(reason, TEXT_MAX), actor, at: now };
        move(
          g,
          verdict === 'pass' ? 'passed' : 'returned',
          actor,
          verdict === 'return'
            ? reason || failed.map((x) => `${x.criterion} ${x.note}`).join('；')
            : '',
        );
        const lines = judged.map((x) => {
          const c = g.criteria.find((y) => y.id === x.criterion);
          return `${x.ok ? '✓' : '✕'} ${c?.text || x.criterion}${x.note ? `：${x.note}` : ''}`;
        });
        say(
          g,
          actor,
          `${verdict === 'pass' ? '验收通过' : '验收退回'}${reason ? `：${reason}` : ''}\n${lines.join('\n')}`,
          'review',
        );
        return g;
      },
      { actor, op: `groups:review-${verdict}` },
    );
  }

  /** 彻底删除（只在组管理里做；画布上删组框不动这里）。锁住时不能删。 */
  function remove(dirArg: string, id: string, actor = 'human') {
    const dir = core.spaceOf(dirArg).dir;
    const g = mutate(
      dir,
      (gs) => {
        const i = gs.findIndex((x) => x.id === id);
        if (i < 0) throw err(404, `没有这个组：${id}`);
        assertUnlocked(dir, gs[i]);
        const [x] = gs.splice(i, 1);
        return x;
      },
      { actor, op: 'groups:remove' },
    );
    // 组没了，指向它的批注一并摘掉（一处不剩的整条删除）
    try {
      let removedCommentIds: string[] = [];
      core.spaceOf(dir).store.update(
        'canvas',
        (c) => {
          const before = Array.isArray(c.comments) ? c.comments : [];
          const beforeIds = before.map((cm) => cm.id).filter(Boolean);
          c.comments = pruneComments(before, new Set([g.id]));
          const afterIds = new Set((c.comments || []).map((cm) => cm.id));
          removedCommentIds = beforeIds.filter((cid) => !afterIds.has(cid));
        },
        { actor, journal: false },
      );
      if (removedCommentIds.length) {
        core.push('changed', { dir, files: ['canvas.json'] });
        core.onCommentsRemoved?.(dir, removedCommentIds);
      }
    } catch (e: unknown) {
      log(`组删除后清理批注失败：${errorMessage(e)}`);
    }
    return g;
  }

  function transaction<A extends unknown[], R>(operation: (dir: string, ...args: A) => R) {
    return (dir: string, ...args: A) =>
      core.spaceOf(dir).store.withCanvasTransaction(() => operation(dir, ...args));
  }
  return {
    create: transaction(create),
    createFromFolder,
    update: transaction(update),
    setState,
    review,
    remove: transaction(remove),
  };
}
