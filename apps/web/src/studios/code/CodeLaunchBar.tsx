import type { ReactNode } from 'react';
import type {
  MethodVersion,
  ResolvedRoleBinding,
  ThreadRecord,
  UnifiedMethod,
} from '../../contracts/os.ts';
import { versionForLaunch } from '../../lib/playbook-resolver.ts';
import { Composer, type ComposerQueueItem } from '../../shell/Composer.tsx';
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
  onSend: (text: string) => Promise<boolean>;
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
  const errText = launchError || bindingsError || catalogError;

  return (
    <div className="detail-bottom-wrap">
      <div className="detail-bottom-inner">
        <div className="seg is-2col" role="tablist" aria-label="代码启动模式" style={{ maxWidth: 260, marginBottom: 8 }}>
          <button
            type="button"
            role="tab"
            className="seg-btn"
            aria-selected={mode === 'free'}
            onClick={() => onChangeMode('free')}
          >
            直接沟通
          </button>
          <button
            type="button"
            role="tab"
            className="seg-btn"
            aria-selected={mode === 'method'}
            onClick={() => onChangeMode('method')}
          >
            按标准流程
          </button>
        </div>

        {mode === 'method' && (
          <div className="launch-preview" style={{ marginBottom: 8 }}>
            {method && version && (
              <>
                <div className="ops-line">
                  <DarkroomSelect
                    ariaLabel="选择流程"
                    value={method.id}
                    options={methods
                      .filter((m) => m.scope === 'code')
                      .map((m) => ({
                        value: m.id,
                        label: `${m.title} · 第${versionForLaunch(m)}版`,
                      }))}
                    onChange={onSelectMethod}
                  />
                  <button
                    type="button"
                    className="btn-ink is-compact"
                    disabled={launching || !firstBinding}
                    onClick={() => void onLaunch(method.title)}
                  >
                    按流程开始
                  </button>
                </div>
                <PlaybookSteps version={version} bindings={bindingsData} />
              </>
            )}
            {!method && <p className="dim">暂无可用代码流程</p>}
            {errText && (
              <div className="error-banner" role="alert">
                <span>{errText}</span>
                {method && (
                  <button type="button" className="btn-inst is-compact" onClick={() => void onLaunch(method.title)}>
                    重试启动
                  </button>
                )}
              </div>
            )}
          </div>
        )}

        <Composer
          draftKey={`code:${worktree}`}
          threadId={activeThread?.id ?? null}
          writeToolLocked={activeThread?.status === 'blocked'}
          placeholder={
            mode === 'method'
              ? '描述本次需求，AI 将按选定的标准流程逐步推进…'
              : activeThread?.status === 'running' && onSteerTurn
                ? `当前正在执行，发送消息将实时插话引导 ${worktree}…`
                : `继续向 ${worktree} 提问，或让 AI 补充测试与修复…`
          }
          sendDisabled={mode === 'method' && (!firstBinding || launching)}
          boundRouteLabel={mode === 'method' ? firstBinding?.model ?? '按岗位配置分配' : undefined}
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
            return onSend;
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
