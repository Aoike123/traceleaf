// 上下游血缘关系：从画布连线算出给人 / agent 看的上下游与替代链末端。
// 纯函数，Host（vw_query / /vw-api/lineage）和客户端共用同一份，不读盘。
//
// 规则（和 ./trace.ts 的方向一致）：
// - 连线方向：from = 上游（来源 / 旧版），to = 下游（使用者 / 新版）。
// - 上游 / 下游只沿「派生 / 引用 / 依赖」走；「替代」是版本链，单独算 latest（替代链末端）。
// - 最多走 LINEAGE_DEPTH 层；同一节点只记最先走到的那条路（深度最小）。

export const EDGE_KINDS = ['supersede', 'derive', 'reference', 'depend'] as const;

type LineageEdge = { from: string; to: string; kind: string };
type LineageHop = { node: string; via: string; depth: number };
type LineageInput = {
  canvas?: { edges?: LineageEdge[]; [key: string]: unknown };
};

export type EdgeProvenance = 'export' | 'generate' | 'ref-apply' | 'manual';

export type ExportFreshnessStatus =
  | 'fresh'
  | 'stale'
  | 'source_missing'
  | 'product_missing'
  | 'product_modified_externally'
  | 'unrecorded';

export interface ExportFreshness {
  status: ExportFreshnessStatus;
  label: '与源一致' | '源已修改' | '源缺失' | '产物缺失' | '产物已被外部修改' | '版本未记录';
  productModifiedExternally?: boolean;
  docChanged: boolean;
  codeChanged: boolean;
}

export type ProductFreshnessStatus = ExportFreshnessStatus;
export type ProductFreshness = ExportFreshness;

export interface ProductSourceView {
  productId?: string;
  pack?: 'composition' | 'generation' | 'voice' | 'custom';
  kind?: string;
  specKey?: string;
  specLabel?: string;
  productFileHash?: string;
  productModifiedExternally?: boolean;
  versionCount?: number;
  versions?: Array<{
    productId: string;
    file: string;
    nodeId?: string;
    createdAt: number;
    specKey: string;
    specLabel?: string;
    supersedesProductId?: string;
  }>;
  productNodeId: string;
  sourceNodeId?: string;
  sourceAsset?: string;
  sourceLabel?: string;
  sourceExistsOnCanvas: boolean;
  sourceFileExists: boolean;
  exportId?: string;
  exportedAt?: number;
  supersedesExportId?: string;
  freshness: ExportFreshness;
}

export const LINEAGE_DEPTH = 4;
export const LINEAGE_KINDS = ['derive', 'reference', 'depend'];
export const LINEAGE_VIA_LABEL = { derive: '派生', reference: '引用', depend: '依赖' };

/** 替代链末端：沿 supersede 往前走到没有后继（防环，最多 32 步）。 */
function latestOf(edges: LineageEdge[], id: string) {
  let cur = id;
  const seen = new Set([cur]);
  for (let i = 0; i < 32; i++) {
    const next = edges.find((e) => e.kind === 'supersede' && e.from === cur);
    if (!next || seen.has(next.to)) break;
    cur = next.to;
    seen.add(cur);
  }
  return cur;
}

export function lineageOf({ canvas }: LineageInput = {}, nodeId: string) {
  const id = String(nodeId || '').trim();
  const allEdges = (canvas?.edges || []).filter((e) => e && e.from && e.to);
  const edges = allEdges.filter((e) => LINEAGE_KINDS.includes(e.kind));
  const walk = (dir: 'up' | 'down'): LineageHop[] => {
    if (!id) return [];
    const out: LineageHop[] = [];
    const seen = new Set<string>([id]);
    let frontier: string[] = [id];
    for (let depth = 1; depth <= LINEAGE_DEPTH && frontier.length; depth++) {
      const next: string[] = [];
      for (const cur of frontier) {
        for (const e of edges) {
          if ((dir === 'up' ? e.to : e.from) !== cur) continue;
          const other = dir === 'up' ? e.from : e.to;
          if (!other || seen.has(other)) continue;
          seen.add(other);
          out.push({ node: other, via: e.kind, depth });
          next.push(other);
        }
      }
      frontier = next;
    }
    return out;
  };
  return {
    upstream: walk('up'),
    downstream: walk('down'),
    latest: latestOf(allEdges, id),
  };
}
