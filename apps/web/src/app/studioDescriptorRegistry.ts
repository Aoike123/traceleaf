/**
 * Pure TypeScript StudioDescriptorRegistry store for dynamic 3rd+ studio registration.
 * Re-exported by `WorkspaceViewRegistry.tsx` and directly testable in Node test runner.
 */
import { useMemo, useSyncExternalStore, type ReactNode } from 'react';
import type { StudioId, StudioSessionCtx, ThreadRecord } from '../contracts/os.ts';
import type { VideoFocusSelection } from '../contracts/video-studio.ts';
import type { WorkspaceOverviewSummary } from './WorkspaceViewRegistry.tsx';

export interface StudioStageRenderProps {
  studioId: StudioId;
  activeEmployee?: {
    id: string;
    name: string;
    role_id: string;
    workspace_id: string | null;
    view_kind: StudioId;
  } | null;
  activeThread?: ThreadRecord | null;
  sessionCtx?: StudioSessionCtx;
  focusedSelection?: VideoFocusSelection | null;
  kernelConnected: boolean;
  onNotify?: (text: string) => void;
}

export interface FrontendStudioDescriptor {
  id: StudioId;
  labelZh: string;
  labelEn: string;
  crumbRootZh: string;
  crumbRootEn: string;
  icon?: string;
  concurrencyMode?: 'git_worktree' | 'resource_lease';
  defaultRoleId?: string;
  rightColumnAriaLabel?: string;
  getCrumbTarget?: (params: {
    worktree: string;
    activeVideoProjectLabel: string;
  }) => string;
  renderCenterStage: (props: StudioStageRenderProps) => ReactNode;
  renderLeftSlot?: (props: StudioStageRenderProps) => ReactNode;
  renderRightSlot?: (props: StudioStageRenderProps) => ReactNode;
  buildOverviewSummary?: (props: StudioStageRenderProps) => WorkspaceOverviewSummary | null;
}

const studioRegistry = new Map<string, FrontendStudioDescriptor>();
const registryListeners = new Set<() => void>();
let cachedSnapshot: FrontendStudioDescriptor[] = [];

function emitStudioRegistryChange(): void {
  cachedSnapshot = Array.from(studioRegistry.values());
  for (const listener of registryListeners) {
    listener();
  }
}

function subscribeStudioRegistry(listener: () => void): () => void {
  registryListeners.add(listener);
  return () => {
    registryListeners.delete(listener);
  };
}

function getStudioSnapshot(): FrontendStudioDescriptor[] {
  return cachedSnapshot;
}

export function registerStudioDescriptor(descriptor: FrontendStudioDescriptor): () => void {
  const id = descriptor.id.trim();
  if (!id) {
    throw new Error('Studio descriptor id must not be empty');
  }
  const normalized: FrontendStudioDescriptor = { ...descriptor, id };
  studioRegistry.set(id, normalized);
  emitStudioRegistryChange();
  return () => {
    if (studioRegistry.get(id) === normalized) {
      studioRegistry.delete(id);
      emitStudioRegistryChange();
    }
  };
}

export function getStudioDescriptor(studioId: string): FrontendStudioDescriptor | undefined {
  return studioRegistry.get(studioId);
}

export function listStudioDescriptors(): FrontendStudioDescriptor[] {
  return cachedSnapshot;
}

export function useStudioDescriptors(): FrontendStudioDescriptor[] {
  return useSyncExternalStore(subscribeStudioRegistry, getStudioSnapshot, getStudioSnapshot);
}

export function useStudioDescriptor(studioId: string): FrontendStudioDescriptor | undefined {
  const list = useStudioDescriptors();
  return useMemo(() => list.find((d) => d.id === studioId), [list, studioId]);
}
