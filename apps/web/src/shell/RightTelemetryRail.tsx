/**
 * Right telemetry rail shell: switches between Overview, Quota, History, Live,
 * and Video-only Assistant/Inspector panes while preserving agy-monochrome chrome.
 */
import type { TauriHistoryFixture, TauriOverviewFixture } from '../lib/bridge.ts';
import type {
  CycleRangeId,
  HistoryFixture,
  HistoryPeriodId,
  HistoryViewId,
  LiveScopeId,
  LiveSourceId,
  OverviewFixture,
  QuotaFixture,
  RightTabId,
  SpaceId,
  VideoCanvasNode,
  WorkspaceFixtures,
} from '../lib/workspace-fixtures.ts';
import type { ComposerQueueItem } from './Composer.tsx';
import { RefreshIcon } from './Icons.tsx';
import { formatCompact, type AssistantMessage } from './right-rail/formatters.ts';
import { HistoryPane } from './right-rail/HistoryPane.tsx';
import { LivePane } from './right-rail/LivePane.tsx';
import { OverviewPane } from './right-rail/OverviewPane.tsx';
import { QuotaPane } from './right-rail/QuotaPane.tsx';
import {
  AssistantPane,
  InspectorPane,
  RunAttribution,
  type RunAttributionProps,
} from './right-rail/VideoInspectorPanes.tsx';

export { formatCompact, type AssistantMessage };

export interface RightTelemetryRailProps extends RunAttributionProps {
  fixture: WorkspaceFixtures;
  activeTab: RightTabId;
  isVideo: boolean;
  isTauriMode?: boolean;
  lang: 'en' | 'zh';
  overview: OverviewFixture | TauriOverviewFixture;
  history?: HistoryFixture | TauriHistoryFixture;
  quota: QuotaFixture;
  quotaAccountId: string;
  autoWake: Record<string, boolean>;
  cycleRange: CycleRangeId;
  drillColumnId: string | null;
  ctxExpanded: boolean;
  historyView: HistoryViewId;
  historyPeriod: HistoryPeriodId;
  priceSynced: boolean;
  liveScope: LiveScopeId;
  liveSource: LiveSourceId;
  liveSearch: string;
  stoppedSessionIds: string[];
  confirmStopId: string | null;
  focusedVideoNode: VideoCanvasNode;
  inspectorParams: Record<string, string>;
  assistantMessages: AssistantMessage[];
  assistantQueue: ComposerQueueItem[];
  onSelectTab: (tab: RightTabId) => void;
  onToggleLang: (lang: 'en' | 'zh') => void;
  onRefresh: () => void;
  onSelectAccount: (id: string) => void;
  onToggleWake: (poolId: string) => void;
  onChangeCycleRange: (r: CycleRangeId) => void;
  onDrill: (columnId: string | null) => void;
  onToggleCtx: () => void;
  onChangeHistoryView: (v: HistoryViewId) => void;
  onChangeHistoryPeriod: (p: HistoryPeriodId) => void;
  onSyncPrice: () => void;
  onChangeLiveScope: (s: LiveScopeId) => void;
  onChangeLiveSource: (s: LiveSourceId) => void;
  onChangeLiveSearch: (v: string) => void;
  onAskStop: (id: string | null) => void;
  onConfirmStop: (id: string) => void;
  onOpenSpace: (space: SpaceId) => void;
  onDirectRun: () => void;
  onAssistantSend: (text: string) => void;
  onAssistantSuggestion: (text: string) => void;
  onRemoveAssistantQueue: (id: string) => void;
  onChangeInspectorParam: (key: string, value: string) => void;
}

const BASE_TABS: Array<{ id: RightTabId; label: string }> = [
  { id: 'live', label: '实时' },
  { id: 'overview', label: '概览' },
  { id: 'quota', label: '额度' },
  { id: 'history', label: '历史' },
];

const VIDEO_TABS: Array<{ id: RightTabId; label: string }> = [
  { id: 'assistant', label: '助手' },
  { id: 'inspector', label: '属性' },
];

export function RightTelemetryRail(props: RightTelemetryRailProps) {
  const { fixture, activeTab, isVideo, lang, onSelectTab, onToggleLang, onRefresh } = props;
  const tabs = isVideo ? [...VIDEO_TABS, ...BASE_TABS] : BASE_TABS;

  return (
    <aside className="right-rail" aria-label="遥测右栏">
      <header className="bar">
        <nav className="tabs" role="tablist">
          {tabs.map((t) => (
            <button
              key={t.id}
              type="button"
              role="tab"
              className="tab"
              aria-selected={activeTab === t.id}
              onClick={() => onSelectTab(t.id)}
            >
              {t.label}
            </button>
          ))}
        </nav>
        <div className="bar-actions">
          <button
            type="button"
            className="icon-btn"
            title="刷新遥测"
            aria-label="刷新遥测"
            onClick={onRefresh}
          >
            <RefreshIcon />
          </button>
          <div className="lang-pill">
            <button type="button" aria-pressed={lang === 'en'} onClick={() => onToggleLang('en')}>
              EN
            </button>
            <button type="button" aria-pressed={lang === 'zh'} onClick={() => onToggleLang('zh')}>
              中
            </button>
          </div>
        </div>
      </header>

      <div className="pane" hidden={activeTab !== 'overview'}>
        <OverviewPane fixture={props.overview} isTauriMode={props.isTauriMode} />
      </div>

      <div className="pane" hidden={activeTab !== 'quota'}>
        <QuotaPane
          fixture={props.quota}
          accountId={props.quotaAccountId}
          autoWake={props.autoWake}
          cycleRange={props.cycleRange}
          drillColumnId={props.drillColumnId}
          ctxExpanded={props.ctxExpanded}
          onSelectAccount={props.onSelectAccount}
          onToggleWake={props.onToggleWake}
          onChangeRange={props.onChangeCycleRange}
          onDrill={props.onDrill}
          onToggleCtx={props.onToggleCtx}
        />
      </div>

      <div className="pane" hidden={activeTab !== 'history'}>
        <HistoryPane
          fixture={props.history ?? fixture.history}
          isTauriMode={props.isTauriMode}
          view={props.historyView}
          period={props.historyPeriod}
          priceSynced={props.priceSynced}
          onChangeView={props.onChangeHistoryView}
          onChangePeriod={props.onChangeHistoryPeriod}
          onSyncPrice={props.onSyncPrice}
        />
      </div>

      <div className="pane" hidden={activeTab !== 'live'}>
        <RunAttribution key={props.playbookRun?.id ?? props.contextLabel} {...props} />
        <LivePane
          sessions={fixture.live}
          scope={props.liveScope}
          source={props.liveSource}
          search={props.liveSearch}
          stoppedIds={props.stoppedSessionIds}
          confirmStopId={props.confirmStopId}
          onChangeScope={props.onChangeLiveScope}
          onChangeSource={props.onChangeLiveSource}
          onChangeSearch={props.onChangeLiveSearch}
          onAskStop={props.onAskStop}
          onConfirmStop={props.onConfirmStop}
          onOpenSpace={props.onOpenSpace}
          onDirectRun={props.onDirectRun}
        />
      </div>

      <div className="pane is-flex" hidden={activeTab !== 'assistant'}>
        <AssistantPane
          node={props.focusedVideoNode}
          suggestions={fixture.assistantSuggestions}
          messages={props.assistantMessages}
          queue={props.assistantQueue}
          onSend={props.onAssistantSend}
          onSuggestion={props.onAssistantSuggestion}
          onRemoveQueue={props.onRemoveAssistantQueue}
        />
      </div>

      <div className="pane" hidden={activeTab !== 'inspector'}>
        <InspectorPane
          node={props.focusedVideoNode}
          params={props.inspectorParams}
          onChangeParam={props.onChangeInspectorParam}
        />
      </div>
    </aside>
  );
}
