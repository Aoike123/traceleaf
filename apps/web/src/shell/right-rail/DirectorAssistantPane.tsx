import { useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from 'react';
import { sliceWorkedTail } from '../../studios/code/CodeConversationStream.tsx';
import type {
  SpaceId,
  ThreadRecord,
  WorkflowRecord,
} from '../../contracts/os.ts';
import type { VideoFocusSelection } from '../../contracts/video-studio.ts';
import { humanizeNodeKind, humanizePhase } from '../../lib/humanize.ts';
import { ASSISTANT_SUGGESTION_TEMPLATES } from '../../lib/studio-options.ts';
import type { ComposerQueueItem } from '../Composer.tsx';
import { ChevronIcon, CloseIcon, ExternalIcon, SendArrowIcon } from '../Icons.tsx';
import type { AssistantMessage } from './formatters.ts';

export interface AssistantPaneProps {
  selection: VideoFocusSelection | null;
  projectLabel: string;
  activeThread?: ThreadRecord | null;
  workflow?: WorkflowRecord | null;
  suggestions?: readonly string[];
  messages: AssistantMessage[];
  queue: ComposerQueueItem[];
  onSend: (text: string) => Promise<boolean> | void;
  onSteerTurn?: (text: string) => Promise<boolean>;
  onCancelTurn?: () => Promise<void>;
  onForkThread?: (fromNodeId: string, title?: string) => Promise<void> | void;
  onApprovePhaseGate?: (nextPhase: string) => Promise<void> | void;
  onClearFocus?: () => void;
  onSuggestion: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onClearMessages: () => void;
  onOpenSpace: (space: SpaceId) => void;
}

export function AssistantPane({
  selection,
  projectLabel,
  activeThread,
  workflow,
  suggestions = ASSISTANT_SUGGESTION_TEMPLATES,
  messages,
  queue,
  onSend,
  onSteerTurn,
  onCancelTurn,
  onForkThread,
  onApprovePhaseGate,
  onClearFocus,
  onSuggestion,
  onRemoveQueue,
  onClearMessages,
  onOpenSpace,
}: AssistantPaneProps) {
  const [draft, setDraft] = useState('');
  const [sending, setSending] = useState(false);
  const [excludeFocus, setExcludeFocus] = useState(false);
  const [sendError, setSendError] = useState('');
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

  const latestWorkMsg = messages.findLast(
    (m) => m.role !== 'user' && (Boolean(m.reasoningText) || Boolean(m.workedSteps?.length)),
  );

  const handleLoadEarlier = (msgId: string, event: MouseEvent<HTMLButtonElement>) => {
    const scroller = event.currentTarget.closest('.assistant-log, .pane');
    if (scroller instanceof HTMLElement) {
      scrollAnchorRef.current = {
        el: scroller,
        prevScrollHeight: scroller.scrollHeight,
        prevScrollTop: scroller.scrollTop,
      };
    }
    setTailChunksByMsg((prev) => ({ ...prev, [msgId]: (prev[msgId] ?? 0) + 1 }));
  };

  const isThreadRunning =
    activeThread?.status === 'running' || messages.some((m) => m.streaming);

  const effectiveSelection = excludeFocus ? null : selection;

  const submit = async () => {
    const trimmed = draft.trim();
    if (!trimmed || sending) return;
    setSending(true);
    setSendError('');
    try {
      const sent = await (isThreadRunning && onSteerTurn ? onSteerTurn(trimmed) : onSend(trimmed));
      if (sent === false) {
        setSendError('指令未送达，请重试');
      } else {
        setDraft((current) => (current === draft ? '' : current));
      }
    } catch (error) {
      setSendError(error instanceof Error ? error.message : String(error));
    } finally {
      setSending(false);
    }
  };

  const nextGate = useMemo(() => {
    if (!workflow) return null;
    const idx = workflow.steps.findIndex((s) => s.phase === workflow.active_phase);
    if (idx >= 0 && idx + 1 < workflow.steps.length) {
      return workflow.steps[idx + 1]!.phase;
    }
    return null;
  }, [workflow]);

  return (
    <>
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          marginBottom: 8,
        }}
      >
        <span style={{ fontSize: 12.5, fontWeight: 500 }}>导演助手</span>
        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
          {isThreadRunning && onCancelTurn && (
            <button
              type="button"
              className="btn-xs"
              style={{ minHeight: 24, color: 'var(--crit-soft)' }}
              onClick={() => void onCancelTurn()}
            >
              中断
            </button>
          )}
          {activeThread?.parent_thread_id && (
            <span className="attribution-pill" title="当前处于分叉分支">
              分叉分支
            </span>
          )}
          {messages.length > 0 && (
            <button
              type="button"
              className="quiet-btn"
              onClick={onClearMessages}
            >
              清空
            </button>
          )}
          <button
            type="button"
            className="btn-xs"
            style={{ minHeight: 24 }}
            onClick={() => onOpenSpace('engines')}
            title="前往 AI 引擎设置"
          >
            AI 引擎 →
          </button>
        </div>
      </div>

      {/* 32px DirectorDock: non-destructive context attach / exclude */}
      <div
        className="assistant-ctx"
        style={{
          ...(effectiveSelection
            ? { borderColor: 'rgba(229, 154, 56, 0.45)', background: 'rgba(229, 154, 56, 0.08)' }
            : {}),
        }}
      >
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 6,
            minHeight: 32,
          }}
        >
          <span
            className="ellipsis"
            style={{
              fontWeight: 500,
              color: effectiveSelection ? 'var(--accent-bright)' : 'var(--fg)',
            }}
          >
            {effectiveSelection
              ? `附带节点 · ${effectiveSelection.label}`
              : selection
                ? `已排除节点 · ${selection.label}`
                : `当前项目 · ${projectLabel || '未选择项目'}`}
          </span>
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 4, flex: 'none' }}>
            {selection && (
              <>
                <span className="attribution-pill" style={{ borderColor: 'rgba(229, 154, 56, 0.4)' }}>
                  {humanizeNodeKind(selection.nodeKind)}
                </span>
                <button
                  type="button"
                  className="quiet-btn"
                  aria-pressed={!excludeFocus}
                  onClick={() => setExcludeFocus((v) => !v)}
                  title={excludeFocus ? '重新附带选中节点' : '暂不附带此节点（保留画布选中）'}
                >
                  {excludeFocus ? '附带' : '排除'}
                </button>
              </>
            )}
            {selection && onClearFocus && (
              <button
                type="button"
                className="icon-btn"
                onClick={onClearFocus}
                title="解除上下文锁定"
                aria-label="解除上下文锁定"
              >
                <CloseIcon size={10} />
              </button>
            )}
          </div>
        </div>
        <div className="dim">
          {effectiveSelection?.summary || '在画布或时间线点选素材/片段，即可带入精确上下文并微调属性。'}
        </div>
      </div>

      {/* Flat AssistPlanCard + PhaseGateBar */}
      {workflow && (
        <div className="assistant-ctx" style={{ marginBottom: 10 }}>
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 6,
              marginBottom: 6,
            }}
          >
            <span style={{ fontSize: 11.5, fontWeight: 500 }}>
              当前阶段：{humanizePhase(workflow.active_phase)}
            </span>
            {nextGate && onApprovePhaseGate && (
              <button
                type="button"
                className="btn-xs"
                style={{ minHeight: 24 }}
                onClick={() => void onApprovePhaseGate(nextGate)}
              >
                确认进入下一阶段（{humanizePhase(nextGate)}）
              </button>
            )}
          </div>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 4 }}>
            {workflow.steps.map((step) => (
              <span
                key={step.id}
                className="attribution-pill"
                style={{
                  borderColor:
                    step.status === 'done'
                      ? 'var(--ok)'
                      : step.status === 'in_progress'
                        ? 'var(--accent)'
                        : 'var(--line)',
                  color:
                    step.status === 'done'
                      ? 'var(--ok)'
                      : step.status === 'in_progress'
                        ? 'var(--accent-bright)'
                        : 'var(--dim)',
                }}
              >
                {step.title}
              </span>
            ))}
          </div>
        </div>
      )}

      {messages.length > 0 && (
        <div className="assistant-log" style={{ maxHeight: 280 }}>
          {messages.map((m) => (
            <div
              key={m.id}
              className={`assistant-msg ${m.role === 'user' ? 'is-user' : ''}`}
            >
              {m.focusLabel && (
                <div className="dim" style={{ fontSize: 10.5, marginBottom: 3 }}>
                  附带：{m.focusLabel}
                </div>
              )}

              {m.role !== 'user' &&
                (m.reasoningText || (m.workedSteps && m.workedSteps.length > 0)) && (() => {
                  const expanded =
                    openByMsg[m.id] ?? (Boolean(m.streaming) || m.id === latestWorkMsg?.id);
                  const tail = sliceWorkedTail(
                    m.reasoningText,
                    m.workedSteps ?? [],
                    tailChunksByMsg[m.id] ?? 0,
                  );
                  const hasEarlier = tail.hiddenReasoningChars > 0 || tail.hiddenStepCount > 0;
                  return (
                    <details className="worked-block" open={expanded} style={{ marginBottom: 6 }}>
                      <summary
                        className="worked-sum"
                        onClick={(e) => {
                          e.preventDefault();
                          setOpenByMsg((prev) => ({ ...prev, [m.id]: !expanded }));
                        }}
                      >
                        <ChevronIcon className="chev" size={10} />
                        <span>
                          已思考与执行 · {m.workedSteps?.length ?? 0} 步
                          {m.reasoningText ? ` · ${m.reasoningText.length} 字` : ''}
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
                            style={{
                              color:
                                st.ok === true
                                  ? 'var(--ok)'
                                  : st.ok === false
                                    ? 'var(--crit-soft)'
                                    : 'var(--dim)',
                            }}
                          >
                            {st.title}
                            {st.duration_ms != null ? ` (${st.duration_ms}ms)` : ''}
                            {st.detail ? ` — ${st.detail}` : ''}
                          </div>
                        ))}
                      </div>
                    </details>
                  );
                })()}

              <div style={{ whiteSpace: 'pre-wrap' }}>
                {m.text || (m.streaming ? '正在生成回复…' : '')}
              </div>

              {m.role === 'assistant' && (
                <div
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 6,
                    marginTop: 5,
                    flexWrap: 'wrap',
                  }}
                >
                  <span className="dim num" style={{ fontSize: 10, display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                    <span>
                      {[
                        m.streaming ? '实时流式输出中' : m.trackLabel,
                        m.tokensSummary,
                        m.costUsd != null ? `$${m.costUsd.toFixed(4)}` : null,
                      ]
                        .filter(Boolean)
                        .join(' · ')}
                    </span>
                    {m.costUsd != null && !m.streaming && (
                      <span className="attribution-pill" title="该轮推理账本凭证已落盘锁定">
                        已归因
                      </span>
                    )}
                  </span>
                  {onForkThread && m.nodeId && !m.streaming && (
                    <button
                      type="button"
                      className="quiet-btn"
                      onClick={() =>
                        void onForkThread(
                          m.nodeId!,
                          `${selection?.label ?? projectLabel} · 分支`,
                        )
                      }
                      title="从这条回复分叉新的独立对话分支"
                    >
                      分叉对话
                    </button>
                  )}
                </div>
              )}
            </div>
          ))}
        </div>
      )}

      <div className="assistant-suggestions">
        {suggestions.map((s) => (
          <button
            key={s}
            type="button"
            className="btn-xs assistant-suggestion"
            onClick={() => onSuggestion(s)}
            title="加入待执行指令队列"
          >
            <span className="ellipsis">{s}</span>
            <ExternalIcon />
          </button>
        ))}
      </div>

      <div className="composer" style={{ marginTop: 12 }}>
        {queue.length > 0 && (
          <div className="composer-queue">
            <div className="composer-queue-banner">
              <span>顺序待办队列（共 {queue.length} 条）</span>
            </div>
            {queue.map((q) => (
              <div className="composer-queue-row" key={q.id}>
                <span className="dim" style={{ fontSize: 10.5 }}>
                  排队
                </span>
                <span className="ellipsis" style={{ flex: 1 }}>
                  {q.text}
                </span>
                <button
                  type="button"
                  className="quiet-btn"
                  onClick={() => {
                    void onSend(q.text);
                    onRemoveQueue(q.id);
                  }}
                >
                  执行
                </button>
                <button
                  type="button"
                  className="icon-btn"
                  onClick={() => onRemoveQueue(q.id)}
                  title="移出队列"
                  aria-label="移出队列"
                >
                  <CloseIcon />
                </button>
              </div>
            ))}
          </div>
        )}
        <textarea
          className="composer-input"
          aria-label="向导演助手发送指令"
          rows={2}
          value={draft}
          placeholder={
            isThreadRunning && onSteerTurn
              ? '当前正在执行，发送将实时插话引导…'
              : '描述你的剪辑想法，附带的画布节点或时间线片段将自动带入上下文…'
          }
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.keyCode === 229) return;
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault();
              void submit();
            }
          }}
        />
        {sendError && (
          <div className="composer-error-banner" role="alert">
            <span className="ellipsis">{sendError}</span>
            <button type="button" className="btn-xs" onClick={() => void submit()}>
              重试
            </button>
          </div>
        )}
        <div className="composer-bar">
          <div className="composer-tools">
            <span className="quick-trigger">
              {effectiveSelection ? effectiveSelection.label : projectLabel || '当前项目'}
            </span>
          </div>
          <button
            type="button"
            className="composer-send"
            onClick={() => void submit()}
            title="发送"
            aria-label="发送"
            disabled={!draft.trim() || sending}
          >
            <SendArrowIcon />
          </button>
        </div>
      </div>
    </>
  );
}
