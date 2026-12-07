/**
 * Operations & Catalog Context: governance bridge queries (methods, accounts, profiles,
 * CLI presets, attention inbox), pool endpoints, role routes, pool strategies,
 * workspace project catalogs, seed telemetry baselines, and operator activity logs.
 */
import {
  createContext,
  useCallback,
  useContext,
  useMemo,
  useState,
  type Dispatch,
  type ReactNode,
  type SetStateAction,
} from 'react';
import type {
  AttentionItem,
  CeoViewData,
  CleanupItemViewData,
  CliDriverPreset,
  CodeProjectGroup,
  LiveSessionViewData,
  LlmCallTelemetry,
  McnAccount,
  MediaJobTelemetry,
  PlaybookRun,
  PoolEndpoint,
  QuotaCycleSnapshot,
  RoleProfile,
  RoleRoute,
  RoleViewData,
  RoutingStrategy,
  UnifiedMethod,
  VideoProjectEntry,
} from '../../contracts/os.ts';
import {
  detectBridgeMode,
  listAccounts,
  listAttentionQueue,
  listCliDriverPresets,
  listRoleProfiles,
  listUnifiedMethods,
  type RuntimeBridgeInfo,
  type WorkspaceSummary,
} from '../../lib/bridge.ts';
import type { WorktreeSeedContext } from '../../lib/external-seeds.ts';
import {
  EMPTY_HISTORY_MODEL,
  EMPTY_OVERVIEW_MODEL,
  EMPTY_QUOTA_MODEL,
  type HistoryTelemetryModel,
  type OverviewTelemetryModel,
  type QuotaTelemetryModel,
} from '../../lib/telemetry-models.ts';
import { useBridgeQuery } from '../../lib/use-playbooks.ts';

const EMPTY_CEO_VIEW_DATA: CeoViewData = {
  subtitle: '需要你拍板的事项、进行中的任务与全局派活',
  approvals: [],
  browser: {
    sessionLabel: '未配置接管会话',
    url: '',
    bannerText: '当前暂无需要人工登录或二次验证的网页会话',
    pageTitle: '浏览器协助视口',
    pageDetail: '',
    cursorLabel: '空闲',
    metrics: [],
    confirmTitle: '',
    confirmDetail: '',
  },
  running: [],
  dock: [],
  queueSeed: '',
};

export interface OperationsCatalogContextValue {
  bridge: RuntimeBridgeInfo;
  operationsRevision: number;
  refreshOperations: () => void;

  methodsData: UnifiedMethod[];
  accountsData: McnAccount[];
  profilesData: RoleProfile[];
  cliPresets?: CliDriverPreset[];
  pendingItems: AttentionItem[] | undefined;
  accountError?: string;
  inboxError?: string;
  catalogError?: string;
  rolesError?: string;
  methodsError?: string;

  endpoints: PoolEndpoint[];
  setEndpoints: Dispatch<SetStateAction<PoolEndpoint[]>>;
  roleRoutes: RoleRoute[];
  setRoleRoutes: Dispatch<SetStateAction<RoleRoute[]>>;
  poolStrategies: Record<string, RoutingStrategy>;
  setPoolStrategies: Dispatch<SetStateAction<Record<string, RoutingStrategy>>>;
  quotaCycles: QuotaCycleSnapshot[];
  setQuotaCycles: Dispatch<SetStateAction<QuotaCycleSnapshot[]>>;
  resolvedApprovals: Record<string, string>;
  setResolvedApprovals: Dispatch<SetStateAction<Record<string, string>>>;

  ceoViewData: CeoViewData;
  setCeoViewData: Dispatch<SetStateAction<CeoViewData>>;
  rolesCatalog: RoleViewData[];
  setRolesCatalog: Dispatch<SetStateAction<RoleViewData[]>>;
  cleanupItems: CleanupItemViewData[];
  setCleanupItems: Dispatch<SetStateAction<CleanupItemViewData[]>>;
  baseCacheBytes: number;
  setBaseCacheBytes: Dispatch<SetStateAction<number>>;
  liveSessions: LiveSessionViewData[];
  setLiveSessions: Dispatch<SetStateAction<LiveSessionViewData[]>>;
  seedOverview: OverviewTelemetryModel;
  setSeedOverview: Dispatch<SetStateAction<OverviewTelemetryModel>>;
  seedQuota: QuotaTelemetryModel;
  setSeedQuota: Dispatch<SetStateAction<QuotaTelemetryModel>>;
  seedHistory: HistoryTelemetryModel;
  setSeedHistory: Dispatch<SetStateAction<HistoryTelemetryModel>>;
  worktreeSeedContexts: Record<string, WorktreeSeedContext>;
  setWorktreeSeedContexts: Dispatch<SetStateAction<Record<string, WorktreeSeedContext>>>;
  llmCalls: LlmCallTelemetry[];
  setLlmCalls: Dispatch<SetStateAction<LlmCallTelemetry[]>>;
  mediaJobs: MediaJobTelemetry[];
  setMediaJobs: Dispatch<SetStateAction<MediaJobTelemetry[]>>;

  videoProjects: VideoProjectEntry[];
  setVideoProjects: Dispatch<SetStateAction<VideoProjectEntry[]>>;
  codeProjects: CodeProjectGroup[];
  setCodeProjects: Dispatch<SetStateAction<CodeProjectGroup[]>>;
  tauriWorkspaces: WorkspaceSummary[];
  setTauriWorkspaces: Dispatch<SetStateAction<WorkspaceSummary[]>>;
  codeRuns: Record<string, PlaybookRun>;
  setCodeRuns: Dispatch<SetStateAction<Record<string, PlaybookRun>>>;

  ceoLog: string[];
  setCeoLog: Dispatch<SetStateAction<string[]>>;
  codeLog: string[];
  setCodeLog: Dispatch<SetStateAction<string[]>>;
  clearLogs: (target: 'ceo' | 'code') => void;
}

const OperationsCatalogContext = createContext<OperationsCatalogContextValue | null>(null);

export function OperationsCatalogProvider({ children }: { children: ReactNode }) {
  const bridge = useMemo(() => detectBridgeMode(), []);
  const [operationsRevision, setOperationsRevision] = useState(0);
  const refreshOperations = useCallback(() => setOperationsRevision((n) => n + 1), []);

  const methods = useBridgeQuery(listUnifiedMethods, operationsRevision);
  const accounts = useBridgeQuery(listAccounts, operationsRevision);
  const profiles = useBridgeQuery(listRoleProfiles);
  const cliPresets = useBridgeQuery(listCliDriverPresets);
  const readPending = useCallback(() => listAttentionQueue(false), []);
  const pending = useBridgeQuery(readPending, operationsRevision);

  const [endpoints, setEndpoints] = useState<PoolEndpoint[]>([]);
  const [roleRoutes, setRoleRoutes] = useState<RoleRoute[]>([]);
  const [poolStrategies, setPoolStrategies] = useState<Record<string, RoutingStrategy>>({});
  const [quotaCycles, setQuotaCycles] = useState<QuotaCycleSnapshot[]>([]);
  const [resolvedApprovals, setResolvedApprovals] = useState<Record<string, string>>({});

  const [ceoViewData, setCeoViewData] = useState<CeoViewData>(EMPTY_CEO_VIEW_DATA);
  const [rolesCatalog, setRolesCatalog] = useState<RoleViewData[]>([]);
  const [cleanupItems, setCleanupItems] = useState<CleanupItemViewData[]>([]);
  const [baseCacheBytes, setBaseCacheBytes] = useState<number>(0);
  const [liveSessions, setLiveSessions] = useState<LiveSessionViewData[]>([]);
  const [seedOverview, setSeedOverview] = useState<OverviewTelemetryModel>(EMPTY_OVERVIEW_MODEL);
  const [seedQuota, setSeedQuota] = useState<QuotaTelemetryModel>(EMPTY_QUOTA_MODEL);
  const [seedHistory, setSeedHistory] = useState<HistoryTelemetryModel>(EMPTY_HISTORY_MODEL);
  const [worktreeSeedContexts, setWorktreeSeedContexts] = useState<
    Record<string, WorktreeSeedContext>
  >({});
  const [llmCalls, setLlmCalls] = useState<LlmCallTelemetry[]>([]);
  const [mediaJobs, setMediaJobs] = useState<MediaJobTelemetry[]>([]);

  const [videoProjects, setVideoProjects] = useState<VideoProjectEntry[]>([]);
  const [codeProjects, setCodeProjects] = useState<CodeProjectGroup[]>([]);
  const [tauriWorkspaces, setTauriWorkspaces] = useState<WorkspaceSummary[]>([]);
  const [codeRuns, setCodeRuns] = useState<Record<string, PlaybookRun>>({});

  const [ceoLog, setCeoLog] = useState<string[]>([]);
  const [codeLog, setCodeLog] = useState<string[]>([]);

  const clearLogs = useCallback((target: 'ceo' | 'code') => {
    if (target === 'ceo') setCeoLog([]);
    else setCodeLog([]);
  }, []);

  const methodsData = methods.data ?? [];
  const accountsData = accounts.data ?? [];
  const profilesData = profiles.data ?? [];

  const value = useMemo<OperationsCatalogContextValue>(
    () => ({
      bridge,
      operationsRevision,
      refreshOperations,
      methodsData,
      accountsData,
      profilesData,
      cliPresets: cliPresets.data,
      pendingItems: pending.data,
      accountError: accounts.error,
      inboxError: pending.error,
      catalogError: methods.error,
      rolesError: methods.error || accounts.error || profiles.error,
      methodsError: methods.error,
      endpoints,
      setEndpoints,
      roleRoutes,
      setRoleRoutes,
      poolStrategies,
      setPoolStrategies,
      quotaCycles,
      setQuotaCycles,
      resolvedApprovals,
      setResolvedApprovals,
      ceoViewData,
      setCeoViewData,
      rolesCatalog,
      setRolesCatalog,
      cleanupItems,
      setCleanupItems,
      baseCacheBytes,
      setBaseCacheBytes,
      liveSessions,
      setLiveSessions,
      seedOverview,
      setSeedOverview,
      seedQuota,
      setSeedQuota,
      seedHistory,
      setSeedHistory,
      worktreeSeedContexts,
      setWorktreeSeedContexts,
      llmCalls,
      setLlmCalls,
      mediaJobs,
      setMediaJobs,
      videoProjects,
      setVideoProjects,
      codeProjects,
      setCodeProjects,
      tauriWorkspaces,
      setTauriWorkspaces,
      codeRuns,
      setCodeRuns,
      ceoLog,
      setCeoLog,
      codeLog,
      setCodeLog,
      clearLogs,
    }),
    [
      bridge,
      operationsRevision,
      refreshOperations,
      methodsData,
      accountsData,
      profilesData,
      cliPresets.data,
      pending.data,
      accounts.error,
      pending.error,
      methods.error,
      profiles.error,
      endpoints,
      roleRoutes,
      poolStrategies,
      quotaCycles,
      resolvedApprovals,
      ceoViewData,
      rolesCatalog,
      cleanupItems,
      baseCacheBytes,
      liveSessions,
      seedOverview,
      seedQuota,
      seedHistory,
      worktreeSeedContexts,
      llmCalls,
      mediaJobs,
      videoProjects,
      codeProjects,
      tauriWorkspaces,
      codeRuns,
      ceoLog,
      codeLog,
      clearLogs,
    ],
  );

  return (
    <OperationsCatalogContext.Provider value={value}>
      {children}
    </OperationsCatalogContext.Provider>
  );
}

export function useOperationsCatalog(): OperationsCatalogContextValue {
  const ctx = useContext(OperationsCatalogContext);
  if (!ctx) throw new Error('useOperationsCatalog must be used inside OperationsCatalogProvider');
  return ctx;
}

export function useOptionalOperationsCatalog(): OperationsCatalogContextValue | null {
  return useContext(OperationsCatalogContext);
}
