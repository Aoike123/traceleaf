import type { AttentionItem, MediaJobTelemetry } from '../../../contracts/os.ts';

export interface AmbiguousMediaAlertCardData {
  key: string;
  attentionId: string | null;
  jobId: string | null;
  pack: string | null;
  title: string;
  detail: string;
}

function isVoiceRelatedAlert(item: AttentionItem): boolean {
  const pack = typeof item.payload_json?.pack === 'string' ? item.payload_json.pack : '';
  if (pack === 'voice') return true;
  if (pack === 'generation' || pack === 'composition') return false;
  const op = typeof item.payload_json?.operation === 'string' ? item.payload_json.operation : '';
  const hay = `${op} ${item.summary}`.toLowerCase();
  return hay.includes('tts') || hay.includes('voice') || hay.includes('配音') || hay.includes('合成');
}

export function collectAmbiguousMediaAlerts(params: {
  pendingItems?: readonly AttentionItem[];
  resolvedApprovals?: Record<string, string>;
  recentMediaJobs?: readonly MediaJobTelemetry[];
  workspaceId?: string | null;
  packFilter?: 'voice' | 'generation' | 'composition';
}): AmbiguousMediaAlertCardData[] {
  const pendingItems = params.pendingItems ?? [];
  const resolved = params.resolvedApprovals ?? {};
  const recentJobs = params.recentMediaJobs ?? [];
  const wsId = params.workspaceId?.trim() || null;

  const activeAmbiguousItems = pendingItems.filter((item) => {
    if (item.status !== 'pending' || resolved[item.id]) return false;
    if (item.kind !== 'ambiguous_alert') return false;
    if (wsId && item.workspace_id && item.workspace_id !== wsId) return false;
    if (!wsId && item.studio_id !== 'video') return false;
    if (params.packFilter === 'voice') return isVoiceRelatedAlert(item);
    if (params.packFilter) {
      const pack = typeof item.payload_json?.pack === 'string' ? item.payload_json.pack : '';
      if (pack && pack !== params.packFilter) return false;
    }
    return true;
  });

  const activeAmbiguousJobs = recentJobs.filter((job) => {
    if (job.status !== 'ambiguous') return false;
    if (wsId && job.workspace_id && job.workspace_id !== wsId) return false;
    if (params.packFilter && job.pack !== params.packFilter) return false;
    return true;
  });

  const matchedAttentionIds = new Set<string>();
  const cards: AmbiguousMediaAlertCardData[] = [];

  for (const job of activeAmbiguousJobs) {
    const matchedItem = activeAmbiguousItems.find((item) => {
      const payloadJobId =
        typeof item.payload_json?.job_id === 'string' ? item.payload_json.job_id : null;
      return payloadJobId === job.job_id || item.id.includes(job.job_id);
    });
    if (matchedItem) matchedAttentionIds.add(matchedItem.id);
    const meta = [job.operation, job.driver_id, job.output_rel_path].filter(Boolean).join(' · ');
    cards.push({
      key: matchedItem ? `attn:${matchedItem.id}` : `job:${job.job_id}`,
      attentionId: matchedItem?.id ?? null,
      jobId: job.job_id,
      pack: job.pack,
      title: '待核实（已阻断自动重试）',
      detail: matchedItem?.summary || `${meta || job.job_id} 请求结果未明，已阻断自动重试以避免重复扣费`,
    });
  }

  for (const item of activeAmbiguousItems) {
    if (matchedAttentionIds.has(item.id)) continue;
    const pack = typeof item.payload_json?.pack === 'string' ? item.payload_json.pack : null;
    const jobId = typeof item.payload_json?.job_id === 'string' ? item.payload_json.job_id : null;
    cards.push({
      key: `attn:${item.id}`,
      attentionId: item.id,
      jobId,
      pack,
      title: '待核实（已阻断自动重试）',
      detail: item.summary,
    });
  }

  return cards;
}
