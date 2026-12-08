import type { VideoTurnObserver } from '../../contracts/video-studio.ts';
/**
 * Director Assistant Pane (shared inside VideoRightInspector):
 * - No fixed `maxHeight: 280` clamp — naturally fills flex viewport height.
 * - Inline `AttentionItem` & `ambiguous_alert` fail-closed confirmation cards.
 * - Uses unified `Composer` (ComboHub / Engine Track & Model / Effort quick switches).
 */
import { useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from 'react';
import type { AssistantFocusMode } from '../../app/hooks/threadStreamingReducer.ts';
import { useOptionalWorkbench } from '../../app/WorkbenchContext.tsx';
import type { ThreadRecord, WorkflowRecord } from '../../contracts/os.ts';
import type { VideoFocusSelection } from '../../contracts/video-studio.ts';
import { filterScopedPendingAttentions } from '../../lib/bridge/attention-cards.ts';
import { humanizeNodeKind, humanizePhase } from '../../lib/humanize.ts';
import { ASSISTANT_SUGGESTION_TEMPLATES } from '../../lib/studio-options.ts';
import { sliceWorkedTail } from '../../studios/code/CodeConversationStream.tsx';
import { buildComposerDraftKey, Composer, type ComposerQueueItem } from '../Composer.tsx';
import { ChevronIcon, CloseIcon, ExternalIcon } from '../Icons.tsx';
import { InlineAttentionCards } from '../InlineAttentionCards.tsx';
import type { AssistantMessage } from './formatters.ts';

export interface AssistantPaneProps {
  selection: VideoFocusSelection | null;
  projectLabel: string;
  workspaceId?: string;
  activeThread?: ThreadRecord | null;
  workflow?: WorkflowRecord | null;
  suggestions?: readonly string[];
  messages: AssistantMessage[];
  queue: ComposerQueueItem[];
  onSend: (
    text: string,
    focus?: VideoFocusSelection | null,
    focusMode?: AssistantFocusMode,
    observer?: VideoTurnObserver,
  ) => Promise<boolean> | void;
  onSteerTurn?: (text: string, pinnedThreadId?: string) => Promise<{ ok: boolean; error?: string }>;
  onCancelTurn?: () => Promise<void>;
  onForkThread?: (fromNodeId: string, title?: string) => Promise<void> | void;
  onApprovePhaseGate?: (nextPhase: string) => Promise<{ ok: boolean; error?: string } | void> | void;
  onClearFocus?: () => void;
  onSuggestion: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onRetryQueueHead?: () => void;
  onDispatchQueueHead?: () => void;
  onClearMessages: () => void;
  onOpenEngines?: () => void;
}

export function AssistantPane({
  selection,
  projectLabel,
  workspaceId,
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
  onRetryQueueHead,
  onDispatchQueueHead,
  onClearMessages,
  onOpenEngines,
}: AssistantPaneProps) {
  const wb = useOptionalWorkbench();
  const isEn = wb?.lang === 'en';
  const [excludeFocus, setExcludeFocus] = useState(false);
  const [phaseGateBusy, setPhaseGateBusy] = useState(false);
  const [phaseGateError, setPhaseGateError] = useState('');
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

  const inlineAttentions = useMemo(
    () =>
      filterScopedPendingAttentions({
        pendingItems: wb?.pendingItems,
        resolvedApprovals: wb?.resolvedApprovals ?? {},
        studioId: 'video',
        workspaceId: workspaceId ?? workflow?.workspace_id ?? activeThread?.workspace_id,
        threadId: activeThread?.id ?? null,
      }),
    [activeThread?.id, activeThread?.workspace_id, wb?.pendingItems, wb?.resolvedApprovals, workflow?.workspace_id, workspaceId],
  );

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
        <span style={{ fontSize: 12.5, fontWeight: 500 }}>{isEn ? 'Director Assistant' : '导演助手'}</span>
        <div className="action-row" style={{ flex: 'none' }}>
          {isThreadRunning && onCancelTurn && (
            <button
              type="button"
              className="btn-danger is-compact"
              onClick={() => void onCancelTurn()}
            >
              {isEn ? 'Abort' : '中断'}
            </button>
          )}
          {activeThread?.parent_thread_id && (
            <span className="attribution-pill" title={isEn ? 'Currently on a forked branch' : '当前处于分叉分支'}>
              {isEn ? 'Forked' : '分叉分支'}
            </span>
          )}
          {messages.length > 0 && (
            <button type="button" className="btn-ghost is-compact" onClick={onClearMessages}>
              {isEn ? 'Clear' : '清空'}
            </button>
          )}
          {onOpenEngines && (
            <button
              type="button"
              className="btn-inst is-compact"
              onClick={onOpenEngines}
              title={isEn ? 'Open Engine Pools' : '前往引擎接入'}
            >
              {isEn ? 'Engines' : '引擎接入'}
            </button>
          )}
        </div>
      </div>

      <InlineAttentionCards
        items={inlineAttentions}
        onResolve={wb?.actions.handleResolveApproval}
        compactText
      />

      {/* DirectorDock: non-destructive context attach / exclude */}
      <div className={`assistant-ctx${effectiveSelection ? ' is-focused' : ''}`}>
        <div className="assistant-ctx-top">
          <span className="ellipsis assistant-ctx-label">
            {effectiveSelection
              ? isEn
                ? `Attached Node · ${effectiveSelection.label}`
                : `附带节点 · ${effectiveSelection.label}`
              : selection
                ? isEn
                  ? `Excluded Node · ${selection.label}`
                  : `已排除节点 · ${selection.label}`
                : isEn
                  ? `Project · ${projectLabel || 'No Project'}`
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
                  {excludeFocus ? (isEn ? 'Attach' : '附带') : isEn ? 'Exclude' : '排除'}
                </button>
              </>
            )}
            {selection && onClearFocus && (
              <button
                type="button"
                className="icon-btn"
                onClick={onClearFocus}
                title={isEn ? 'Clear context focus' : '解除上下文锁定'}
                aria-label={isEn ? 'Clear context focus' : '解除上下文锁定'}
              >
                <CloseIcon size={10} />
              </button>
            )}
          </div>
        </div>
        <div className="dim">
          {effectiveSelection?.summary ||
            (isEn
              ? 'Select a node or timeline clip to attach context and adjust properties.'
              : '在画布或时间线点选素材/片段，即可带入精确上下文并微调属性。')}
        </div>
      </div>

      {workflow && (
        <div className="assistant-ctx">
          <div className="assistant-ctx-top" style={{ marginBottom: 6 }}>
            <span style={{ fontSize: 11.5, fontWeight: 500 }}>
              {isEn
                ? `Phase: ${humanizePhase(workflow.active_phase)}`
                : `当前阶段：${humanizePhase(workflow.active_phase)}`}
            </span>
            {nextGate && onApprovePhaseGate && (
              <button
                type="button"
                className="btn-inst is-compact"
                disabled={phaseGateBusy}
                onClick={() => {
                  if (phaseGateBusy) return;
                  setPhaseGateBusy(true);
                  setPhaseGateError('');
                  void Promise.resolve(onApprovePhaseGate(nextGate))
                    .then((res) => {
                      if (res && typeof res === 'object' && res.ok === false) {
                        setPhaseGateError(
                          res.error ||
                            (isEn
                              ? 'Phase gate approval is not ready yet'
                              : '当前阶段审批门禁尚未就绪'),
                        );
                      }
                    })
                    .catch((err) => {
                      setPhaseGateError(err instanceof Error ? err.message : String(err));
                    })
                    .finally(() => {
                      setPhaseGateBusy(false);
                    });
                }}
              >
                {phaseGateBusy
                  ? isEn
                    ? 'Confirming…'
                    : '审批确认中…'
                  : isEn
                    ? `Advance to ${humanizePhase(nextGate)}`
                    : `进入 ${humanizePhase(nextGate)}`}
              </button>
            )}
          </div>
          {phaseGateError && (
            <div role="alert" className="error-banner" style={{ marginBottom: 6, fontSize: 11 }}>
              <span>{phaseGateError}</span>
            </div>
          )}
          <div className="assistant-phase-list">
            {workflow.steps.map((step) => (
              <span
                key={step.id}
                className="attribution-pill assistant-phase-pill"
                data-status={step.status}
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
              <div className="assistant-msg-focus">
                {isEn ? `Attached: ${m.focusLabel}` : `附带：${m.focusLabel}`}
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
                        {isEn
                          ? `Thought & Executed · ${m.workedSteps?.length ?? 0} steps${m.reasoningText ? ` · ${m.reasoningText.length} chars` : ''}`
                          : `已思考与执行 · ${m.workedSteps?.length ?? 0} 步${m.reasoningText ? ` · ${m.reasoningText.length} 字` : ''}`}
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
                          {isEn
                            ? `Load earlier (${tail.hiddenStepCount > 0 ? `${tail.hiddenStepCount} steps` : ''}${tail.hiddenStepCount > 0 && tail.hiddenReasoningChars > 0 ? ', ' : ''}${tail.hiddenReasoningChars > 0 ? `${tail.hiddenReasoningChars} chars` : ''} remaining)`
                            : `加载更早（剩余${tail.hiddenStepCount > 0 ? ` ${tail.hiddenStepCount} 步` : ''}${tail.hiddenReasoningChars > 0 ? ` ${tail.hiddenReasoningChars} 字` : ''}）`}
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
              {m.text || (m.streaming ? (isEn ? 'Generating reply…' : '正在生成回复…') : '')}
            </div>

            {m.role === 'assistant' && (
              <div className="assistant-msg-foot">
                <span className="assistant-msg-meta num">
                  <span>
                    {[
                      m.streaming ? (isEn ? 'Streaming response' : '实时流式输出中') : m.trackLabel,
                      m.tokensSummary,
                      m.costUsd != null ? `$${m.costUsd.toFixed(4)}` : null,
                    ]
                      .filter(Boolean)
                      .join(' · ')}
                  </span>
                  {m.costUsd != null && !m.streaming && (
                    <span
                      className="attribution-pill"
                      title={isEn ? 'Ledger attribution recorded for this turn' : '该轮推理账本凭证已落盘锁定'}
                    >
                      {isEn ? 'Attributed' : '已归因'}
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
                        `${selection?.label ?? projectLabel} · ${isEn ? 'Branch' : '分支'}`,
                      )
                    }
                    title={isEn ? 'Fork a new conversation branch from this message' : '从这条回复分叉新的独立对话分支'}
                  >
                    {isEn ? 'Fork Branch' : '分叉对话'}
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
            title={isEn ? 'Add to queued follow-ups' : '加入待执行指令队列'}
          >
            <span className="ellipsis">{s}</span>
            <ExternalIcon />
          </button>
        ))}
      </div>

      <div style={{ marginTop: 8 }}>
        <Composer
          draftKey={buildComposerDraftKey({
            studioId: 'video',
            workspaceId: workspaceId ?? wb?.activeWorkspaceId ?? activeThread?.workspace_id ?? null,
            employeeId: wb?.activeEmployee?.id ?? activeThread?.employee_id ?? null,
            threadId: activeThread?.id ?? null,
          })}
          targetLabel={[wb?.activeEmployee?.name, projectLabel, activeThread?.title]
            .filter(Boolean)
            .join(' · ')}
          threadId={activeThread?.id ?? null}
          narrowRail
          writeToolLocked={activeThread?.status === 'blocked'}
          placeholder={
            isEn
              ? isThreadRunning && onSteerTurn
                ? 'Running — send a live steer…'
                : 'Describe your edit idea; selected canvas node is attached automatically…'
              : isThreadRunning && onSteerTurn
                ? '当前正在执行，发送将实时插话引导…'
                : '描述你的剪辑想法，选中的画布节点将自动带入上下文…'
          }
          queue={queue}
          model={wb?.model ?? ''}
          effort={wb?.effort ?? 'high'}
          modelOptions={wb?.availableModels}
          effortOptions={wb?.effortOptions}
          sendIntent={isThreadRunning && onSteerTurn ? 'steer' : 'send'}
          onSend={(() => {
            if (isThreadRunning && onSteerTurn) {
              const pinnedThreadId = activeThread?.id;
              return (text: string) => onSteerTurn(text, pinnedThreadId);
            }
            const pinnedFocus = excludeFocus ? null : selection;
            const pinnedFocusMode: AssistantFocusMode = excludeFocus ? 'explicitNone' : 'inherit';
            return async (text: string) => {
              let threadId = activeThread?.id;
              let error: string | undefined;
              let focusJson: Record<string, unknown> | undefined;
              const ok = await onSend(text, pinnedFocus, pinnedFocusMode, {
                onResolved(id, focus) { threadId = id; focusJson = focus; },
                onError(message) { error = message; },
              });
              if (ok !== false || !threadId || !wb) return { ok: ok !== false, error };
              const target = { studioId: 'video', threadId, scopeKey: threadId,
                workspaceId: workspaceId ?? wb.activeWorkspaceId,
                employeeId: wb.activeEmployee?.id ?? null, roleId: wb.activeEmployee?.role_id ?? null,
                isolationRef: null, focusJson };
              return { ok, error, threadId, draftKey: buildComposerDraftKey(target),
                retry: (next: string) => wb.actions.dispatchQueuedTurn({ ...target, text: next }) };

            };
          })()}
          onAddQueue={onSuggestion}
          onRemoveQueue={onRemoveQueue}
          onRetryQueueHead={onRetryQueueHead}
          onDispatchQueueHead={onDispatchQueueHead}
          onChangeModel={(val) => wb?.setModel(val)}
          onChangeEffort={(val) => wb?.setEffort(val)}
        />
      </div>
    </div>
  );
}
