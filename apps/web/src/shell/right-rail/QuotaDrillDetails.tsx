import { useState } from 'react';
import type { CycleDrillView } from '../../lib/bridge.ts';
import type { CycleDrillModel } from '../../lib/telemetry-models.ts';
import { formatCompact } from './formatters.ts';

type CycleSegmentKind = CycleDrillView['segments'][number]['kind'];

const SEGMENT_KIND_LABELS: Record<CycleSegmentKind, string> = {
  normal: '常规',
  surge: '尖峰',
  slow: '缓升',
  external: '外部调用',
  unvalued: '未计价',
  idle: '空档',
};

const SEGMENT_KIND_COLORS: Record<CycleSegmentKind, string> = {
  normal: 'var(--t-tool)',
  surge: 'var(--crit)',
  slow: 'var(--q-medium)',
  external: 'var(--t-agent)',
  unvalued: 'var(--t-system)',
  idle: 'var(--cell-empty)',
};

function segmentLabel(kind: CycleSegmentKind): string {
  return SEGMENT_KIND_LABELS[kind] ?? '分段';
}

function segmentColor(kind: CycleSegmentKind): string {
  return SEGMENT_KIND_COLORS[kind] ?? 'var(--t-system)';
}

function formatWindowKind(kind: string): string {
  if (kind === 'five_hour') return '5 小时周期';
  if (kind === 'weekly' || kind === 'week') return '每周周期';
  return kind || '周期';
}

export function QuotaDrillDetails({ ledger, sample, modelLabel, pending, error }: {
  ledger: CycleDrillView | null;
  sample: CycleDrillModel | null;
  modelLabel: string;
  pending: boolean;
  error: string | null;
}) {
  const [selection, setSelection] = useState<string | null>(null);
  const totals = ledger?.segments.reduce((sum, seg) => ({
    tokens: sum.tokens + seg.used_delta, cost: sum.cost + seg.cost_usd,
  }), { tokens: 0, cost: 0 });
  const rows = ledger ? ledger.segments.map(seg => ({
    id: seg.id, label: segmentLabel(seg.kind), color: segmentColor(seg.kind),
    height: seg.height_px, surge: seg.surge, weight: seg.used_delta,
    usage: `${formatCompact(seg.used_delta)} tok`, cost: `$${seg.cost_usd.toFixed(2)}`,
  })) : pending ? [] : (sample?.segments ?? []).map(seg => ({
    id: seg.id, label: `分段 ${seg.id}`, color: seg.surge ? 'var(--crit)' : 'var(--t-tool)',
    height: seg.heightPx, surge: seg.surge, weight: seg.heightPx,
    usage: seg.surge ? '尖峰' : '常规', cost: '',
  }));
  const selected = selection ?? rows.reduce<typeof rows[number] | null>(
    (peak, row) => !peak || row.weight > peak.weight ? row : peak, null)?.id;
  const stats = [
    ['周期花费', ledger && `$${ledger.spent_usd.toFixed(2)}`],
    ['已用量', ledger && `${Math.round(ledger.usage_fraction * 100)}%`],
    ['峰值用量', ledger && `${Math.round(ledger.peak_used_fraction * 100)}%`],
    ['分段 Token', totals && formatCompact(totals.tokens)],
    ['分段费用', totals && `$${totals.cost.toFixed(2)}`],
    ['基线 / 均值', ledger && `$${ledger.baseline_usd.toFixed(2)} / $${ledger.mean_usd.toFixed(2)}`],
  ];
  return <>
    <div className="cy-drill-meta" role="status">
      <span className="ellipsis" title={modelLabel}>{error ?? (ledger ? `模型 · ${modelLabel}` : pending ? '读取周期账本…' : '未获取到段级账本')}</span>
      <span>{ledger && formatWindowKind(ledger.window_kind)}</span>
    </div>
    <div className="cy-drill-stats num">
      {stats.map(([label, value]) => <div key={label}>
        <span className="lbl">{label}</span>
        <strong title={value ?? undefined}>{value ?? '—'}</strong>
      </div>)}
    </div>
    <div className="seg-plot" role="img" aria-label={rows.length ? '周期分段用量柱图' : '暂无分段数据'}>
      <div className="seg-ref" />
      {rows.map(row => <div key={row.id} aria-hidden="true"
        className={`seg-bar ${row.surge ? 'is-surge' : ''} ${selected === row.id ? 'is-selected' : ''}`}
        style={{ height: Math.max(2, Math.min(66, row.height)), background: row.color }} />)}
    </div>
    <ul className="cy-seg-list" aria-label="周期分段明细" aria-busy={pending}>
      {rows.map(row => <li key={row.id}>
        <button type="button" className={`cy-seg-row${row.id === selected ? ' is-selected' : ''}`}
          aria-pressed={selected === row.id} aria-current={selected === row.id || undefined}
          onClick={() => setSelection(row.id)}>
          <i className="cy-seg-mark" style={{ background: row.color }} aria-hidden="true" />
          <span>{row.label}</span><span className="num">{row.usage}</span><span className="num">{row.cost}</span>
        </button>
      </li>)}
    </ul>
    <div className="seg-foot num">
      <span>{ledger ? `尖峰 ×${ledger.surge_factor.toFixed(2)}` : sample?.window}</span>
      <span className="ellipsis">{ledger ? `端点 ${ledger.endpoint_id || '未记录'}` : ''}</span>
    </div>
  </>;
}
