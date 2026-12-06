import { useState } from 'react';
import type { CodeDiffFile } from '../../contracts/os.ts';
import type { CodeFixture } from '../../lib/workspace-fixtures.ts';
import { Composer, type ComposerQueueItem } from '../../shell/Composer.tsx';
import { ChevronIcon, TerminalIcon } from '../../shell/Icons.tsx';

export interface CodeStudioStageProps {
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
  onSend: (text: string) => void;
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

  const totals = diffs.reduce(
    (acc, d) => ({ add: acc.add + d.additions, del: acc.del + d.deletions }),
    { add: 0, del: 0 },
  );

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <div style={{ display: 'flex', alignItems: 'baseline', minWidth: 0 }}>
            <span className="detail-bar-title">{fixture.title}</span>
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
            const reverted = revertedPaths.includes(diff.file_path);
            const merged = mergedPaths.includes(diff.file_path);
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
          <Composer
            placeholder="继续向 wt-os-pool 追问或要求补充测试…"
            queue={queue}
            model={model}
            effort={effort}
            route={route}
            modelOptions={modelOptions}
            effortOptions={effortOptions}
            routeOptions={routeOptions}
            onSend={onSend}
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
