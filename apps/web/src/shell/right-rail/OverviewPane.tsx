/**
 * Overview telemetry pane: 100-dot context allocation, streaming throughput,
 * and strict output_tokens vs reasoning_tokens session summary (Exit Gate #3).
 */
import { useEffect, useMemo, useRef, useState } from 'react';
import type { ContextBreakdown } from '../../contracts/os.ts';
import type { TauriOverviewFixture } from '../../lib/bridge.ts';
import { allocateContextDots } from '../../lib/telemetry-math.ts';
import type { OverviewTelemetryModel, TokenRowModel } from '../../lib/telemetry-models.ts';
import { CheckIcon, ChevronIcon, CopyIcon } from '../Icons.tsx';
import {
  DOT_COLOR_BY_KEY,
  DOT_DISPLAY_ORDER,
  DOT_LABEL_BY_KEY,
  formatCompact,
} from './formatters.ts';

export interface OverviewPaneProps {
  data: OverviewTelemetryModel | TauriOverviewFixture;
  isTauriMode?: boolean;
}

const TOKEN_GROUPS = [0, 1, 2] as const;

export function OverviewPane({ data, isTauriMode }: OverviewPaneProps) {
  const [copied, setCopied] = useState(false);
  const [copyNote, setCopyNote] = useState<string | null>(null);
  const copyTimer = useRef<number | null>(null);

  const explicitBreakdown =
    'contextBreakdown' in data ? data.contextBreakdown : undefined;

  const breakdown: ContextBreakdown = useMemo(() => {
    if (explicitBreakdown) return explicitBreakdown;
    const rowTokens = (id: string) =>
      data.tokenRows.find((r) => r.id === id)?.tokens ?? 0;
    return {
      context_window: data.contextWindow,
      total_tokens: data.usedTokens,
      system_prompt: rowTokens('system'),
      studio_guide: 0,
      studio_state: 0,
      tools_schema: rowTokens('systool'),
      skills_sop: rowTokens('custom'),
      subagents: rowTokens('agent'),
      chat_history: rowTokens('user'),
      tool_results: rowTokens('tool'),
    };
  }, [explicitBreakdown, data.contextWindow, data.usedTokens, data.tokenRows]);

  // 100-dot matrix always sums strictly to 100 via allocateContextDots.
  const dotSegments = useMemo(() => allocateContextDots(breakdown, 100), [breakdown]);

  const dots = useMemo(() => {
    const byKey = new Map(dotSegments.map((s) => [s.key, s]));
    const ordered: Array<{ key: string; color: string }> = [];
    for (const key of DOT_DISPLAY_ORDER) {
      const seg = byKey.get(key);
      if (!seg) continue;
      for (let i = 0; i < seg.dots; i += 1) {
        ordered.push({ key: seg.key, color: DOT_COLOR_BY_KEY[seg.key] ?? 'var(--empty)' });
      }
    }
    return ordered;
  }, [dotSegments]);

  // Compact 5-color legend directly beside the 100-dot matrix (FEEL_SPEC §4.2).
  const dotLegend = useMemo(
    () =>
      dotSegments
        .filter((segment) => segment.key !== 'free' && segment.dots > 0)
        .map((segment) => ({
          key: segment.key,
          dots: segment.dots,
          color: DOT_COLOR_BY_KEY[segment.key] ?? 'var(--empty)',
          label: DOT_LABEL_BY_KEY[segment.key] ?? segment.label,
        })),
    [dotSegments],
  );

  const tokenRowsByGroup = useMemo(() => {
    const groups: Record<0 | 1 | 2, TokenRowModel[]> = { 0: [], 1: [], 2: [] };
    for (const row of data.tokenRows) {
      groups[row.group].push(row);
    }
    return groups;
  }, [data.tokenRows]);

  const usedPct =
    data.contextWindow > 0 ? (data.usedTokens / data.contextWindow) * 100 : 0;

  const handleCopy = async () => {
    const text = `${data.modelLabel} · ${formatCompact(data.usedTokens)} / ${formatCompact(
      data.contextWindow,
    )} tokens (${usedPct.toFixed(1)}%)`;
    let ok = true;
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      try {
        const ta = document.createElement('textarea');
        ta.value = text;
        ta.style.position = 'fixed';
        ta.style.opacity = '0';
        document.body.appendChild(ta);
        ta.select();
        document.execCommand('copy');
        document.body.removeChild(ta);
      } catch {
        ok = false;
      }
    }
    setCopied(ok);
    setCopyNote(ok ? '已复制到剪贴板' : '复制失败');
    if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    copyTimer.current = window.setTimeout(() => {
      setCopied(false);
      setCopyNote(null);
    }, 1600);
  };

  useEffect(
    () => () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    },
    [],
  );

  return (
    <>
      <section className="lens-sec is-first">
        <div className="top-model">
          <span className="model-name">
            <span className="live-dot" aria-hidden="true" />
            <span>{data.modelLabel}</span>
          </span>
          <button
            type="button"
            className="btn-xs"
            style={{ minHeight: 24, padding: '0 8px', borderRadius: 6 }}
            onClick={handleCopy}
          >
            {copied ? <CheckIcon /> : <CopyIcon />}
            <span>{copied ? '已复制' : '复制文本'}</span>
          </button>
        </div>
        {copyNote && (
          <div className="lbl" role="status" aria-live="polite" style={{ marginBottom: 2 }}>
            {copyNote}
          </div>
        )}
        <div className="usage-row">
          <span className="big num">{formatCompact(data.usedTokens)}</span>
          <span className="of num">/ {formatCompact(data.contextWindow)} tokens</span>
          <span className="pct num">{usedPct.toFixed(1)}%</span>
        </div>
        <div className="budget-line num">
          请求预算 {formatCompact(data.requestBudget)}，已用 {data.budgetUsedPct}%
        </div>
        <div className="dot-grid-100" role="img" aria-label="上下文 100 点矩阵">
          {dots.map((dot, i) => (
            <i
              className="dot"
              key={`${dot.key}-${i}`}
              style={dot.key === 'free' ? undefined : { background: dot.color }}
            />
          ))}
        </div>
        {dotLegend.length > 0 && (
          <div className="legend-row dot-legend" aria-label="上下文点阵图例">
            {dotLegend.map((item) => (
              <span key={item.key}>
                <i
                  className={`legend-swatch ${item.key === 'chat_history' ? 'is-dot' : ''}`}
                  style={{ background: item.color }}
                />
                {item.label} {item.dots}
              </span>
            ))}
          </div>
        )}
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span>生成速度</span>
          <span className="num">{data.callCount} 次调用</span>
        </div>
        <div className="speed-head">
          <div>
            <div className="lbl">实时速度</div>
            <div className="fig num">
              {data.streamTokPerSec.toFixed(1)}
              <span className="unit">字/秒</span>
            </div>
            <div className="lbl num">均值 {data.avgTokPerSec.toFixed(1)} tok/s</div>
          </div>
          <div className="trend">
            <div className="bars" aria-hidden="true">
              {data.trend.map((h, i) => (
                <i
                  key={i}
                  className={`sbar ${i === data.trend.length - 1 ? 'last' : ''}`}
                  style={{ height: `${h}px` }}
                />
              ))}
            </div>
            <div className="lbl mono">中位数 {data.medianTokPerSec} tok/s</div>
          </div>
        </div>
        <div className="stats-3">
          <div>
            <div className="lbl">综合速度</div>
            <div className="v num">
              {data.endToEndTokPerSec.toFixed(1)}
              <span className="unit">tok/s</span>
            </div>
          </div>
          <div>
            <div className="lbl">首字响应</div>
            <div className="v num">{data.ttftSec.toFixed(2)}s</div>
          </div>
          <div>
            <div className="lbl">缓存省流</div>
            <div className="v num">{data.cacheHitPct}%</div>
          </div>
        </div>
        <div className="spd-list">
          {isTauriMode && data.modelSpeeds.length === 0 && (
            <div className="dim" style={{ fontSize: 11, padding: '6px 0' }}>
              暂无实时流式采样
            </div>
          )}
          {data.modelSpeeds.map((m) => (
            <details className="spd-item" key={m.id}>
              <summary className="spd-sum">
                <ChevronIcon />
                <span className="ellipsis">{m.model}</span>
                <span className="rv num">
                  <b>{m.tokPerSec.toFixed(1)}</b> tok/s
                </span>
                <span className="spd-sub num">
                  首字延迟 {m.ttftSec.toFixed(2)}s · {m.calls} 次调用
                </span>
              </summary>
              <div className="spd-detail num">
                回复正文 {m.outputTokens.toLocaleString()} ·{' '}
                {m.reasoningTokens == null
                  ? '无额外思考'
                  : `深度思考 ${m.reasoningTokens.toLocaleString()}`}
              </div>
            </details>
          ))}
        </div>
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span>本次对话花费</span>
          <span className="num">{data.callCount} 次调用</span>
        </div>
        <div className="session-head">
          <div>
            <div className="fig num">
              {formatCompact(data.sessionTokens)}
              <span className="unit">tokens</span>
            </div>
            <div className="lbl">不含缓存读取</div>
          </div>
          <div className="session-right">
            <div className="session-cost num">${data.sessionCostUsd.toFixed(2)}</div>
            <div className="lbl num">≈ 周额度 {data.weeklyQuotaPct}%</div>
          </div>
        </div>
        <div className="stats-3">
          <div>
            <div className="lbl">输入</div>
            <div className="v num">{formatCompact(data.inputTokens)}</div>
          </div>
          <div>
            <div className="lbl">输出正文</div>
            <div className="v num">{formatCompact(data.outputTokens)}</div>
            <div className="lbl num">思考 {formatCompact(data.reasoningTokens)}</div>
          </div>
          <div>
            <div className="lbl">缓存读取</div>
            <div className="v num">{formatCompact(data.cacheReadTokens)}</div>
          </div>
        </div>
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span>Token 用量</span>
          <span className="num">{usedPct.toFixed(1)}%</span>
        </div>
        {data.tokenRows.length === 0 && (
          <div className="dim" style={{ fontSize: 11, padding: '4px 0' }}>
            暂无上下文采样
          </div>
        )}
        {TOKEN_GROUPS.map((g) => {
          const rows = tokenRowsByGroup[g];
          if (rows.length === 0) return null;
          return (
            <div className="tok-group" key={g}>
              {rows.map((row) => (
                <div className="tok-row" key={row.id}>
                  <i
                    className={`mark ${row.shape === 'square' ? 'sq' : ''} ${
                      row.shape === 'ring' ? 'free' : ''
                    }`}
                    style={row.shape === 'ring' ? undefined : { background: row.color }}
                  />
                  <span>{row.label}</span>
                  <span className="tok num">{formatCompact(row.tokens)}</span>
                  <span className="p num">{row.share.toFixed(1)}%</span>
                </div>
              ))}
            </div>
          );
        })}
      </section>
    </>
  );
}
