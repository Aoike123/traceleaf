/**
 * Barrel export for the modular Meridian Tauri/Preview bridge.
 */
export * from './types.ts';
export {
  cancelTurn,
  createThread,
  detectBridgeMode,
  fetchBootstrapState,
  getTelemetryOverview,
  invokeKernel,
  listAttentionQueue,
  listCliDriverPresets,
  listPoolEndpoints,
  listRoleRoutes,
  listThreadNodes,
  registerWorkspace,
  resolveAttentionItem,
  sendTurn,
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
