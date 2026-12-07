/**
 * Barrel export for the modular Meridian Tauri/Preview bridge.
 */
export * from './types.ts';
export {
  cancelTurn,
  convertFileSrc,
  createThread,
  detectBridgeMode,
  fetchBootstrapState,
  forkThread,
  formatBridgeError,
  getTelemetryOverview,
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
  studioCallTool,
  subscribeKernelEvent,
  switchBranch,
  togglePoolEndpoint,
  upsertPoolEndpoint,
  type StudioToolCallInput,
} from './core.ts';
export * from './playbooks.ts';
export * from './platform.ts';
export * from './video.ts';
export { mapAttentionToApprovalCards } from './attention-cards.ts';
export { buildTauriHistoryFixture } from './telemetry-history.ts';
export { buildTauriOverviewFixture, deriveTauriCostMetrics } from './telemetry.ts';
