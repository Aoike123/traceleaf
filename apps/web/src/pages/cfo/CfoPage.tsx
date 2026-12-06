import { Activity } from 'lucide-react';
import { useState } from 'react';
import type {
  ContextBreakdown,
  LlmCallTelemetry,
  MediaJobTelemetry,
  QuotaCycleSnapshot,
} from '../../contracts/os.ts';
import {
  allocateContextDots,
  formatUsd,
  summarizeCostAttribution,
  type TimeRangeFilter,
} from '../../lib/telemetry-math.ts';

interface CfoPageProps {
  llmCalls: LlmCallTelemetry[];
  mediaJobs: MediaJobTelemetry[];
  quotaCycles: QuotaCycleSnapshot[];
  contextBreakdown: ContextBreakdown;
}

const HEATMAP_CELLS = [
  1, 2, 0, 3, 2, 1, 0,
  2, 3, 4, 2, 1, 2, 1,
  0, 1, 3, 4, 3, 2, 2,
  1, 2, 2, 3, 4, 4, 3,
];

const HEATMAP_COLORS = [
  'var(--vw-strip)',
  'rgba(56, 163, 157, 0.25)',
  'rgba(56, 163, 157, 0.55)',
  'rgba(229, 154, 52, 0.55)',
  'rgba(229, 154, 52, 0.92)',
];

export function CfoPage({
  llmCalls,
  mediaJobs,
  quotaCycles,
  contextBreakdown,
}: CfoPageProps) {
  const [range, setRange] = useState<TimeRangeFilter>('all');

  const summary = summarizeCostAttribution(llmCalls, mediaJobs, range);
  const contextDots = allocateContextDots(contextBreakdown, 100);
  const flatDots = contextDots.flatMap((seg) =>
    Array.from({ length: seg.dots }, (_, i) => ({
      id: `${seg.key}_${i}`,
      label: seg.label,
      color: seg.color,
    })),
  );

  return (
    <div className="stage-scroll">
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 12,
          flexWrap: 'wrap',
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          <Activity size={16} strokeWidth={1.6} style={{ color: 'var(--vw-sel-2)' }} />
          <div>
            <div style={{ fontSize: 15, fontWeight: 600 }}>
              CFO 精确驾驶舱（os-telemetry · 自洽隔离账本）
            </div>
            <div style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
              仅统计 Meridian 本 OS 发起的任务（dedupe_key 唯一去重 · output / reasoning 严格分口）
            </div>
          </div>
        </div>

        <div style={{ display: 'flex', gap: 6 }}>
          {(
            [
              ['today', 'Today'],
              ['7d', '7d'],
              ['30d', '30d'],
              ['all', 'All'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              className={`btn ${range === id ? 'btn-primary' : 'btn-secondary'}`}
              onClick={() => setRange(id)}
            >
              {label}
            </button>
          ))}
        </div>
      </div>

      {/* KPI Strip (Exit Gate #3: output_tokens & reasoning_tokens strictly separated) */}
      <div className="grid-4">
        <div className="card-specimen">
          <div style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>公司总成本（LLM + 媒体）</div>
          <div className="mono" style={{ fontSize: 20, fontWeight: 600, marginTop: 4 }}>
            {formatUsd(summary.company.total_cost_usd)}
          </div>
          <div className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)', marginTop: 4 }}>
            LLM {formatUsd(summary.company.llm_cost_usd)} · 媒体{' '}
            {formatUsd(summary.company.media_cost_usd)}
          </div>
        </div>

        <div className="card-specimen">
          <div style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>Output Tokens（纯正文）</div>
          <div className="mono" style={{ fontSize: 20, fontWeight: 600, marginTop: 4 }}>
            {summary.company.output_tokens.toLocaleString()}
          </div>
          <div className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)', marginTop: 4 }}>
            Input {summary.company.input_tokens.toLocaleString()} · Cache{' '}
            {summary.company.cache_read_tokens.toLocaleString()}
          </div>
        </div>

        <div className="card-specimen">
          <div style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>Reasoning Tokens（独立统计）</div>
          <div className="mono" style={{ fontSize: 20, fontWeight: 600, marginTop: 4 }}>
            {summary.company.reasoning_tokens.toLocaleString()}
          </div>
          <div style={{ fontSize: 11, color: 'var(--vw-ok-soft)', marginTop: 4 }}>
            与 output_tokens 严禁重复累加
          </div>
        </div>

        <div className="card-specimen">
          <div style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>流式速度与首字延迟</div>
          <div className="mono" style={{ fontSize: 20, fontWeight: 600, marginTop: 4 }}>
            {summary.avg_tok_per_sec != null ? `${summary.avg_tok_per_sec.toFixed(1)} tok/s` : '—'}
          </div>
          <div className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)', marginTop: 4 }}>
            中位 TTFT {summary.median_ttft_ms != null ? `${summary.median_ttft_ms}ms` : '—'}
          </div>
        </div>
      </div>

      {/* 100-dot Context Matrix + 1:1 Cycle Valuation & Heatmap */}
      <div className="grid-2">
        <div className="card-specimen">
          <div style={{ display: 'flex', justifyContent: 'space-between', marginBottom: 10 }}>
            <span className="panel-title">100 点上下文构成矩阵（agy-lens）</span>
            <span className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
              {contextBreakdown.total_tokens.toLocaleString()} /{' '}
              {contextBreakdown.context_window.toLocaleString()} tok
            </span>
          </div>

          <div
            style={{
              display: 'grid',
              gridTemplateColumns: 'repeat(10, 1fr)',
              gap: 4,
              maxWidth: 240,
              marginBottom: 10,
            }}
            aria-label="100 点上下文矩阵"
          >
            {flatDots.map((dot) => (
              <span
                key={dot.id}
                title={dot.label}
                style={{
                  width: '100%',
                  aspectRatio: '1 / 1',
                  borderRadius: 2,
                  background: dot.color,
                }}
              />
            ))}
          </div>

          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
            {contextDots.map((seg) => (
              <div
                key={seg.key}
                style={{ display: 'inline-flex', alignItems: 'center', gap: 5, fontSize: 11 }}
              >
                <span
                  style={{
                    width: 8,
                    height: 8,
                    borderRadius: 2,
                    background: seg.color,
                    display: 'inline-block',
                  }}
                />
                <span>{seg.label}</span>
                <span className="mono" style={{ color: 'var(--vw-text-3)' }}>
                  {seg.dots}%
                </span>
              </div>
            ))}
          </div>
        </div>

        <div className="card-specimen" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div>
            <div className="panel-title" style={{ marginBottom: 8 }}>
              1:1 订阅周期估值与 Ridge WLS + LOOCV 校准
            </div>
            <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
              {quotaCycles.map((qc) => {
                const netMeridian = Math.max(0, qc.peak_used_fraction - qc.external_used_fraction);
                return (
                  <div
                    key={qc.id}
                    style={{
                      padding: '7px 9px',
                      borderRadius: 'var(--vw-r)',
                      background: 'var(--vw-strip)',
                      border: '1px solid var(--vw-line-1)',
                    }}
                  >
                    <div
                      className="mono"
                      style={{
                        display: 'flex',
                        justifyContent: 'space-between',
                        fontSize: 11,
                        marginBottom: 4,
                      }}
                    >
                      <span>
                        {qc.endpoint_id} · {qc.window_kind}
                      </span>
                      <span style={{ color: 'var(--vw-sel-2)' }}>
                        隐含估值 {formatUsd(qc.implied_value_usd)}
                      </span>
                    </div>
                    <div
                      style={{
                        height: 8,
                        borderRadius: 2,
                        background: 'var(--vw-hover)',
                        overflow: 'hidden',
                        display: 'flex',
                      }}
                    >
                      <div
                        title={`Meridian 自洽占比 ${(netMeridian * 100).toFixed(0)}%`}
                        style={{
                          width: `${netMeridian * 100}%`,
                          background: 'var(--vw-sel)',
                        }}
                      />
                      <div
                        title={`外部占用剔除 ${(qc.external_used_fraction * 100).toFixed(0)}%`}
                        style={{
                          width: `${qc.external_used_fraction * 100}%`,
                          background: 'var(--vw-text-3)',
                        }}
                      />
                    </div>
                    <div
                      className="mono"
                      style={{ fontSize: 10, color: 'var(--vw-text-3)', marginTop: 4 }}
                    >
                      {qc.calibration_hypothesis ?? 'Ridge WLS'} · LOOCV +
                      {((qc.loocv_improvement ?? 0) * 100).toFixed(1)}% · 外部已剔除{' '}
                      {(qc.external_used_fraction * 100).toFixed(0)}%
                    </div>
                  </div>
                );
              })}
            </div>
          </div>

          <div>
            <div className="panel-title" style={{ marginBottom: 6 }}>
              近 28 日活跃热力图
            </div>
            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(14, 14px)', gap: 4 }}>
              {HEATMAP_CELLS.map((level, idx) => (
                <span
                  key={idx}
                  style={{
                    width: 14,
                    height: 14,
                    borderRadius: 2,
                    background: HEATMAP_COLORS[level],
                  }}
                />
              ))}
            </div>
          </div>
        </div>
      </div>

      {/* 4-Level Cost Attribution Ledger */}
      <div className="card-specimen">
        <div className="panel-title" style={{ marginBottom: 8 }}>
          四级成本归因台账（公司 → 工作室 → 工作区 → 单条交付物）
        </div>
        <table className="data-table">
          <thead>
            <tr>
              <th>交付物 / PR</th>
              <th>工作室</th>
              <th>LLM 成本</th>
              <th>媒体作业成本</th>
              <th>Output / Reasoning</th>
              <th>总成本</th>
            </tr>
          </thead>
          <tbody>
            {summary.byDeliverable.map((row) => (
              <tr key={row.id}>
                <td style={{ fontWeight: 500 }}>{row.id}</td>
                <td>{row.studio_id === 'video' ? '视频部' : '代码部'}</td>
                <td className="mono">{formatUsd(row.llm_cost_usd)}</td>
                <td className="mono">{formatUsd(row.media_cost_usd)}</td>
                <td className="mono">
                  {row.output_tokens.toLocaleString()} / {row.reasoning_tokens.toLocaleString()}
                </td>
                <td className="mono" style={{ fontWeight: 600, color: 'var(--vw-sel-2)' }}>
                  {formatUsd(row.total_cost_usd)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}
