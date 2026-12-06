import type { CanvasData } from '../project/storage/types.ts';

export function extractEditedCanvasNodeIds(
  patch: {
    update?: Array<{ id?: string; [key: string]: unknown }>;
    put?: { nodes?: Array<{ id?: string; [key: string]: unknown }> };
  },
  beforeCanvas: CanvasData,
): string[] {
  const beforeMap = new Map((beforeCanvas.nodes || []).map((n) => [n.id, n]));
  const edited = new Set<string>();
  const CONTENT_FIELDS = ['label', 'text', 'asset', 'prompt', 'role', 'productKind'];

  for (const u of patch.update || []) {
    if (!u || typeof u.id !== 'string' || !beforeMap.has(u.id)) continue;
    const prev = beforeMap.get(u.id)!;
    const touchedContent = CONTENT_FIELDS.some(
      (k) => k in u && u[k] !== undefined && u[k] !== prev[k],
    );
    if (touchedContent) edited.add(u.id);
  }

  for (const putNode of patch.put?.nodes || []) {
    if (!putNode || typeof putNode.id !== 'string') continue;
    const prev = beforeMap.get(putNode.id);
    if (!prev) continue;
    const touchedContent = CONTENT_FIELDS.some(
      (k) => k in putNode && putNode[k] !== undefined && putNode[k] !== prev[k],
    );
    if (touchedContent) edited.add(putNode.id);
  }

  return [...edited];
}
