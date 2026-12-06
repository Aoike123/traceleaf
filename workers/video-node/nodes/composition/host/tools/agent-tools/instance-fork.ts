import { findLayer } from '../../../shared/document.ts';
import { applyCompositionCommands } from '../../../shared/commands.ts';
import { locateCompositionTarget } from '../../../shared/graph.ts';
import type { InstanceStep } from '../../../shared/graph.ts';
import type { WorkspaceStoragePort } from '../../storage/workspace.ts';
import { createCompositionDocuments } from '../../storage/documents.ts';
import type { CompositionSnapshot } from '../../storage/documents.ts';
import type { CompositionChange } from '../../storage/transactions.ts';
import { compositionError } from '../../storage/files.ts';
import type { CompositionAccess } from '../../storage/files.ts';
import { pathKey } from '../../compile/provenance.ts';
import {
  allocateForkPath,
  allocateUniqueSourceId,
  collectCompositionReferrers,
} from './code-graph.ts';
import {
  assetKey,
  canWriteWith,
  collectLayers,
  normalizePosix,
  type ResolvedInstanceTarget,
} from './types.ts';

export function resolveInstanceChainAndFork(
  projectRoot: string,
  entry: string,
  steps: InstanceStep[],
  scope: 'instance' | 'shared',
  authorize: CompositionAccess,
  extraWrites: Set<string>,
  observed: Record<string, string>,
  storage?: WorkspaceStoragePort,
): ResolvedInstanceTarget {
  const docs = createCompositionDocuments(projectRoot, authorize, storage);
  const loadedSnaps = new Map<string, CompositionSnapshot>();
  const expected = new Map(Object.entries(observed).map(([rel, hash]) => [assetKey(rel), hash]));
  const loadSnap = (p: string) => {
    const norm = normalizePosix(p);
    const k = assetKey(norm);
    if (!loadedSnaps.has(k)) {
      const snap = docs.read(norm);
      if (expected.get(k) !== snap.hash)
        compositionError('stale_base', '请重新读取目标实例链：' + norm);
      loadedSnaps.set(k, snap);
    }
    return loadedSnaps.get(k)!;
  };
  const entrySnap = loadSnap(entry);
  const loadDoc = (p: string) => loadSnap(p).document;
  const located = locateCompositionTarget(entry, steps, loadDoc);

  interface ChainNode {
    compPath: string;
    snap: CompositionSnapshot;
    parentIdx: number;
    parentLayerId?: string;
  }
  const chain: ChainNode[] = [{ compPath: normalizePosix(entry), snap: entrySnap, parentIdx: -1 }];
  let curIdx = 0;
  for (let i = 0; i < steps.length - 1; i++) {
    const step = steps[i];
    const curDoc = chain[curIdx].snap.document;
    const found = findLayer(curDoc, step.layer)!;
    if (!found.layer.children && found.layer.source) {
      const src = curDoc.sources[found.layer.source];
      if (src?.kind === 'composition') {
        const childPath = normalizePosix(src.path);
        chain.push({
          compPath: childPath,
          snap: loadSnap(childPath),
          parentIdx: curIdx,
          parentLayerId: found.layer.id,
        });
        curIdx = chain.length - 1;
      }
    }
  }

  if (chain.length === 1) {
    return {
      entrySnap,
      targetComp: normalizePosix(entry),
      targetSnap: entrySnap,
      targetDoc: structuredClone(entrySnap.document),
      targetLayer: located.layer,
      targetSource: located.source,
      preChanges: [],
      forkedSubComps: [],
      forkedOrigins: new Map(),
      isForkedSubComp: false,
      sourceComp: normalizePosix(entry),
      targetExpectedHash: expected.get(assetKey(entry))!,
      ownerCompToAuthorize: normalizePosix(entry),
    };
  }

  const { referrers, truncated } = collectCompositionReferrers(projectRoot);
  if (truncated && scope === 'shared') compositionError('scan_truncated', '无法核对全部共享引用方');
  const canWrite = canWriteWith(authorize);
  let firstForkIdx = -1;
  if (scope === 'instance') {
    for (let k = 1; k < chain.length; k++) {
      const link = chain[k];
      const parent = chain[link.parentIdx];
      const linkKey = assetKey(link.compPath);
      const parentKey = assetKey(parent.compPath);
      const sameParentCount = [...collectLayers(parent.snap.document.layers).values()].filter(
        ({ layer }) => {
          const s = layer.source ? parent.snap.document.sources[layer.source] : null;
          return s?.kind === 'composition' && assetKey(s.path) === linkKey;
        },
      ).length;
      const extRefs = [...(referrers.get(linkKey) || [])].filter((rk) => rk !== parentKey);
      const shared = truncated || sameParentCount > 1 || extRefs.length > 0;
      if (shared || !canWrite(link.compPath)) {
        firstForkIdx = k;
        break;
      }
    }
  }

  if (firstForkIdx === -1) {
    const targetNode = chain[chain.length - 1];
    authorize(targetNode.compPath, 'write');
    return {
      entrySnap,
      targetComp: targetNode.compPath,
      targetSnap: targetNode.snap,
      targetDoc: structuredClone(targetNode.snap.document),
      targetLayer: located.layer,
      targetSource: located.source,
      preChanges: [],
      forkedSubComps: [],
      forkedOrigins: new Map(),
      isForkedSubComp: false,
      sourceComp: targetNode.compPath,
      targetExpectedHash: expected.get(assetKey(targetNode.compPath))!,
      ownerCompToAuthorize: targetNode.compPath,
    };
  }

  const ownerNode = chain[firstForkIdx - 1];
  authorize(ownerNode.compPath, 'write');
  const reserved = new Set<string>(chain.map((c) => assetKey(c.compPath)));
  const preChanges: CompositionChange[] = [];
  const forkedSubComps: string[] = [];
  const forkedOrigins = new Map<string, string>();

  let parentWorkingDoc = structuredClone(ownerNode.snap.document);
  let currentTargetComp = ownerNode.compPath;
  let currentTargetDoc = parentWorkingDoc;

  for (let k = firstForkIdx; k < chain.length; k++) {
    const link = chain[k];
    const tag = link.parentLayerId || 'inst';
    const forkedPath = allocateForkPath(projectRoot, link.compPath, tag, reserved);
    extraWrites.add(forkedPath);
    forkedSubComps.push(forkedPath);
    forkedOrigins.set(pathKey(forkedPath), link.compPath);

    const parentLayer = findLayer(parentWorkingDoc, link.parentLayerId!)!.layer;
    const newSourceId = allocateUniqueSourceId(
      parentWorkingDoc,
      `${parentLayer.source || 'comp'}_${tag}`,
    );
    parentWorkingDoc = applyCompositionCommands(parentWorkingDoc, [
      { op: 'source', id: newSourceId, value: { kind: 'composition', path: forkedPath } },
      { op: 'update', id: parentLayer.id, patch: { source: newSourceId } },
    ]);
    if (k === firstForkIdx) {
      preChanges.push({
        path: ownerNode.compPath,
        expected: expected.get(assetKey(ownerNode.compPath))!,
        text: JSON.stringify(parentWorkingDoc, null, 2) + '\n',
      });
    } else {
      preChanges.push({
        path: currentTargetComp,
        expected: null,
        text: JSON.stringify(parentWorkingDoc, null, 2) + '\n',
      });
    }
    currentTargetComp = forkedPath;
    currentTargetDoc = structuredClone(link.snap.document);
    parentWorkingDoc = currentTargetDoc;
  }

  const finalFound = findLayer(currentTargetDoc, located.layer.id)!;
  const finalSource = finalFound.layer.source
    ? (currentTargetDoc.sources[finalFound.layer.source] ?? null)
    : null;
  return {
    entrySnap,
    targetComp: currentTargetComp,
    targetSnap: chain[chain.length - 1].snap,
    targetDoc: currentTargetDoc,
    targetLayer: finalFound.layer,
    targetSource: finalSource,
    preChanges,
    forkedSubComps,
    forkedOrigins,
    isForkedSubComp: true,
    sourceComp: chain[chain.length - 1].compPath,
    targetExpectedHash: null,
    ownerCompToAuthorize: ownerNode.compPath,
  };
}
