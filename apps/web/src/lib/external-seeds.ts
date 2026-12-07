/**
 * Clean async loader for external declarative JSON seeds (`apps/web/src/lib/seeds/*.json`).
 * Uses static `new URL('./seeds/...', import.meta.url)` references so Vite bundles/serves
 * every seed asset cleanly in dev/prod, with a `node:fs/promises` fallback when running
 * under `node --test`.
 */
import type {
  AttentionItem,
  CeoViewData,
  CleanupItemViewData,
  CodeDiffFile,
  CodeProjectGroup,
  FollowupItem,
  LegacyInventory,
  LiveSessionViewData,
  LlmCallTelemetry,
  MediaJobTelemetry,
  PoolEndpoint,
  QaGateReport,
  RoleRoute,
  RoleViewData,
  RoutingStrategy,
  ThreadNode,
  ThreadRecord,
  TopNavEntry,
  VideoProjectEntry,
  WorkspaceRecord,
} from '../contracts/os.ts';
import type {
  MediaDriverDescriptor,
  VideoLibraryAsset,
  VideoProjectSeed,
} from '../contracts/video-studio.ts';

const SEED_URLS = {
  shellTelemetry: new URL('./seeds/shell-telemetry.json', import.meta.url),
  videoWorkspaces: new URL('./seeds/video-workspaces.json', import.meta.url),
  codeWorkspaces: new URL('./seeds/code-workspaces.json', import.meta.url),
  videoSpringLaunch: new URL('./seeds/video/spring-launch-60s.json', import.meta.url),
  videoAiBrief: new URL('./seeds/video/ai-brief-main.json', import.meta.url),
} as const;

async function readJsonFromUrl<T>(url: URL): Promise<T> {
  if (url.protocol === 'file:') {
    const fsSpecifier: string = 'node:fs/promises';
    const fs = (await import(/* @vite-ignore */ fsSpecifier)) as {
      readFile: (path: URL, encoding: string) => Promise<string>;
    };
    const raw = await fs.readFile(url, 'utf8');
    return JSON.parse(raw) as T;
  }
  const res = await fetch(url.href);
  if (!res.ok) {
    throw new Error(`加载外部种子文件失败 (${res.status}): ${url.pathname}`);
  }
  return (await res.json()) as T;
}

export interface ShellTelemetrySeed {
  leftRail: {
    topNav: TopNavEntry[];
    cacheLabel: string;
    cacheBytes: number;
  };
  ceo: CeoViewData;
  overview: Record<string, unknown>;
  quota: Record<string, unknown>;
  history: Record<string, unknown>;
  live: LiveSessionViewData[];
  roles: RoleViewData[];
  cleanup: CleanupItemViewData[];
  endpoints: PoolEndpoint[];
  roleRoutes: RoleRoute[];
  poolStrategies: Record<string, RoutingStrategy>;
  workspaces: Array<Omit<WorkspaceRecord, 'created_at_ms' | 'last_opened_ms'> & { offsetHours?: number }>;
  threads: Array<Omit<ThreadRecord, 'created_at_ms' | 'updated_at_ms'> & { offsetMinutes?: number }>;
  threadNodes: Array<Omit<ThreadNode, 'created_at_ms'> & { offsetMinutes?: number }>;
  llmCalls: Array<Omit<LlmCallTelemetry, 'created_at_ms'> & { offsetMinutes?: number }>;
  mediaJobs: Array<Omit<MediaJobTelemetry, 'created_at_ms' | 'finished_at_ms'> & { offsetMinutes?: number }>;
  attentions: Array<Omit<AttentionItem, 'created_at_ms'> & { offsetMinutes?: number }>;
  followups: Array<Omit<FollowupItem, 'created_at_ms'> & { offsetMinutes?: number }>;
}

export interface VideoWorkspacesCatalogSeed {
  projects: VideoProjectEntry[];
  drivers: MediaDriverDescriptor[];
  libraryAssets: VideoLibraryAsset[];
  legacyInventory: LegacyInventory;
  qaReport: QaGateReport;
}

export interface WorktreeSeedContext {
  title: string;
  branch: string;
  rootPath: string;
  fileFocus: string;
  prompt: string;
  workedSummary: string;
  workedMeta: string;
  workedSteps: Array<{ id: string; text: string; tone?: 'ok' }>;
  pty: {
    label: string;
    status: string;
    lines: string[];
  };
}

export interface CodeWorkspacesSeed {
  codeProjects: CodeProjectGroup[];
  worktreeContexts: Record<string, WorktreeSeedContext>;
  diffs: CodeDiffFile[];
}

const seedCache = new Map<string, Promise<unknown>>();

function cachedLoad<T>(key: string, url: URL): Promise<T> {
  let pending = seedCache.get(key) as Promise<T> | undefined;
  if (!pending) {
    pending = readJsonFromUrl<T>(url);
    seedCache.set(key, pending);
  }
  return pending;
}

export function loadShellTelemetrySeed(): Promise<ShellTelemetrySeed> {
  return cachedLoad<ShellTelemetrySeed>('shellTelemetry', SEED_URLS.shellTelemetry);
}

export function loadVideoWorkspacesSeed(): Promise<VideoWorkspacesCatalogSeed> {
  return cachedLoad<VideoWorkspacesCatalogSeed>('videoWorkspaces', SEED_URLS.videoWorkspaces);
}

export function loadCodeWorkspacesSeed(): Promise<CodeWorkspacesSeed> {
  return cachedLoad<CodeWorkspacesSeed>('codeWorkspaces', SEED_URLS.codeWorkspaces);
}

export async function loadVideoProjectSeed(projectId: string): Promise<VideoProjectSeed> {
  if (projectId === 'ai-brief-main') {
    return structuredClone(
      await cachedLoad<VideoProjectSeed>('video:ai-brief-main', SEED_URLS.videoAiBrief),
    );
  }
  return structuredClone(
    await cachedLoad<VideoProjectSeed>('video:spring-launch-60s', SEED_URLS.videoSpringLaunch),
  );
}

export function hydrateRelativeTimestamp(
  nowMs: number,
  offsetMinutes?: number,
  offsetHours?: number,
): number {
  const minMs = typeof offsetMinutes === 'number' ? offsetMinutes * 60_000 : 0;
  const hrMs = typeof offsetHours === 'number' ? offsetHours * 3600_000 : 0;
  return nowMs + minMs + hrMs;
}
