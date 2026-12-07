/**
 * Code Studio stage: 36px worktree strip, live CodeStudioPort worktree isolation,
 * unified conversation & worked-steps stream, collapsible docks, and 2-tab LaunchBar.
 */
import { useEffect, useRef, useState } from 'react';
import type {
  PlaybookLaunchRequest,
  PlaybookRun,
  ScopeBinding,
  StudioSessionCtx,
  ThreadRecord,
  UnifiedMethod,
} from '../../contracts/os.ts';
import type { WorktreeSeedContext } from '../../lib/external-seeds.ts';
import { humanizeThreadStatus } from '../../lib/humanize.ts';
import { versionForLaunch } from '../../lib/playbook-resolver.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import { useStepBindings } from '../../lib/use-playbooks.ts';
import type { ComposerQueueItem } from '../../shell/Composer.tsx';
import { useInlineBrowser } from '../../shell/InlineBrowserCard.tsx';
import { CodeConversationStream } from './CodeConversationStream.tsx';
import { CodeDockPanels } from './CodeDockPanels.tsx';
import { CodeLaunchBar } from './CodeLaunchBar.tsx';
import type { CodeStudioPort } from './ports/codeStudioPort.ts';
import { useCodeWorktreeState } from './useCodeWorktreeState.ts';

export interface CodeStudioStageProps {
  worktree: string;
  codePort: CodeStudioPort;
  sessionCtx: StudioSessionCtx;
  activeThread?: ThreadRecord | null;
  seedContext?: WorktreeSeedContext | null;
  methods: UnifiedMethod[];
  scope: ScopeBinding;
  run?: PlaybookRun;
  catalogError?: string;
  onLaunch: (request: PlaybookLaunchRequest) => Promise<void>;
  messages: ThreadTurnMessage[];
  queue: ComposerQueueItem[];
  model: string;
  effort: string;
  route: string;
  modelOptions: string[];
  effortOptions: string[];
  routeOptions: string[];
  onSend: (text: string) => Promise<boolean>;
  onSteerTurn?: (text: string) => Promise<void>;
  onCancelTurn?: () => Promise<void>;
  onForkThread?: (fromNodeId: string, title?: string) => Promise<void>;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onChangeModel: (v: string) => void;
  onChangeEffort: (v: string) => void;
  onChangeRoute: (v: string) => void;
  onNotify?: (text: string) => void;
}

export function CodeStudioStage({
  worktree,
  codePort,
  sessionCtx,
  activeThread,
  seedContext,
  methods,
  scope,
  run,
  catalogError,
  onLaunch,
  messages,
  queue,
  model,
  effort,
  route,
  modelOptions,
  effortOptions,
  routeOptions,
  onSend,
  onSteerTurn,
  onCancelTurn,
  onForkThread,
  onAddQueue,
  onRemoveQueue,
  onChangeModel,
  onChangeEffort,
  onChangeRoute,
  onNotify,
}: CodeStudioStageProps) {
  const [mode, setMode] = useState<'free' | 'method'>('free');
  const [methodId, setMethodId] = useState('');
  const [launchError, setLaunchError] = useState('');
  const [launching, setLaunching] = useState(false);
  const [stripMenu, setStripMenu] = useState<{ x: number; y: number } | null>(null);
  const launchLock = useRef(false);

  const wt = useCodeWorktreeState({ worktree, codePort, sessionCtx, onNotify });

  useEffect(() => {
    if (!stripMenu) return;
    const close = () => setStripMenu(null);
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') setStripMenu(null); };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [stripMenu]);

  const method =
    methods.find((m) => m.id === methodId && m.scope === 'code') ??
    methods.find((m) => m.scope === 'code');
  const version = method?.versions.find((v) => v.version === versionForLaunch(method));
  const bound = methods.find((m) => m.id === run?.method_id);
  const boundVersion = bound?.versions.find((v) => v.version === run?.version);
  const bindings = useStepBindings(mode === 'method' ? method?.id : undefined, version, scope);
  const firstBinding = version?.steps[0] && bindings.data?.[version.steps[0].id];

  const launch = async (instruction: string) => {
    if (!method || !version || !firstBinding || launchLock.current) return false;
    launchLock.current = true;
    setLaunching(true);
    setLaunchError('');
    try {
      await onLaunch({
        workspace_id: scope.id,
        worktree_id: worktree,
        method_id: method.id,
        version: version.version,
        instruction,
        scope,
      });
      setMode('free');
      return true;
    } catch (err) {
      setLaunchError(String(err));
      return false;
    } finally {
      launchLock.current = false;
      setLaunching(false);
    }
  };

  const branchLabel = worktreeStatusLabel(wt.worktreeStatus?.branch, seedContext?.branch, activeThread?.isolation_ref, worktree);
  const isRunning = activeThread?.status === 'running' || messages.some((m) => m.streaming);
  const browser = useInlineBrowser(
    activeThread === undefined ? sessionCtx.thread_id : activeThread?.id,
    isRunning,
  );

  return (
    <section className="space-view">
      {/* 36px Worktree Strip (replaces redundant .detail-bar) */}
      <div
        className="worktree-strip"
        onContextMenu={(e) => {
          e.preventDefault();
          setStripMenu({ x: e.clientX, y: e.clientY });
        }}
      >
        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
          <span className="status-chip mono">{branchLabel}</span>
          {activeThread?.parent_thread_id && <span className="attribution-pill">分叉分支</span>}
          {wt.worktreeStatus?.prepared && (
            <span className="dim num" style={{ fontSize: 11 }}>
              隔离副本已挂载{wt.worktreeListCount != null ? ` · 共 ${wt.worktreeListCount} 个` : ''}
            </span>
          )}
          <span className="dim num" style={{ fontSize: 11.5 }}>
            {activeThread ? `${humanizeThreadStatus(activeThread.status)} · ` : ''}
            {model} ·{' '}
            <span style={{ color: 'var(--ok)' }}>+{wt.totals.add}</span>{' '}
            <span style={{ color: 'var(--crit-soft)' }}>-{wt.totals.del}</span>
          </span>
        </div>
        <div className="action-row" style={{ flex: 'none' }}>
          <button type="button" className="btn-xs" disabled={wt.worktreeBusy} onClick={() => void wt.handlePrepareWorktree()}>
            准备隔离副本
          </button>
          <button type="button" className="quiet-btn" disabled={wt.diffLoading} onClick={() => void wt.loadWorktreeState()}>
            {wt.diffLoading ? '刷新中…' : '刷新改动'}
          </button>
          <button type="button" className="btn-accent-xs" disabled={wt.worktreeBusy} onClick={() => void wt.handleMergeCheck()}>
            检查可合并性
          </button>
          {wt.mergeProbe?.merge_ready && (
            <button type="button" className="btn-accent-xs" disabled={wt.worktreeBusy} onClick={() => void wt.handleMergeWorktree()}>
              确认合入主分支
            </button>
          )}
          {isRunning && onCancelTurn && (
            <button type="button" className="btn-xs" style={{ color: 'var(--crit-soft)' }} onClick={() => void onCancelTurn()}>
              中断本轮
            </button>
          )}
        </div>
      </div>

      <div className="detail-scroll">
        <div className="detail-stream-col">
          {wt.diffError && (
            <div className="error-banner" role="alert">
              <span>{wt.diffError}</span>
              <button type="button" className="btn-xs" onClick={() => void wt.loadWorktreeState()}>
                重试读取
              </button>
            </div>
          )}

          {wt.mergeResult && (
            <div className="all-clear-line" style={{ borderColor: 'var(--ok)' }}>
              <span>
                <span className="sdot is-ok" style={{ marginRight: 6, verticalAlign: 1 }} aria-hidden="true" />
                {wt.mergeResult.summary}
              </span>
              <button type="button" className="quiet-btn" onClick={() => wt.setMergeResult(null)}>
                关闭
              </button>
            </div>
          )}

          {wt.mergeProbe && (
            <div className="all-clear-line" style={{ borderColor: wt.mergeProbe.merge_ready ? 'var(--ok)' : 'var(--crit)' }}>
              <span>
                <span className={`sdot ${wt.mergeProbe.merge_ready ? 'is-ok' : 'is-crit'}`} style={{ marginRight: 6, verticalAlign: 1 }} aria-hidden="true" />
                {wt.mergeProbe.merge_summary}
                {wt.mergeProbe.conflicts && wt.mergeProbe.conflicts.length > 0 ? `：${wt.mergeProbe.conflicts.join('、')}` : ''}
              </span>
              <div className="action-row">
                {wt.mergeProbe.merge_ready && (
                  <button type="button" className="btn-accent-xs" disabled={wt.worktreeBusy} onClick={() => void wt.handleMergeWorktree()}>
                    确认合入主分支
                  </button>
                )}
                <button type="button" className="quiet-btn" onClick={() => wt.setMergeProbe(null)}>
                  关闭
                </button>
              </div>
            </div>
          )}

          <CodeConversationStream
            worktree={worktree}
            messages={messages}
            seedContext={seedContext}
            browserCard={browser.card}
            browserNotice={browser.notice}
            onForkThread={onForkThread}
          />

          <CodeDockPanels
            run={run}
            bound={bound}
            boundVersion={boundVersion}
            diffs={wt.diffs}
            totals={wt.totals}
            diffLoading={wt.diffLoading}
            worktreeBusy={wt.worktreeBusy}
            revertingPath={wt.revertingPath}
            collapsedDiffs={wt.collapsedDiffs}
            allDiffsCollapsed={wt.allDiffsCollapsed}
            readPreview={wt.readPreview}
            ptyOpen={wt.ptyOpen}
            ptyInput={wt.ptyInput}
            ptyRunning={wt.ptyRunning}
            ptyHistory={wt.ptyHistory}
            ptyError={wt.ptyError}
            seedContext={seedContext}
            onToggleDiff={(fp) => wt.setCollapsedDiffs((prev) => ({ ...prev, [fp]: !prev[fp] }))}
            onToggleAllDiffs={wt.toggleAllDiffs}
            onMergeCheck={() => void wt.handleMergeCheck()}
            onInspectFile={(fp) => void wt.handleInspectFile(fp)}
            onRevertFile={(fp) => void wt.handleRevertFile(fp)}
            onCloseReadPreview={() => wt.setReadPreview(null)}
            onTogglePty={() => wt.setPtyOpen((v) => !v)}
            onChangePtyInput={wt.setPtyInput}
            onRunShell={(cmd) => void wt.handleRunShell(cmd)}
          />
        </div>
      </div>

      <CodeLaunchBar
        worktree={worktree}
        mode={mode}
        onChangeMode={setMode}
        methods={methods}
        method={method}
        version={version}
        bindingsData={bindings.data}
        firstBinding={firstBinding}
        launching={launching}
        launchError={launchError}
        bindingsError={bindings.error}
        catalogError={catalogError}
        onSelectMethod={setMethodId}
        onLaunch={launch}
        activeThread={activeThread}
        queue={queue}
        model={model}
        effort={effort}
        route={route}
        modelOptions={modelOptions}
        effortOptions={effortOptions}
        routeOptions={routeOptions}
        onSend={onSend}
        onSteerTurn={onSteerTurn}
        onAddQueue={onAddQueue}
        onRemoveQueue={onRemoveQueue}
        onChangeModel={onChangeModel}
        onChangeEffort={onChangeEffort}
        onChangeRoute={onChangeRoute}
        browserTrigger={browser.trigger}
      />

      {stripMenu && (
        <div
          className="vw-context-menu"
          role="menu"
          style={{ left: Math.min(stripMenu.x, window.innerWidth - 180), top: Math.min(stripMenu.y, window.innerHeight - 130) }}
          onClick={(e) => e.stopPropagation()}
        >
          <button type="button" role="menuitem" className="vw-context-menu-item" onClick={() => { setStripMenu(null); void wt.loadWorktreeState(); }}>
            刷新改动对比
          </button>
          <button type="button" role="menuitem" className="vw-context-menu-item" onClick={() => { setStripMenu(null); void wt.handleMergeCheck(); }}>
            检查可合并性
          </button>
          <button type="button" role="menuitem" className="vw-context-menu-item" onClick={() => { setStripMenu(null); wt.setPtyOpen((v) => !v); }}>
            {wt.ptyOpen ? '收起工作区终端' : '展开工作区终端'}
          </button>
        </div>
      )}
    </section>
  );
}

function worktreeStatusLabel(
  statusBranch?: string | null,
  seedBranch?: string | null,
  isolationRef?: string | null,
  fallback?: string,
) {
  return statusBranch ?? seedBranch ?? isolationRef ?? fallback ?? 'main';
}
