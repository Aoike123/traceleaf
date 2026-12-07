/**
 * Composes `createInitialPreviewState()` from modular preview domain slices.
 */
import type { PreviewAppState } from './types.ts';
import { createOrgAndComboHubs } from './org-and-hubs.ts';
import { createPoolEndpointsAndRoutes, createWorkspacesAndThreads } from './threads-and-pools.ts';
import { createGovernanceAndStudioState, createTelemetryLedger } from './telemetry-and-studio.ts';

const NOW = Date.now();

export function createInitialPreviewState(): PreviewAppState {
  const { workspaces, threads, nodes } = createWorkspacesAndThreads(NOW);
  const { endpoints, roleRoutes, poolStrategies } = createPoolEndpointsAndRoutes();
  const { departments, employees, comboHubs, methodComboBindings } = createOrgAndComboHubs(NOW);
  const { llmCalls, mediaJobs, quotaCycles } = createTelemetryLedger(NOW);
  const { leases, attentions, workflows, sopMethods, followups, videoNodes, codeDiffs } =
    createGovernanceAndStudioState(NOW);

  return {
    workspaces,
    threads,
    nodes,
    endpoints,
    roleRoutes,
    poolStrategies,
    departments,
    employees,
    comboHubs,
    methodComboBindings,
    autoWakeEnabled: false,
    llmCalls,
    mediaJobs,
    quotaCycles,
    leases,
    attentions,
    workflows,
    sopMethods,
    followups,
    videoNodes,
    codeDiffs,
    renderLimit: 2,
    renderActive: 0,
    renderQueued: 0,
  };
}
