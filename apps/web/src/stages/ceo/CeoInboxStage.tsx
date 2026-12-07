/**
 * CEO Overview stage: approval queue, in-flow assistant reply transcript,
 * browser handoff preview, active tasks list, and global task composer.
 */
import { useState } from 'react';
import { useOptionalWorkbench } from '../../app/WorkbenchContext.tsx';
import type {
  CeoViewData,
  McnAccount,
  RunningTaskSeed,
  SpaceId,
} from '../../contracts/os.ts';
import type { BrowserMode, CeoApprovalCard } from '../../lib/bridge.ts';
import { Composer, type ComposerQueueItem } from '../../shell/Composer.tsx';
import { ChevronIcon } from '../../shell/Icons.tsx';
import { useInlineBrowser } from '../../shell/InlineBrowserCard.tsx';
import { AccountMatrixPane } from './AccountMatrixPane.tsx';
import { ApprovalQueueSection } from './ApprovalQueueSection.tsx';
import { CeoRunningTasksList } from './CeoRunningTasksList.tsx';
import { DepartmentReportPane } from './DepartmentReportPane.tsx';

export interface CeoInboxStageProps {
  tab: CeoTab;
  onChangeTab: (tab: CeoTab) => void;
  viewData: CeoViewData;
  runningTasks?: RunningTaskSeed[];
  kernelConnected?: boolean;
  approvals: CeoApprovalCard[];
  accounts: McnAccount[];
  accountError?: string;
  inboxError?: string;
  onAccountsChanged: () => void;
  resolvedApprovals: Record<string, string>;
  runningTaskIds: string[];
  browserState: BrowserMode;
  queue: ComposerQueueItem[];
  model: string;
  effort: string;
  route: string;
  modelOptions: string[];
  effortOptions: string[];
  routeOptions: string[];
  parallelCount: number;
  pendingCount: number;
  liveCostUsd: number;
  onResolveApproval: (
    id: string,
    decision: string,
    resolutionPayload?: Record<string, unknown>,
  ) => void;
  onOpenSpace: (space: SpaceId) => void;
  onSend: (text: string) => void;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onChangeModel: (v: string) => void;
  onChangeEffort: (v: string) => void;
  onChangeRoute: (v: string) => void;
}

const CEO_TABS = ['收件箱', '账号产线', '部门日报'] as const;
export type CeoTab = (typeof CEO_TABS)[number];

export function CeoInboxStage({
  tab,
  onChangeTab,
  viewData,
  runningTasks,
  kernelConnected,
  approvals,
  accounts,
  accountError,
  inboxError,
  onAccountsChanged,
  resolvedApprovals,
  runningTaskIds,
  queue,
  model,
  effort,
  route,
  modelOptions,
  effortOptions,
  routeOptions,
  parallelCount,
  pendingCount,
  liveCostUsd,
  onResolveApproval,
  onOpenSpace,
  onSend,
  onAddQueue,
  onRemoveQueue,
  onChangeModel,
  onChangeEffort,
  onChangeRoute,
}: CeoInboxStageProps) {
  const [openWorkIds, setOpenWorkIds] = useState<Record<string, boolean>>({});
  const tasks = runningTasks ?? viewData.running;
  const workbench = useOptionalWorkbench();
  const selectedThread = workbench?.threads.find(
    (thread) => thread.id === workbench.activeThreadId && !thread.archived,
  );
  const browserThread =
    selectedThread ??
    workbench?.threads.find(
      (thread) => thread.studio_id === (route.includes('代码') ? 'code' : 'video') && !thread.archived,
    );
  const browser = useInlineBrowser(
    tab === '收件箱' ? browserThread?.id : null,
    browserThread?.status === 'running',
  );
  const threadMessages =
    browserThread?.id === workbench?.derived.activeCodeThread?.id
      ? workbench?.codeMessages
      : browserThread?.id === workbench?.derived.activeVideoThread?.id
        ? workbench?.assistantMessages
        : undefined;
  const recentTranscript = (threadMessages ?? []).slice(-4);

  return (
    <section className="space-view">
      <div
        className="stage-tabs"
        role="tablist"
        aria-label="总览分类"
        onKeyDown={(e) => {
          const idx = CEO_TABS.indexOf(tab);
          if (e.key === 'ArrowRight') {
            e.preventDefault();
            onChangeTab(CEO_TABS[(idx + 1) % CEO_TABS.length]);
          } else if (e.key === 'ArrowLeft') {
            e.preventDefault();
            onChangeTab(CEO_TABS[(idx - 1 + CEO_TABS.length) % CEO_TABS.length]);
          } else if (e.key === '1' || e.key === '2' || e.key === '3') {
            onChangeTab(CEO_TABS[Number(e.key) - 1]);
          }
        }}
      >
        {CEO_TABS.map((t) => (
          <button
            key={t}
            type="button"
            className="tab"
            role="tab"
            aria-selected={t === tab}
            onClick={() => onChangeTab(t)}
          >
            {t}
          </button>
        ))}
      </div>

      <div className="detail-scroll">
        <div className="detail-stream-col" role="tabpanel" aria-label={tab}>
          {tab === '账号产线' && (
            <AccountMatrixPane
              accounts={accounts}
              error={accountError}
              onChange={onAccountsChanged}
              onInbox={() => onChangeTab('收件箱')}
            />
          )}
          {tab === '部门日报' && <DepartmentReportPane />}
          {tab === '收件箱' && (
            <>
              <ApprovalQueueSection
                approvals={approvals}
                resolvedApprovals={resolvedApprovals}
                pendingCount={pendingCount}
                inboxError={inboxError}
                onRetryInbox={onAccountsChanged}
                onResolveApproval={onResolveApproval}
                onOpenSpace={onOpenSpace}
              />

              {recentTranscript.length > 0 && (
                <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                  <div className="sec-row-head">
                    <span>近期指令回执</span>
                    <span className="dim num">{browserThread?.title ?? ''}</span>
                  </div>
                  {recentTranscript.map((m) =>
                    m.role === 'user' ? (
                      <div key={m.id} className="stream-prompt-bubble">
                        {m.text}
                      </div>
                    ) : (
                      <div key={m.id} className="stream-reply-note" style={{ maxWidth: '100%' }}>
                        {m.reasoningText && (
                          <div className="worked-block" style={{ marginBottom: 4 }}>
                            <button
                              type="button"
                              className="worked-sum"
                              aria-expanded={!!openWorkIds[m.id]}
                              onClick={() =>
                                setOpenWorkIds((prev) => ({ ...prev, [m.id]: !prev[m.id] }))
                              }
                            >
                              <ChevronIcon className="chev" size={11} />
                              <span>思考与执行（{m.reasoningText.length} 字）</span>
                            </button>
                            {openWorkIds[m.id] && (
                              <div className="worked-body">{m.reasoningText}</div>
                            )}
                          </div>
                        )}
                        <div style={{ color: 'var(--fg)', whiteSpace: 'pre-wrap' }}>
                          {m.text || (m.streaming ? '正在执行回复…' : '')}
                        </div>
                      </div>
                    ),
                  )}
                </div>
              )}

              {browser.card}
              {browser.notice}

              <CeoRunningTasksList
                tasks={tasks}
                kernelConnected={kernelConnected}
                runningTaskIds={runningTaskIds}
                parallelCount={parallelCount}
                liveCostUsd={liveCostUsd}
                onOpenSpace={onOpenSpace}
              />
            </>
          )}
        </div>
      </div>

      {tab === '收件箱' ? (
        <div className="detail-bottom-wrap">
          <div className="detail-bottom-inner">
            <Composer
              draftKey="ceo:inbox"
              placeholder="直接下达新任务，例如「把发布会视频片头剪紧凑一点」或「检查代码改动」…"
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
              browserTrigger={browser.trigger}
            />
          </div>
        </div>
      ) : (
        <div
          className="ceo-non-inbox-footer"
          style={{
            flex: 'none',
            borderTop: '1px solid var(--line-soft)',
            padding: '8px 20px',
            background: 'var(--surface-center)',
          }}
        >
          <div
            className="detail-bottom-inner"
            style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' }}
          >
            <span className="dim" style={{ fontSize: 12 }}>
              任务指令请在「收件箱」下达
            </span>
            <button
              type="button"
              className="btn-xs"
              style={{ minHeight: 24 }}
              onClick={() => onChangeTab('收件箱')}
            >
              返回收件箱下达任务 →
            </button>
          </div>
        </div>
      )}
    </section>
  );
}
