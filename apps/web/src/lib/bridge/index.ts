/**
 * Barrel export for the modular Meridian Tauri bridge.
 */
export * from './types.ts';
export {
  cancelTurn,
  hasTauriKernel,
  convertFileSrc,
  createThread,
  deletePoolEndpoint,
  detectBridgeMode,
  detectBridgeStatus,
  fetchBootstrapState,
  forkThread,
  formatBridgeError,
  getTelemetryOverview,
  KernelCommandError,
  listAttentionQueue,
  listCliDriverPresets,
  listPoolEndpoints,
  listPoolStrategies,
  listRecentMediaJobs,
  listRoleRoutes,
  listThreadNodes,
  probePoolEndpoint,
  registerWorkspace,
  TauriRuntimeRequiredError,
  resolveAttentionItem,
  resolveEffectiveBridgeInfo,
  sendTurn,
  setPoolStrategy,
  setRoleRoute,
  steerTurn,
  studioCallTool,
  subscribeKernelEvent,
  switchBranch,
  switchTrack,
  togglePoolEndpoint,
  upsertPoolEndpoint,
  type StudioToolCallInput,
} from './core.ts';
export {
  deleteComboHub,
  deleteDepartment,
  deleteEmployee,
  linkMethodComboHub,
  listComboHubs,
  listDepartments,
  listEmployees,
  setEmployeeMethodHub,
  switchThreadComboHub,
  upsertComboHub,
  upsertDepartment,
  upsertEmployee,
} from './org.ts';
export * from './playbooks.ts';
export * from './platform.ts';
export * from './video.ts';
export { mapAttentionToApprovalCards } from './attention-cards.ts';
export { buildTauriHistoryFixture } from './telemetry-history.ts';
export { buildTauriOverviewFixture, deriveTauriCostMetrics } from './telemetry.ts';
