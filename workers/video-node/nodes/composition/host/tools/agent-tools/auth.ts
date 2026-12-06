import fs from 'node:fs';
import path from 'node:path';
import { parseComposition } from '../../../shared/document.ts';
import type { Composition } from '../../../shared/document.ts';
import { compositionError, contentPath, readBytes } from '../../storage/files.ts';
import type { CompositionAccess } from '../../storage/files.ts';
import {
  collectExplicitCodeOwners,
  makeCompositionTier,
  readProvenance,
} from '../../compile/provenance.ts';
import { workspaceStorage } from '../../storage/workspace.ts';
import { readRootComposition } from '../../storage/root.ts';
import {
  errorCode,
  errorMessage,
  errorStatus,
  type CompCanvasNode,
  type CompCoreApi,
  type CompExecContext,
} from '../../types.ts';
import { collectCodeClosure, collectCompositionReferrers } from './code-graph.ts';
import {
  assetKey,
  dirKey,
  explicitCodeKeysOf,
  normalizePosix,
  sameDir,
  type AuthHelpers,
  type ResolvedCompositionToolsDeps,
} from './types.ts';

export function resolveEntryForRead(
  core: CompCoreApi,
  projectRoot: string,
  rawPath: unknown,
  authorize: CompositionAccess,
): { entry: string | null; isRoot: boolean; unboundText?: string } {
  if (rawPath !== undefined && rawPath !== null && typeof rawPath !== 'string') {
    throw compositionError('bad_request', 'path 必须是字符串');
  }
  if (typeof rawPath === 'string' && rawPath.trim()) {
    const rel = normalizePosix(rawPath.trim());
    if (!/\.composition\.json$/i.test(rel))
      throw compositionError('invalid_path', 'path 须为 .composition.json 文件');
    contentPath(projectRoot, rel, 'read', authorize);
    const root = readRootComposition({ dir: projectRoot, core, authorize: () => {} });
    return {
      entry: rel,
      isRoot: root.bound && !!root.path && assetKey(root.path) === assetKey(rel),
    };
  }
  const root = readRootComposition({ dir: projectRoot, core, authorize });
  if (!root.bound) {
    return {
      entry: null,
      isRoot: true,
      unboundText:
        '状态：未绑定作品根合成（unbound）。需要创作根合成时用 vw_composition_patch 传 ensure_root: true；或显式传 path 操作子合成。',
    };
  }
  if (root.status !== 'ready' || !root.path) {
    throw compositionError('invalid_root', root.diagnostic || '作品根合成缺失或已损坏');
  }
  return { entry: root.path, isRoot: true };
}

export function createAuthHelpers(deps: ResolvedCompositionToolsDeps): AuthHelpers {
  const {
    core,
    scopeOf,
    writeScopeOf,
    isSubagent,
    recordOf,
    acquireLease,
    guardNodes,
    guardAssets,
    denyScope,
  } = deps;

  const agentKey = (exec: CompExecContext | undefined) =>
    String(exec?.agent?.id ?? exec?.agent?.sessionId ?? exec?.agent ?? '');
  const baselineKey = (projectRoot: string, entry: string) =>
    `${dirKey(projectRoot)}\u0000${assetKey(entry)}`;
  const isSubExec = (exec: CompExecContext | undefined) =>
    Boolean(
      (exec && isSubagent?.(exec)) ||
        recordOf?.(exec?.agent) ||
        exec?.actor?.role === 'sub' ||
        exec?.agent?.sub === true ||
        exec?.agent?.session?.header?.origin === 'subagent',
    );

  function assertAuthorizedSubagent(exec: CompExecContext, target = '', write = false) {
    if (!isSubExec(exec)) return;
    const rScope = scopeOf(exec);
    const wScope = writeScopeOf(exec);
    if (!rScope || (write && !wScope) || (recordOf && !recordOf(exec?.agent))) {
      if (target) denyScope(exec, normalizePosix(target), write);
      throw compositionError('access_denied', write ? '子任务缺少写入范围' : '子任务缺少读取范围');
    }
  }

  function resolveDir(workspaceArg: unknown, exec?: CompExecContext): string {
    const rec = recordOf?.(exec?.agent);
    if (typeof workspaceArg === 'string' && workspaceArg.trim()) {
      const resolved = path.resolve(workspaceArg);
      if (!fs.existsSync(resolved) || !fs.statSync(resolved).isDirectory()) {
        throw compositionError('invalid_path', `工作区不存在：${workspaceArg}`);
      }
      if (rec?.dir && !sameDir(resolved, rec.dir)) {
        throw compositionError('access_denied', '子 agent 不能跨工作区操作合成');
      }
      return fs.realpathSync(rec?.dir ? rec.dir : resolved);
    }
    if (rec?.dir) return fs.realpathSync(rec.dir);
    return fs.realpathSync(core.spaceOf(undefined).dir);
  }

  function hasCanvasOnDisk(projectRoot: string): boolean {
    const state = workspaceStorage(core).lookupStateDir(projectRoot);
    return !!state && fs.existsSync(path.join(state, 'canvas.json'));
  }

  /**
   * 构造带范围权限（子 Agent）和组锁（主 Agent）的统一文件授权回调。
   * extraWrites 允许对正在被修改的合法合成新增/分叉出来的源码文件写入。
   */
  function authorizeFor(
    projectRoot: string,
    exec: CompExecContext,
    extraWrites = new Set<string>(),
  ): CompositionAccess {
    const sub = isSubExec(exec);
    const rScope = scopeOf(exec);
    const wScopeRaw = writeScopeOf(exec);
    if (sub && (!rScope || (recordOf && !recordOf(exec?.agent)))) {
      const denyAuth: CompositionAccess & {
        allows?: (file: string, action: 'read' | 'write') => boolean;
      } = (file: string, action: 'read' | 'write') => {
        denyScope(exec, normalizePosix(file), action === 'write');
        throw compositionError(
          'access_denied',
          action === 'write' ? '子任务缺少写入范围' : '子任务缺少读取范围',
        );
      };
      denyAuth.allows = () => false;
      return denyAuth;
    }
    if (!rScope) {
      const mainAuth: CompositionAccess & {
        allows?: (file: string, action: 'read' | 'write') => boolean;
      } = (file: string, action: 'read' | 'write') => {
        if (action !== 'write') return;
        const rel = normalizePosix(file);
        const relKey = assetKey(rel);
        if (hasCanvasOnDisk(projectRoot)) {
          const canvas = core.canvasOf(projectRoot).canvas;
          const nodeIds = canvas.nodes
            .filter((n) => assetKey(n.asset || '') === relKey)
            .map((n) => n.id);
          if (nodeIds.length) {
            const locked = guardNodes(projectRoot, nodeIds, exec) || [];
            if (locked.length) {
              throw Object.assign(
                compositionError(
                  'LEASE_CONFLICT',
                  `${locked.map((x) => `组「${x.group.label}」正在被子 Agent 修改（锁住 ${x.nodes.join('、')}）`).join('；')}：等它结束或让人解锁`,
                ),
                { status: 423 },
              );
            }
          }
        }
        try {
          guardAssets(projectRoot, [rel], exec);
        } catch (error: unknown) {
          const errObj =
            error && typeof error === 'object' ? (error as Record<string, unknown>) : {};
          if (errorCode(error) === 'LEASE_CONFLICT' || errorStatus(error) === 423) {
            throw Object.assign(compositionError('LEASE_CONFLICT', errorMessage(error)), {
              status: 423,
              ...(errObj.holder !== undefined ? { holder: errObj.holder } : {}),
              ...(errObj.nodeIds !== undefined ? { nodeIds: errObj.nodeIds } : {}),
              ...(errObj.preemptable !== undefined ? { preemptable: errObj.preemptable } : {}),
            });
          }
          throw compositionError('access_denied', errorMessage(error));
        }
      };
      mainAuth.allows = (file: string, action: 'read' | 'write') => {
        if (action !== 'write') return true;
        try {
          mainAuth(file, 'write');
          return true;
        } catch (e: unknown) {
          const code = errorCode(e);
          if (code === 'access_denied' || errorStatus(e) === 423 || code === 'LEASE_CONFLICT')
            return false;
          throw e;
        }
      };
      return mainAuth;
    }

    const wScope = wScopeRaw || new Set<string>();
    const canvas = hasCanvasOnDisk(projectRoot)
      ? core.canvasOf(projectRoot).canvas
      : { nodes: [], edges: [] };
    const nodesByAsset = new Map<string, CompCanvasNode[]>();
    for (const n of canvas.nodes) {
      const k = assetKey(n.asset || '');
      const list = nodesByAsset.get(k) || [];
      list.push(n);
      nodesByAsset.set(k, list);
    }
    const exclusivelyOutside = (rel: string, allowedNodes: Set<string>) => {
      const list = nodesByAsset.get(assetKey(rel));
      return !!list?.length && !list.some((n) => allowedNodes.has(n.id));
    };

    const readClosure = new Set<string>();
    const writeClosure = new Set<string>();

    const inScopeComps = new Set<string>();
    const inScopeExplicitSourceKeys = new Set<string>();
    const collectInScopeComps = (compRel: string) => {
      const norm = normalizePosix(compRel);
      const normKey = assetKey(norm);
      if (inScopeComps.has(normKey) || exclusivelyOutside(normKey, rScope)) return;
      inScopeComps.add(normKey);
      let doc: Composition;
      try {
        const abs = contentPath(projectRoot, norm, 'read', () => {});
        const bytes = readBytes(abs, 4 * 1024 * 1024);
        if (!bytes) return;
        doc = parseComposition(JSON.parse(bytes.toString('utf8')));
      } catch {
        return;
      }
      for (const s of Object.values(doc.sources)) {
        const sPath = normalizePosix(s.path);
        const sKey = assetKey(sPath);
        if (exclusivelyOutside(sKey, rScope)) continue;
        if (s.kind === 'composition') collectInScopeComps(sPath);
        else if (s.kind === 'code') inScopeExplicitSourceKeys.add(sKey);
      }
    };
    for (const n of canvas.nodes) {
      const asset = typeof n.asset === 'string' ? n.asset : '';
      if (!rScope.has(n.id)) continue;
      if (/\.composition\.json$/i.test(asset)) collectInScopeComps(asset);
    }

    const provenance = readProvenance(projectRoot, core);
    const explicitOwnersByKey = collectExplicitCodeOwners(projectRoot);
    const exclusivelyOutsideProvenance = (key: string) => {
      const owners = provenance.owners[key];
      if (!owners?.length) return false;
      if (owners.some((o) => inScopeComps.has(o))) return false;
      if (inScopeExplicitSourceKeys.has(key)) return false;
      const nodes = nodesByAsset.get(key);
      if (nodes?.some((n) => rScope.has(n.id))) return false;
      return true;
    };

    const canResolveInReadScope = (rel: string) => {
      const k = assetKey(rel);
      return !exclusivelyOutside(k, rScope) && !exclusivelyOutsideProvenance(k);
    };

    const { referrers: compReferrers, paths, truncated } = collectCompositionReferrers(projectRoot);
    const compRelByKey = new Map<string, string>();
    for (const rel of paths) compRelByKey.set(assetKey(rel), normalizePosix(rel));
    for (const n of canvas.nodes) {
      const asset = typeof n.asset === 'string' ? n.asset : '';
      if (/\.composition\.json$/i.test(asset))
        compRelByKey.set(assetKey(asset), normalizePosix(asset));
    }
    const ownedWriteComps = new Set<string>(
      canvas.nodes
        .filter(
          (n) =>
            wScope.has(n.id) &&
            typeof n.asset === 'string' &&
            /\.composition\.json$/i.test(n.asset),
        )
        .map((n) => assetKey(String(n.asset || ''))),
    );
    let addedOwned = true;
    while (addedOwned) {
      addedOwned = false;
      for (const parentKey of [...ownedWriteComps]) {
        const parentRel = compRelByKey.get(parentKey) || parentKey;
        try {
          const abs = contentPath(projectRoot, parentRel, 'read', () => {});
          const bytes = readBytes(abs, 4 * 1024 * 1024);
          if (!bytes) continue;
          const doc = parseComposition(JSON.parse(bytes.toString('utf8')));
          for (const s of Object.values(doc.sources)) {
            if (s.kind !== 'composition') continue;
            const childPath = normalizePosix(s.path);
            const childKey = assetKey(childPath);
            if (!compRelByKey.has(childKey)) compRelByKey.set(childKey, childPath);
            if (ownedWriteComps.has(childKey)) continue;
            if (exclusivelyOutside(childKey, wScope) || exclusivelyOutsideProvenance(childKey))
              continue;
            const refs = compReferrers.get(childKey);
            const allRefsOwned = !refs?.size || [...refs].every((rk) => ownedWriteComps.has(rk));
            if (allRefsOwned && !truncated) {
              ownedWriteComps.add(childKey);
              addedOwned = true;
            }
          }
        } catch {
          /* 忽略损坏合成 */
        }
      }
    }

    const walkComposition = (
      compRel: string,
      targetSet: Set<string>,
      allowedNodes: Set<string>,
      includeChildren: boolean,
      visitedComps: Set<string>,
    ) => {
      const norm = normalizePosix(compRel);
      const normKey = assetKey(norm);
      if (visitedComps.has(normKey) || exclusivelyOutside(normKey, allowedNodes)) return;
      visitedComps.add(normKey);
      targetSet.add(normKey);
      let doc: Composition;
      try {
        const abs = contentPath(projectRoot, norm, 'read', () => {});
        const bytes = readBytes(abs, 4 * 1024 * 1024);
        if (!bytes) return;
        doc = parseComposition(JSON.parse(bytes.toString('utf8')));
      } catch {
        return;
      }
      const compExplicitKeys = explicitCodeKeysOf(doc);
      const compTier = makeCompositionTier(provenance, explicitOwnersByKey, norm, compExplicitKeys);
      for (const s of Object.values(doc.sources)) {
        const sPath = normalizePosix(s.path);
        const sKey = assetKey(sPath);
        if (exclusivelyOutside(sKey, allowedNodes)) continue;
        if (s.kind === 'composition') {
          if (includeChildren || ownedWriteComps.has(sKey)) {
            walkComposition(sPath, targetSet, allowedNodes, includeChildren, visitedComps);
          }
        } else if (s.kind === 'code') {
          for (const mod of collectCodeClosure(
            projectRoot,
            sPath,
            {},
            canResolveInReadScope,
            compTier,
          )) {
            const modKey = assetKey(mod);
            if (!exclusivelyOutside(modKey, allowedNodes) && !exclusivelyOutsideProvenance(modKey))
              targetSet.add(modKey);
          }
        } else if (includeChildren) {
          targetSet.add(sKey);
        }
      }
    };

    const visitedRead = new Set<string>();
    for (const n of canvas.nodes) {
      if (!rScope.has(n.id)) continue;
      const asset = typeof n.asset === 'string' ? n.asset : '';
      if (/\.composition\.json$/i.test(asset)) {
        walkComposition(asset, readClosure, rScope, true, visitedRead);
      } else {
        readClosure.add(assetKey(asset));
      }
    }
    const visitedWrite = new Set<string>();
    for (const n of canvas.nodes) {
      if (!wScope.has(n.id)) continue;
      const asset = typeof n.asset === 'string' ? n.asset : '';
      if (/\.composition\.json$/i.test(asset)) {
        walkComposition(asset, writeClosure, wScope, false, visitedWrite);
      }
    }

    const subAuth: CompositionAccess & {
      allows?: (file: string, action: 'read' | 'write') => boolean;
    } = (file: string, action: 'read' | 'write') => {
      const rel = normalizePosix(file);
      const relKey = assetKey(rel);
      const inExtra = extraWrites.has(rel) || [...extraWrites].some((x) => assetKey(x) === relKey);
      if (action === 'read') {
        if (readClosure.has(relKey) || inExtra) return;
        denyScope(exec, rel, false);
        throw compositionError('access_denied', `文件不在子 Agent 可读范围内：${rel}`);
      }
      if (
        (sub && !wScopeRaw) ||
        !(writeClosure.has(relKey) || inExtra) ||
        exclusivelyOutside(relKey, wScope)
      ) {
        denyScope(exec, rel, true);
        const hint = readClosure.has(relKey)
          ? '；请从可写的根/父合成传 path 与 instance_path（默认 scope: "instance"）调用 vw_composition_patch 或 vw_composition_source 进行按实例修改'
          : '';
        throw compositionError('access_denied', `文件不在子 Agent 可写范围内：${rel}${hint}`);
      }
      const nodeIds = (nodesByAsset.get(relKey) || []).map((n) => n.id);
      if (nodeIds.length) {
        if (acquireLease) {
          acquireLease(projectRoot, nodeIds, exec);
        } else {
          const locked = guardNodes(projectRoot, nodeIds, exec) || [];
          if (locked.length) {
            throw Object.assign(
              compositionError(
                'LEASE_CONFLICT',
                `${locked.map((x) => `组「${x.group.label}」正在被子 Agent 修改（锁住 ${x.nodes.join('、')}）`).join('；')}：等它结束或让人解锁`,
              ),
              { status: 423 },
            );
          }
        }
      }
      guardAssets(projectRoot, [rel], exec);
    };
    subAuth.allows = (file: string, action: 'read' | 'write') => {
      const rel = normalizePosix(file);
      const relKey = assetKey(rel);
      const inExtra = extraWrites.has(rel) || [...extraWrites].some((x) => assetKey(x) === relKey);
      if (action === 'read') return readClosure.has(relKey) || inExtra;
      return (
        !(sub && !wScopeRaw) &&
        (writeClosure.has(relKey) || inExtra) &&
        !exclusivelyOutside(relKey, wScope)
      );
    };
    return subAuth;
  }

  return {
    agentKey,
    baselineKey,
    isSubExec,
    assertAuthorizedSubagent,
    resolveDir,
    hasCanvasOnDisk,
    authorizeFor,
  };
}
