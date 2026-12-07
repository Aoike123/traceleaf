/**
 * Barrel export for the modular Meridian Tauri/Preview bridge.
 */
export * from './types.ts';
export {
  createThread,
  detectBridgeMode,
  fetchBootstrapState,
  getTelemetryOverview,
  invokeKernel,
  listAttentionQueue,
  listCliDriverPresets,
  listPoolEndpoints,
  listRoleRoutes,
  resolveAttentionItem,
  sendTurn,
  setRoleRoute,
  subscribeKernelEvent,
  togglePoolEndpoint,
  upsertPoolEndpoint,
} from './core.ts';
export * from './playbooks.ts';
export * from './video.ts';
export { mapAttentionToApprovalCards } from './attention-cards.ts';
export { buildTauriHistoryFixture } from './telemetry-history.ts';
export { buildTauriOverviewFixture, deriveTauriCostMetrics } from './telemetry.ts';
