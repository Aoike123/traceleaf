import { WorkspaceRegistration } from './WorkspaceRegistration.tsx';
/**
 * Registers built-in `code` and `video` studios into `StudioDescriptorRegistry`.
 * Third-party / additional studios register via `registerStudioDescriptor(...)`
 * without editing `CenterStageRouter.tsx` or `App.tsx`.
 */
import { useMemo } from 'react';
import type { StudioDescriptor } from '../contracts/os.ts';
import {
  useKernelSession,
  useOperationsCatalog,
  useShellNavigation,
  useVideoWorkspace,
} from './WorkbenchContext.tsx';
import { buildPreThreadQueueKey } from './hooks/threadStreamingReducer.ts';
import { useScopedCodeMessages } from './contexts/ThreadMessagesContext.tsx';
import {
  getStudioDescriptor,
  registerStudioDescriptor,
  useRegisterWorkspaceView,
  type StudioStageRenderProps,
} from './WorkspaceViewRegistry.tsx';
import { CodeStudioStage } from '../studios/code/CodeStudioStage.tsx';
import { VideoStudioStage } from '../studios/video/VideoStudioStage.tsx';

function BuiltinCodeStudioStageHost() {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const session = useKernelSession();
  const { derived, actions } = session;
  const codeMessages = useScopedCodeMessages(derived.activeCodeThread?.id);
  const resolvedCodeWorkspaceId = derived.codeScope.id || session.activeWorkspaceId || null;
  const queueScopeKey =
    derived.activeCodeThread?.id ??
    buildPreThreadQueueKey(resolvedCodeWorkspaceId, session.activeEmployee?.id, session.worktree);

  if (!ops.tauriWorkspaces.some(w => w.studio_id === 'code')) return <WorkspaceRegistration studio="code" />;
  return (
    <CodeStudioStage
      key={JSON.stringify([resolvedCodeWorkspaceId, session.worktree])}
      worktree={session.worktree}
      codePort={session.codePort}
      sessionCtx={session.codeSessionCtx}
      activeThread={derived.activeCodeThread}
      scope={derived.codeScope}
      methods={ops.methodsData}
      catalogError={ops.catalogError}
      run={ops.codeRuns[session.worktree]}
      onLaunch={session.launchCodeRun}
      messages={codeMessages}
      queue={session.getTurnQueue(queueScopeKey)}
      model={nav.model}
      effort={nav.effort}
      modelOptions={session.availableModels}
      effortOptions={nav.effortOptions}
      onSend={actions.handleCodeSend}
      onSteerTurn={
        derived.activeCodeThread
          ? (text, pinnedThreadId) =>
              session.steerTurn(pinnedThreadId ?? derived.activeCodeThread!.id, text)
          : undefined
      }
      onCancelTurn={
        derived.activeCodeThread
          ? () => session.cancelTurn(derived.activeCodeThread!.id)
          : undefined
      }
      onForkThread={
        derived.activeCodeThread
          ? async (fromNodeId, title) => {
              await session.forkThread(derived.activeCodeThread!.id, fromNodeId, title);
            }
          : undefined
      }
      onAddQueue={(text) =>
        session.enqueueTurn(queueScopeKey, text, {
          threadId: derived.activeCodeThread?.id ?? null,
          workspaceId: derived.codeScope.id || session.activeWorkspaceId || null,
          employeeId: session.activeEmployee?.id ?? null,
          studioId: 'code',
          roleId: session.activeEmployee?.role_id ?? null,
          isolationRef: session.worktree,
        })
      }
      onRemoveQueue={(id) => session.removeTurnQueueItem(queueScopeKey, id)}
      onRetryQueueHead={() => void session.retryTurnQueueHead(queueScopeKey, 'code')}
      onDispatchQueueHead={() => void session.dispatchTurnQueueHead(queueScopeKey, 'code')}
      onChangeModel={nav.setModel}
      onChangeEffort={nav.setEffort}
      onNotify={(text) => actions.pushMessage('code', text)}
    />
  );
}

function BuiltinVideoStudioStageHost() {
  const ops = useOperationsCatalog();
  const video = useVideoWorkspace();
  const session = useKernelSession();
  const { derived } = session;
  const playbookError = ops.methodsError || ops.accountError || derived.bindings.error;

  const activeVideoThreadId = derived.activeVideoThread?.id ?? null;
  const handleSendDirectorTurn = session.handleAssistantSend;
  const handleForkDirectorThread = useMemo(
    () =>
      activeVideoThreadId
        ? async (fromNodeId: string, title?: string) => {
            await session.forkThread(activeVideoThreadId, fromNodeId, title);
          }
        : undefined,
    [activeVideoThreadId, session],
  );

  const sessionCtx = useMemo(
    () => ({
      ...session.videoSessionCtx,
      focus_json: video.videoFocusSelection
        ? {
            kind: video.videoFocusSelection.kind,
            id: video.videoFocusSelection.id,
            label: video.videoFocusSelection.label,
          }
        : null,
    }),
    [session.videoSessionCtx, video.videoFocusSelection],
  );

  if (!ops.tauriWorkspaces.some(w => w.studio_id === 'video' && w.id === sessionCtx.workspace_id)) {
    return <WorkspaceRegistration studio="video" />;
  }
  return (
    <VideoStudioStage
      key={derived.activeVideoProject.id}
      project={derived.activeVideoProject}
      projects={ops.videoProjects}
      mode={video.videoMode}
      frozen={!!derived.videoAccount?.frozen}
      kernelConnected={ops.bridge.kernelConnected}
      workspaceContext={sessionCtx}
      activeThreadId={activeVideoThreadId}
      run={derived.videoRun}
      method={derived.currentMethod}
      version={derived.currentVersion}
      bindings={derived.bindings.data}
      playbookError={playbookError}
      focusedSelection={video.videoFocusSelection}
      pendingInspectorPatch={video.pendingInspectorPatch}
      onChangeMode={video.setVideoMode}
      onFocusSelection={video.setVideoFocusSelection}
      onClearPendingInspectorPatch={video.clearPendingInspectorPatch}
      onSendDirectorTurn={handleSendDirectorTurn}
      onForkDirectorThread={handleForkDirectorThread}
    />
  );
}

export function RegisteredStudioDescriptorSlotBridge({
  renderLeftSlot,
  renderRightSlot,
  buildOverviewSummary,
  stageProps,
}: {
  renderLeftSlot?: (props: StudioStageRenderProps) => React.ReactNode;
  renderRightSlot?: (props: StudioStageRenderProps) => React.ReactNode;
  buildOverviewSummary?: (
    props: StudioStageRenderProps,
  ) => import('./WorkspaceViewRegistry.tsx').WorkspaceOverviewSummary | null;
  stageProps: StudioStageRenderProps;
}) {
  const slots = useMemo(
    () => ({
      leftSlot: renderLeftSlot?.(stageProps),
      rightSlot: renderRightSlot?.(stageProps),
      overviewSummary: buildOverviewSummary?.(stageProps) ?? undefined,
    }),
    [buildOverviewSummary, renderLeftSlot, renderRightSlot, stageProps],
  );
  useRegisterWorkspaceView(slots);
  return null;
}

function DefaultRegisteredStudioFallbackSlots(props: StudioStageRenderProps) {
  const { studioId } = props;
  const ops = useOperationsCatalog();
  const session = useKernelSession();
  const descriptor = useMemo(
    () => ops.studioDescriptors.find((s) => s.id === studioId),
    [ops.studioDescriptors, studioId],
  );
  const slots = useMemo(
    () => ({
      leftSlot: (
        <div className="rail-section" data-testid={`studio-${studioId}-left-slot`}>
          <div className="rail-section-label">
            {descriptor?.capabilities.label_zh || descriptor?.label || studioId}
          </div>
          <p className="dim" style={{ fontSize: 11.5, padding: '4px 10px' }}>
            {descriptor?.concurrency_mode === 'git_worktree'
              ? 'Git Worktree 隔离'
              : '资源租约模式'}
          </p>
        </div>
      ),
      rightSlot: (
        <div className="inspector-body" data-testid={`studio-${studioId}-right-slot`}>
          <div className="inspector-section-title">
            {descriptor?.label || studioId}
          </div>
          <p className="dim" style={{ fontSize: 12 }}>
            {session.activeEmployee ? `当前员工：${session.activeEmployee.name}` : '未绑定员工'}
          </p>
        </div>
      ),
      overviewSummary: {
        tasksCount: session.threads.filter((t) => t.studio_id === studioId).length,
      },
    }),
    [descriptor, session.activeEmployee, session.threads, studioId],
  );
  useRegisterWorkspaceView(slots);
  return null;
}

export function DefaultRegisteredStudioHost(props: StudioStageRenderProps) {
  const { studioId } = props;
  const ops = useOperationsCatalog();
  const session = useKernelSession();
  const descriptor = useMemo(
    () => ops.studioDescriptors.find((s) => s.id === studioId),
    [ops.studioDescriptors, studioId],
  );
  const regDescriptor = getStudioDescriptor(studioId);
  const hasDescriptorSlotHooks = Boolean(
    regDescriptor?.renderLeftSlot ||
      regDescriptor?.renderRightSlot ||
      regDescriptor?.buildOverviewSummary,
  );

  return (
    <section className="space-view" data-testid={`studio-${studioId}`}>
      {!hasDescriptorSlotHooks && <DefaultRegisteredStudioFallbackSlots {...props} />}
      <div className="detail-scroll">
        <div className="detail-stream-col">
          <div className="stage-head">
            <div>
              <h1 className="stage-title">
                {descriptor?.capabilities.label_zh || descriptor?.label || studioId}
              </h1>
              <p className="stage-sub">
                已通过 StudioDescriptorRegistry 动态挂载工作区「{studioId}」
                {session.activeEmployee ? ` · 当前员工：${session.activeEmployee.name}` : ''}
              </p>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}

let builtinsRegistered = false;

export function ensureBuiltinStudiosRegistered(): void {
  if (builtinsRegistered && getStudioDescriptor('code') && getStudioDescriptor('video')) {
    return;
  }
  builtinsRegistered = true;

  if (!getStudioDescriptor('code')) {
    registerStudioDescriptor({
      id: 'code',
      labelZh: '代码研发',
      labelEn: 'Code Studio',
      crumbRootZh: '代码研发',
      crumbRootEn: 'Code Studio',
      icon: 'code',
      concurrencyMode: 'git_worktree',
      defaultRoleId: 'rust_architect',
      rightColumnAriaLabel: '代码工作区文件与分支',
      getCrumbTarget: ({ worktree }) => worktree,
      renderCenterStage: () => <BuiltinCodeStudioStageHost />,
    });
  }

  if (!getStudioDescriptor('video')) {
    registerStudioDescriptor({
      id: 'video',
      labelZh: '视频制作',
      labelEn: 'Video Studio',
      crumbRootZh: '视频制作',
      crumbRootEn: 'Video Studio',
      icon: 'play',
      concurrencyMode: 'resource_lease',
      defaultRoleId: 'video_director',
      rightColumnAriaLabel: '视频检视与助手',
      getCrumbTarget: ({ activeVideoProjectLabel }) => activeVideoProjectLabel,
      renderCenterStage: () => <BuiltinVideoStudioStageHost />,
    });
  }
}

export function syncHostStudioDescriptors(descriptors: readonly StudioDescriptor[]): void {
  ensureBuiltinStudiosRegistered();
  for (const host of descriptors) {
    const existing = getStudioDescriptor(host.id);
    const labelZh = host.capabilities.label_zh?.trim() || host.label || host.id;
    const crumbRootZh = host.capabilities.crumb_root_zh?.trim() || labelZh;
    const defaultRoleId =
      host.capabilities.default_role_id?.trim() || existing?.defaultRoleId || undefined;
    registerStudioDescriptor({
      id: host.id,
      labelZh,
      labelEn: host.label || existing?.labelEn || host.id,
      crumbRootZh,
      crumbRootEn: host.label || existing?.crumbRootEn || host.id,
      icon: host.icon || existing?.icon,
      concurrencyMode: host.concurrency_mode,
      defaultRoleId,
      rightColumnAriaLabel: existing?.rightColumnAriaLabel,
      getCrumbTarget: existing?.getCrumbTarget,
      renderLeftSlot: existing?.renderLeftSlot,
      renderRightSlot: existing?.renderRightSlot,
      buildOverviewSummary: existing?.buildOverviewSummary,
      renderCenterStage:
        existing?.renderCenterStage ??
        ((props) => <DefaultRegisteredStudioHost {...props} studioId={host.id} />),
    });
  }
}
