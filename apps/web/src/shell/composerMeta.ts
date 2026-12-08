import type { ComposerTrackModeId, ResolvedCascadeResult } from '../app/hooks/trackResolution.ts';
import type {
  CliBackend,
  ExecutionTrack,
  ResolvedConfigContext,
  ThreadRecord,
  UsagePriority,
} from '../contracts/os.ts';

export interface PopoverAnchorRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
}

export interface ComputedPopoverPosition {
  left: number;
  top: number;
  width: number;
  maxHeight: number;
  placement: 'above' | 'below';
  transformOrigin: string;
}

export function computeComposerPopoverPosition(
  anchor: PopoverAnchorRect,
  popoverSize: { width: number; height: number },
  viewport: { width: number; height: number },
  margin = 12,
  gap = 8,
): ComputedPopoverPosition {
  const safeViewportW = Math.max(220, viewport.width);
  const safeViewportH = Math.max(220, viewport.height);
  const width = Math.min(popoverSize.width, Math.max(200, safeViewportW - margin * 2));
  const maxLeft = Math.max(margin, safeViewportW - width - margin);
  const rawLeft =
    anchor.left + width <= safeViewportW - margin
      ? anchor.left
      : anchor.right - width;
  const left = Math.max(margin, Math.min(rawLeft, maxLeft));

  const spaceAbove = Math.max(0, anchor.top - margin - gap);
  const spaceBelow = Math.max(0, safeViewportH - anchor.bottom - margin - gap);
  const preferAbove = spaceAbove >= popoverSize.height || spaceAbove >= spaceBelow;
  const placement: 'above' | 'below' = preferAbove ? 'above' : 'below';

  const availableVertical = Math.max(140, placement === 'above' ? spaceAbove : spaceBelow);
  const effectiveHeight = Math.min(popoverSize.height, availableVertical);
  const rawTop =
    placement === 'above'
      ? anchor.top - gap - effectiveHeight
      : anchor.bottom + gap;
  const top = Math.max(
    margin,
    Math.min(rawTop, Math.max(margin, safeViewportH - effectiveHeight - margin)),
  );

  const horizOrigin = left < anchor.left ? 'right' : 'left';
  const vertOrigin = placement === 'above' ? 'bottom' : 'top';
  return {
    left,
    top,
    width,
    maxHeight: availableVertical,
    placement,
    transformOrigin: `${vertOrigin} ${horizOrigin}`,
  };
}

export type CascadeSourceKind = 'thread' | 'employee' | 'method' | 'global';

export function formatCascadeSourceLabel(
  source: ResolvedConfigContext['combo_hub_source'] | string | undefined,
): string {
  switch (source) {
    case 'thread':
      return '会话热覆盖';
    case 'employee':
      return '员工默认';
    case 'method':
      return '做法推荐';
    default:
      return '全局';
  }
}

export interface ComposerPillMeta {
  isPendingNewThread: boolean;
  hub: {
    source: CascadeSourceKind;
    sourceLabel: string;
    canRevert: boolean;
  };
  track: {
    source: CascadeSourceKind;
    sourceLabel: string;
    canRevert: boolean;
    inheritedMode: ComposerTrackModeId;
    inheritedModel: string | null;
  };
  effort: {
    source: CascadeSourceKind;
    sourceLabel: string;
    canRevert: boolean;
    inheritedEffort: string;
  };
}

function normalizeSourceKind(raw: string | undefined): CascadeSourceKind {
  if (raw === 'thread' || raw === 'employee' || raw === 'method') return raw;
  return 'global';
}

function readTrackModel(track: ExecutionTrack | undefined | null): string | null {
  if (!track) return null;
  const raw = track.model?.trim();
  return raw ? raw : null;
}

export function inferActiveTrackMode(
  track: ExecutionTrack | undefined | null,
): ComposerTrackModeId {
  if (!track || track.track === 'adaptive') return 'adaptive';
  if (track.track === 'native') return 'native';
  if (track.backend === 'dsh') return 'dsh';
  if (track.backend === 'gemini') return 'gemini';
  if (track.backend === 'acp') return 'acp';
  return 'codex';
}

export function deriveComposerPillMeta(params: {
  thread: Pick<ThreadRecord, 'id' | 'track' | 'combo_hub_id' | 'usage_priority_explicit' | 'pinned_pool_id'> | null;
  activeCascade?: ResolvedCascadeResult | null;
  inheritedCascade?: ResolvedCascadeResult | null;
  model: string;
  effort: string;
  preferredTrackMode: { mode: ExecutionTrack['track']; backend?: CliBackend | null } | null;
  pendingComboHubId?: string | null;
  pendingUsagePriority?: UsagePriority | null;
}): ComposerPillMeta {
  const isPendingNewThread = !params.thread?.id;
  const activeCtx = params.activeCascade?.context;
  const baseCascade = params.inheritedCascade ?? params.activeCascade;
  const baseCtx = baseCascade?.context;

  const inheritedHubSource = normalizeSourceKind(baseCtx?.combo_hub_source);
  const activeHubSource = normalizeSourceKind(activeCtx?.combo_hub_source);
  const hubHasPendingOverride =
    isPendingNewThread && (Boolean(params.pendingComboHubId) || Boolean(params.pendingUsagePriority));
  const hubSource: CascadeSourceKind = hubHasPendingOverride
    ? 'thread'
    : activeHubSource;

  const inheritedTrack = baseCascade?.effectiveTrack;
  const inheritedMode = inferActiveTrackMode(inheritedTrack);
  const inheritedModel = readTrackModel(inheritedTrack);
  const inheritedEffort = inheritedTrack?.reasoning_effort?.trim() || 'high';
  const inheritedTrackSource =
    baseCtx?.pinned_account_source && baseCtx.pinned_account_source !== 'global'
      ? normalizeSourceKind(baseCtx.pinned_account_source)
      : inheritedHubSource;

  const currentTrackMode = params.preferredTrackMode
    ? inferActiveTrackMode(
        params.preferredTrackMode.mode === 'native'
          ? { track: 'native', pool_id: '', model: '', reasoning_effort: null }
          : params.preferredTrackMode.mode === 'external_cli'
            ? {
                track: 'external_cli',
                backend: params.preferredTrackMode.backend ?? 'codex',
                pool_id: '',
                model: null,
                reasoning_effort: null,
              }
            : { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null },
      )
    : params.thread?.track
      ? inferActiveTrackMode(params.thread.track)
      : inheritedMode;
  const currentThreadModel = readTrackModel(params.thread?.track);
  const effectiveCurrentModel =
    params.model.trim() || currentThreadModel || inheritedModel;

  const trackOverriddenByThread =
    activeCtx?.pinned_account_source === 'thread' ||
    activeCtx?.usage_priority_source === 'thread' ||
    Boolean(params.preferredTrackMode) ||
    currentTrackMode !== inheritedMode ||
    (Boolean(effectiveCurrentModel) &&
      Boolean(inheritedModel) &&
      effectiveCurrentModel !== inheritedModel) ||
    (Boolean(params.model.trim()) && !inheritedModel);

  const trackSource: CascadeSourceKind = trackOverriddenByThread
    ? 'thread'
    : inheritedTrackSource;

  const currentEffort =
    params.effort.trim() ||
    params.thread?.track.reasoning_effort?.trim() ||
    inheritedEffort;
  const effortOverridden =
    currentEffort !== inheritedEffort ||
    Boolean(
      params.thread?.track.reasoning_effort &&
        params.thread.track.reasoning_effort !== inheritedEffort,
    );
  const effortSource: CascadeSourceKind = effortOverridden
    ? 'thread'
    : inheritedHubSource;

  return {
    isPendingNewThread,
    hub: {
      source: hubSource,
      sourceLabel: formatCascadeSourceLabel(hubSource),
      canRevert: hubSource === 'thread' || hubHasPendingOverride || activeCtx?.usage_priority_source === 'thread',
    },
    track: {
      source: trackSource,
      sourceLabel: formatCascadeSourceLabel(trackSource),
      canRevert: trackOverriddenByThread,
      inheritedMode,
      inheritedModel,
    },
    effort: {
      source: effortSource,
      sourceLabel: formatCascadeSourceLabel(effortSource),
      canRevert: effortOverridden,
      inheritedEffort,
    },
  };
}

export type ComposerSendIntent = 'send' | 'steer' | 'method';

export function buildComposerDraftKey(params: {
  studioId?: string | null;
  workspaceId?: string | null;
  employeeId?: string | null;
  threadId?: string | null;
  worktreeId?: string | null;
}): string {
  const studio = params.studioId?.trim() || 'default';
  const ws = params.workspaceId?.trim() || '';
  const emp = params.employeeId?.trim() || '';
  const leaf = params.threadId?.trim() || (params.worktreeId?.trim() ? `wt:${params.worktreeId.trim()}` : '');
  return `meridian:draft:${studio}:${ws}:${emp}:${leaf}`;
}

export interface PinnedSendFailure<TResult = unknown> {
  text: string;
  intent: ComposerSendIntent;
  draftKey?: string;
  targetLabel?: string;
  threadId?: string | null;
  workspaceId?: string | null;
  employeeId?: string | null;
  run: (text: string) => TResult | Promise<TResult>;
}

export function resolveRetryDispatch<TResult>(
  failedRetry: PinnedSendFailure<TResult> | null,
  fallbackText: string,
  fallbackIntent: ComposerSendIntent,
  fallbackRun: (text: string) => TResult | Promise<TResult>,
  currentContext?: {
    draftKey?: string;
    workspaceId?: string | null;
    employeeId?: string | null;
    threadId?: string | null;
  },
): {
  text: string;
  intent: ComposerSendIntent;
  targetLabel?: string;
  threadId?: string | null;
  workspaceId?: string | null;
  employeeId?: string | null;
  crossSessionMismatch: boolean;
  mismatchReason?: string;
  run: (text: string) => TResult | Promise<TResult>;
} {
  if (failedRetry) {
    let crossSessionMismatch = false;
    let mismatchReason: string | undefined;
    if (currentContext) {
      if (failedRetry.draftKey && currentContext.draftKey && failedRetry.draftKey !== currentContext.draftKey) {
        crossSessionMismatch = true;
        mismatchReason = `失败草稿归属 ${failedRetry.targetLabel || failedRetry.draftKey}，与当前会话不一致`;
      } else if (
        failedRetry.workspaceId &&
        currentContext.workspaceId &&
        failedRetry.workspaceId !== currentContext.workspaceId
      ) {
        crossSessionMismatch = true;
        mismatchReason = `失败草稿归属工作区 ${failedRetry.workspaceId}，当前为 ${currentContext.workspaceId}`;
      } else if (
        failedRetry.employeeId &&
        currentContext.employeeId &&
        failedRetry.employeeId !== currentContext.employeeId
      ) {
        crossSessionMismatch = true;
        mismatchReason = `失败草稿归属员工 ${failedRetry.employeeId}，当前为 ${currentContext.employeeId}`;
      } else if (
        failedRetry.threadId &&
        currentContext.threadId &&
        failedRetry.threadId !== currentContext.threadId
      ) {
        crossSessionMismatch = true;
        mismatchReason = `失败草稿归属线程 ${failedRetry.threadId}，当前为 ${currentContext.threadId}`;
      }
    }
    return {
      text: failedRetry.text,
      intent: failedRetry.intent,
      targetLabel: failedRetry.targetLabel,
      threadId: failedRetry.threadId,
      workspaceId: failedRetry.workspaceId,
      employeeId: failedRetry.employeeId,
      crossSessionMismatch,
      mismatchReason,
      run: failedRetry.run,
    };
  }
  return {
    text: fallbackText,
    intent: fallbackIntent,
    crossSessionMismatch: false,
    run: fallbackRun,
  };
}

export interface ComposerQueueSummary<T> {
  totalCount: number;
  hiddenCount: number;
  isCollapsible: boolean;
  expanded: boolean;
  visibleItems: ReadonlyArray<{ item: T; index: number }>;
}

/**
 * Collapses multi-item Composer queues (> 2 items) by default to show
 * queue head + next item + total count, preventing long queues from
 * crushing the conversation stream or editor.
 */
export function summarizeComposerQueue<T>(
  queue: readonly T[],
  expanded: boolean,
): ComposerQueueSummary<T> {
  const totalCount = queue.length;
  const isCollapsible = totalCount > 2;
  const effectiveExpanded = isCollapsible && expanded;
  const visibleSlice =
    !isCollapsible || effectiveExpanded ? queue : queue.slice(0, 2);
  const hiddenCount = Math.max(0, totalCount - visibleSlice.length);
  return {
    totalCount,
    hiddenCount,
    isCollapsible,
    expanded: effectiveExpanded,
    visibleItems: visibleSlice.map((item, index) => ({ item, index })),
  };
}
