import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import type { ProductSourceView } from '../../shared/lineage.ts';
import {
  assetKey,
  computeExportFreshness,
  productBranchKey,
  productFreshness,
  productVersion,
  safeFileUnderDir,
  type ExportCurrentHashes,
} from './products.ts';
export {
  assetKey,
  computeExportFreshness,
  resolveDiskExportHashes,
  type ExportCurrentHashes,
} from './products.ts';
import { REF_CATEGORIES, categoryOf } from '../../shared/refs.ts';
import { err } from '../storage/store.ts';
import type {
  CanvasData,
  CanvasEdge,
  CanvasNode,
  CanvasPatch,
  CanvasReference,
  ExportRecord,
  ProductRecord,
  ProductsData,
  SettingsData,
} from '../storage/types.ts';

export interface LineageStoreLike {
  read(name: 'canvas' | 'refs' | 'products' | 'settings'): { data: unknown };
}

export interface LineageSyncPort {
  spaceOf(dir?: string): { dir: string; store: LineageStoreLike };
  canvasOf(dir: string): {
    dir?: string;
    canvas: {
      nodes: Array<Partial<CanvasNode> & { id: string }>;
      edges: Array<{
        id?: string;
        from: string;
        to: string;
        kind?: string;
        note?: string;
        provenance?: string;
        exportId?: string;
      }>;
    };
  };
  updateCanvas(
    dir: string,
    patch: CanvasPatch,
    opts?: { actor?: string; guard?: boolean },
  ): Promise<{
    canvas: {
      nodes: Array<Partial<CanvasNode> & { id: string }>;
      edges?: Array<{
        id?: string;
        from: string;
        to: string;
        kind?: string;
        note?: string;
        provenance?: string;
        exportId?: string;
      }>;
    };
    created?: string[];
  }>;
  typesAt?: (dir: string) => { types: unknown };
}

function normalizePosixRel(rel: string): string {
  return String(rel || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/)+/, '');
}

export function hasCanvasPath(
  edges: ReadonlyArray<Pick<CanvasEdge, 'from' | 'to'>>,
  fromId: string,
  toId: string,
): boolean {
  if (!fromId || !toId) return false;
  if (fromId === toId) return true;
  const out = new Map<string, string[]>();
  for (const e of edges) {
    if (!e?.from || !e?.to) continue;
    let list = out.get(e.from);
    if (!list) {
      list = [];
      out.set(e.from, list);
    }
    list.push(e.to);
  }
  const seen = new Set<string>([fromId]);
  const q: string[] = [fromId];
  while (q.length) {
    const cur = q.shift()!;
    for (const next of out.get(cur) || []) {
      if (next === toId) return true;
      if (!seen.has(next)) {
        seen.add(next);
        q.push(next);
      }
    }
  }
  return false;
}

export function protectedEdgeReason(
  edge: Pick<CanvasEdge, 'provenance' | 'kind'> | null | undefined,
  actor?: string,
): string | null {
  if (actor !== 'agent' && actor !== 'subagent') return null;
  if (edge?.provenance === 'export' || edge?.provenance === 'generate') {
    return '该连线记录了系统渲染/生成衍生事实，不能由助手解除；如需整理画布，可调整排版或移除过期的成片节点。';
  }
  if (edge?.provenance === 'ref-apply') {
    return '该连线记录了参考模板导入引用事实，不能由助手解除；如未采用该参考，请通过 references 将其状态改为 excluded（保留溯源证据）。';
  }
  return null;
}

export function isProtectedEdge(
  edge: Pick<CanvasEdge, 'provenance' | 'kind'> | null | undefined,
  actor?: string,
): boolean {
  return protectedEdgeReason(edge, actor) !== null;
}

export function buildProductSources(input: {
  nodes: ReadonlyArray<CanvasNode>;
  edges: ReadonlyArray<CanvasEdge>;
  products: ReadonlyArray<ProductRecord>;
  dir?: string;
  resolveSourceHashes?: (compositionPath: string) => ExportCurrentHashes | null | undefined;
}): Record<string, ProductSourceView> {
  const { nodes, edges, products, dir, resolveSourceHashes } = input;
  const views: Record<string, ProductSourceView> = {};
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const byAsset = new Map(nodes.map((n) => [assetKey(n.asset), n]));
  const branches = new Map<string, ReturnType<typeof productVersion>[]>();
  for (const rec of products) {
    const key = productBranchKey(rec);
    const versions = branches.get(key) ?? [];
    versions.push(productVersion(rec));
    branches.set(key, versions);
  }
  for (const node of nodes) {
    const edge =
      edges.find((e) => e.to === node.id && e.kind === 'derive' && e.exportId) ??
      edges.find((e) => e.to === node.id && e.kind === 'derive');
    const rec =
      products.find((p) => p.nodeId === node.id) ??
      (edge?.exportId ? products.find((p) => (p.exportId ?? p.id) === edge.exportId) : undefined) ??
      products.find((p) => assetKey(p.file) === assetKey(node.asset));
    const edgeSource = edge && byId.get(edge.from);
    if (
      !rec &&
      !(
        node.role === 'product' &&
        edge &&
        (edge.provenance === 'export' ||
          edge.provenance === 'generate' ||
          /\.composition\.json$/i.test(edgeSource?.asset || ''))
      )
    )
      continue;

    const source =
      (rec?.sourceNodeId && byId.get(rec.sourceNodeId)) ||
      (rec?.sourceAsset && byAsset.get(assetKey(rec.sourceAsset))) ||
      edgeSource;
    const sourceAsset = source?.asset || rec?.sourceAsset;
    const state = rec ? productFreshness(dir, rec, sourceAsset, resolveSourceHashes) : undefined;
    const sourceExists =
      state?.sourceExists ?? (dir && sourceAsset ? !!safeFileUnderDir(dir, sourceAsset) : !!source);
    const versions = rec && branches.get(productBranchKey(rec));
    views[node.id] = {
      productNodeId: node.id,
      sourceNodeId: source?.id ?? rec?.sourceNodeId,
      sourceAsset,
      sourceLabel:
        source?.label || (sourceAsset && path.posix.basename(normalizePosixRel(sourceAsset))),
      sourceExistsOnCanvas: !!source,
      sourceFileExists: sourceExists,
      exportId: rec?.exportId ?? (rec?.pack === 'composition' ? rec.id : edge?.exportId),
      exportedAt: rec?.createdAt,
      supersedesExportId: rec?.supersedesExportId,
      freshness:
        state?.freshness ??
        computeExportFreshness(undefined, {
          sourceExists,
          productExists: dir ? !!safeFileUnderDir(dir, node.asset) : undefined,
        }),
      ...(rec && {
        productId: rec.id,
        pack: rec.pack,
        kind: rec.kind,
        specKey: rec.specKey,
        specLabel: rec.specLabel,
        productFileHash: rec.productFileHash,
        productModifiedExternally: state?.productModifiedExternally,
        versions,
        versionCount: versions?.length,
      }),
    };
  }
  return views;
}

export interface ExportProductSyncChanges {
  createdProductNodeId?: string;
  createdSourceNodeId?: string;
  createdEdgeIds: string[];
  displacedSupersedeEdge?: CanvasEdge;
}

export async function rollbackExportProductSync(
  port: LineageSyncPort,
  dir: string,
  changes: ExportProductSyncChanges,
) {
  if (
    !changes.createdSourceNodeId &&
    !changes.createdProductNodeId &&
    !changes.createdEdgeIds.length &&
    !changes.displacedSupersedeEdge
  )
    return;
  const { nodes, edges } = port.canvasOf(dir).canvas;
  const ownedEdges = new Set(changes.createdEdgeIds);
  const otherEdges = edges.filter((e) => !e.id || !ownedEdges.has(e.id));
  const remove = nodes
    .filter((n) => n.id === changes.createdProductNodeId || n.id === changes.createdSourceNodeId)
    .filter((n) => !otherEdges.some((e) => e.from === n.id || e.to === n.id))
    .map((n) => n.id);
  const unlink = edges
    .filter((e) => e.id && ownedEdges.has(e.id))
    .map(({ from, to }) => ({ from, to }));
  const displaced = changes.displacedSupersedeEdge;
  const restore =
    displaced &&
    nodes.some((n) => n.id === displaced.from) &&
    nodes.some((n) => n.id === displaced.to) &&
    !otherEdges.some(
      (e) => e.from === displaced.from && (e.to === displaced.to || e.kind === 'supersede'),
    );
  if (remove.length || unlink.length || restore) {
    await port.updateCanvas(
      dir,
      { remove, unlink, ...(restore ? { put: { edges: [displaced] } } : {}) },
      { actor: 'system', guard: false },
    );
  }
}

interface ExportProductSyncInput {
  dir: string;
  exportRecord: ExportRecord | ProductRecord;
  compositionPath: string;
  compositionName?: string;
  actor?: string;
  changes?: ExportProductSyncChanges;
}

export async function syncExportProductToCanvas(
  port: LineageSyncPort,
  input: ExportProductSyncInput,
) {
  const changes = input.changes ?? { createdEdgeIds: [] };
  try {
    return await syncExportProduct(port, input, changes);
  } catch (error) {
    // 发布事务负责补偿已经写入的部分。独立调用则在这里回滚。
    if (!input.changes) await rollbackExportProductSync(port, input.dir, changes);
    throw error;
  }
}

async function syncExportProduct(
  port: LineageSyncPort,
  input: ExportProductSyncInput,
  changes: ExportProductSyncChanges,
) {
  const { dir, exportRecord, compositionPath, compositionName } = input;
  const compKey = assetKey(compositionPath);
  const prodKey = assetKey(exportRecord.file);

  const initialCanvas = port.canvasOf(dir).canvas;
  const existingSource = initialCanvas.nodes.find(
    (n) => typeof n.asset === 'string' && assetKey(n.asset) === compKey,
  );
  const existingProduct = initialCanvas.nodes.find(
    (n) => typeof n.asset === 'string' && assetKey(n.asset) === prodKey,
  );

  const addNodes: NonNullable<CanvasPatch['addNodes']> = [];
  const update: NonNullable<CanvasPatch['update']> = [];
  if (!existingSource) {
    addNodes.push({
      asset: normalizePosixRel(compositionPath),
      label:
        compositionName ||
        path.posix.basename(normalizePosixRel(compositionPath), '.composition.json'),
      role: 'product',
      productKind: 'picture',
    });
  }
  if (!existingProduct) {
    addNodes.push({
      asset: normalizePosixRel(exportRecord.file),
      label: exportRecord.name || path.posix.basename(normalizePosixRel(exportRecord.file)),
      role: 'product',
      productKind: 'picture',
    });
  } else if (existingProduct.role !== 'product' || existingProduct.productKind !== 'picture') {
    update.push({
      id: existingProduct.id,
      role: 'product',
      productKind: 'picture',
    });
  }
  if (addNodes.length) {
    // makeNode 分配 ID。用本次同步独有的暂存标签识别已提交但未返回 ID 的节点，
    // 连线时一并恢复显示名，避免按资产路径误认其他调用创建的节点。
    const tag = crypto.randomUUID();
    const stagedNodes = addNodes.map((n) => ({ ...n, label: n.label + ' · ' + tag }));
    let created: string[] | undefined;
    try {
      const result = await port.updateCanvas(
        dir,
        { addNodes: stagedNodes },
        { actor: 'system', guard: false },
      );
      created = result.created;
    } finally {
      const nodes = created?.length === stagedNodes.length ? [] : port.canvasOf(dir).canvas.nodes;
      stagedNodes.forEach((spec, i) => {
        const id =
          created?.[i] ?? nodes.find((n) => n.label === spec.label && n.asset === spec.asset)?.id;
        if (!id) return;
        if (!existingSource && i === 0) changes.createdSourceNodeId = id;
        else changes.createdProductNodeId = id;
        update.push({ id, label: addNodes[i].label });
      });
    }
  }

  const canvasAfterNodes = port.canvasOf(dir).canvas;
  const sourceNodeId = existingSource?.id ?? changes.createdSourceNodeId;
  const productNodeId = existingProduct?.id ?? changes.createdProductNodeId;
  if (!sourceNodeId || !productNodeId) {
    throw err(500, '导出产物画布节点登记失败');
  }

  const { products } = port.spaceOf(dir).store.read('products').data as ProductsData;
  const index = products.findIndex(
    (p) => p.id === exportRecord.id || p.exportId === exportRecord.id,
  );
  const current = products[index];
  const specKey =
    current?.specKey ??
    (typeof exportRecord.specKey === 'string'
      ? exportRecord.specKey
      : exportRecord.width && exportRecord.height && exportRecord.fps
        ? `${exportRecord.width}x${exportRecord.height}@${exportRecord.fps}fps`
        : undefined);
  const exportId =
    current?.exportId ??
    (typeof exportRecord.exportId === 'string' ? exportRecord.exportId : exportRecord.id);
  let prevExport: ProductRecord | undefined;
  let prevProductNodeId: string | undefined;
  for (const row of products.slice(index + 1)) {
    if (
      row.pack !== 'composition' ||
      row.registerOnCanvas === false ||
      row.specKey !== specKey ||
      assetKey(row.sourceAsset || '') !== compKey
    )
      continue;
    const byDerive = canvasAfterNodes.edges.find(
      (e) =>
        e.kind === 'derive' && e.from === sourceNodeId && e.exportId === (row.exportId ?? row.id),
    );
    const candidate =
      canvasAfterNodes.nodes.find((n) => n.id === row.nodeId || n.id === byDerive?.to) ??
      canvasAfterNodes.nodes.find((n) => assetKey(n.asset || '') === assetKey(row.file));
    if (candidate && candidate.id !== productNodeId) {
      prevExport = row;
      prevProductNodeId = candidate.id;
      break;
    }
  }

  const edges = canvasAfterNodes.edges as CanvasEdge[];
  const links: NonNullable<CanvasPatch['link']> = [];
  if (sourceNodeId !== productNodeId && !hasCanvasPath(edges, productNodeId, sourceNodeId)) {
    links.push({
      from: sourceNodeId,
      to: productNodeId,
      kind: 'derive',
      provenance: 'export',
      exportId,
    });
  }
  if (
    prevProductNodeId &&
    prevProductNodeId !== productNodeId &&
    !hasCanvasPath(edges, productNodeId, prevProductNodeId)
  ) {
    links.push({
      from: prevProductNodeId,
      to: productNodeId,
      kind: 'supersede',
      provenance: 'export',
      exportId,
      replace: true,
    });
  }
  let finalEdges = canvasAfterNodes.edges;
  if (links.length || update.length) {
    const previousIds = new Set(edges.map((edge) => edge.id));
    const displaced = edges.find(
      (e) => e.kind === 'supersede' && e.from === prevProductNodeId && e.to !== productNodeId,
    );
    try {
      await port.updateCanvas(dir, { link: links, update }, { actor: 'system', guard: false });
    } finally {
      finalEdges = port.canvasOf(dir).canvas.edges;
      for (const edge of finalEdges) {
        if (
          edge.id &&
          !previousIds.has(edge.id) &&
          edge.exportId === exportId &&
          links.some((link) => link.from === edge.from && link.to === edge.to)
        ) {
          changes.createdEdgeIds.push(edge.id);
        }
      }
      if (displaced && !finalEdges.some((e) => e.id === displaced.id)) {
        changes.displacedSupersedeEdge = displaced;
      }
    }
  }

  const deriveEdgeId = finalEdges.find(
    (e) => e.from === sourceNodeId && e.to === productNodeId && e.kind === 'derive',
  )?.id;
  const supersedeEdgeId = prevProductNodeId
    ? finalEdges.find(
        (e) => e.from === prevProductNodeId && e.to === productNodeId && e.kind === 'supersede',
      )?.id
    : undefined;

  const supersedesExportId = prevExport?.exportId ?? prevExport?.id;
  return {
    ...changes,
    sourceNodeId,
    productNodeId,
    ...(supersedesExportId ? { supersedesExportId } : {}),
    ...(prevProductNodeId ? { prevProductNodeId } : {}),
    ...(deriveEdgeId ? { deriveEdgeId } : {}),
    ...(supersedeEdgeId ? { supersedeEdgeId } : {}),
  };
}

export async function syncReferenceLinkToCanvas(
  port: LineageSyncPort,
  input: {
    dir: string;
    refAsset: string;
    refLabel?: string;
    target?: string;
    purpose?: string;
    addNode?: boolean;
    actor?: string;
  },
): Promise<{
  refNodeId: string | null;
  targetNodeId: string | null;
  linked: boolean;
  pending: boolean;
  edgeId?: string;
}> {
  if (input.addNode === false) {
    return { refNodeId: null, targetNodeId: null, linked: false, pending: false };
  }
  const { dir, refAsset, refLabel } = input;
  const space = port.spaceOf(dir);
  const realDir = space.dir || dir;
  const initialCanvas = port.canvasOf(realDir).canvas;
  const settings = (space.store.read('settings').data || {}) as SettingsData;

  const addNodes: NonNullable<CanvasPatch['addNodes']> = [];
  const refKey = assetKey(refAsset);
  const existingRefNode = initialCanvas.nodes.find(
    (n) => typeof n.asset === 'string' && assetKey(n.asset) === refKey,
  );
  if (!existingRefNode) {
    addNodes.push({
      asset: normalizePosixRel(refAsset),
      ...(refLabel ? { label: refLabel } : {}),
      role: 'reference',
    });
  }

  let resolvedTargetId: string | null = null;
  let targetAssetToCreate: string | null = null;
  if (input.target && input.target.trim()) {
    const rawTarget = input.target.trim();
    const tKey = assetKey(rawTarget);
    const hit = initialCanvas.nodes.find(
      (n) => n.id === rawTarget || (typeof n.asset === 'string' && assetKey(n.asset) === tKey),
    );
    if (hit) {
      resolvedTargetId = hit.id;
    } else if (/\.composition\.json$/i.test(rawTarget) && safeFileUnderDir(realDir, rawTarget)) {
      targetAssetToCreate = normalizePosixRel(rawTarget);
      if (assetKey(targetAssetToCreate) !== refKey) {
        addNodes.push({
          asset: targetAssetToCreate,
          label: path.posix.basename(targetAssetToCreate, '.composition.json'),
          role: 'product',
          productKind: 'picture',
        });
      }
    } else {
      throw err(404, `找不到目标合成节点：${rawTarget}`);
    }
  } else if (settings.rootComposition?.path) {
    const rootRel = normalizePosixRel(settings.rootComposition.path);
    const rKey = assetKey(rootRel);
    const hit = initialCanvas.nodes.find(
      (n) => typeof n.asset === 'string' && assetKey(n.asset) === rKey,
    );
    if (hit) {
      resolvedTargetId = hit.id;
    } else if (safeFileUnderDir(realDir, rootRel)) {
      targetAssetToCreate = rootRel;
      if (assetKey(targetAssetToCreate) !== refKey) {
        addNodes.push({
          asset: targetAssetToCreate,
          label: path.posix.basename(targetAssetToCreate, '.composition.json'),
          role: 'product',
          productKind: 'picture',
        });
      }
    }
  }

  if (addNodes.length) {
    await port.updateCanvas(realDir, { addNodes }, { actor: 'system', guard: false });
  }

  const canvasAfterNodes = port.canvasOf(realDir).canvas;
  const refNode = canvasAfterNodes.nodes.find(
    (n) => typeof n.asset === 'string' && assetKey(n.asset) === refKey,
  );
  if (!refNode) {
    return { refNodeId: null, targetNodeId: resolvedTargetId, linked: false, pending: false };
  }
  const refNodeId = refNode.id;

  if (!resolvedTargetId && targetAssetToCreate) {
    const tKey = assetKey(targetAssetToCreate);
    resolvedTargetId =
      canvasAfterNodes.nodes.find((n) => typeof n.asset === 'string' && assetKey(n.asset) === tKey)
        ?.id ?? null;
  }

  const purpose = input.purpose ? String(input.purpose).trim().slice(0, 160) : '';
  const refsRaw = space.store.read('refs').data as { refs?: CanvasReference[] };
  const existingRefEntry = (Array.isArray(refsRaw?.refs) ? refsRaw.refs : []).find(
    (r) => r.node === refNodeId,
  );
  const types = port.typesAt ? port.typesAt(realDir).types : undefined;
  const catIds = new Set(REF_CATEGORIES);
  const autoCat = categoryOf(types, refAsset);
  const category = existingRefEntry?.category || (catIds.has(autoCat) ? autoCat : 'other');

  const canLink =
    Boolean(resolvedTargetId) &&
    resolvedTargetId !== refNodeId &&
    !hasCanvasPath(canvasAfterNodes.edges as CanvasEdge[], resolvedTargetId!, refNodeId);

  const patch: CanvasPatch = {};
  if (refNode.role !== 'product') {
    patch.references = [
      {
        node: refNodeId,
        status: existingRefEntry?.status || 'candidate',
        category,
        ...(purpose ? { purpose } : {}),
        provenance: 'ref-apply',
      },
    ];
  }
  if (canLink && resolvedTargetId) {
    patch.link = [
      {
        from: refNodeId,
        to: resolvedTargetId,
        kind: 'reference',
        provenance: 'ref-apply',
        ...(purpose ? { note: purpose } : {}),
      },
    ];
  }
  if (patch.references || patch.link) {
    await port.updateCanvas(realDir, patch, { actor: 'system', guard: false });
  }

  const finalCanvas = port.canvasOf(realDir).canvas;
  const edgeId =
    canLink && resolvedTargetId
      ? finalCanvas.edges.find(
          (e) => e.from === refNodeId && e.to === resolvedTargetId && e.kind === 'reference',
        )?.id
      : undefined;

  return {
    refNodeId,
    targetNodeId: resolvedTargetId,
    linked: Boolean(edgeId),
    pending: !resolvedTargetId,
    ...(edgeId ? { edgeId } : {}),
  };
}

export async function syncPendingRefsToRootComposition(
  port: LineageSyncPort,
  input: { dir: string; rootNodeId: string; actor?: string },
): Promise<{ linkedNodeIds: string[]; edgeIds: string[] }> {
  const { dir, rootNodeId } = input;
  if (!rootNodeId) return { linkedNodeIds: [], edgeIds: [] };
  const space = port.spaceOf(dir);
  const realDir = space.dir || dir;
  const canvas = port.canvasOf(realDir).canvas;
  const refsRaw = space.store.read('refs').data as { refs?: CanvasReference[] };
  const refs = Array.isArray(refsRaw?.refs) ? refsRaw.refs : [];
  const nodeById = new Map(canvas.nodes.map((n) => [n.id, n]));
  const edges = canvas.edges as CanvasEdge[];

  const pendingRefs = refs.filter((r) => {
    if (!r || r.provenance !== 'ref-apply' || r.status === 'excluded') return false;
    const n = nodeById.get(r.node);
    if (!n || n.id === rootNodeId || n.role === 'product') return false;
    if (edges.some((e) => e.kind === 'reference' && e.from === r.node)) return false;
    if (hasCanvasPath(edges, rootNodeId, r.node)) return false;
    return true;
  });

  if (!pendingRefs.length) return { linkedNodeIds: [], edgeIds: [] };

  const links: NonNullable<CanvasPatch['link']> = pendingRefs.map((r) => ({
    from: r.node,
    to: rootNodeId,
    kind: 'reference',
    provenance: 'ref-apply',
    ...(r.purpose ? { note: r.purpose } : {}),
  }));
  await port.updateCanvas(realDir, { link: links }, { actor: 'system', guard: false });

  const after = port.canvasOf(realDir).canvas;
  const linkedNodeIds = pendingRefs.map((r) => r.node);
  const edgeIds = pendingRefs
    .map(
      (r) =>
        after.edges.find((e) => e.from === r.node && e.to === rootNodeId && e.kind === 'reference')
          ?.id,
    )
    .filter((id): id is string => typeof id === 'string' && Boolean(id));

  return { linkedNodeIds, edgeIds };
}
