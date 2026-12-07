import { Fragment, useState, type ReactNode } from 'react';
import type { WorktreeSeedContext } from '../../lib/external-seeds.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import { ChevronIcon } from '../../shell/Icons.tsx';

export interface CodeConversationStreamProps {
  worktree: string;
  messages: ThreadTurnMessage[];
  seedContext?: WorktreeSeedContext | null;
  browserCard: ReactNode;
  browserNotice: ReactNode;
  onForkThread?: (fromNodeId: string, title?: string) => Promise<void>;
}

export function CodeConversationStream({
  worktree,
  messages,
  seedContext,
  browserCard,
  browserNotice,
  onForkThread,
}: CodeConversationStreamProps) {
  const [workedOpen, setWorkedOpen] = useState(true);
  const [openByMsg, setOpenByMsg] = useState<Record<string, boolean>>({});
  const latestUserMessage = messages.findLast((message) => message.role === 'user');

  return (
    <>
      {messages.length === 0 && seedContext && (
        <div className="stream-prompt-bubble">{seedContext.prompt}</div>
      )}
      {!latestUserMessage && browserCard}
      {browserNotice}
      {messages.length === 0 && seedContext && (
        <div className="worked-block">
          <button
            type="button"
            className="worked-sum"
            aria-expanded={workedOpen}
            onClick={() => setWorkedOpen((v) => !v)}
            style={{ width: '100%' }}
          >
            <ChevronIcon className="chev" size={12} />
            <span>{seedContext.workedSummary}</span>
            <span className="dim num" style={{ marginLeft: 'auto' }}>
              {seedContext.workedMeta}
            </span>
          </button>
          {workedOpen && (
            <div className="worked-body">
              {seedContext.workedSteps.map((s) => (
                <div key={s.id} style={s.tone === 'ok' ? { color: 'var(--ok)' } : undefined}>
                  {s.text}
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {messages.map((m) => {
        if (m.role === 'user') {
          return (
            <Fragment key={m.id}>
              <div className="stream-prompt-bubble">
                <div>{m.text}</div>
                {(m.focusLabel || m.trackLabel) && (
                  <div className="dim num" style={{ fontSize: 10.5, marginTop: 3 }}>
                    {[m.focusLabel, m.trackLabel].filter(Boolean).join(' · ')}
                  </div>
                )}
              </div>
              {m === latestUserMessage && browserCard}
            </Fragment>
          );
        }

        const hasWork = Boolean(m.reasoningText) || m.workedSteps.length > 0;
        const expanded = openByMsg[m.id] ?? m.workedSteps.length > 0;

        return (
          <div key={m.id} style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
            {hasWork && (
              <div className="worked-block">
                <button
                  type="button"
                  className="worked-sum"
                  aria-expanded={expanded}
                  onClick={() => setOpenByMsg((prev) => ({ ...prev, [m.id]: !expanded }))}
                  style={{ width: '100%' }}
                >
                  <ChevronIcon className="chev" size={12} />
                  <span>
                    思考与执行 · {m.workedSteps.length} 步
                    {m.reasoningText ? ` · ${m.reasoningText.length} 字` : ''}
                    {m.streaming ? '（实时更新中）' : ''}
                  </span>
                </button>
                {expanded && (
                  <div className="worked-body">
                    {m.reasoningText && (
                      <div className="dim" style={{ whiteSpace: 'pre-wrap' }}>
                        {m.reasoningText}
                      </div>
                    )}
                    {m.workedSteps.map((st) => (
                      <div
                        key={st.id}
                        style={
                          st.ok === true
                            ? { color: 'var(--ok)' }
                            : st.ok === false
                              ? { color: 'var(--crit-soft)' }
                              : undefined
                        }
                      >
                        {st.title}
                        {st.duration_ms != null ? ` (${st.duration_ms}ms)` : ''}
                        {st.detail ? ` · ${st.detail}` : ''}
                        {st.wrote_targets && st.wrote_targets.length > 0
                          ? ` → ${st.wrote_targets.join(', ')}`
                          : ''}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}

            <div className="stream-reply-note" style={{ maxWidth: '100%' }}>
              <div style={{ color: 'var(--fg)', whiteSpace: 'pre-wrap' }}>
                {m.text || (m.streaming ? '正在生成回复…' : '')}
              </div>
              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 8,
                  marginTop: 6,
                }}
              >
                <span className="dim num" style={{ fontSize: 10.5 }}>
                  {[
                    m.streaming ? '实时流式输出中' : m.trackLabel,
                    m.tokensSummary,
                    m.costUsd != null ? `$${m.costUsd.toFixed(4)}` : null,
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                </span>
                {onForkThread && m.nodeId && !m.streaming && (
                  <button
                    type="button"
                    className="btn-xs"
                    style={{ minHeight: 24 }}
                    onClick={() => void onForkThread(m.nodeId, `${worktree} · 分叉`)}
                  >
                    分叉对话
                  </button>
                )}
              </div>
            </div>
          </div>
        );
      })}
    </>
  );
}
