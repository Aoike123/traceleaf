import { unionReadScopes } from '../../shared/trace.ts';
import type { resolveType } from '../../shared/nodetypes.ts';
import { targetIds } from '../model/annotations.ts';
import type { CanvasData, CanvasPatch } from '../storage/types.ts';

/** 一组节点的可读范围：每个成员各自按 trace 上溯，再合起来（同一文件有整篇节点就整篇放行）。 */
export function groupScope(
  canvas: CanvasData,
  types: Parameters<typeof resolveType>[0],
  members: string[],
) {
  const list = Array.isArray(members) ? members : [];
  const traceCanvas = {
    ...canvas,
    nodes: (Array.isArray(canvas?.nodes) ? canvas.nodes : []).map((n) => ({
      ...n,
      prompt: typeof n.prompt === 'string' ? n.prompt : undefined,
    })),
  };
  const res = unionReadScopes(traceCanvas, types, list, '组成员（可写）');
  return { ...res, start: list[0] || null, members: [...list] };
}

// ── 子 agent 的写：只能改可写集合（组成员 / 任务节点），新建的节点自动算进可写 ──

/**
 * 检查子 agent 的 vw_canvas 补丁。writable / readable 是节点 id 集合。
 * @returns {string} 空串 = 放行；否则是拒绝原因
 */
export function subagentPatchError(
  patch: CanvasPatch,
  {
    writable,
    readable,
    canvas,
    group = null,
    keepGroupIds,
  }: {
    writable: Set<string>;
    readable: Set<string>;
    canvas: CanvasData;
    group?: string | null;
    keepGroupIds?: Set<string> | null;
  },
): string {
  if (!patch || typeof patch !== 'object' || Array.isArray(patch)) return '补丁必须是对象。';
  const name = (id: unknown) => {
    const n = canvas.nodes.find((x) => x.id === id);
    return n ? `「${n.label || n.asset}」` : `「${String(id || '')}」`;
  };
  const nodeIds = new Set((canvas.nodes || []).map((n) => n.id));
  const commentTargets = new Map<string, string[]>();
  for (const comment of canvas.comments || [])
    commentTargets.set(comment.id, targetIds(comment).map(String));
  if (patch.put !== undefined) return '子 agent 不能用 put 整条写回画布数据。';
  if (patch.fs !== undefined || patch.files !== undefined)
    return '子 agent 不能在画布补丁里执行文件操作。';
  if (
    patch.clips !== undefined ||
    patch.clipRemove !== undefined ||
    patch.removeClips !== undefined ||
    patch.clipSplit !== undefined ||
    patch.clipDetach !== undefined ||
    patch.clipTrim !== undefined ||
    patch.clipUnlink !== undefined ||
    patch.clipExpand !== undefined ||
    patch.clipRipple !== undefined
  ) {
    return '子 agent 不能在画布补丁里改时间线片段。';
  }
  if (patch.addFolderNodes !== undefined) {
    if (!Array.isArray(patch.addFolderNodes)) return 'addFolderNodes 必须是数组。';
    if (patch.addFolderNodes.length) return '子 agent 不能从文件夹建组。';
  }
  if (patch.tracks !== undefined) return '子 agent 不能改轨道设置。';
  for (const field of [
    'addNodes',
    'remove',
    'update',
    'reply',
    'references',
    'link',
    'unlink',
    'addComments',
  ] as const) {
    if (patch[field] !== undefined && !Array.isArray(patch[field])) return `${field} 必须是数组。`;
  }
  // 指向本组的批注：组本身也算批注目标可写（子 agent 能回复 / 解决），但不放宽节点写范围。
  const w = (id: unknown): id is string =>
    typeof id === 'string' && !!id.trim() && writable.has(id);
  const wc = (id: unknown): id is string =>
    typeof id === 'string' &&
    !!id.trim() &&
    (w(id) || (!!group && id === group) || !!keepGroupIds?.has(id));
  // 批注：每一处都要在可写范围里才能删 / 改（解决）；回复只要有一处可写
  const badOf = (ids: string[]) => ids.find((t) => !wc(t));
  for (const id of patch.remove || []) {
    if (typeof id !== 'string' || !id.trim()) return '删除项缺少有效 id，不能删。';
    if (nodeIds.has(id) && !w(id)) return `${name(id)} 不在你可写的范围里，不能删。`;
    if (commentTargets.has(id)) {
      const ts = commentTargets.get(id) ?? [];
      if (!ts.length) return `批注「${id}」没有有效目标，不在你可写的范围里，不能删。`;
      const bad = badOf(ts);
      if (bad !== undefined && bad !== null) return `${name(bad)} 不在你可写的范围里，不能删。`;
    } else if (!w(id)) {
      return `${name(id)} 不在你可写的范围里，不能删。`;
    }
  }
  for (const u of patch.update || []) {
    if (typeof u?.id !== 'string' || !u.id.trim()) return '更新项缺少有效 id，不能改。';
    if (nodeIds.has(u.id) && !w(u.id)) return `${name(u.id)} 不在你可写的范围里，不能改。`;
    if (commentTargets.has(u.id)) {
      const ts = commentTargets.get(u.id) ?? [];
      if (!ts.length) return `批注「${u.id}」没有有效目标，不在你可写的范围里，不能改。`;
      const bad = badOf(ts);
      if (bad !== undefined && bad !== null) return `${name(bad)} 不在你可写的范围里，不能改。`;
    } else if (!w(u.id)) {
      return `${name(u.id)} 不在你可写的范围里，不能改。`;
    }
  }
  if (patch.addComments?.length) return '批注只能由人建，你只能回复。';
  for (const r of patch.reply || []) {
    if (typeof r?.id !== 'string' || !r.id.trim()) return '回复缺少有效批注 id。';
    if (!(commentTargets.get(r.id) || []).some(wc))
      return '只能回复指向你可写节点（或本组）的批注。';
  }
  for (const r of patch.references || [])
    if (!w(r?.node)) return `${name(r?.node)} 不在你可写的范围里，不能改它的参考状态。`;
  const seen = (id: unknown) =>
    typeof id === 'string' && !!id.trim() && (writable.has(id) || readable.has(id));
  for (const e of [...(patch.link || []), ...(patch.unlink || [])]) {
    if (!seen(e?.from) || !seen(e?.to))
      return `连线两头都要在你的可读范围里（${name(e?.from)} → ${name(e?.to)}）。`;
    if (!w(e?.to) && !w(e?.from))
      return `连线至少有一头要是你可写的节点（${name(e?.from)} → ${name(e?.to)}）。`;
  }
  return '';
}
