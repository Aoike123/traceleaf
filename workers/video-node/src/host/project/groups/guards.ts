import path from 'node:path';
import { collectFsOpRestoreTargets } from '../api.ts';
import type { CanvasData, CanvasPatch, ProjectGroup } from '../storage/types.ts';
import { assetKey, leaseConflictErr, lockedErr, normalizeGroup } from './types.ts';
import type { GroupsCorePort } from './types.ts';
import type { LockRegistry } from './locks.ts';

export function replacedSupersedeTargets(canvas: CanvasData, patch: CanvasPatch): string[] {
  const targets: string[] = [];
  for (const link of Array.isArray(patch.link) ? patch.link : []) {
    if (!link?.replace || link.kind !== 'supersede') continue;
    const old = canvas.edges.find((e) => e.from === link.from && e.kind === 'supersede');
    if (old && old.to !== link.to) targets.push(old.to);
  }
  return targets;
}

export function createHumanGuards({
  core,
  registry,
}: {
  core: GroupsCorePort;
  registry: LockRegistry;
}) {
  const { leaseMapForDir, lockOf, assertUnlocked } = registry;

  /** 人的画布补丁：碰到持租约/锁住的节点就拒绝（允许纯批注讨论 addComments / reply / 纯批注 update / 清洗后的 put.comments）。 */
  function guardHumanPatch(dirArg: string, patch: CanvasPatch, excludeWorkerId?: string) {
    if (!patch || typeof patch !== 'object' || Array.isArray(patch)) return;
    const dir = core.spaceOf(dirArg).dir;
    if (excludeWorkerId) registry.assertWorkerClaims(dir, excludeWorkerId);
    const leased = leaseMapForDir(dir, excludeWorkerId);
    if (!leased.size) return;
    const { canvas } = core.canvasOf(dir);
    const nodeIdSet = new Set((canvas.nodes || []).map((n) => n.id));
    const commentIdSet = new Set((canvas.comments || []).map((c) => c.id));
    const arr = <T>(v: unknown): T[] => (Array.isArray(v) ? (v as T[]) : []);
    const put =
      patch.put && typeof patch.put === 'object' && !Array.isArray(patch.put) ? patch.put : null;
    const ids: Array<string | undefined> = replacedSupersedeTargets(canvas, patch);
    for (const x of arr<{ id?: string }>(patch.update)) {
      const id = x?.id;
      if (id && (!commentIdSet.has(id) || nodeIdSet.has(id))) ids.push(id);
    }
    for (const id of arr<string>(patch.remove)) {
      if (id && (!commentIdSet.has(id) || nodeIdSet.has(id))) ids.push(id);
    }
    for (const x of arr<{ from?: string; to?: string }>(patch.link)) ids.push(x?.from, x?.to);
    for (const x of arr<{ from?: string; to?: string }>(patch.unlink)) ids.push(x?.from, x?.to);
    for (const x of arr<{ node?: string }>(patch.references)) ids.push(x?.node);
    for (const x of arr<{ id?: string }>(put?.nodes)) ids.push(x?.id);
    for (const x of arr<{ from?: string; to?: string }>(put?.edges)) ids.push(x?.from, x?.to);
    for (const spec of arr<{ asset?: unknown }>(patch.addFolderNodes)) {
      if (
        !spec ||
        typeof spec !== 'object' ||
        Array.isArray(spec) ||
        typeof spec.asset !== 'string'
      )
        continue;
      let rel = '';
      try {
        rel = core.spaceOf(dir).fs?.norm(spec.asset) ?? spec.asset;
      } catch {
        continue;
      }
      const relKey = assetKey(rel);
      for (const n of canvas.nodes || []) {
        if (typeof n.asset !== 'string' || !n.asset) continue;
        const nAsset = assetKey(n.asset);
        if (!relKey ? !nAsset.includes('/') : nAsset === relKey || nAsset.startsWith(`${relKey}/`))
          ids.push(n.id);
      }
    }
    const clean = ids.filter((id): id is string => typeof id === 'string' && !!id);
    const hits = clean.filter((id) => leased.has(id));
    if (!hits.length) return;
    const first = leased.get(hits[0]);
    if (!first) return;
    const conflictIds = [
      ...new Set(hits.filter((id) => leased.get(id)?.holder.workerId === first.holder.workerId)),
    ];
    throw leaseConflictErr(first.holder, conflictIds, first.preemptable);
  }

  /** 人写文件（画布上直接改文本 / 文件管理器的改名移动删除）：文件绑着锁住 / 持租约的节点就拒绝。 */
  function guardHumanAsset(dirArg: string, rels: string[], excludeWorkerId?: string) {
    const space = core.spaceOf(dirArg);
    const dir = space.dir;
    if (excludeWorkerId) registry.assertWorkerClaims(dir, excludeWorkerId);
    const leased = leaseMapForDir(dir, excludeWorkerId);
    if (!leased.size) return;
    const { canvas } = core.canvasOf(dir);
    const normFn = space?.fs?.norm;
    const normalizeRel = (rel: string): string => {
      if (typeof normFn === 'function') {
        try {
          return String(normFn(String(rel)));
        } catch {
          // fall back when fs.norm throws or is mocked
        }
      }
      let raw = String(rel ?? '').replace(/\\/g, '/');
      if (path.isAbsolute(raw)) {
        const r = path.relative(dir, raw).replace(/\\/g, '/');
        if (!r.startsWith('..') && !path.isAbsolute(r)) raw = r;
      }
      let n = path.posix
        .normalize(raw || '.')
        .replace(/^\.\//, '')
        .replace(/\/+$/, '');
      if (n === '.') n = '';
      return n;
    };
    const hits: string[] = [];
    for (const rel of rels.filter(Boolean)) {
      const r = assetKey(normalizeRel(String(rel)));
      if (!r) continue;
      for (const n of canvas.nodes) {
        if (!leased.has(n.id)) continue;
        if (typeof n.asset !== 'string' || !n.asset) continue;
        const asset = assetKey(normalizeRel(n.asset));
        if (asset === r || asset.startsWith(`${r}/`)) hits.push(n.id);
      }
    }
    if (!hits.length) return;
    const first = leased.get(hits[0]);
    if (!first) return;
    const conflictIds = [
      ...new Set(hits.filter((id) => leased.get(id)?.holder.workerId === first.holder.workerId)),
    ];
    throw leaseConflictErr(first.holder, conflictIds, first.preemptable);
  }

  /** /vw-api/v3/data 写入守卫：防止借底层数据写入接口绕过 NodeLease / 组锁。 */
  function guardHumanData(dirArg: string, name: string, nextData: unknown, curData: unknown) {
    const dir = core.spaceOf(dirArg).dir;
    const leased = leaseMapForDir(dir);
    const throwIfLeased = (touched: Set<string>) => {
      const hits = [...touched].filter((id) => leased.has(id));
      if (!hits.length) return;
      const first = leased.get(hits[0]);
      if (!first) return;
      const conflictIds = [
        ...new Set(hits.filter((id) => leased.get(id)?.holder.workerId === first.holder.workerId)),
      ];
      throw leaseConflictErr(first.holder, conflictIds, first.preemptable);
    };
    const groupByKey = <T>(arr: T[], keyFn: (item: T, idx: number) => string) => {
      const m = new Map<string, T[]>();
      arr.forEach((item, idx) => {
        const k = keyFn(item, idx);
        const list = m.get(k) || [];
        list.push(item);
        m.set(k, list);
      });
      return m;
    };
    if (name === 'canvas') {
      if (!leased.size) return;
      const cur = (curData && typeof curData === 'object' ? curData : {}) as Partial<CanvasData>;
      const next = (
        nextData && typeof nextData === 'object' ? nextData : {}
      ) as Partial<CanvasData>;
      const curNodes = groupByKey(Array.isArray(cur.nodes) ? cur.nodes : [], (n) =>
        String(n?.id || ''),
      );
      const nextNodes = groupByKey(Array.isArray(next.nodes) ? next.nodes : [], (n) =>
        String(n?.id || ''),
      );
      const curEdges = groupByKey(Array.isArray(cur.edges) ? cur.edges : [], (e) =>
        e?.id ? String(e.id) : `${e?.from ?? ''}->${e?.to ?? ''}`,
      );
      const nextEdges = groupByKey(Array.isArray(next.edges) ? next.edges : [], (e) =>
        e?.id ? String(e.id) : `${e?.from ?? ''}->${e?.to ?? ''}`,
      );
      const touched = new Set<string>();
      for (const [id, list] of curNodes) {
        if (id && JSON.stringify(nextNodes.get(id)) !== JSON.stringify(list)) touched.add(id);
      }
      for (const [id] of nextNodes) {
        if (id && !curNodes.has(id)) touched.add(id);
      }
      for (const [k, curList] of curEdges) {
        const nextList = nextEdges.get(k);
        if (JSON.stringify(nextList) !== JSON.stringify(curList)) {
          for (const e of curList) {
            if (e?.from) touched.add(e.from);
            if (e?.to) touched.add(e.to);
          }
          for (const e of nextList || []) {
            if (e?.from) touched.add(e.from);
            if (e?.to) touched.add(e.to);
          }
        }
      }
      for (const [k, nextList] of nextEdges) {
        if (!curEdges.has(k)) {
          for (const e of nextList) {
            if (e?.from) touched.add(e.from);
            if (e?.to) touched.add(e.to);
          }
        }
      }
      throwIfLeased(touched);
      return;
    }
    if (name === 'refs') {
      if (!leased.size) return;
      const byNode = (arr: Array<{ node?: unknown }>) => {
        const m = new Map<string, Array<{ node?: unknown }>>();
        for (const r of arr) {
          const node = r?.node ? String(r.node) : '';
          if (!node) continue;
          const list = m.get(node) || [];
          list.push(r);
          m.set(node, list);
        }
        return m;
      };
      const curRefs =
        curData &&
        typeof curData === 'object' &&
        Array.isArray((curData as { refs?: unknown }).refs)
          ? (curData as { refs: Array<{ node?: unknown }> }).refs
          : [];
      const nextRefs =
        nextData &&
        typeof nextData === 'object' &&
        Array.isArray((nextData as { refs?: unknown }).refs)
          ? (nextData as { refs: Array<{ node?: unknown }> }).refs
          : [];
      const curMap = byNode(curRefs);
      const nextMap = byNode(nextRefs);
      const touched = new Set<string>();
      for (const [node, list] of curMap) {
        if (JSON.stringify(nextMap.get(node)) !== JSON.stringify(list)) touched.add(node);
      }
      for (const [node] of nextMap) {
        if (!curMap.has(node)) touched.add(node);
      }
      throwIfLeased(touched);
      return;
    }
    if (name === 'groups') {
      const stripLock = (g: unknown): unknown => {
        if (!g || typeof g !== 'object') return g;
        const { lock: _lock, ...rest } = g as Record<string, unknown>;
        return rest;
      };
      const curArr =
        curData &&
        typeof curData === 'object' &&
        Array.isArray((curData as { groups?: unknown }).groups)
          ? (curData as { groups: unknown[] }).groups
          : [];
      const nextArr =
        nextData &&
        typeof nextData === 'object' &&
        Array.isArray((nextData as { groups?: unknown }).groups)
          ? (nextData as { groups: unknown[] }).groups
          : [];
      const idOf = (g: unknown) =>
        g && typeof g === 'object' ? String((g as Record<string, unknown>).id || '') : '';
      const curMap = groupByKey(curArr.map(stripLock), idOf);
      const nextMap = groupByKey(nextArr.map(stripLock), idOf);
      const touchedGroupIds = new Set<string>();
      const touchedMembers = new Set<string>();
      const membersOf = (g: unknown): unknown[] =>
        g && typeof g === 'object' && Array.isArray((g as Record<string, unknown>).members)
          ? (g as { members: unknown[] }).members
          : [];
      for (const [id, curList] of curMap) {
        const nextList = nextMap.get(id);
        if (JSON.stringify(nextList) !== JSON.stringify(curList)) {
          if (id) touchedGroupIds.add(id);
          for (const g of curList) for (const m of membersOf(g)) touchedMembers.add(String(m));
          for (const ng of nextList || [])
            for (const m of membersOf(ng)) touchedMembers.add(String(m));
        }
      }
      for (const [id, nextList] of nextMap) {
        if (!curMap.has(id)) {
          if (id) touchedGroupIds.add(id);
          for (const g of nextList) for (const m of membersOf(g)) touchedMembers.add(String(m));
        }
      }
      for (const gid of touchedGroupIds) {
        const l = lockOf(dir, gid);
        if (l) {
          const g = normalizeGroup(curMap.get(gid)?.[0] || nextMap.get(gid)?.[0]);
          throw lockedErr(g, l);
        }
      }
      throwIfLeased(touchedMembers);
    }
  }

  function guardHumanFsOp(dirArg: string, item: unknown) {
    const dir = core.spaceOf(dirArg).dir;
    const { nodeIds, members } = collectFsOpRestoreTargets(core.spaceOf(dir).store.root, item);
    if (nodeIds.length) {
      const leased = leaseMapForDir(dir);
      const hits = nodeIds.filter((id) => leased.has(id));
      if (hits.length) {
        const first = leased.get(hits[0]);
        if (!first) return;
        const conflictIds = [
          ...new Set(
            hits.filter((id) => leased.get(id)?.holder.workerId === first.holder.workerId),
          ),
        ];
        throw leaseConflictErr(first.holder, conflictIds, first.preemptable);
      }
    }
    if (members.length) {
      let allGroups: ProjectGroup[] = [];
      try {
        allGroups = (core.spaceOf(dir).store.read('groups').data.groups || []).map(normalizeGroup);
      } catch {
        allGroups = [];
      }
      const byId = new Map<string, ProjectGroup>(allGroups.map((g) => [g.id, g]));
      for (const { group, node } of members) {
        const gr = byId.get(group);
        if (gr) {
          assertUnlocked(dir, gr, [node]);
        } else {
          const l = lockOf(dir, group);
          if (l) throw lockedErr(normalizeGroup({ id: group, members: [node] }), l);
        }
      }
    }
  }

  return { guardHumanPatch, guardHumanAsset, guardHumanData, guardHumanFsOp };
}
