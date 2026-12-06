import { useMemo, useRef, useState } from 'react';
import type { CodeDiffFile, PlaybookLaunchRequest, PlaybookRun, ScopeBinding, UnifiedMethod } from '../../contracts/os.ts';
import { versionForLaunch } from '../../lib/playbook-resolver.ts';
import { useStepBindings } from '../../lib/use-playbooks.ts';
import { PlaybookSteps } from '../../shell/PlaybookSteps.tsx';
import type { CodeFixture } from '../../lib/workspace-fixtures.ts';
import { Composer, type ComposerQueueItem } from '../../shell/Composer.tsx';
import { ChevronIcon, TerminalIcon } from '../../shell/Icons.tsx';

export interface CodeStudioStageProps {
  worktree: string;
  methods: UnifiedMethod[];
  scope: ScopeBinding;
  run?: PlaybookRun;
  catalogError?: string;
  onLaunch: (request: PlaybookLaunchRequest) => Promise<void>;
  fixture: CodeFixture;
  diffs: CodeDiffFile[];
  revertedPaths: string[];
  queue: ComposerQueueItem[];
  model: string;
  effort: string;
  route: string;
  modelOptions: string[];
  effortOptions: string[];
  routeOptions: string[];
  onRevertFile: (filePath: string) => void;
  onRestoreFile: (filePath: string) => void;
  onMergeFile: (filePath: string) => void;
  onSend: (text: string) => Promise<boolean>;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onChangeModel: (v: string) => void;
  onChangeEffort: (v: string) => void;
  onChangeRoute: (v: string) => void;
}

function splitHunkLines(hunk: string) {
  return hunk.split('\n').map((line) => {
    if (line.startsWith('@@')) return { cls: 'dim', text: line };
    if (line.startsWith('+')) return { cls: 'add', text: line };
    if (line.startsWith('-')) return { cls: 'del', text: line };
    return { cls: '', text: line };
  });
}

export function CodeStudioStage({
  worktree, methods, scope, run, catalogError, onLaunch,
  fixture,
  diffs,
  revertedPaths,
  queue,
  model,
  effort,
  route,
  modelOptions,
  effortOptions,
  routeOptions,
  onRevertFile,
  onRestoreFile,
  onMergeFile,
  onSend,
  onAddQueue,
  onRemoveQueue,
  onChangeModel,
  onChangeEffort,
  onChangeRoute,
}: CodeStudioStageProps) {
  const [workedOpen, setWorkedOpen] = useState(true);
  const [ptyOpen, setPtyOpen] = useState(false);
  const [mergedPaths, setMergedPaths] = useState<string[]>([]);
  const [mode, setMode] = useState<'free' | 'method'>('free');
  const [methodId, setMethodId] = useState('');
  const [launchError, setLaunchError] = useState('');
  const [launching, setLaunching] = useState(false);
  const launchLock = useRef(false);
  const method = methods.find((m) => m.id === methodId && m.scope === 'code') ?? methods.find((m) => m.scope === 'code');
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
      await onLaunch({ workspace_id: scope.id, worktree_id: worktree, method_id: method.id, version: version.version, instruction, scope });
      setMode('free');
      return true;
    } catch (err) {
      setLaunchError(String(err));
      return false;
    } finally { launchLock.current = false; setLaunching(false); }
  };

  const totals = useMemo(
    () =>
      diffs.reduce(
        (acc, d) => ({ add: acc.add + d.additions, del: acc.del + d.deletions }),
        { add: 0, del: 0 },
      ),
    [diffs],
  );
  const revertedSet = useMemo(() => new Set(revertedPaths), [revertedPaths]);
  const mergedSet = useMemo(() => new Set(mergedPaths), [mergedPaths]);

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <div style={{ display: 'flex', alignItems: 'baseline', minWidth: 0 }}>
            <span className="detail-bar-title">Meridian / {worktree}</span>
            <span className="detail-bar-sub mono">{fixture.fileFocus}</span>
          </div>
          <span className="detail-bar-status num">
            <span className="ring-pulse" aria-hidden="true" />
            <span>
              {model} ·{' '}
              <span style={{ color: 'var(--ok)' }}>+{totals.add}</span>{' '}
              <span style={{ color: 'var(--crit)' }}>-{totals.del}</span>
            </span>
          </span>
        </div>
      </div>

      <div className="detail-scroll">
        <div className="detail-stream-col">
          <div className="stream-prompt-bubble">{fixture.prompt}</div>
          {run && bound && boundVersion && <section className="ops-section" aria-label="已启动的做法">
            <h3 className="section-title">{bound.title} · v{run.version} <small>已启动</small></h3>
            <p>{run.instruction}</p><PlaybookSteps version={boundVersion} activeStep={run.step_id} />
          </section>}

          <div className="worked-block">
            <button
              type="button"
              className="worked-sum"
              aria-expanded={workedOpen}
              onClick={() => setWorkedOpen((v) => !v)}
              style={{ width: '100%' }}
            >
              <span
                style={{
                  display: 'inline-flex',
                  transform: workedOpen ? 'rotate(90deg)' : 'none',
                  transition: 'transform .15s var(--ease)',
                }}
              >
                <ChevronIcon className="chev" size={12} />
              </span>
              <span>{fixture.workedSummary}</span>
              <span className="dim num" style={{ marginLeft: 'auto' }}>
                {fixture.workedMeta}
              </span>
            </button>
            {workedOpen && (
              <div className="worked-body">
                {fixture.workedSteps.map((s) => (
                  <div key={s.id} style={s.tone === 'ok' ? { color: 'var(--ok)' } : undefined}>
                    {s.text}
                  </div>
                ))}
              </div>
            )}
          </div>

          {diffs.map((diff) => {
            const reverted = revertedSet.has(diff.file_path);
            const merged = mergedSet.has(diff.file_path);
            return (
              <div className={`diff-box ${reverted ? 'is-reverted' : ''}`} key={diff.file_path}>
                <div className="diff-head">
                  <span className="mono" style={{ fontSize: 12 }}>
                    {diff.file_path}{' '}
                    <span style={{ color: 'var(--ok)' }}>+{diff.additions}</span>{' '}
                    <span style={{ color: 'var(--crit)' }}>-{diff.deletions}</span>
                    {reverted && <span className="dim"> · 已还原</span>}
                    {merged && <span className="dim"> · 已合入</span>}
                  </span>
                  <div style={{ display: 'flex', gap: 6 }}>
                    {reverted ? (
                      <button
                        type="button"
                        className="btn-xs"
                        onClick={() => onRestoreFile(diff.file_path)}
                      >
                        恢复此文件
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="btn-xs"
                        onClick={() => onRevertFile(diff.file_path)}
                      >
                        还原此文件
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn-accent-xs"
                      disabled={reverted || merged}
                      onClick={() => {
                        setMergedPaths((prev) => [...prev, diff.file_path]);
                        onMergeFile(diff.file_path);
                      }}
                    >
                      {merged ? '已合入主分支' : '合入主分支'}
                    </button>
                  </div>
                </div>
                {splitHunkLines(diff.hunk).map((line, i) => (
                  <div className={`diff-line ${line.cls}`} key={i}>
                    {line.text}
                  </div>
                ))}
              </div>
            );
          })}

          <div>
            <button
              type="button"
              className="pty-bar"
              aria-expanded={ptyOpen}
              onClick={() => setPtyOpen((v) => !v)}
            >
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                <TerminalIcon />
                <span>{fixture.pty.label}</span>
              </span>
              <span style={{ color: 'var(--ok)' }}>{fixture.pty.status}</span>
            </button>
            {ptyOpen && <div className="pty-body">{fixture.pty.lines.join('\n')}</div>}
          </div>
        </div>
      </div>

      <div className="detail-bottom-wrap">
        <div className="detail-bottom-inner">
          <div className="launch-mode" role="group" aria-label="代码启动模式">
            <button className="tab" aria-pressed={mode === 'free'} onClick={() => setMode('free')}>自由对话</button>
            <button className="tab" aria-pressed={mode === 'method'} onClick={() => setMode('method')}>按做法启动</button>
          </div>
          {mode === 'method' && <div className="launch-preview">
            {method && version && <>
              <div className="ops-line"><label>代码做法 <select value={method.id} onChange={(e) => setMethodId(e.target.value)}>
                {methods.filter((m) => m.scope === 'code').map((m) => <option key={m.id} value={m.id}>{m.title} · v{versionForLaunch(m)}</option>)}
              </select></label><button className="btn-xs" disabled={launching || !firstBinding} onClick={() => launch(method.title)}>启动做法</button></div>
              <PlaybookSteps version={version} bindings={bindings.data} />
            </>}
            {!method && <p>暂无代码做法</p>}
            {(launchError || bindings.error || catalogError) && <p role="alert">{launchError || bindings.error || catalogError}</p>}
          </div>}
          <Composer
            placeholder={mode === 'method' ? '输入本次功能需求，按所选做法启动…' : `继续向 ${worktree} 追问或要求补充测试…`}
            sendDisabled={mode === 'method' && (!firstBinding || launching)}
            boundRouteLabel={mode === 'method' ? firstBinding?.model ?? '按职责分配' : undefined}
            queue={queue}
            model={model}
            effort={effort}
            route={route}
            modelOptions={modelOptions}
            effortOptions={effortOptions}
            routeOptions={routeOptions}
            onSend={mode === 'method' ? launch : onSend}
            onAddQueue={onAddQueue}
            onRemoveQueue={onRemoveQueue}
            onChangeModel={onChangeModel}
            onChangeEffort={onChangeEffort}
            onChangeRoute={onChangeRoute}
          />
        </div>
      </div>
    </section>
  );
}
