// 参考三态与分类：host 校验、client 展示、工具描述共用同一份词表。
// status：candidate（候选，agent / 规则提名；agent 不给 status 时的默认）→ confirmed（人确认，或 agent 过了前置条件后确认）/ excluded（人或 agent 排除）
// category：picture / sound / text / other；agent 拿不准就用 other，并标 categoryUncertain
import { resolveType, type NodeTypeCollection } from './nodetypes.ts';

export const REF_STATUS = ['candidate', 'confirmed', 'excluded'];
export const REF_CATEGORIES = ['picture', 'sound', 'text', 'other'];
export const REF_STATUS_LABEL = { candidate: '候选', confirmed: '已确认', excluded: '已排除' };
export const REF_CATEGORY_LABEL: Record<string, string> = {
  picture: '画面',
  sound: '声音',
  text: '文稿',
  other: '其它',
};
export type RefCategory = 'picture' | 'sound' | 'text' | 'other';

/** 节点类型 → 参考分类（按文件类型；类型表缺失时落到 file → other） */
export function categoryOf(
  types: NodeTypeCollection | null | undefined,
  asset: unknown,
): RefCategory;
export function categoryOf(types: unknown, asset: unknown): RefCategory;
export function categoryOf(types: unknown, asset: unknown): RefCategory {
  const typeDef = resolveType(types || [], asset);
  const m = typeDef.media;
  if (m === 'audio') return 'sound';
  if (m === 'video' || m === 'image') return 'picture';
  if (typeof asset === 'string' && asset.trim().toLowerCase().endsWith('.voice.json'))
    return 'sound';
  const v = typeDef.view;
  if (v === 'video' || v === 'image' || v === 'html' || v === 'script') return 'picture';
  if (v === 'audio') return 'sound';
  if (v === 'markdown' || v === 'text' || v === 'table') return 'text';
  return 'other';
}
