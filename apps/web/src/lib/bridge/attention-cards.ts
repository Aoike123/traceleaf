/**
 * Pure mapper converting pending kernel AttentionItems into inline approval cards.
 * Exit Gate #5: `ambiguous_alert` cards never expose retry or pool-switching labels.
 */
import type { AttentionItem, SpaceId } from '../../contracts/os.ts';
import { humanizePhase } from '../humanize.ts';
import type { CeoApprovalCard } from './types.ts';

export function buildAmbiguousResolutionPayload(
  outcome: 'billed' | 'not_billed',
): Record<string, unknown> {
  return {
    approved: outcome === 'billed',
    verified: true,
    outcome,
    decision: outcome === 'billed' ? 'confirmed_succeeded' : 'confirmed_not_billed',
  };
}

export function filterScopedPendingAttentions(params: {
  pendingItems: readonly AttentionItem[] | undefined;
  resolvedApprovals: Record<string, string>;
  studioId: string;
  workspaceId?: string | null;
  threadId?: string | null;
}): AttentionItem[] {
  const { pendingItems, resolvedApprovals, studioId, workspaceId, threadId } = params;
  if (!pendingItems) return [];
  const wsId = workspaceId?.trim() || null;
  const tid = threadId?.trim() || null;
  return pendingItems.filter((item) => {
    if (item.status !== 'pending' || resolvedApprovals[item.id]) return false;
    const itemWs = item.workspace_id?.trim() || '';
    if (item.kind === 'ambiguous_alert') {
      if (!itemWs) return false;
      if (wsId && itemWs !== wsId) return false;
      if (!wsId && item.studio_id !== studioId) return false;
      if (item.thread_id === null || item.thread_id === '') return true;
      return Boolean(tid && item.thread_id === tid);
    }
    if (tid && item.thread_id === tid) return true;
    if (wsId && itemWs === wsId && item.studio_id === studioId && (!item.thread_id || !tid)) {
      return true;
    }
    return !wsId && !tid && item.studio_id === studioId;
  });
}

function formatWaitedAge(createdAtMs: number, nowMs: number): string {
  const diffSec = Math.max(0, Math.floor((nowMs - createdAtMs) / 1000));
  if (diffSec < 60) return `已等待 ${diffSec}s`;
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `已等待 ${diffMin}m`;
  const diffHr = Math.floor(diffMin / 60);
  return `已等待 ${diffHr}h`;
}

function studioDisplayMeta(studioId: string): {
  department: string;
  space: SpaceId;
  spaceLabel: string;
} {
  if (studioId === 'code') {
    return { department: '代码开发', space: 'code', spaceLabel: '前往代码工作台' };
  }
  if (studioId === 'video') {
    return { department: '视频生产', space: 'video', spaceLabel: '前往视频画布' };
  }
  return { department: studioId, space: studioId, spaceLabel: `前往 ${studioId} 工作区` };
}

function readPayloadString(payload: Record<string, unknown>, keys: string[]): string | null {
  for (const key of keys) {
    const val = payload[key];
    if (typeof val === 'string' && val.trim().length > 0) {
      return val.trim();
    }
  }
  return null;
}

const INTERESTING_PAYLOAD_KEYS = [
  'driver_id',
  'pool_id',
  'endpoint_id',
  'job_id',
  'job',
  'node_id',
  'worktree',
  'from_phase',
  'to_phase',
] as const;

function formatPayloadCommand(item: AttentionItem): string {
  const payload =
    item.payload_json && typeof item.payload_json === 'object' ? item.payload_json : {};
  const parts: string[] = [
    `studio: ${item.studio_id}`,
    item.thread_id ? `thread: ${item.thread_id}` : `workspace: ${item.workspace_id}`,
  ];
  for (const key of INTERESTING_PAYLOAD_KEYS) {
    const val = payload[key];
    if (typeof val === 'string' && val.trim().length > 0) {
      parts.push(`${key}: ${val.trim()}`);
    }
  }
  if (item.kind === 'ambiguous_alert') {
    parts.push('state: ambiguous (fail-closed)');
  }
  return parts.join('  ·  ');
}

export function mapAttentionToApprovalCards(
  items: AttentionItem[],
  nowMs: number = Date.now(),
): CeoApprovalCard[] {
  const cards: CeoApprovalCard[] = [];
  for (const item of items) {
    if (item.status !== 'pending') continue;
    const payload =
      item.payload_json && typeof item.payload_json === 'object' ? item.payload_json : {};
    const { department, space, spaceLabel } = studioDisplayMeta(item.studio_id);
    const waitedLabel = `${formatWaitedAge(item.created_at_ms, nowMs)} · ${department}`;
    const command = formatPayloadCommand(item);
    const methodId = readPayloadString(payload, ['method_id']);
    const methodVersion =
      typeof payload.version === 'number' && Number.isFinite(payload.version)
        ? payload.version
        : null;
    const mediaJobId = readPayloadString(payload, ['job_id', 'media_job_id', 'job']);
    const normalizedWorkspaceId = item.workspace_id?.trim() || undefined;
    const unverifiedSource = item.kind === 'ambiguous_alert' && !normalizedWorkspaceId;
    const baseMeta = {
      studioId: item.studio_id,
      workspaceId: normalizedWorkspaceId,
      threadId: item.thread_id ?? null,
      methodId,
      methodVersion,
      mediaJobId,
      unverifiedSource,
    };

    if (item.kind === 'ambiguous_alert') {
      const detail =
        readPayloadString(payload, ['action', 'detail', 'reason']) ??
        '生成服务未返回明确结果，已暂停自动重试以防重复扣费。请先去服务商后台人工核对账单与任务状态后再确认。';
      cards.push({
        id: item.id,
        kind: item.kind,
        ...baseMeta,
        title: item.summary,
        waitedLabel: unverifiedSource ? `${formatWaitedAge(item.created_at_ms, nowMs)} · 来源未核实` : waitedLabel,
        department: unverifiedSource ? '来源未核实' : department,
        reason: detail,
        command,
        primaryLabel: '我已人工核对，确认已计费完成',
        primaryDecision: '已人工核对供应商状态并确认计费完成',
        primaryResolution: buildAmbiguousResolutionPayload('billed'),
        primarySpace: space,
        spaceLabel: unverifiedSource ? undefined : spaceLabel,
        secondaryLabel: '我已人工核对，确认未扣费作废',
        secondaryDecision: '已人工核对未扣费并确认作废',
        secondaryResolution: buildAmbiguousResolutionPayload('not_billed'),
      });
      continue;
    }

    if (payload.gate === 'sop' || payload.gate === 'publish' || payload.gate === 'budget') {
      const labels = {
        sop: payload.action === 'rollback' ? '批准回退' : '批准试运行',
        publish: '批准发布排期',
        budget: '批准提高上限',
      };
      const label = labels[payload.gate];
      cards.push({
        id: item.id,
        kind: item.kind,
        ...baseMeta,
        title: item.summary,
        department,
        waitedLabel,
        reason: readPayloadString(payload, ['reason']) ?? item.summary,
        command:
          readPayloadString(payload, ['diff', 'method_id', 'account_id', 'project_id']) ?? command,
        primaryLabel: label,
        primaryDecision: label,
        primaryResolution: { approved: true, gate: payload.gate },
        secondaryLabel: '退回申请',
        secondaryDecision: '已退回申请',
        secondaryResolution: { approved: false },
        primarySpace: payload.gate === 'sop' ? 'workshop' : space,
        spaceLabel: payload.gate === 'sop' ? '查看做法与门禁' : spaceLabel,
      });
      continue;
    }

    if (item.kind === 'phase_gate') {
      const fromPhase = readPayloadString(payload, ['from_phase']);
      const toPhase = readPayloadString(payload, ['to_phase']);
      const reason =
        readPayloadString(payload, ['reason', 'detail']) ??
        (fromPhase && toPhase
          ? `当前「${humanizePhase(fromPhase)}」已完成，确认后将进入「${humanizePhase(toPhase)}」。`
          : item.summary);
      cards.push({
        id: item.id,
        kind: item.kind,
        ...baseMeta,
        title: item.summary,
        waitedLabel,
        department,
        reason,
        command,
        primaryLabel: '确认进入下一阶段',
        primaryDecision: '已批准进入下一阶段',
        primaryResolution: { approved: true, decision: 'approve_phase_gate' },
        primarySpace: space,
        spaceLabel,
        secondaryLabel: '退回继续修改',
        secondaryDecision: '已退回当前阶段继续修订',
        secondaryResolution: { approved: false, decision: 'reject_phase_gate' },
      });
      continue;
    }

    if (item.kind === 'merge_conflict') {
      const worktree = readPayloadString(payload, ['worktree']);
      const reason =
        readPayloadString(payload, ['reason', 'detail']) ??
        (worktree
          ? `分支「${worktree}」的代码改动已准备就绪，确认无误后即可合并。`
          : item.summary);
      cards.push({
        id: item.id,
        kind: item.kind,
        ...baseMeta,
        title: item.summary,
        waitedLabel,
        department,
        reason,
        command,
        primaryLabel: '确认改动并合并',
        primaryDecision: '已确认改动并批准合并',
        primaryResolution: { approved: true, decision: 'approve_merge' },
        primarySpace: space,
        spaceLabel,
        secondaryLabel: '暂缓合并',
        secondaryDecision: '已标记暂缓合并待修改',
        secondaryResolution: { approved: false, decision: 'defer_merge' },
      });
      continue;
    }

    const reason = readPayloadString(payload, ['reason', 'action', 'detail']) ?? item.summary;
    cards.push({
      id: item.id,
      kind: item.kind,
      ...baseMeta,
      title: item.summary,
      waitedLabel,
      department,
      reason,
      command,
      primaryLabel: '批准放行',
      primaryDecision: '已核对并批准放行',
      primaryResolution: { approved: true, decision: 'approved' },
      primarySpace: space,
      spaceLabel,
      secondaryLabel: '暂缓处理',
      secondaryDecision: '已驳回并暂缓执行',
      secondaryResolution: { approved: false, decision: 'rejected' },
    });
  }
  return cards;
}
