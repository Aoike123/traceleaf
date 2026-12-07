/**
 * Center stage router dispatching between CEO Inbox, Browser Takeover, Code Studio,
 * Video Studio, Roles/Playbooks, Engines/Pools, Cleanup, and Settings.
 */
import type { Dispatch, SetStateAction } from 'react';
import type {
  CliDriverPreset,
  McnAccount,
  MethodVersion,
  PlaybookLaunchRequest,
  PlaybookRun,
  ResolvedRoleBinding,
  RoleProfile,
  RoutingStrategy,
  UnifiedMethod,
  CodeDiffFile,
} from '../contracts/os.ts';
import type { CeoApprovalCard, UpsertPoolEndpointRequest } from '../lib/bridge.ts';
import type { PreviewAppState } from '../lib/preview-data.ts';
import type {
  ScopeBinding,
} from '../contracts/os.ts';
import type {
  SpaceId,
  VideoCanvasNode,
  VideoProjectEntry,
  WorkspaceFixtures,
} from '../lib/workspace-fixtures.ts';
import type { ComposerQueueItem } from '../shell/Composer.tsx';
import { BrowserTakeoverStage, type BrowserState } from '../stages/BrowserTakeoverStage.tsx';
import { CeoInboxStage, type CeoTab } from '../stages/CeoInboxStage.tsx';
import { CleanupStage, EnginesStage, RolesStage } from '../stages/SystemStages.tsx';
import { CodeStudioStage } from '../studios/code/CodeStudioStage.tsx';
import { VideoStudioStage, type VideoModeTab } from '../studios/video/VideoStudioStage.tsx';
import { SettingsStage } from './SettingsStage.tsx';

export interface CenterStageRouterProps {
  space: SpaceId;
  fixture: WorkspaceFixtures;
  state: PreviewAppState;
  theme: 'dark' | 'light';
  ceoTab: CeoTab;
  setCeoTab: (t: CeoTab) => void;
  approvalCards: CeoApprovalCard[];
  accountsData: McnAccount[];
  accountError?: string;
  inboxError?: string;
  methodsData: UnifiedMethod[];
  profilesData: RoleProfile[];
  catalogError?: string;
  rolesError?: string;
  playbookError?: string;
  resolvedApprovals: Record<string, string>;
  runningTaskIds: string[];
  setRunningTaskIds: Dispatch<SetStateAction<string[]>>;
  ceoQueue: ComposerQueueItem[];
  setCeoQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  codeQueue: ComposerQueueItem[];
  setCodeQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  model: string;
  setModel: (v: string) => void;
  effort: string;
  setEffort: (v: string) => void;
  route: string;
  setRoute: (v: string) => void;
  parallelCount: number;
  pendingCount: number;
  liveCostUsd: number;
  browserState: BrowserState;
  setBrowserState: (s: BrowserState) => void;
  captureCount: number;
  setCaptureCount: Dispatch<SetStateAction<number>>;
  worktree: string;
  codeScope: ScopeBinding;
  codeRuns: Record<string, PlaybookRun>;
  worktreeDiffs: CodeDiffFile[];
  revertedPaths: string[];
  setRevertedPaths: Dispatch<SetStateAction<string[]>>;
  activeVideoProject: VideoProjectEntry;
  videoMode: VideoModeTab;
  setVideoMode: (m: VideoModeTab) => void;
  focusedVideoNodeId: string;
  zoomPct: number;
  setZoomPct: (z: number) => void;
  drawerCollapsed: boolean;
  setDrawerCollapsed: Dispatch<SetStateAction<boolean>>;
  videoFrozen: boolean;
  videoRun?: PlaybookRun;
  currentMethod?: UnifiedMethod;
  currentVersion?: MethodVersion;
  bindingsData?: Record<string, ResolvedRoleBinding>;
  poolOptions: string[];
  cliPresets?: CliDriverPreset[];
  cleanedIds: string[];
  setCleanedIds: Dispatch<SetStateAction<string[]>>;
  cacheBytes: number;
  ceoLog: string[];
  codeLog: string[];
  onRefreshOperations: () => void;
  onSelectSpace: (next: SpaceId) => void;
  onResolveApproval: (
    id: string,
    decision: string,
    resolutionPayload?: Record<string, unknown>,
  ) => void;
  onCeoSend: (text: string) => void;
  onCodeSend: (text: string) => Promise<boolean>;
  onLaunchCodeRun: (request: PlaybookLaunchRequest) => Promise<void>;
  onPushMessage: (target: 'ceo' | 'code', text: string) => void;
  onFocusVideoNode: (node: VideoCanvasNode) => void;
  onChangeRoute: (roleId: string, poolId: string) => void;
  onToggleEndpoint: (id: string) => void;
  onSimulateCooldown: (id: string) => void;
  onChangeStrategy: (poolId: string, strategy: RoutingStrategy) => void;
  onAddEndpoint: (baseUrl: string, modelName: string) => void;
  onAddCliEndpoint: (request: UpsertPoolEndpointRequest) => Promise<void> | void;
  onChangeTheme: (theme: 'dark' | 'light') => void;
}

export function CenterStageRouter(props: CenterStageRouterProps) {
  const { space, fixture, state } = props;

  return (
    <main className="center-stage">
      {space === 'ceo' && (
        <CeoInboxStage
          tab={props.ceoTab}
          onChangeTab={props.setCeoTab}
          fixture={fixture.ceo}
          approvals={props.approvalCards}
          accounts={props.accountsData}
          accountError={props.accountError}
          inboxError={props.inboxError}
          onAccountsChanged={props.onRefreshOperations}
          resolvedApprovals={props.resolvedApprovals}
          runningTaskIds={props.runningTaskIds}
          queue={props.ceoQueue}
          model={props.model}
          effort={props.effort}
          route={props.route}
          modelOptions={fixture.modelOptions}
          effortOptions={fixture.effortOptions}
          routeOptions={fixture.routeOptions}
          parallelCount={props.parallelCount}
          pendingCount={props.pendingCount}
          liveCostUsd={props.liveCostUsd}
          onResolveApproval={props.onResolveApproval}
          onOpenSpace={props.onSelectSpace}
          onToggleRunning={(id) =>
            props.setRunningTaskIds((prev) =>
              prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
            )
          }
          onSend={props.onCeoSend}
          onAddQueue={(text) =>
            props.setCeoQueue((prev) => [...prev, { id: `cq_${Date.now()}`, text }])
          }
          onRemoveQueue={(id) =>
            props.setCeoQueue((prev) => prev.filter((q) => q.id !== id))
          }
          onChangeModel={props.setModel}
          onChangeEffort={props.setEffort}
          onChangeRoute={props.setRoute}
        />
      )}

      {space === 'browser' && (
        <BrowserTakeoverStage
          fixture={fixture.ceo.browser}
          state={props.browserState}
          captureCount={props.captureCount}
          onChangeState={props.setBrowserState}
          onContinue={() => props.setBrowserState('agent')}
          onCapture={() => props.setCaptureCount((n) => n + 1)}
          onOpenSpace={props.onSelectSpace}
        />
      )}

      {space === 'code' && (
        <CodeStudioStage
          key={props.worktree}
          worktree={props.worktree}
          scope={props.codeScope}
          methods={props.methodsData}
          catalogError={props.catalogError}
          run={props.codeRuns[props.worktree]}
          onLaunch={props.onLaunchCodeRun}
          fixture={fixture.code}
          diffs={props.worktreeDiffs}
          revertedPaths={props.revertedPaths}
          queue={props.codeQueue}
          model={props.model}
          effort={props.effort}
          route={props.route}
          modelOptions={fixture.modelOptions}
          effortOptions={fixture.effortOptions}
          routeOptions={fixture.routeOptions}
          onRevertFile={(p) => props.setRevertedPaths((prev) => [...prev, p])}
          onRestoreFile={(p) =>
            props.setRevertedPaths((prev) => prev.filter((x) => x !== p))
          }
          onMergeFile={(p) => props.onPushMessage('code', `已合入主分支 · ${p}`)}
          onSend={props.onCodeSend}
          onAddQueue={(text) =>
            props.setCodeQueue((prev) => [...prev, { id: `kq_${Date.now()}`, text }])
          }
          onRemoveQueue={(id) =>
            props.setCodeQueue((prev) => prev.filter((q) => q.id !== id))
          }
          onChangeModel={props.setModel}
          onChangeEffort={props.setEffort}
          onChangeRoute={props.setRoute}
        />
      )}

      {space === 'video' && (
        <VideoStudioStage
          key={props.activeVideoProject.id}
          fixture={fixture.video}
          project={props.activeVideoProject}
          mode={props.videoMode}
          focusedNodeId={props.focusedVideoNodeId}
          zoomPct={props.zoomPct}
          drawerCollapsed={props.drawerCollapsed}
          frozen={props.videoFrozen}
          run={props.videoRun}
          method={props.currentMethod}
          version={props.currentVersion}
          bindings={props.bindingsData}
          playbookError={props.playbookError}
          leases={state.leases}
          onChangeMode={props.setVideoMode}
          onFocusNode={props.onFocusVideoNode}
          onChangeZoom={props.setZoomPct}
          onToggleDrawer={() => props.setDrawerCollapsed((v) => !v)}
        />
      )}

      {space === 'roles' && (
        <RolesStage
          methods={props.methodsData}
          accounts={props.accountsData}
          profiles={props.profilesData}
          error={props.rolesError}
          onChange={props.onRefreshOperations}
          roles={fixture.roles}
          routes={state.roleRoutes}
          onChangeRoute={props.onChangeRoute}
          poolOptions={props.poolOptions}
        />
      )}

      {space === 'engines' && (
        <EnginesStage
          endpoints={state.endpoints}
          strategies={state.poolStrategies}
          cliPresets={props.cliPresets}
          onToggleEndpoint={props.onToggleEndpoint}
          onSimulateCooldown={props.onSimulateCooldown}
          onChangeStrategy={props.onChangeStrategy}
          onAddEndpoint={props.onAddEndpoint}
          onAddCliEndpoint={props.onAddCliEndpoint}
        />
      )}

      {space === 'cleanup' && (
        <CleanupStage
          items={fixture.cleanup}
          cleanedIds={props.cleanedIds}
          onClean={(id) => props.setCleanedIds((prev) => [...prev, id])}
        />
      )}

      {space === 'settings' && (
        <SettingsStage
          theme={props.theme}
          cacheBytes={props.cacheBytes}
          onChangeTheme={props.onChangeTheme}
          onOpenSpace={props.onSelectSpace}
        />
      )}

      {((space === 'ceo' && props.ceoLog.length > 0) ||
        (space === 'code' && props.codeLog.length > 0)) && (
        <div
          className="mono"
          style={{
            flex: 'none',
            borderTop: '1px solid var(--line)',
            padding: '5px 20px',
            fontSize: 11,
            color: 'var(--dim)',
            maxHeight: 54,
            overflowY: 'auto',
          }}
        >
          {(space === 'code' ? props.codeLog : props.ceoLog).slice(-3).map((line, i) => (
            <div key={i}>{line}</div>
          ))}
        </div>
      )}
    </main>
  );
}
