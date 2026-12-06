import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import type { ProductFreshness } from '../../shared/lineage.ts';
import { safePath } from '../../assets/validation.ts';
import { openVerifiedFile } from '../storage/fsops.ts';
import { err, type ProjectStore } from '../storage/store.ts';
import type { ProductPack, ProductRecord, ProductsData } from '../storage/types.ts';

export interface ExportCurrentHashes {
  docHash?: string | null;
  codeHash?: string | null;
  sourceExists?: boolean;
  productExists?: boolean;
  productModifiedExternally?: boolean;
}

export function assetKey(rel: string): string {
  const norm = String(rel || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/)+/, '');
  return process.platform === 'win32' ? norm.toLowerCase() : norm;
}

export function safeFileUnderDir(dir: string, rel: string): string | null {
  const clean = rel.replace(/\\/g, '/');
  if (
    !clean ||
    /[:\x00-\x1f]/.test(clean) ||
    clean.startsWith('/') ||
    clean.split('/').includes('..') ||
    assetKey(clean).split('/')[0] === '.vw'
  )
    return null;
  const file = path.resolve(dir, clean);
  try {
    return safePath(file) ? file : null;
  } catch {
    return null;
  }
}

function withFile<T>(file: string, read: (fd: number, stat: fs.Stats) => T): T {
  const { fd } = openVerifiedFile(file, fs.lstatSync(file, { bigint: true }));
  try {
    if (!safePath(file)) throw err(404, '文件已不存在');
    return read(fd, fs.fstatSync(fd));
  } finally {
    fs.closeSync(fd);
  }
}

function digest(fd: number) {
  const hash = crypto.createHash('sha256');
  const buffer = Buffer.allocUnsafe(256 * 1024);
  let length: number;
  while ((length = fs.readSync(fd, buffer, 0, buffer.length, null)) > 0)
    hash.update(buffer.subarray(0, length));
  return hash.digest('hex');
}

const hashCache = new Map<string, { stamp: string; hash: string }>();
function currentHash(file: string, fd: number, stat: fs.Stats) {
  const stampOf = (s: fs.Stats) => [s.dev, s.ino, s.size, s.mtimeMs, s.ctimeMs].join('/');
  const stamp = stampOf(stat);
  const hit = hashCache.get(file);
  if (hit?.stamp === stamp) return hit.hash;
  const hash = digest(fd);
  if (stampOf(fs.fstatSync(fd)) !== stamp) throw err(409, '文件在读取期间发生变化');
  hashCache.delete(file);
  if (hashCache.size >= 512) hashCache.delete(hashCache.keys().next().value!);
  hashCache.set(file, { stamp, hash });
  return hash;
}

function sha256File(file: string) {
  try {
    return withFile(file, (fd, stat) => currentHash(file, fd, stat));
  } catch {
    return null;
  }
}

type IntegrityRecord = Pick<
  ProductRecord,
  'file' | 'productFileHash' | 'productMtimeMs' | 'productFileSize'
>;

export function checkProductExternalModification(dir: string, rec: IntegrityRecord) {
  const file = safeFileUnderDir(dir, rec.file);
  if (!file) return { exists: false, modifiedExternally: false, actualHash: null };
  try {
    return withFile(file, (fd, stat) => {
      const actualHash =
        stat.mtimeMs === rec.productMtimeMs && stat.size === rec.productFileSize
          ? rec.productFileHash
          : currentHash(file, fd, stat);
      return { exists: true, modifiedExternally: actualHash !== rec.productFileHash, actualHash };
    });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') {
      return { exists: false, modifiedExternally: false, actualHash: null };
    }
    throw error;
  }
}

export function computeExportFreshness(
  exportRec: Pick<ProductRecord, 'sourceDocHash' | 'sourceCodeHash'> | null | undefined,
  currentHashes: ExportCurrentHashes | null | undefined,
): ProductFreshness {
  if (currentHashes?.productExists === false) {
    return { status: 'product_missing', label: '产物缺失', docChanged: false, codeChanged: false };
  }
  if (currentHashes?.productModifiedExternally) {
    return {
      status: 'product_modified_externally',
      label: '产物已被外部修改',
      productModifiedExternally: true,
      docChanged: false,
      codeChanged: false,
    };
  }
  if (currentHashes?.sourceExists === false) {
    return { status: 'source_missing', label: '源缺失', docChanged: false, codeChanged: false };
  }
  if (!exportRec || (!exportRec.sourceDocHash && !exportRec.sourceCodeHash)) {
    return { status: 'unrecorded', label: '版本未记录', docChanged: false, codeChanged: false };
  }
  if (
    !currentHashes ||
    (currentHashes.docHash === undefined && currentHashes.codeHash === undefined)
  ) {
    return { status: 'unrecorded', label: '版本未记录', docChanged: false, codeChanged: false };
  }
  const docChanged = Boolean(
    exportRec.sourceDocHash &&
      currentHashes.docHash != null &&
      exportRec.sourceDocHash !== currentHashes.docHash,
  );
  const codeChanged = Boolean(
    exportRec.sourceCodeHash &&
      currentHashes.codeHash != null &&
      exportRec.sourceCodeHash !== currentHashes.codeHash,
  );
  if (docChanged || codeChanged) {
    return { status: 'stale', label: '源已修改', docChanged, codeChanged };
  }
  if (
    (exportRec.sourceDocHash && currentHashes.docHash == null) ||
    (exportRec.sourceCodeHash && currentHashes.codeHash == null)
  ) {
    return { status: 'unrecorded', label: '版本未记录', docChanged: false, codeChanged: false };
  }
  return { status: 'fresh', label: '与源一致', docChanged: false, codeChanged: false };
}

export function resolveDiskExportHashes(
  dir: string,
  compositionPath: string,
  exportRec?: Pick<ProductRecord, 'sourceFileHashes' | 'sourceCodeHash' | 'file'> | null,
): ExportCurrentHashes {
  const productExists = exportRec?.file
    ? safeFileUnderDir(dir, exportRec.file) !== null
    : undefined;
  const compAbs = safeFileUnderDir(dir, compositionPath);
  if (!compAbs) {
    return { sourceExists: false, ...(productExists !== undefined ? { productExists } : {}) };
  }
  const docHash = sha256File(compAbs);
  let codeHash: string | null | undefined;
  const fileHashes = exportRec?.sourceFileHashes;
  if (fileHashes && typeof fileHashes === 'object' && Object.keys(fileHashes).length > 0) {
    let mismatch = false;
    for (const [rel, expected] of Object.entries(fileHashes)) {
      const abs = safeFileUnderDir(dir, rel);
      const actual = abs ? sha256File(abs) : null;
      if (!actual || actual !== expected) {
        mismatch = true;
        break;
      }
    }
    if (mismatch) codeHash = '__disk_mismatch__';
    else if (exportRec?.sourceCodeHash) codeHash = exportRec.sourceCodeHash;
  }
  return {
    sourceExists: true,
    ...(productExists !== undefined ? { productExists } : {}),
    docHash,
    ...(codeHash !== undefined ? { codeHash } : {}),
  };
}

export function productSourceKey(rec: ProductRecord) {
  if (rec.sourceAsset) return 'asset:' + assetKey(rec.sourceAsset);
  if (rec.sourceNodeId) return 'node:' + rec.sourceNodeId;
  return rec.jobId ? 'job:' + rec.jobId : 'product:' + rec.id;
}

export function productBranchKey(rec: ProductRecord) {
  return JSON.stringify([productSourceKey(rec), rec.pack, rec.specKey]);
}

export function productVersion(rec: ProductRecord) {
  const { id: productId, file, nodeId, createdAt, specKey, specLabel, supersedesProductId } = rec;
  return { productId, file, nodeId, createdAt, specKey, specLabel, supersedesProductId };
}

type ProductInput = Omit<ProductRecord, 'id' | 'createdAt' | 'productFileHash'> &
  Partial<Pick<ProductRecord, 'id' | 'createdAt' | 'productFileHash'>>;
type ProductStore = Pick<ProjectStore, 'update'>;
type ProductSpace = { dir: string; store: Pick<ProjectStore, 'read'> };
const LIMIT = 200;

// Keep the next candidates in ledger order, under the same products lock.
// This also works across host processes and stores reopened during an export.
function evictedProducts(data: ProductsData): ProductRecord[] {
  return Array.isArray(data.recentEvictions) ? data.recentEvictions : [];
}

export function recordProduct(store: ProductStore, dir: string, input: ProductInput) {
  const file = safeFileUnderDir(dir, input.file);
  if (!file) throw err(400, '产物必须是工作区内的普通文件');
  const snapshot = withFile(file, (fd, stat) => ({
    productFileHash: currentHash(file, fd, stat),
    productFileSize: stat.size,
    productMtimeMs: stat.mtimeMs,
  }));
  if (input.productFileHash !== undefined && input.productFileHash !== snapshot.productFileHash)
    throw err(409, '产物与发布时的摘要不符');
  const rec: ProductRecord = {
    ...input,
    ...snapshot,
    id: input.id ?? crypto.randomUUID(),
    createdAt: input.createdAt ?? Date.now(),
  };
  return store.update(
    'products',
    (data) => {
      const existing = data.products.find((p) => p.id === rec.id);
      if (existing) {
        if (
          existing.pack !== rec.pack ||
          existing.specKey !== rec.specKey ||
          existing.file !== rec.file ||
          existing.productFileHash !== rec.productFileHash
        )
          throw err(409, '产物编号已被其他版本占用');
        return { record: existing, displaced: [] as ProductRecord[] };
      }
      const previous = data.products.find((p) => productBranchKey(p) === productBranchKey(rec));
      if (rec.supersedesProductId && rec.supersedesProductId !== previous?.id)
        throw err(409, '被替代产物不属于当前规格的最新版本');
      if (previous) rec.supersedesProductId = previous.id;
      data.products.unshift(rec);
      const displaced = data.products.splice(LIMIT);
      if (displaced.length)
        data.recentEvictions = displaced
          .concat(evictedProducts(data).filter((p) => p.id !== rec.id))
          .slice(0, LIMIT);
      return { record: rec, displaced };
    },
    { actor: 'system', op: 'product.record' },
  ).result;
}

export function removeProductRecord(
  store: ProductStore,
  id: string,
  displaced: ProductRecord[] = [],
) {
  store.update(
    'products',
    (data) => {
      const tail = evictedProducts(data);
      const ordered = data.products.concat(tail);
      const index = ordered.findIndex((p) => p.id === id);
      if (index < 0) return;
      const [removed] = ordered.splice(index, 1);
      for (const rec of ordered) {
        if (rec.supersedesProductId === id) rec.supersedesProductId = removed.supersedesProductId;
      }
      // Older ledgers may only have the caller's displacement receipt.
      if (!tail.length && ordered.length < LIMIT)
        ordered.push(...displaced.filter((p) => !ordered.some((row) => row.id === p.id)));
      data.products = ordered.splice(0, LIMIT);
      if (ordered.length) data.recentEvictions = ordered;
      else delete data.recentEvictions;
    },
    { actor: 'system', op: 'product.rollback' },
  );
}

export function productFreshness(
  dir: string | undefined,
  rec: ProductRecord,
  sourceAsset = rec.sourceAsset,
  resolveSourceHashes?: (asset: string) => ExportCurrentHashes | null | undefined,
) {
  const disk = dir && sourceAsset ? resolveDiskExportHashes(dir, sourceAsset, rec) : undefined;
  let resolved: ExportCurrentHashes | null | undefined;
  if (rec.pack === 'composition' && sourceAsset && resolveSourceHashes) {
    try {
      resolved = resolveSourceHashes(sourceAsset);
    } catch {
      // The composition compiler can be unavailable while the source is being edited.
    }
  }
  const integrity = dir && checkProductExternalModification(dir, rec);
  const sourceExists = resolved?.sourceExists ?? disk?.sourceExists;
  const freshness = computeExportFreshness(rec, {
    sourceExists,
    docHash: resolved?.docHash !== undefined ? resolved.docHash : disk?.docHash,
    codeHash: resolved?.codeHash !== undefined ? resolved.codeHash : disk?.codeHash,
    productExists: integrity ? integrity.exists : undefined,
    productModifiedExternally: integrity ? integrity.modifiedExternally : undefined,
  });
  return {
    freshness,
    sourceExists,
    productModifiedExternally: !!integrity && integrity.modifiedExternally,
  };
}

type Filter = { sourceNodeId?: string; pack?: string };
type TreeVersion = ReturnType<typeof productVersion> & {
  freshness: ProductFreshness;
  productModifiedExternally: boolean;
};
interface SpecBranch {
  pack: ProductPack;
  specKey: string;
  specLabel?: string;
  versions: TreeVersion[];
}
interface SourceTree {
  sourceAsset?: string;
  sourceNodeId?: string;
  specs: SpecBranch[];
}

export function listProducts(space: ProductSpace, filter: Filter = {}) {
  const rows = space.store.read('products').data.products;
  const nodes = space.store.read('canvas').data.nodes;
  const nodeByAsset = new Map(nodes.map((node) => [assetKey(node.asset), node]));
  const byNode = new Map(nodes.map((node) => [node.id, node.asset]));
  const tree = new Map<string, SourceTree>();
  const products = rows.filter(
    (p) =>
      (!filter.pack || p.pack === filter.pack) &&
      (!filter.sourceNodeId ||
        (p.sourceNodeId ?? nodeByAsset.get(assetKey(p.sourceAsset || ''))?.id) ===
          filter.sourceNodeId),
  );
  for (const rec of products) {
    const key = productSourceKey(rec);
    const sourceNodeId = rec.sourceNodeId ?? nodeByAsset.get(assetKey(rec.sourceAsset || ''))?.id;
    const sourceAsset = (sourceNodeId && byNode.get(sourceNodeId)) || rec.sourceAsset;
    const source = tree.get(key) ?? { sourceAsset, sourceNodeId, specs: [] as SpecBranch[] };
    tree.set(key, source);
    let spec = source.specs.find((s) => s.pack === rec.pack && s.specKey === rec.specKey);
    if (!spec) {
      spec = { pack: rec.pack, specKey: rec.specKey, specLabel: rec.specLabel, versions: [] };
      source.specs.push(spec);
    }
    const { freshness, productModifiedExternally } = productFreshness(space.dir, rec, sourceAsset);
    spec.versions.push({ ...productVersion(rec), freshness, productModifiedExternally });
  }
  return { dir: space.dir, products, tree: [...tree.values()] };
}

export function buildProductVersionTree(space: ProductSpace, filter?: Filter) {
  return listProducts(space, filter).tree;
}

interface Consumer {
  file: string;
  nodeId?: string;
  edgeId?: string;
  sourceKey?: string;
}

export function checkProductReplacementImpact(
  space: ProductSpace,
  query: { sourceNodeId?: string; productId?: string },
) {
  if (!query.productId && !query.sourceNodeId) throw err(400, '需要 productId 或 sourceNodeId');
  const rows = space.store.read('products').data.products;
  const { nodes, edges } = space.store.read('canvas').data;
  const product = query.productId ? rows.find((p) => p.id === query.productId) : undefined;
  if (query.productId && !product) throw err(404, '没有此产物');

  const nodeById = new Map(nodes.map((n) => [n.id, n]));
  const sourceNodeId =
    query.sourceNodeId ??
    product?.sourceNodeId ??
    nodes.find((n) => product?.sourceAsset && assetKey(n.asset) === assetKey(product.sourceAsset))
      ?.id;
  const sourceNode = sourceNodeId ? nodeById.get(sourceNodeId) : undefined;
  const sameSource = (p: ProductRecord) =>
    (!!sourceNodeId && p.sourceNodeId === sourceNodeId) ||
    (!!sourceNode && assetKey(sourceNode.asset) === assetKey(p.sourceAsset || ''));
  if (product && query.sourceNodeId && !sameSource(product)) throw err(400, '源节点与产物不匹配');
  const records = product ? [product] : rows.filter(sameSource);
  if (!records.length && !sourceNode) throw err(404, '没有此源节点');

  const files = new Set(records.map((p) => assetKey(p.file)));
  const productNodes = new Set(records.flatMap((p) => (p.nodeId ? [p.nodeId] : [])));
  const sourceFiles = new Set(
    records.flatMap((p) => (p.sourceAsset ? [assetKey(p.sourceAsset)] : [])),
  );
  if (sourceNode) sourceFiles.add(assetKey(sourceNode.asset));
  const sourceNodes = new Set(sourceNodeId ? [sourceNodeId] : []);
  for (const node of nodes) {
    const key = assetKey(node.asset);
    if (files.has(key)) productNodes.add(node.id);
    if (productNodes.has(node.id)) files.add(key);
    if (sourceFiles.has(key)) sourceNodes.add(node.id);
  }
  const outputNodes = new Set(rows.filter(sameSource).flatMap((p) => (p.nodeId ? [p.nodeId] : [])));
  const outputFiles = new Set(rows.filter(sameSource).map((p) => assetKey(p.file)));
  const fixedConsumers: Consumer[] = [];
  const followSourceConsumers: Consumer[] = [];
  const warnings: string[] = [];
  for (const edge of edges) {
    const target = nodeById.get(edge.to);
    if (!target || edge.kind === 'supersede') continue;
    const consumer = { nodeId: target.id, file: target.asset, edgeId: edge.id };
    if (productNodes.has(edge.from)) fixedConsumers.push(consumer);
    else if (sourceNodes.has(edge.from)) {
      // A publication edge identifies a version, not a downstream user of that version.
      if (
        edge.kind === 'derive' &&
        (outputNodes.has(target.id) || outputFiles.has(assetKey(target.asset)))
      )
        continue;
      followSourceConsumers.push(consumer);
    }
  }

  const nodeByFile = new Map(nodes.map((n) => [assetKey(n.asset), n.id]));
  const folders = [''];
  while (folders.length) {
    const folder = folders.pop()!;
    const abs = path.join(space.dir, folder);
    try {
      if (!safePath(abs, true)) continue;
      for (const entry of fs.readdirSync(abs, { withFileTypes: true })) {
        if (entry.name.startsWith('.') || ['node_modules', '__pycache__'].includes(entry.name))
          continue;
        const file = path.posix.join(folder, entry.name);
        if (entry.isDirectory() && !entry.isSymbolicLink()) folders.push(file);
        if (!entry.isFile() || !/\.composition\.json$/i.test(file)) continue;
        try {
          const docPath = safeFileUnderDir(space.dir, file);
          if (!docPath) throw err(403, '无法安全打开文件');
          const doc = withFile(docPath, (fd) => JSON.parse(fs.readFileSync(fd, 'utf8')));
          if (!doc?.sources || typeof doc.sources !== 'object' || Array.isArray(doc.sources))
            throw err(400, '合成 sources 无效');
          for (const [sourceKey, binding] of Object.entries(doc.sources)) {
            const source = binding as { path?: string; nodeId?: string } | null;
            if (!source) continue;
            const key = assetKey(source.path || '');
            const consumer = { file, nodeId: nodeByFile.get(assetKey(file)), sourceKey };
            if (files.has(key) || (source.nodeId && productNodes.has(source.nodeId)))
              fixedConsumers.push(consumer);
            else if (sourceFiles.has(key) || (source.nodeId && sourceNodes.has(source.nodeId)))
              followSourceConsumers.push(consumer);
          }
        } catch {
          warnings.push(`无法检查合成引用：${file}`);
        }
      }
    } catch {
      warnings.push(`无法扫描目录：${folder || '.'}`);
    }
  }
  let hasExternalModification = false;
  for (const rec of records) {
    const integrity = checkProductExternalModification(space.dir, rec);
    if (!integrity.exists) warnings.push(`产物缺失：${rec.file}`);
    if (integrity.modifiedExternally) {
      hasExternalModification = true;
      warnings.push(`产物已被外部修改：${rec.file}`);
    }
  }
  if (fixedConsumers.length) warnings.push('替换前请核对固定引用的时长和裁切范围');
  return {
    dir: space.dir,
    sourceNodeId,
    productId: query.productId,
    fixedConsumers,
    followSourceConsumers,
    hasExternalModification,
    warnings,
  };
}
