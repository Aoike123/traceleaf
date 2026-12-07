/**
 * Right Telemetry & Video Creation Rail:
 * - On non-video spaces: pure 4-tab telemetry (`实时 | 概览 | 额度 | 历史`).
 * - On video space: default 2-tab creation mode (`属性 | 助手`) + 40px edge-docked
 *   mode strip (`属性` / `助手` / `遥测` 1-click switch), never rendering 6 cramped tabs.
 */
import { useWorkbench } from '../app/WorkbenchContext.tsx';
import type { RightTabId } from '../contracts/os.ts';
import { bindProjectMethod } from '../lib/bridge.ts';
import { t } from '../lib/i18n.ts';
import { ASSISTANT_SUGGESTION_TEMPLATES } from '../lib/studio-options.ts';
import {
  AssistantIcon,
  PropsIcon,
  RefreshIcon,
  TelemetryIcon,
} from './Icons.tsx';
import { formatCompact, type AssistantMessage } from './right-rail/formatters.ts';
import { HistoryPane } from './right-rail/history/HistoryPane.tsx';
import { LivePane } from './right-rail/LivePane.tsx';
import { OverviewPane } from './right-rail/OverviewPane.tsx';
import { QuotaPane } from './right-rail/QuotaPane.tsx';
import { AssistantPane } from './right-rail/DirectorAssistantPane.tsx';
import { InspectorPane } from './right-rail/VideoNodeInspectorPane.tsx';
import { RunAttribution } from './right-rail/RunAttributionBar.tsx';
import { RightSheetContainer } from './right-rail/RightSheetContainer.tsx';

export { formatCompact, type AssistantMessage };

const TELEMETRY_TABS: Array<{ id: RightTabId; key: 'rtab.live' | 'rtab.overview' | 'rtab.quota' | 'rtab.history' }> = [
  { id: 'live', key: 'rtab.live' },
  { id: 'overview', key: 'rtab.overview' },
  { id: 'quota', key: 'rtab.quota' },
  { id: 'history', key: 'rtab.history' },
];

const VIDEO_CREATION_TABS: Array<{ id: RightTabId; key: 'rtab.inspector' | 'rtab.assistant' }> = [
  { id: 'inspector', key: 'rtab.inspector' },
  { id: 'assistant', key: 'rtab.assistant' },
];

export function RightTelemetryRail() {
  const wb = useWorkbench();
  const isVideo = wb.space === 'video';
  const showTelemetryInVideo = isVideo && wb.videoRightMode === 'telemetry';
  const tabs = isVideo && !showTelemetryInVideo ? VIDEO_CREATION_TABS : TELEMETRY_TABS;
  const isTauriMode = wb.bridge.mode === 'tauri';

  const handleStripClick = (targetMode: 'creation' | 'telemetry', targetTab: RightTabId) => {
    const isSame =
      !wb.rightCollapsed &&
      wb.videoRightMode === targetMode &&
      (targetMode === 'telemetry' || wb.rtab === targetTab);
    if (isSame) {
      wb.setRightCollapsed(true);
      return;
    }
    wb.setVideoRightMode(targetMode);
    wb.setRtab(targetTab);
    wb.setRightCollapsed(false);
  };

  return (
    <aside className="right-rail" aria-label={isVideo ? '属性与助手栏' : '遥测右栏'}>
      <div className="right-rail-main" hidden={isVideo && wb.rightCollapsed}>
        <header className="bar">
          <nav className="tabs" role="tablist">
            {tabs.map((tab) => (
              <button
                key={tab.id}
                type="button"
                role="tab"
                className="tab"
                aria-selected={wb.rtab === tab.id}
                onClick={() => wb.setRtab(tab.id)}
              >
                {t(wb.lang, tab.key)}
              </button>
            ))}
          </nav>
          <div className="bar-actions">
            {showTelemetryInVideo && (
              <button
                type="button"
                className="btn-xs"
                style={{ minHeight: 24, padding: '0 8px', fontSize: 11 }}
                onClick={() => {
                  wb.setVideoRightMode('creation');
                  wb.setRtab('inspector');
                }}
                title="返回属性/助手创作面板"
              >
                创作
              </button>
            )}
            <button
              type="button"
              className="icon-btn"
              title={t(wb.lang, 'rtab.refresh')}
              aria-label={t(wb.lang, 'rtab.refresh')}
              onClick={wb.refreshTelemetry}
            >
              <RefreshIcon />
            </button>
            <div className="lang-pill">
              <button
                type="button"
                aria-pressed={wb.lang === 'en'}
                onClick={() => wb.setLang('en')}
              >
                EN
              </button>
              <button
                type="button"
                aria-pressed={wb.lang === 'zh'}
                onClick={() => wb.setLang('zh')}
              >
                中
              </button>
            </div>
          </div>
        </header>

        {isVideo && !showTelemetryInVideo && (
          <>
            <div
              className="action-row"
              style={{
                padding: '6px 12px',
                borderBottom: '1px solid var(--line-soft)',
                background: 'var(--surface-panel)',
              }}
            >
              <button
                type="button"
                className="btn-xs"
                aria-pressed={wb.rightSheet === 'method'}
                onClick={() => wb.toggleRightSheet('method')}
              >
                做法 · {wb.derived.currentMethod?.title ?? '默认'} ▾
              </button>
              <button
                type="button"
                className="btn-xs"
                aria-pressed={wb.rightSheet === 'model'}
                onClick={() => wb.toggleRightSheet('model')}
              >
                模型 ▾
              </button>
              <button
                type="button"
                className="btn-xs"
                aria-pressed={wb.rightSheet === 'export'}
                onClick={() => wb.toggleRightSheet('export')}
                title={
                  wb.videoStaleCount > 0
                    ? `导出（${wb.videoStaleCount} 处素材已变更待重烘）`
                    : '导出'
                }
              >
                <span>导出</span>
                {wb.videoStaleCount > 0 && (
                  <span
                    className="sdot is-warn"
                    aria-hidden="true"
                    title={`${wb.videoStaleCount} 处待更新`}
                  />
                )}
              </button>
            </div>
            <RightSheetContainer
              activeSheet={wb.rightSheet}
              onClose={() => wb.setRightSheet(null)}
              methods={wb.methodsData.filter((m) => m.scope === 'video')}
              activeMethodId={wb.derived.currentMethod?.id}
              onSelectMethod={(methodId) => {
                const projId = wb.derived.activeVideoProject.workspaceId ?? wb.activeVideoProjectId;
                if (projId) {
                  void bindProjectMethod(projId, methodId).then(() =>
                    wb.refreshOperations(),
                  );
                }
              }}
              model={wb.model}
              modelOptions={wb.modelOptions}
              onChangeModel={wb.setModel}
              onOpenWorkshop={() => {
                wb.setRightSheet(null);
                wb.selectSpace('workshop');
              }}
              renderExportSheet={() => (
                <div className="action-row" style={{ justifyContent: 'space-between' }}>
                  <span className="dim" style={{ fontSize: 11.5 }}>
                    将当前成片序列提交至本地渲染队列
                  </span>
                  <button
                    type="button"
                    className="btn-cta-final is-compact"
                    onClick={() => {
                      wb.setRightSheet(null);
                      window.dispatchEvent(new CustomEvent('vw:open-export'));
                    }}
                  >
                    打开导出配置
                  </button>
                </div>
              )}
            />
          </>
        )}

        <div className="pane" hidden={wb.rtab !== 'overview'}>
          <OverviewPane data={wb.derived.overviewMetrics} isTauriMode={isTauriMode} />
        </div>

        <div className="pane" hidden={wb.rtab !== 'quota'}>
          <QuotaPane data={wb.derived.quotaMetrics} />
        </div>

        <div className="pane" hidden={wb.rtab !== 'history'}>
          <HistoryPane
            data={wb.derived.historyMetrics}
            isTauriMode={isTauriMode}
            cleanupItems={wb.cleanupItems}
            cleanedIds={wb.cleanedIds}
            onClean={(ids) =>
              wb.setCleanedIds((prev) => Array.from(new Set([...prev, ...ids])))
            }
            onCleanAll={() =>
              wb.setCleanedIds(wb.cleanupItems.map((item) => item.id))
            }
          />
        </div>

        <div className="pane" hidden={wb.rtab !== 'live'}>
          <RunAttribution
            key={wb.derived.currentRun?.id ?? (wb.lastStudio === 'code' ? wb.worktree : wb.derived.activeVideoProject.label)}
            playbookRun={wb.derived.currentRun}
            methodTitle={wb.derived.currentMethod?.title}
            stepTitle={wb.derived.currentStep?.title}
            binding={wb.derived.currentBinding}
            contextLabel={
              wb.lastStudio === 'code' ? wb.worktree : wb.derived.activeVideoProject.label
            }
            freeModel={wb.model}
            bindingError={
              wb.methodsData.length === 0
                ? wb.catalogError
                : wb.playbookError
            }
            onChangeRunTier={wb.changeRunTier}
          />
          <LivePane
            sessions={wb.liveSessions}
            threads={wb.threads}
            branchLeavesByThread={wb.branchLeavesByThread}
            isTauriMode={isTauriMode}
            tauriThreads={wb.tauriThreads}
            activeThreadId={wb.activeThreadId}
            onOpenSpace={wb.selectSpace}
            onSelectThread={(threadId, space) => wb.selectThread(threadId, space)}
            onForkThread={(threadId, fromNodeId, title) => {
              void wb.forkThread(threadId, fromNodeId, title);
            }}
            onSwitchBranch={(threadId, leafNodeId) => {
              void wb.switchBranch(threadId, leafNodeId);
            }}
            onCancelTurn={(threadId) => {
              void wb.cancelTurn(threadId);
            }}
          />
        </div>

        <div className="pane is-flex" hidden={wb.rtab !== 'assistant'}>
          <AssistantPane
            selection={wb.videoFocusSelection}
            projectLabel={wb.derived.activeVideoProject.label}
            activeThread={wb.derived.activeVideoThread}
            workflow={wb.videoWorkflow}
            suggestions={ASSISTANT_SUGGESTION_TEMPLATES}
            messages={wb.assistantMessages}
            queue={wb.assistantQueue}
            onSend={(text) => wb.handleAssistantSend(text)}
            onSteerTurn={
              wb.derived.activeVideoThread
                ? (text) => wb.steerTurn(wb.derived.activeVideoThread!.id, text)
                : undefined
            }
            onCancelTurn={
              wb.derived.activeVideoThread
                ? () => wb.cancelTurn(wb.derived.activeVideoThread!.id)
                : undefined
            }
            onForkThread={
              wb.derived.activeVideoThread
                ? async (fromNodeId, title) => {
                    await wb.forkThread(wb.derived.activeVideoThread!.id, fromNodeId, title);
                  }
                : undefined
            }
            onApprovePhaseGate={wb.approveVideoPhaseGate}
            onClearFocus={() => wb.setVideoFocusSelection(null)}
            onSuggestion={(text) =>
              wb.setAssistantQueue((prev) => [...prev, { id: `aq_${Date.now()}`, text }])
            }
            onRemoveQueue={(id) =>
              wb.setAssistantQueue((prev) => prev.filter((q) => q.id !== id))
            }
            onClearMessages={() => wb.clearAssistantMessages()}
            onOpenSpace={wb.selectSpace}
          />
        </div>

        <div className="pane" hidden={wb.rtab !== 'inspector'}>
          <InspectorPane
            selection={wb.videoFocusSelection}
            projectLabel={wb.derived.activeVideoProject.label}
            params={wb.inspectorParams}
            onChangeParam={wb.setInspectorParam}
            onPatchSelection={wb.patchVideoInspector}
          />
        </div>
      </div>

      {isVideo && (
        <div className="right-rail-strip" role="toolbar" aria-label="右栏模式">
          <button
            type="button"
            className="right-rail-strip-btn"
            aria-pressed={!wb.rightCollapsed && wb.videoRightMode === 'creation' && wb.rtab === 'inspector'}
            onClick={() => handleStripClick('creation', 'inspector')}
            title={t(wb.lang, 'rtab.inspector')}
            aria-label={t(wb.lang, 'rtab.inspector')}
          >
            <PropsIcon />
          </button>
          <button
            type="button"
            className="right-rail-strip-btn"
            aria-pressed={!wb.rightCollapsed && wb.videoRightMode === 'creation' && wb.rtab === 'assistant'}
            onClick={() => handleStripClick('creation', 'assistant')}
            title={t(wb.lang, 'rtab.assistant')}
            aria-label={t(wb.lang, 'rtab.assistant')}
          >
            <AssistantIcon />
          </button>
          <button
            type="button"
            className="right-rail-strip-btn"
            aria-pressed={!wb.rightCollapsed && wb.videoRightMode === 'telemetry'}
            onClick={() => handleStripClick('telemetry', 'overview')}
            title={t(wb.lang, 'rtab.telemetry')}
            aria-label={t(wb.lang, 'rtab.telemetry')}
          >
            <TelemetryIcon />
          </button>
        </div>
      )}
    </aside>
  );
}
