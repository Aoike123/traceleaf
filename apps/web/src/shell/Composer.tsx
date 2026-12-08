import { useMemo } from 'react';
import { createPortal } from 'react-dom';
import {
  buildComposerDraftKey,
  computeComposerPopoverPosition,
  deriveComposerPillMeta,
  formatCascadeSourceLabel,
  inferActiveTrackMode,
  summarizeComposerQueue,
  type CascadeSourceKind,
  type ComposerPillMeta,
  type ComposerQueueSummary,
  type ComputedPopoverPosition,
  type PopoverAnchorRect,
} from './composerMeta.ts';
import { humanizeEffort, humanizeExecutionBaseline } from '../lib/humanize.ts';
import { ChevronIcon, CloseIcon, HubIcon, PlusIcon, SendArrowIcon } from './Icons.tsx';
import { getOrCreateDarkroomPortalRoot } from './shellTelemetryHelpers.ts';
import { ComposerPopover } from './ComposerPopover.tsx';
import { useComposerState } from './useComposerState.ts';
import { useComposerControls } from './useComposerControls.ts';
import type { ComposerProps } from './composerTypes.ts';
export type { ComposerProps, ComposerQueueItem, ComposerSendResult } from './composerTypes.ts';
export {
  buildComposerDraftKey,
  computeComposerPopoverPosition,
  deriveComposerPillMeta,
  formatCascadeSourceLabel,
  inferActiveTrackMode,
  summarizeComposerQueue,
  type CascadeSourceKind,
  type ComposerPillMeta,
  type ComposerQueueSummary,
  type ComputedPopoverPosition,
  type PopoverAnchorRect,
};

export function Composer(props: ComposerProps) {
  const state = useComposerState(props);
  const controls = useComposerControls(state);
  const {
    wb,
    isEn,
    text,
    setText,
    queueDraft,
    setQueueDraft,
    queueOpen,
    setQueueOpen,
    queueListExpanded,
    setQueueListExpanded,
    secondaryConfigsOpen,
    setSecondaryConfigsOpen,
    openPopover,
    setOpenPopover,
    renderedPopover,
    sending,
    crossSessionConfirmedKey,
    sendError,
    failedRetry,
    setSendError,
    setFailedRetry,
    trackError,
    setTrackError,
    textareaRef,
    barRef,
    hubBtnRef,
    trackBtnRef,
    effortBtnRef,
    queuePanelId,
    secondaryConfigsId,
    hubPopoverId,
    trackPopoverId,
    effortPopoverId,
    thread,
    cascade,
    pillMeta,
    submit,
    retryFailedSend,
    submitQueue,
    placeholder,
    draftKey,
    targetLabel,
    queue,
    model,
    effort,
    sendDisabled,
    boundRouteLabel,
    browserTrigger,
    writeToolLocked,
    narrowRail,
    onRemoveQueue,
    onRetryQueueHead,
    onDispatchQueueHead,
  } = state;
  const {
    activeHub,
    activeModeLabel,
    effectiveModelLabel,
  } = controls;
  const portalTarget = renderedPopover ? getOrCreateDarkroomPortalRoot() : null;
  const queueSummary = useMemo(
    () => summarizeComposerQueue(queue, queueListExpanded),
    [queue, queueListExpanded],
  );

  return (
    <div className={`composer ${narrowRail ? 'is-narrow-rail' : ''}`} ref={barRef}>
      {queueSummary.totalCount > 0 && (
        <div className="composer-queue">
          <div className="composer-queue-banner">
            <span className="composer-queue-status">
              <i
                className={`sdot ${queue[0]?.status === 'failed' ? 'is-crit' : 'is-ok'}`}
                aria-hidden="true"
                style={{ marginRight: 6 }}
              />
              {isEn
                ? queue[0]?.status === 'failed'
                  ? `Head item failed (kept first, ${queueSummary.totalCount} total)`
                  : queue[0]?.status === 'dispatching'
                    ? `Dispatching head follow-up (${queueSummary.totalCount} total)`
                    : thread?.status === 'running'
                      ? `Queued follow-ups (sending sequentially after turn, ${queueSummary.totalCount} total)`
                      : `Queued follow-ups ready (${queueSummary.totalCount} total)`
                : queue[0]?.status === 'failed'
                  ? `队首发送失败（保留在队首，共 ${queueSummary.totalCount} 条）`
                  : queue[0]?.status === 'dispatching'
                    ? `正在派发队首待办（共 ${queueSummary.totalCount} 条）`
                    : thread?.status === 'running'
                      ? `顺序待办队列（当前轮结束后逐条发送，共 ${queueSummary.totalCount} 条）`
                      : `待执行队列已就绪（共 ${queueSummary.totalCount} 条，可立即派发）`}
            </span>
            <div className="action-row" style={{ flex: 'none' }}>
              {queueSummary.isCollapsible && (
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  aria-expanded={queueSummary.expanded}
                  onClick={() => setQueueListExpanded((v) => !v)}
                >
                  {isEn
                    ? queueSummary.expanded
                      ? 'Collapse Queue'
                      : `Show All (${queueSummary.totalCount})`
                    : queueSummary.expanded
                      ? '收起队列'
                      : `展开全部 (${queueSummary.totalCount})`}
                </button>
              )}
              {queue[0]?.status !== 'failed' &&
                queue[0]?.status !== 'dispatching' &&
                thread?.status !== 'running' &&
                onDispatchQueueHead && (
                  <button
                    type="button"
                    className="btn-inst is-compact"
                    onClick={onDispatchQueueHead}
                  >
                    {isEn ? 'Dispatch Now' : '立即派发'}
                  </button>
                )}
            </div>
          </div>
          <div
            className={`composer-queue-list ${queueSummary.expanded ? 'is-expanded' : ''}`}
          >
            {queueSummary.visibleItems.map(({ item, index: idx }) => (
              <div className="composer-queue-row" key={item.id}>
                <span className="composer-queue-index num">#{idx + 1}</span>
                <span className="ellipsis" style={{ flex: 1 }}>
                  {item.text}
                  {idx === 0 && item.status === 'failed' && item.error && (
                    <span style={{ color: 'var(--crit-soft)', marginLeft: 8 }}>
                      · {item.error}
                    </span>
                  )}
                </span>
                {idx === 0 && item.status === 'failed' && onRetryQueueHead && (
                  <button
                    type="button"
                    className="btn-inst is-compact"
                    onClick={onRetryQueueHead}
                  >
                    {isEn ? 'Retry' : '重试'}
                  </button>
                )}
                <button
                  type="button"
                  className="icon-btn"
                  onClick={() => onRemoveQueue(item.id)}
                  title={isEn ? 'Remove queued item' : '移出待办'}
                  aria-label={isEn ? 'Remove queued item' : '移出待办'}
                >
                  <CloseIcon />
                </button>
              </div>
            ))}
          </div>
          {queueSummary.hiddenCount > 0 && (
            <div className="composer-queue-collapsed-hint">
              <span>
                {isEn
                  ? `${queueSummary.hiddenCount} more queued (${queueSummary.totalCount} total)`
                  : `已折叠其余 ${queueSummary.hiddenCount} 条待办（共 ${queueSummary.totalCount} 条）`}
              </span>
            </div>
          )}
        </div>
      )}

      {queueOpen && (
        <div id={queuePanelId} className="composer-queue-add">
          <span className="composer-queue-label">
            {isEn ? 'Add' : '新增'}
          </span>
          <input
            type="text"
            value={queueDraft}
            placeholder={isEn ? 'Add next follow-up prompt…' : '添加到下一步待办…'}
            aria-label={isEn ? 'Add next follow-up prompt' : '添加到下一步待办'}
            onChange={(e) => setQueueDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) {
                e.preventDefault();
                submitQueue();
              }
            }}
          />
          <button
            type="button"
            className="btn-inst is-compact"
            onClick={submitQueue}
          >
            {isEn ? 'Queue' : '加入'}
          </button>
        </div>
      )}

      <textarea
        ref={textareaRef}
        className="composer-input"
        rows={1}
        value={text}
        placeholder={placeholder}
        aria-label={placeholder}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && e.keyCode !== 229) {
            e.preventDefault();
            void submit();
          }
        }}
      />

      {sendError && (
        <div role="alert" className="composer-error-banner">
          <span className="ellipsis">
            {sendError}
            {failedRetry?.targetLabel
              ? isEn
                ? ` · Target: ${failedRetry.targetLabel}`
                : ` · 目标：${failedRetry.targetLabel}`
              : ''}
          </span>
          <div className="action-row" style={{ flex: 'none' }}>
            <button
              type="button"
              className="btn-inst is-compact"
              onClick={() => void retryFailedSend()}
            >
              {crossSessionConfirmedKey === draftKey
                ? isEn
                  ? 'Confirm Retry Target'
                  : '确认重试原目标'
                : failedRetry?.intent === 'steer'
                  ? isEn
                    ? 'Retry Steer'
                    : '重试插话'
                  : failedRetry?.intent === 'method'
                    ? isEn
                      ? 'Retry Launch'
                      : '重试启动'
                    : isEn
                      ? 'Retry'
                      : '重试'}
            </button>
            <button
              type="button"
              className="btn-ghost is-compact"
              onClick={() => {
                setSendError('');
                setFailedRetry(null);
              }}
            >
              {isEn ? 'Dismiss' : '忽略'}
            </button>
          </div>
        </div>
      )}

      {trackError && (
        <div role="alert" className="composer-error-banner">
          <span className="ellipsis">{trackError}</span>
          <button type="button" className="btn-ghost is-compact" onClick={() => setTrackError('')}>
            {isEn ? 'Dismiss' : '忽略'}
          </button>
        </div>
      )}

      <div className="composer-bar">
        <div className="composer-tools">
          <button
            type="button"
            className={`quick-trigger is-icon-only ${queueOpen ? 'is-open' : ''}`}
            onClick={() => setQueueOpen((v) => !v)}
            title={isEn ? 'Add to queued follow-ups' : '添加到下一步待办'}
            aria-label={isEn ? 'Add to queued follow-ups' : '添加到下一步待办'}
            aria-expanded={queueOpen}
            aria-controls={queueOpen ? queuePanelId : undefined}
          >
            <PlusIcon />
          </button>

          {/* Primary target capsule: Main Engine / Track & Model quick-switch */}
          <div className="composer-capsule-wrap">
            {boundRouteLabel ? (
              <span className="attribution-pill">{boundRouteLabel}</span>
            ) : (
              <button
                ref={trackBtnRef}
                type="button"
                className={`quick-trigger ${openPopover === 'track' ? 'is-open' : ''}`}
                aria-expanded={openPopover === 'track'}
                aria-controls={renderedPopover === 'track' ? trackPopoverId : undefined}
                onClick={() => setOpenPopover((p) => (p === 'track' ? null : 'track'))}
                title={
                  isEn
                    ? `Switch engine & model (${pillMeta.track.sourceLabel}${pillMeta.isPendingNewThread ? ' · Pending' : ''})`
                    : `切换主控引擎与模型（${pillMeta.track.sourceLabel}${pillMeta.isPendingNewThread ? ' · 待建预览' : ''}）`
                }
              >
                <span className="ellipsis composer-caps-track">
                  {activeModeLabel} · {effectiveModelLabel}
                </span>
                <span className="composer-source-badge" data-source={pillMeta.track.source}>
                  {pillMeta.track.sourceLabel}
                </span>
                {writeToolLocked && (
                  <span
                    className="attribution-pill"
                    title={isEn ? 'Write tool executed; only same-track rerun allowed' : '已执行写入工具，本轮失败仅允许同轨重跑'}
                  >
                    {isEn ? 'Locked' : '锁轨'}
                  </span>
                )}
                <ChevronIcon size={10} />
              </button>
            )}
          </div>

          <button
            type="button"
            className={`quick-trigger composer-config-toggle ${secondaryConfigsOpen ? 'is-open' : ''}`}
            aria-expanded={secondaryConfigsOpen}
            aria-controls={secondaryConfigsId}
            onClick={() => setSecondaryConfigsOpen((v) => !v)}
            title={isEn ? 'Toggle Combo Hub and reasoning effort' : '展开或收起组合配置与思考强度'}
          >
            <HubIcon size={12} />
            <span>{isEn ? (secondaryConfigsOpen ? 'Less' : 'Config') : secondaryConfigsOpen ? '收起配置' : '配置'}</span>
            <ChevronIcon size={10} />
          </button>

          <div
            id={secondaryConfigsId}
            className="composer-secondary-pills"
            data-expanded={secondaryConfigsOpen ? 'true' : 'false'}
          >
            {/* Secondary Capsule: ComboHub quick-switch */}
            <div className="composer-capsule-wrap">
              <button
                ref={hubBtnRef}
                type="button"
                className={`quick-trigger ${openPopover === 'hub' ? 'is-open' : ''}`}
                aria-expanded={openPopover === 'hub'}
                aria-controls={renderedPopover === 'hub' ? hubPopoverId : undefined}
                onClick={() => setOpenPopover((p) => (p === 'hub' ? null : 'hub'))}
                title={
                  isEn
                    ? `Switch Combo Hub (${pillMeta.hub.sourceLabel}${pillMeta.isPendingNewThread ? ' · Pending' : ''})`
                    : `切换当前对话组合配置（${pillMeta.hub.sourceLabel}${pillMeta.isPendingNewThread ? ' · 待建预览' : ''}）`
                }
              >
                <HubIcon size={12} />
                <span className="ellipsis composer-caps-hub">
                  {activeHub?.name ?? (isEn ? 'Default Hub' : '默认组合')}
                </span>
                <span className="composer-source-badge" data-source={pillMeta.hub.source}>
                  {pillMeta.hub.sourceLabel}
                </span>
                {pillMeta.isPendingNewThread && (
                  <span className="composer-pending-badge">{isEn ? 'Pending' : '待建预览'}</span>
                )}
                {cascade?.substitutedFrom && (
                  <span className="attribution-pill">{isEn ? '↪ Sub' : '↪ 替补'}</span>
                )}
                {cascade?.context.missing_combo_hub && (
                  <span
                    className="sdot is-warn"
                    title={isEn ? 'Original Combo Hub removed; reverted to default' : '原组合配置已移除，已回退默认组合'}
                  />
                )}
                <ChevronIcon size={10} />
              </button>
            </div>

            {/* Secondary Capsule: Reasoning Effort & Execution Baseline */}
            <div className="composer-capsule-wrap">
              <button
                ref={effortBtnRef}
                type="button"
                className={`quick-trigger ${openPopover === 'effort' ? 'is-open' : ''}`}
                aria-expanded={openPopover === 'effort'}
                aria-controls={renderedPopover === 'effort' ? effortPopoverId : undefined}
                onClick={() => setOpenPopover((p) => (p === 'effort' ? null : 'effort'))}
                title={isEn ? `Adjust reasoning effort (${pillMeta.effort.sourceLabel})` : `调整思考强度（${pillMeta.effort.sourceLabel}）`}
              >
                <span>
                  {narrowRail
                    ? humanizeEffort(effort)
                    : `${humanizeEffort(effort)} · ${humanizeExecutionBaseline(wb?.executionBaseline ?? 'risk_tested')}`}
                </span>
                <span className="composer-source-badge" data-source={pillMeta.effort.source}>
                  {pillMeta.effort.sourceLabel}
                </span>
                <ChevronIcon size={10} />
              </button>
            </div>
          </div>

          {browserTrigger}
        </div>

        <div className="composer-send-group">
          <span className="composer-hint">{isEn ? 'Enter to send' : 'Enter 发送'}</span>
          <button
            type="button"
            className="btn-ink composer-send"
            onClick={() => void submit()}
            title={isEn ? 'Send' : '发送'}
            aria-label={isEn ? 'Send' : '发送'}
            disabled={!text.trim() || sendDisabled || sending}
          >
            <SendArrowIcon size={15} />
          </button>
        </div>
      </div>

      {portalTarget && renderedPopover ? createPortal(<ComposerPopover state={state} controls={controls} />, portalTarget) : null}
    </div>
  );
}
