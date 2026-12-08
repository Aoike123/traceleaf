import type { ReactNode } from 'react';
import type {
  MethodVersion,
  ResolvedRoleBinding,
  ThreadRecord,
  UnifiedMethod,
} from '../../contracts/os.ts';
import { versionForLaunch } from '../../lib/playbook-resolver.ts';
import { useOptionalShellNavigation } from '../../app/contexts/ShellNavigationContext.tsx';
import { useOptionalWorkbench } from '../../app/WorkbenchContext.tsx';
import {
  Composer,
  buildComposerDraftKey,
  type ComposerQueueItem,
} from '../../shell/Composer.tsx';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { PlaybookSteps } from '../../shell/PlaybookSteps.tsx';

export interface CodeLaunchBarProps {
  worktree: string;
  mode: 'free' | 'method';
  onChangeMode: (mode: 'free' | 'method') => void;
  methods: UnifiedMethod[];
  method?: UnifiedMethod;
  version?: MethodVersion;
  bindingsData?: Record<string, ResolvedRoleBinding>;
  firstBinding?: ResolvedRoleBinding;
  launching: boolean;
  launchError: string;
  bindingsError?: string;
  catalogError?: string;
  onSelectMethod: (id: string) => void;
  onLaunch: (instruction: string) => Promise<boolean>;
  activeThread?: ThreadRecord | null;
  queue: ComposerQueueItem[];
  model: string;
  effort: string;
  modelOptions: string[];
  effortOptions: string[];
  onSend: (text: string, resolved?: (id: string) => void, error?: (message: string) => void) => Promise<boolean>;
  onSteerTurn?: (text: string, pinnedThreadId?: string) => Promise<{ ok: boolean; error?: string }>;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onRetryQueueHead?: () => void;
  onDispatchQueueHead?: () => void;
  onChangeModel: (v: string) => void;
  onChangeEffort: (v: string) => void;
  browserTrigger: ReactNode;
}

export function CodeLaunchBar({
  worktree,
  mode,
  onChangeMode,
  methods,
  method,
  version,
  bindingsData,
  firstBinding,
  launching,
  launchError,
  bindingsError,
  catalogError,
  onSelectMethod,
  onLaunch,
  activeThread,
  queue,
  model,
  effort,
  modelOptions,
  effortOptions,
  onSend,
  onSteerTurn,
  onAddQueue,
  onRemoveQueue,
  onRetryQueueHead,
  onDispatchQueueHead,
  onChangeModel,
  onChangeEffort,
  browserTrigger,
}: CodeLaunchBarProps) {
  const wb = useOptionalWorkbench();
  const shellNav = useOptionalShellNavigation();
  const isEn = (shellNav?.lang ?? wb?.lang) === 'en';
  const errText = launchError || bindingsError || catalogError;
  const stableDraftKey = buildComposerDraftKey({
    studioId: 'code',
    workspaceId: wb?.activeWorkspaceId ?? activeThread?.workspace_id ?? null,
    employeeId: wb?.activeEmployee?.id ?? activeThread?.employee_id ?? null,
    threadId: activeThread?.id ?? null,
    worktreeId: worktree,
  });
  const composerTargetLabel = [wb?.activeEmployee?.name, worktree, activeThread?.title]
    .filter(Boolean)
    .join(' · ');

  return (
    <div className="detail-bottom-wrap">
      <div className="detail-bottom-inner">
        <div className="seg is-2col" role="tablist" aria-label={isEn ? 'Code launch mode' : '代码启动模式'} style={{ maxWidth: 260, marginBottom: 8 }}>
          <button
            type="button"
            role="tab"
            className="seg-btn"
            aria-selected={mode === 'free'}
            onClick={() => onChangeMode('free')}
          >
            {isEn ? 'Direct Chat' : '直接沟通'}
          </button>
          <button
            type="button"
            role="tab"
            className="seg-btn"
            aria-selected={mode === 'method'}
            onClick={() => onChangeMode('method')}
          >
            {isEn ? 'Standard Method' : '按标准流程'}
          </button>
        </div>

        {mode === 'method' && (
          <div className="launch-preview" style={{ marginBottom: 8 }}>
            {method && version && (
              <>
                <div className="ops-line">
                  <DarkroomSelect
                    ariaLabel={isEn ? 'Select Method' : '选择流程'}
                    value={method.id}
                    options={methods
                      .filter((m) => m.scope === 'code')
                      .map((m) => ({
                        value: m.id,
                        label: isEn
                          ? `${m.title} · v${versionForLaunch(m)}`
                          : `${m.title} · 第${versionForLaunch(m)}版`,
                      }))}
                    onChange={onSelectMethod}
                  />
                  <button
                    type="button"
                    className="btn-ink is-compact"
                    disabled={launching || !firstBinding}
                    onClick={() => void onLaunch(method.title)}
                  >
                    {isEn ? 'Start Method' : '按流程开始'}
                  </button>
                </div>
                <PlaybookSteps version={version} bindings={bindingsData} />
              </>
            )}
            {!method && <p className="dim">{isEn ? 'No code methods available' : '暂无可用代码流程'}</p>}
            {errText && (
              <div className="error-banner" role="alert">
                <span>{errText}</span>
                {method && (
                  <button type="button" className="btn-inst is-compact" onClick={() => void onLaunch(method.title)}>
                    {isEn ? 'Retry Launch' : '重试启动'}
                  </button>
                )}
              </div>
            )}
          </div>
        )}

        <Composer
          draftKey={stableDraftKey}
          targetLabel={composerTargetLabel}
          threadId={activeThread?.id ?? null}
          writeToolLocked={activeThread?.status === 'blocked'}
          placeholder={
            isEn
              ? mode === 'method'
                ? 'Describe the task to advance along the selected method…'
                : activeThread?.status === 'running' && onSteerTurn
                  ? `Running — send a live steer to ${worktree}…`
                  : `Ask ${worktree} or request tests & fixes…`
              : mode === 'method'
                ? '描述本次需求，AI 将按选定的标准流程逐步推进…'
                : activeThread?.status === 'running' && onSteerTurn
                  ? `当前正在执行，发送消息将实时插话引导 ${worktree}…`
                  : `继续向 ${worktree} 提问，或让 AI 补充测试与修复…`
          }
          sendDisabled={mode === 'method' && (!firstBinding || launching)}
          boundRouteLabel={
            mode === 'method'
              ? firstBinding?.model ?? (isEn ? 'Assigned by Role' : '按岗位配置分配')
              : undefined
          }
          queue={queue}
          model={model}
          effort={effort}
          modelOptions={modelOptions}
          effortOptions={effortOptions}
          sendIntent={
            mode === 'method'
              ? 'method'
              : activeThread?.status === 'running' && onSteerTurn
                ? 'steer'
                : 'send'
          }
          onSend={(() => {
            if (mode === 'method') return onLaunch;
            if (activeThread?.status === 'running' && onSteerTurn) {
              const pinnedThreadId = activeThread.id;
              return (text: string) => onSteerTurn(text, pinnedThreadId);
            }
            return async (text: string) => {
              let threadId = activeThread?.id;
              let error: string | undefined;
              const ok = await onSend(text, id => { threadId = id; }, message => { error = message; });
              if (ok || !threadId || !wb) return { ok, error };
              const target = { studioId: 'code', workspaceId: wb.activeWorkspaceId,
                employeeId: wb.activeEmployee?.id ?? null, threadId, worktreeId: worktree };
              return { ok, error, threadId, draftKey: buildComposerDraftKey(target),
                retry: (next: string) => wb.actions.dispatchQueuedTurn({ ...target, scopeKey: threadId!,
                  isolationRef: worktree, roleId: wb.activeEmployee?.role_id ?? null, text: next }) };
            };
          })()}
          onAddQueue={onAddQueue}
          onRemoveQueue={onRemoveQueue}
          onRetryQueueHead={onRetryQueueHead}
          onDispatchQueueHead={onDispatchQueueHead}
          onChangeModel={onChangeModel}
          onChangeEffort={onChangeEffort}
          browserTrigger={browserTrigger}
        />
      </div>
    </div>
  );
}
