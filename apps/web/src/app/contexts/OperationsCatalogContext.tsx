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
  CleanupItemViewData,
  CliDriverPreset,
  CliProtocolDescriptor,
  CodeProjectGroup,
  ComboHubRecord,
  DepartmentRecord,
  DriverDescriptor,
  EmployeeRecord,
  LiveSessionViewData,
  LlmCallTelemetry,
  LlmProtocolDescriptor,
  McnAccount,
  MediaJobTelemetry,
  MethodComboBinding,
  PlaybookRun,
  PoolEndpoint,
  QuotaCycleSnapshot,
  RoleProfile,
  RoleRoute,
  RoleViewData,
  RoutingStrategy,
  StudioDescriptor,
  UnifiedMethod,
  VideoProjectEntry,
} from '../../contracts/os.ts';
import {
  detectBridgeMode,
  detectBridgeStatus,
  listAccounts,
  listAttentionQueue,
  listCliDriverPresets,
  listRoleProfiles,
  listUnifiedMethods,
  resolveEffectiveBridgeInfo,
  type BridgeStatus,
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

export interface OperationsCatalogContextValue {
  bridge: RuntimeBridgeInfo;
  bridgeStatus: BridgeStatus;
  setBridgeStatus: Dispatch<SetStateAction<BridgeStatus>>;
  bridgeError?: string;
  setBridgeError: Dispatch<SetStateAction<string | undefined>>;
  operationsRevision: number;
  refreshOperations: () => void;

  methodsData: UnifiedMethod[];
  accountsData: McnAccount[];
  profilesData: RoleProfile[];
  cliPresets?: CliDriverPreset[];
  setBootstrapCliPresets: Dispatch<SetStateAction<CliDriverPreset[] | undefined>>;
  studioDescriptors: StudioDescriptor[];
  setStudioDescriptors: Dispatch<SetStateAction<StudioDescriptor[]>>;
  mediaDriverDescriptors: DriverDescriptor[];
  setMediaDriverDescriptors: Dispatch<SetStateAction<DriverDescriptor[]>>;
  llmProtocolDescriptors: LlmProtocolDescriptor[];
  setLlmProtocolDescriptors: Dispatch<SetStateAction<LlmProtocolDescriptor[]>>;
  cliProtocolDescriptors: CliProtocolDescriptor[];
  setCliProtocolDescriptors: Dispatch<SetStateAction<CliProtocolDescriptor[]>>;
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

  departments: DepartmentRecord[];
  setDepartments: Dispatch<SetStateAction<DepartmentRecord[]>>;
  employees: EmployeeRecord[];
  setEmployees: Dispatch<SetStateAction<EmployeeRecord[]>>;
  comboHubs: ComboHubRecord[];
  setComboHubs: Dispatch<SetStateAction<ComboHubRecord[]>>;
  methodComboBindings: MethodComboBinding[];
  setMethodComboBindings: Dispatch<SetStateAction<MethodComboBinding[]>>;
  recentMediaJobs: MediaJobTelemetry[];
  setRecentMediaJobs: Dispatch<SetStateAction<MediaJobTelemetry[]>>;
  projectMethodBindings: Record<string, string | null>;
  setProjectMethodBindings: Dispatch<SetStateAction<Record<string, string | null>>>;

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

  opsLog: string[];
  setOpsLog: Dispatch<SetStateAction<string[]>>;
  codeLog: string[];
  setCodeLog: Dispatch<SetStateAction<string[]>>;
  clearLogs: (target: 'ops' | 'code') => void;
}

const OperationsCatalogContext = createContext<OperationsCatalogContextValue | null>(null);

export function OperationsCatalogProvider({ children }: { children: ReactNode }) {
  const rawBridge = useMemo(() => detectBridgeMode(), []);
  const [bridgeStatus, setBridgeStatus] = useState<BridgeStatus>(() =>
    detectBridgeStatus(rawBridge.mode),
  );
  const bridge = useMemo(
    () => resolveEffectiveBridgeInfo(rawBridge.mode, bridgeStatus),
    [bridgeStatus, rawBridge.mode],
  );
  const [bridgeError, setBridgeError] = useState<string | undefined>(undefined);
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
  const [bootstrapCliPresets, setBootstrapCliPresets] = useState<CliDriverPreset[] | undefined>(
    undefined,
  );
  const [studioDescriptors, setStudioDescriptors] = useState<StudioDescriptor[]>([]);
  const [mediaDriverDescriptors, setMediaDriverDescriptors] = useState<DriverDescriptor[]>([]);
  const [llmProtocolDescriptors, setLlmProtocolDescriptors] = useState<LlmProtocolDescriptor[]>([]);
  const [cliProtocolDescriptors, setCliProtocolDescriptors] = useState<CliProtocolDescriptor[]>([]);

  const [departments, setDepartments] = useState<DepartmentRecord[]>([]);
  const [employees, setEmployees] = useState<EmployeeRecord[]>([]);
  const [comboHubs, setComboHubs] = useState<ComboHubRecord[]>([]);
  const [methodComboBindings, setMethodComboBindings] = useState<MethodComboBinding[]>([]);
  const [recentMediaJobs, setRecentMediaJobs] = useState<MediaJobTelemetry[]>([]);
  const [projectMethodBindings, setProjectMethodBindings] = useState<Record<string, string | null>>({});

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

  const [opsLog, setOpsLog] = useState<string[]>([]);
  const [codeLog, setCodeLog] = useState<string[]>([]);

  const clearLogs = useCallback((target: 'ops' | 'code') => {
    if (target === 'ops') setOpsLog([]);
    else setCodeLog([]);
  }, []);

  const methodsData = methods.data ?? [];
  const accountsData = accounts.data ?? [];
  const profilesData = profiles.data ?? [];

  const value = useMemo<OperationsCatalogContextValue>(
    () => ({
      bridge,
      bridgeStatus,
      setBridgeStatus,
      bridgeError,
      setBridgeError,
      operationsRevision,
      refreshOperations,
      methodsData,
      accountsData,
      profilesData,
      cliPresets: bootstrapCliPresets ?? cliPresets.data,
      setBootstrapCliPresets,
      studioDescriptors,
      setStudioDescriptors,
      mediaDriverDescriptors,
      setMediaDriverDescriptors,
      llmProtocolDescriptors,
      setLlmProtocolDescriptors,
      cliProtocolDescriptors,
      setCliProtocolDescriptors,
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
      departments,
      setDepartments,
      employees,
      setEmployees,
      comboHubs,
      setComboHubs,
      methodComboBindings,
      setMethodComboBindings,
      recentMediaJobs,
      setRecentMediaJobs,
      projectMethodBindings,
      setProjectMethodBindings,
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
      opsLog,
      setOpsLog,
      codeLog,
      setCodeLog,
      clearLogs,
    }),
    [
      bridge,
      bridgeStatus,
      bridgeError,
      operationsRevision,
      refreshOperations,
      methodsData,
      accountsData,
      profilesData,
      bootstrapCliPresets,
      cliPresets.data,
      studioDescriptors,
      mediaDriverDescriptors,
      llmProtocolDescriptors,
      cliProtocolDescriptors,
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
      departments,
      employees,
      comboHubs,
      methodComboBindings,
      recentMediaJobs,
      projectMethodBindings,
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
      opsLog,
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
