/**
 * Composed Workbench Context facade built on four domain-specific providers:
 * - ShellNavigationContext: shell layout, active route/tab preferences, global hotkeys
 * - OperationsCatalogContext: governance catalogs, endpoints/routes/strategies, workspaces
 * - VideoWorkspaceContext: Video Studio selection, inspector patches/params, browser handoff
 * - KernelSessionContext: pi thread trees, streaming sync, actions, derived telemetry
 */
import { createContext, useContext, useMemo, type ReactNode } from 'react';
import {
  KernelSessionProvider,
  useKernelSession,
  useKernelSessionActions,
  useOptionalKernelSession,
  useOptionalKernelSessionActions,
  type KernelSessionActionsValue,
  type KernelSessionContextValue,
} from './contexts/KernelSessionContext.tsx';
import {
  OperationsCatalogProvider,
  useOperationsCatalog,
  useOptionalOperationsCatalog,
  type OperationsCatalogContextValue,
} from './contexts/OperationsCatalogContext.tsx';
import {
  ShellNavigationProvider,
  useOptionalShellNavigation,
  useShellNavigation,
  type ShellNavigationContextValue,
} from './contexts/ShellNavigationContext.tsx';
import {
  VideoWorkspaceProvider,
  useOptionalVideoWorkspace,
  useVideoWorkspace,
  type VideoWorkspaceContextValue,
} from './contexts/VideoWorkspaceContext.tsx';
import {
  ThreadMessagesProvider,
  useScopedAssistantMessages,
  useScopedCodeMessages,
  useThreadMessagesActions,
  useThreadMessagesMap,
} from './contexts/ThreadMessagesContext.tsx';

export type {
  KernelSessionActionsValue,
  KernelSessionContextValue,
  OperationsCatalogContextValue,
  ShellNavigationContextValue,
  VideoWorkspaceContextValue,
};

export {
  useKernelSession,
  useKernelSessionActions,
  useOperationsCatalog,
  useOptionalKernelSession,
  useOptionalKernelSessionActions,
  useOptionalOperationsCatalog,
  useOptionalShellNavigation,
  useOptionalVideoWorkspace,
  useScopedAssistantMessages,
  useScopedCodeMessages,
  useShellNavigation,
  useThreadMessagesActions,
  useThreadMessagesMap,
  useVideoWorkspace,
};

export interface WorkbenchContextValue
  extends ShellNavigationContextValue,
    OperationsCatalogContextValue,
    VideoWorkspaceContextValue,
    KernelSessionContextValue {
  playbookError?: string;
}

const WorkbenchContext = createContext<WorkbenchContextValue | null>(null);

function WorkbenchFacadeProvider({ children }: { children: ReactNode }) {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const video = useVideoWorkspace();
  const session = useKernelSession();

  const playbookError = ops.methodsError || ops.accountError || session.derived.bindings.error;

  const value = useMemo<WorkbenchContextValue>(
    () => ({
      ...nav,
      ...ops,
      ...video,
      ...session,
      playbookError,
    }),
    [nav, ops, video, session, playbookError],
  );

  return <WorkbenchContext.Provider value={value}>{children}</WorkbenchContext.Provider>;
}

export function WorkbenchProvider({ children }: { children: ReactNode }) {
  return (
    <ShellNavigationProvider>
      <OperationsCatalogProvider>
        <VideoWorkspaceProvider>
          <ThreadMessagesProvider>
            <KernelSessionProvider>
              <WorkbenchFacadeProvider>{children}</WorkbenchFacadeProvider>
            </KernelSessionProvider>
          </ThreadMessagesProvider>
        </VideoWorkspaceProvider>
      </OperationsCatalogProvider>
    </ShellNavigationProvider>
  );
}

export function useWorkbench(): WorkbenchContextValue {
  const ctx = useContext(WorkbenchContext);
  if (!ctx) throw new Error('useWorkbench must be used inside WorkbenchProvider');
  return ctx;
}

export function useOptionalWorkbench(): WorkbenchContextValue | null {
  return useContext(WorkbenchContext);
}
