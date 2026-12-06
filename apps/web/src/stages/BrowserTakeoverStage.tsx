import { useState } from 'react';
import type { BrowserHandoffFixture, SpaceId } from '../lib/workspace-fixtures.ts';
import { CursorIcon, NavBackIcon, NavForwardIcon, RefreshIcon } from '../shell/Icons.tsx';

export type BrowserState = 'paused_handoff' | 'human_takeover' | 'agent';

export interface BrowserTakeoverStageProps {
  fixture: BrowserHandoffFixture;
  state: BrowserState;
  captureCount: number;
  onChangeState: (state: BrowserState) => void;
  onContinue: () => void;
  onCapture: () => void;
  onOpenSpace: (space: SpaceId) => void;
}

const STATE_LABEL: Record<BrowserState, string> = {
  paused_handoff: 'paused_handoff · 等待人工登录确认',
  human_takeover: 'human_takeover · 人工接管中',
  agent: 'agent · 已交还 AI 继续执行',
};

const CURSOR_LABEL: Record<BrowserState, string> = {
  paused_handoff: 'paused_handoff · 待用户确认',
  human_takeover: 'human_takeover · 你正在操作',
  agent: 'agent · AI 恢复巡航',
};

export function BrowserTakeoverStage({
  fixture,
  state,
  captureCount,
  onChangeState,
  onContinue,
  onCapture,
  onOpenSpace,
}: BrowserTakeoverStageProps) {
  const [navInput, setNavInput] = useState(fixture.url);

  const dotClass =
    state === 'agent' ? 'is-ok' : state === 'human_takeover' ? 'is-crit' : 'is-warn';

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <div style={{ display: 'flex', alignItems: 'baseline', minWidth: 0 }}>
            <span className="detail-bar-title">实时浏览器接管</span>
            <span className="detail-bar-sub mono">{fixture.sessionLabel}</span>
          </div>
          <span className="detail-bar-status">
            <span className={`sdot ${dotClass}`} aria-hidden="true" />
            <span>{STATE_LABEL[state]}</span>
          </span>
        </div>
      </div>

      <div className="detail-scroll">
        <div className="detail-stream-col">
          <div className="browser-card">
            <div className="browser-handoff-banner">
              <span className="ellipsis">
                <strong>等待登录与账号确认</strong> — AI 停在用量校验页，人工完成后点击右侧按钮交还控制权
              </span>
              <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6, flex: 'none' }}>
                <div className="browser-state-seg" role="group" aria-label="接管状态">
                  {(
                    [
                      ['paused_handoff', '待接管'],
                      ['human_takeover', '人工中'],
                      ['agent', 'AI 巡航'],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      className="pill"
                      aria-selected={state === id}
                      onClick={() => onChangeState(id)}
                    >
                      {label}
                    </button>
                  ))}
                </div>
                <button type="button" className="btn-accent-xs" onClick={onContinue}>
                  {state === 'agent' ? '交还完成' : '确认并交还 AI'}
                </button>
              </div>
            </div>

            <div className="browser-toolbar">
              <span className="dim" style={{ display: 'inline-flex', gap: 4 }}>
                <span className="icon-btn" title="后退" aria-hidden="true">
                  <NavBackIcon />
                </span>
                <span className="icon-btn" title="前进" aria-hidden="true">
                  <NavForwardIcon />
                </span>
                <span className="icon-btn" title="刷新" aria-hidden="true">
                  <RefreshIcon />
                </span>
              </span>
              <input
                className="browser-nav-input"
                value={navInput}
                onChange={(e) => setNavInput(e.target.value)}
                aria-label="地址栏"
              />
              <button
                type="button"
                className="btn-xs"
                style={{ height: 21, fontSize: 10.5 }}
                onClick={onCapture}
              >
                截图入对话{captureCount > 0 ? ` · ${captureCount}` : ''}
              </button>
            </div>

            <div className="browser-full-vp">
              <div
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  alignItems: 'center',
                  borderBottom: '1px solid rgba(255,255,255,0.08)',
                  paddingBottom: 12,
                }}
              >
                <div>
                  <div style={{ fontSize: 15, fontWeight: 600, color: '#eef1f5' }}>
                    Organization Usage &amp; Rate Limits
                  </div>
                  <div style={{ fontSize: 12, color: '#8b93a0' }}>
                    meridian-personal-org · Billing Period Dec 2026
                  </div>
                </div>
                <button
                  type="button"
                  className="btn-accent-xs"
                  onClick={() => onOpenSpace('ceo')}
                >
                  同步凭据
                </button>
              </div>

              <div style={{ display: 'grid', gridTemplateColumns: 'repeat(3,1fr)', gap: 12 }}>
                {fixture.metrics.map((m) => (
                  <div
                    key={m.label}
                    style={{
                      padding: 14,
                      border: '1px solid rgba(255,255,255,0.08)',
                      borderRadius: 8,
                      background: 'rgba(255,255,255,0.02)',
                    }}
                  >
                    <div className="dim" style={{ fontSize: 11 }}>
                      {m.label}
                    </div>
                    <div
                      className="num"
                      style={{
                        fontSize: m.tone === 'ok' ? 15 : 22,
                        fontWeight: 600,
                        marginTop: m.tone === 'ok' ? 8 : 4,
                        color: m.tone === 'ok' ? 'var(--ok)' : undefined,
                      }}
                    >
                      {m.value}
                    </div>
                  </div>
                ))}
              </div>

              <div
                style={{
                  marginTop: 4,
                  padding: 16,
                  border: '1px dashed rgba(255,255,255,0.14)',
                  borderRadius: 8,
                  background: 'rgba(255,255,255,0.015)',
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 16,
                  position: 'relative',
                  marginBottom: 26,
                }}
              >
                <div>
                  <div style={{ fontSize: 13, fontWeight: 500, color: '#eef1f5' }}>
                    {fixture.confirmTitle}
                  </div>
                  <div style={{ fontSize: 11.5, color: '#8b93a0', marginTop: 3 }}>
                    {fixture.confirmDetail}
                  </div>
                </div>
                <button type="button" className="btn-accent-xs" onClick={onContinue}>
                  确认完成并交还 AI
                </button>

                {/* Live cursor overlay — anchored outside the CTA row so it never overlaps it */}
                <div
                  className="browser-live-cursor"
                  style={{ position: 'absolute', right: 18, bottom: -24 }}
                >
                  <CursorIcon size={18} />
                  <span className="browser-cursor-pill">{CURSOR_LABEL[state]}</span>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}
