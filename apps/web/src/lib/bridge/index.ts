/**
 * Barrel export for the modular Meridian Tauri/Preview bridge.
 */
export * from './types.ts';
export {
  cancelTurn,
  createThread,
  detectBridgeMode,
  fetchBootstrapState,
  formatBridgeError,
  getTelemetryOverview,
  invokeKernel,
  KernelCommandError,
  listAttentionQueue,
  listCliDriverPresets,
  listPoolEndpoints,
  listPoolStrategies,
  listRoleRoutes,
  listThreadNodes,
  registerWorkspace,
  resolveAttentionItem,
  sendTurn,
  setPoolStrategy,
  setRoleRoute,
  steerTurn,
  subscribeKernelEvent,
  switchBranch,
  togglePoolEndpoint,
  upsertPoolEndpoint,
} from './core.ts';
export * from './playbooks.ts';
export * from './platform.ts';
export * from './video.ts';
export { mapAttentionToApprovalCards } from './attention-cards.ts';
export { buildTauriHistoryFixture } from './telemetry-history.ts';
export { buildTauriOverviewFixture, deriveTauriCostMetrics } from './telemetry.ts';
