/**
 * Director Assistant Pane (shared inside VideoRightInspector):
 * - No fixed `maxHeight: 280` clamp — naturally fills flex viewport height.
 * - Inline `AttentionItem` & `ambiguous_alert` fail-closed confirmation cards.
 * - Uses unified `Composer` (ComboHub / Engine Track & Model / Effort quick switches).
 */
import { useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from 'react';
import { useOptionalWorkbench } from '../../app/WorkbenchContext.tsx';
import type {
  ThreadRecord,
  WorkflowRecord,
} from '../../contracts/os.ts';
import type { VideoFocusSelection } from '../../contracts/video-studio.ts';
import { humanizeNodeKind, humanizePhase } from '../../lib/humanize.ts';
import { ASSISTANT_SUGGESTION_TEMPLATES } from '../../lib/studio-options.ts';
import { sliceWorkedTail } from '../../studios/code/CodeConversationStream.tsx';
import { Composer, type ComposerQueueItem } from '../Composer.tsx';
import { ChevronIcon, CloseIcon, ExternalIcon } from '../Icons.tsx';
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
  onOpenEngines?: () => void;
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
  onOpenEngines,
}: AssistantPaneProps) {
  const wb = useOptionalWorkbench();
  const [excludeFocus, setExcludeFocus] = useState(false);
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

  const inlineAttentions = useMemo(() => {
    if (!wb?.pendingItems) return [];
    return wb.pendingItems.filter(
      (item) =>
        item.status === 'pending' &&
        !wb.resolvedApprovals[item.id] &&
        (item.studio_id === 'video' ||
          item.kind === 'ambiguous_alert' ||
          (activeThread?.id && item.thread_id === activeThread.id)),
    );
  }, [activeThread?.id, wb?.pendingItems, wb?.resolvedApprovals]);

  const nextGate = useMemo(() => {
    if (!workflow) return null;
    const idx = workflow.steps.findIndex((s) => s.phase === workflow.active_phase);
    if (idx >= 0 && idx + 1 < workflow.steps.length) {
      return workflow.steps[idx + 1]!.phase;
    }
    return null;
  }, [workflow]);

  return (
    <div className="assistant-flex-root">
      <div className="assistant-head-row">
        <span style={{ fontSize: 12.5, fontWeight: 500 }}>导演助手</span>
        <div className="action-row" style={{ flex: 'none' }}>
          {isThreadRunning && onCancelTurn && (
            <button
              type="button"
              className="btn-danger is-compact"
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
            <button type="button" className="btn-ghost is-compact" onClick={onClearMessages}>
              清空
            </button>
          )}
          {onOpenEngines && (
            <button
              type="button"
              className="btn-inst is-compact"
              onClick={onOpenEngines}
              title="前往引擎接入"
            >
              引擎接入
            </button>
          )}
        </div>
      </div>

      {inlineAttentions.map((item) => (
        <div
          key={item.id}
          role="alert"
          className={`inline-attention-card ${
            item.kind === 'ambiguous_alert' ? 'is-ambiguous' : ''
          }`}
        >
          <div className="inline-attention-head">
            <span
              className={`sdot ${item.kind === 'ambiguous_alert' ? 'is-crit' : 'is-warn'}`}
              aria-hidden="true"
            />
            <strong>
              {typeof item.payload_json?.title === 'string' && item.payload_json.title
                ? item.payload_json.title
                : item.kind === 'ambiguous_alert'
                  ? '状态未明安全锁定'
                  : '待人工确认'}
            </strong>
          </div>
          <p className="dim" style={{ fontSize: 11.5, margin: '4px 0 8px' }}>
            {item.summary}
          </p>
          <div className="action-row">
            <button
              type="button"
              className="btn-ink is-compact"
              onClick={() =>
                wb?.actions.handleResolveApproval(item.id, '已确认放行继续', {
                  approved: true,
                  verified: true,
                })
              }
            >
              确认继续
            </button>
            <button
              type="button"
              className="btn-ghost is-compact"
              onClick={() =>
                wb?.actions.handleResolveApproval(item.id, '已拒绝取消', {
                  approved: false,
                  verified: false,
                })
              }
            >
              取消
            </button>
          </div>
        </div>
      ))}

      {/* DirectorDock: non-destructive context attach / exclude */}
      <div
        className="assistant-ctx"
        style={
          effectiveSelection
            ? { borderColor: 'rgba(229, 154, 56, 0.45)', background: 'rgba(229, 154, 56, 0.08)' }
            : undefined
        }
      >
        <div className="assistant-ctx-top">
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
          <div className="action-row" style={{ flex: 'none' }}>
            {selection && (
              <>
                <span className="attribution-pill" style={{ borderColor: 'rgba(229, 154, 56, 0.4)' }}>
                  {humanizeNodeKind(selection.nodeKind)}
                </span>
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  aria-pressed={!excludeFocus}
                  onClick={() => setExcludeFocus((v) => !v)}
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

      {workflow && (
        <div className="assistant-ctx">
          <div className="assistant-ctx-top" style={{ marginBottom: 6 }}>
            <span style={{ fontSize: 11.5, fontWeight: 500 }}>
              当前阶段：{humanizePhase(workflow.active_phase)}
            </span>
            {nextGate && onApprovePhaseGate && (
              <button
                type="button"
                className="btn-inst is-compact"
                onClick={() => void onApprovePhaseGate(nextGate)}
              >
                进入 {humanizePhase(nextGate)}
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

      <div className="assistant-log">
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
              (m.reasoningText || (m.workedSteps && m.workedSteps.length > 0)) &&
              (() => {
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
                          className="btn-ghost is-compact"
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
              <div className="assistant-msg-foot">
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
                    className="btn-ghost is-compact"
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

      <div className="assistant-suggestions">
        {suggestions.slice(0, 3).map((s) => (
          <button
            key={s}
            type="button"
            className="btn-inst is-compact assistant-suggestion"
            onClick={() => onSuggestion(s)}
            title="加入待执行指令队列"
          >
            <span className="ellipsis">{s}</span>
            <ExternalIcon />
          </button>
        ))}
      </div>

      <div style={{ marginTop: 8 }}>
        <Composer
          draftKey={`video-assistant:${projectLabel}`}
          threadId={activeThread?.id ?? null}
          writeToolLocked={activeThread?.status === 'blocked'}
          placeholder={
            isThreadRunning && onSteerTurn
              ? '当前正在执行，发送将实时插话引导…'
              : '描述你的剪辑想法，选中的画布节点将自动带入上下文…'
          }
          queue={queue}
          model={wb?.model ?? ''}
          effort={wb?.effort ?? 'high'}
          modelOptions={wb?.availableModels}
          effortOptions={wb?.effortOptions}
          onSend={async (text) => {
            const ok = await (isThreadRunning && onSteerTurn ? onSteerTurn(text) : onSend(text));
            return ok !== false;
          }}
          onAddQueue={onSuggestion}
          onRemoveQueue={onRemoveQueue}
          onChangeModel={(val) => wb?.setModel(val)}
          onChangeEffort={(val) => wb?.setEffort(val)}
        />
      </div>
    </div>
  );
}
