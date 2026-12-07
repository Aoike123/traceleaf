import { Fragment, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from 'react';
import type { WorktreeSeedContext } from '../../lib/external-seeds.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import { ChevronIcon } from '../../shell/Icons.tsx';

export const WORKED_TAIL_CHAR_LIMIT = 1200;
export const WORKED_TAIL_STEP_LIMIT = 8;

export function sliceWorkedTail<T>(
  reasoningText: string | undefined,
  steps: ReadonlyArray<T>,
  extraChunks = 0,
): {
  visibleReasoning: string;
  hiddenReasoningChars: number;
  visibleSteps: T[];
  hiddenStepCount: number;
} {
  const charBudget = WORKED_TAIL_CHAR_LIMIT * (1 + extraChunks);
  const stepBudget = WORKED_TAIL_STEP_LIMIT * (1 + extraChunks);

  const rawText = reasoningText ?? '';
  let visibleReasoning = rawText;
  let hiddenReasoningChars = 0;
  if (rawText.length > charBudget) {
    let startIdx = rawText.length - charBudget;
    const nl = rawText.indexOf('\n', startIdx);
    if (nl !== -1 && nl - startIdx < 80) startIdx = nl + 1;
    hiddenReasoningChars = startIdx;
    visibleReasoning = rawText.slice(startIdx);
  }

  let visibleSteps = [...steps];
  let hiddenStepCount = 0;
  if (steps.length > stepBudget) {
    hiddenStepCount = steps.length - stepBudget;
    visibleSteps = steps.slice(hiddenStepCount);
  }

  return {
    visibleReasoning,
    hiddenReasoningChars,
    visibleSteps,
    hiddenStepCount,
  };
}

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
  const [tailChunksByMsg, setTailChunksByMsg] = useState<Record<string, number>>({});
  const scrollAnchorRef = useRef<{
    el: HTMLElement;
    prevScrollHeight: number;
    prevScrollTop: number;
  } | null>(null);

  useLayoutEffect(() => {
    const pending = scrollAnchorRef.current;
    if (!pending) return;
    scrollAnchorRef.current = null;
    const delta = pending.el.scrollHeight - pending.prevScrollHeight;
    if (delta !== 0) {
      pending.el.scrollTop = pending.prevScrollTop + delta;
    }
  }, [tailChunksByMsg]);

  const latestUserMessage = messages.findLast((message) => message.role === 'user');
  const latestWorkMsg = messages.findLast(
    (message) =>
      message.role !== 'user' && (Boolean(message.reasoningText) || message.workedSteps.length > 0),
  );

  const handleLoadEarlier = (msgId: string, event: MouseEvent<HTMLButtonElement>) => {
    const scroller = event.currentTarget.closest('.detail-scroll, .assistant-log');
    if (scroller instanceof HTMLElement) {
      scrollAnchorRef.current = {
        el: scroller,
        prevScrollHeight: scroller.scrollHeight,
        prevScrollTop: scroller.scrollTop,
      };
    }
    setTailChunksByMsg((prev) => ({ ...prev, [msgId]: (prev[msgId] ?? 0) + 1 }));
  };

  return (
    <>
      {messages.length === 0 && seedContext && (
        <div className="stream-prompt-bubble">{seedContext.prompt}</div>
      )}
      {!latestUserMessage && browserCard}
      {browserNotice}
      {messages.length === 0 && seedContext && (
        <details className="worked-block" open={workedOpen}>
          <summary
            className="worked-sum"
            onClick={(e) => {
              e.preventDefault();
              setWorkedOpen((v) => !v);
            }}
            style={{ width: '100%' }}
          >
            <ChevronIcon className="chev" size={12} />
            <span>{seedContext.workedSummary}</span>
            <span className="dim num" style={{ marginLeft: 'auto' }}>
              {seedContext.workedMeta}
            </span>
          </summary>
          <div className="worked-body">
            {seedContext.workedSteps.map((s) => (
              <div key={s.id} style={s.tone === 'ok' ? { color: 'var(--ok)' } : undefined}>
                {s.text}
              </div>
            ))}
          </div>
        </details>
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
        const expanded = openByMsg[m.id] ?? (Boolean(m.streaming) || m.id === latestWorkMsg?.id);
        const tail = hasWork
          ? sliceWorkedTail(m.reasoningText, m.workedSteps, tailChunksByMsg[m.id] ?? 0)
          : null;
        const hasEarlier =
          tail !== null && (tail.hiddenReasoningChars > 0 || tail.hiddenStepCount > 0);

        return (
          <div key={m.id} style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
            {hasWork && tail && (
              <details className="worked-block" open={expanded}>
                <summary
                  className="worked-sum"
                  onClick={(e) => {
                    e.preventDefault();
                    setOpenByMsg((prev) => ({ ...prev, [m.id]: !expanded }));
                  }}
                  style={{ width: '100%' }}
                >
                  <ChevronIcon className="chev" size={12} />
                  <span>
                    思考与执行 · {m.workedSteps.length} 步
                    {m.reasoningText ? ` · ${m.reasoningText.length} 字` : ''}
                    {m.streaming ? '（实时更新中）' : ''}
                  </span>
                </summary>
                <div className="worked-body">
                  {hasEarlier && (
                    <button
                      type="button"
                      className="quiet-btn"
                      style={{ alignSelf: 'flex-start', paddingInline: 0 }}
                      onClick={(e) => handleLoadEarlier(m.id, e)}
                    >
                      加载更早（剩余
                      {tail.hiddenStepCount > 0 ? ` ${tail.hiddenStepCount} 步` : ''}
                      {tail.hiddenReasoningChars > 0 ? ` ${tail.hiddenReasoningChars} 字` : ''}）
                    </button>
                  )}
                  {tail.visibleReasoning && (
                    <div className="dim" style={{ whiteSpace: 'pre-wrap' }}>
                      {tail.visibleReasoning}
                    </div>
                  )}
                  {tail.visibleSteps.map((st) => (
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
              </details>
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
