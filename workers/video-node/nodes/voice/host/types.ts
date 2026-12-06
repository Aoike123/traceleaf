import type { ProviderRuntime, ProviderWarning } from '../../../src/shared/provider-runtime.ts';
import type { VoiceWord } from '../shared/voice.ts';

export type AssetSource = 'bundled' | 'local' | 'remote' | 'managed';

export interface AssetAttachment {
  mime: string;
  base64: string;
}

export type AssetContent =
  | { kind: 'text' | 'json'; text: string; attachments?: Record<string, AssetAttachment> }
  | { kind: 'binary'; mime: string; base64: string };

export interface AudioInfo {
  mime: string;
  bytes: number;
  sha256: string;
  duration?: number;
  sampleRate?: number;
}

export interface AssetItem {
  id: string;
  label: string;
  description?: string;
  tags?: string[];
  source: AssetSource;
  path?: string[];
  revision?: string;
  updatedAt?: string;
  preview?: { kind: 'image' | 'audio' | 'video' | 'text'; url?: string; text?: string };
  content?: AssetContent;
  extra?: Record<string, string>;
  audio?: AudioInfo;
  cloneReady?: boolean;
}

export interface AssetQuery {
  path: string[];
  q: string;
  cursor?: string;
  limit: number;
  recursive?: boolean;
  source?: AssetSource;
}

export interface AssetPage {
  folders: Array<{ name: string; label?: string; count?: number; sampleTags?: string[] }>;
  items: AssetItem[];
  next?: string;
}

export interface AssetInput {
  label: string;
  description?: string;
  tags?: string[];
  path: string[];
  content: AssetContent;
  extra?: Record<string, string>;
}

export interface AssetUpdateInput {
  label?: string;
  description?: string;
  tags?: string[];
  path?: string[];
  extra?: Record<string, string>;
  content?: AssetContent;
  transcriptChecked?: boolean;
}

export interface AssetUpdateResult {
  content?: AssetContent;
  extra?: Record<string, string>;
  preview?: AssetItem['preview'];
}

export interface AssetContext {
  id(source: Exclude<AssetSource, 'managed'>, key: string): string;
  key(id: string): { source: AssetSource; key: string };
  managed(): AssetItem[];
  browse(items: AssetItem[], query: AssetQuery): AssetPage;
}

export interface AssetType {
  capture?: boolean;
  type: string;
  label: string;
  description: string;
  assetClass: 'reference' | 'user';
  sources: AssetSource[];
  isCloneReady?(item: AssetItem): boolean;
  list(query: AssetQuery, context: AssetContext): AssetPage | Promise<AssetPage>;
  search?(query: AssetQuery, context: AssetContext): AssetPage | Promise<AssetPage>;
  read(id: string, context: AssetContext): AssetItem | Promise<AssetItem>;
  register?(
    input: AssetInput,
  ):
    | { content: AssetContent; preview?: AssetItem['preview']; versionKey?: string }
    | Promise<{ content: AssetContent; preview?: AssetItem['preview']; versionKey?: string }>;
  update?(
    input: AssetUpdateInput,
    existing: AssetItem,
  ): AssetUpdateResult | Promise<AssetUpdateResult>;
  describe?(): string;
  input?: {
    kind: 'audio' | 'json';
    accept: string[];
    maxBytes: number;
    fields: Array<{ key: string; label: string; multiline?: boolean; required?: boolean }>;
  };
}

export interface AssetActor {
  mode: 'human' | 'creation' | 'workshop';
  role?: string;
  dir?: string;
}

export interface VoiceAssetsPort {
  list(
    query: { pack: string; type: string; id: string; q?: string; cursor?: string; limit?: number },
    actor: AssetActor,
  ): Promise<{ items: Array<{ id: string; label: string }>; next?: string }>;
  binary(
    addr: { pack: string; type: string; id: string },
    actor: AssetActor,
  ): {
    abs: string;
    data: Buffer;
    label: string;
    audio: { mime: string; sha256: string };
    extra: Record<string, string>;
  };
}

export interface VoiceProjectStore {
  read(name: string): { data: Record<string, unknown> };
  update(
    name: string,
    fn: (data: Record<string, unknown>) => unknown,
    opts?: Record<string, unknown>,
  ): unknown;
}

export interface VoiceCanvasNode {
  id: string;
  asset?: string;
  label?: string;
  [key: string]: unknown;
}

export interface VoiceSpace {
  dir: string;
  store?: VoiceProjectStore;
  fs: {
    norm(file: string): string;
    abs(rel: string): string;
    exists(rel: string): boolean;
    readText(rel: string): { text: string; hash: string };
    createFile(rel: string, text: string, opts?: { actor?: string }): unknown;
    writeText(
      rel: string,
      text: string,
      opts?: { base?: { hash: string }; actor?: string },
    ): { hash?: string; conflict?: boolean };
    createBinary(rel: string, data: Buffer, opts?: { actor?: string }): { undo: unknown };
    remove(rel: string, opts?: { actor?: string }): { undo: unknown };
  };
}

export interface VoiceLeaseHolder {
  workerId: string;
  kind: 'dispatch-group' | 'dispatch-node' | 'comment';
  label: string;
  groupId?: string;
  commentId?: string;
  sessionId?: string;
}

export interface VoiceLockHit {
  holder?: VoiceLeaseHolder;
  lease?: { holder?: { workerId?: string }; preemptable?: boolean };
  group?: { id?: string; label?: string };
  nodes?: string[];
}

export interface VoiceMediaService {
  recognition?: (dir: string) => Promise<{ available: boolean; reason?: string }>;
  synthesize?: (input: {
    dir: string;
    text: string;
    voice: string | null;
    speed?: number;
    format?: string;
    seed?: number;
    model?: string;
    providerOptions?: Record<string, Record<string, unknown>>;
    options?: Record<string, unknown>;
    strictParameters?: boolean;
    signal: AbortSignal;
    requestId?: string;
  }) => Promise<{
    data: Buffer | Uint8Array;
    mime?: string;
    ext?: string;
    words?: VoiceWord[];
    warnings?: ProviderWarning[];
  }>;
  recognize?: (input: {
    dir: string;
    data: Buffer;
    file?: string;
    signal: AbortSignal;
    requestId?: string;
  }) => Promise<{ text: string; words?: VoiceWord[] } | undefined>;
}

export interface VoiceNodesContext {
  library?: { has?(id: string, actor?: AssetActor): boolean };
  media: VoiceMediaService;
  workspace: {
    open(dir?: string): VoiceSpace;
    canvasOf(dir: string): { canvas: { nodes: VoiceCanvasNode[] } };
    updateCanvas?(
      dir: string,
      patch: Record<string, unknown>,
      opts?: Record<string, unknown>,
    ): Promise<{ canvas?: { nodes?: VoiceCanvasNode[] } } | unknown>;
    changed?(dir: string, files: string[], reason?: string): void;
    recordProduct?(dir: string, product: Record<string, unknown>): unknown;
  };
  leases?: {
    lockedBy?(dir: string, ids: string[], excludeWorkerId?: string): VoiceLockHit[];
    acquireOrAssert?(dir: string, ids: string[], holder?: VoiceLeaseHolder): unknown;
  };
  groups?: {
    lockedBy?(dir: string, ids: string[]): VoiceLockHit[];
  };
  emit(event: string, data: unknown): void;
}

export interface VoiceHttpRequest {
  method?: string;
  url?: string;
  headers: Record<string, string | string[] | undefined>;
}

export interface VoiceHttpResponse {
  statusCode: number;
  setHeader(name: string, value: string | number): void;
  end(chunk?: unknown): void;
}

export interface VoiceRouteCtx {
  space: VoiceSpace;
  q: Record<string, string>;
  withBinding?: <T>(
    dir: string | undefined,
    body: Record<string, unknown> | undefined,
    run: () => T,
  ) => T;
  body: () => Promise<Record<string, unknown>>;
  json: (code: number, body: unknown) => void;
  err: (status: number, message: string) => Error & { status?: number };
}

export interface VoiceAgentExec {
  agent?: {
    id?: string;
    session?: { header?: { cwd?: string } };
  };
}

export interface VoiceAgentRecord {
  id?: string;
  dir?: string;
  kind?: string;
  group?: string;
  label?: string;
  task?: string;
  commentId?: string;
  sessionId?: string;
}

interface VoiceProviderView {
  preferredModels?: Record<string, { providerId: string; model: string }>;
  effective?: Record<string, string[]>;
  providers: Array<{ id: string; label: string; unavailable?: boolean }>;
}

export interface VoiceSetupContext {
  dataDir?: string;
  config(def: {
    kind: 'providers';
    categories: string[];
  }):
    | Record<string, (req: VoiceHttpRequest, res: VoiceHttpResponse, ctx: VoiceRouteCtx) => unknown>
    | undefined;
  route(
    name: string,
    handler: (req: VoiceHttpRequest, res: VoiceHttpResponse, ctx: VoiceRouteCtx) => unknown,
  ): void;
  assets: VoiceAssetsPort & { type(def: AssetType): void };
  providers?: {
    runtime?: () => ProviderRuntime | undefined;
    view?: (dir?: string) => VoiceProviderView | Promise<VoiceProviderView>;
  };
  issues?: (fn: (dir: string) => unknown[]) => void;
  tool(def: {
    name: string;
    group?: string;
    role?: 'main' | 'sub';
    description: string;
    parameters: Record<string, unknown>;
    contract: Record<string, unknown>;
    execute: (
      args: Record<string, unknown>,
      exec: VoiceAgentExec,
    ) => Promise<{ ok: boolean; text: string }>;
  }): unknown;
  prompt: {
    agent(text: string): void;
  };
  validator?: (def: {
    types: string[];
    validate: (dir: string, rel: string, text: string) => string | null;
  }) => void;
  workspace: VoiceNodesContext['workspace'] & {
    forExecution(exec: VoiceAgentExec): { canvas(): unknown };
    listWorkspaceStateDirs?(): string[];
    lookupStateDir?(dir: string): string | null;
    resolveStateDir?(dir: string): string;
    refreshWorkspaceAnchors?(dir: string): void;
    hasPendingVoiceRevision?(state: string): boolean;
    recoverVoiceRevision?(dir: string, state: string | null): void;
    withVoicePublication?<T>(dir: string, state: string, fn: () => T): T;
  };
  agents?: {
    recordOf?(agent: unknown): VoiceAgentRecord | null | undefined;
    isSubagent?(exec: VoiceAgentExec): boolean;
    scopeOf?(exec: VoiceAgentExec): Set<string> | null | undefined;
    writeScopeOf?(exec: VoiceAgentExec): Set<string> | null | undefined;
    deny?(exec: VoiceAgentExec, rel: string, write: boolean): void;
  };
  leases?: VoiceNodesContext['leases'];
  groups?: VoiceNodesContext['groups'];
  emit: VoiceNodesContext['emit'];
}
