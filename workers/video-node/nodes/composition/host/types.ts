import type { WorkspaceStoragePort } from './storage/workspace.ts';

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

export type EdgeProvenance = 'manual' | 'derive' | 'export' | 'reference' | 'pending' | string;

export interface ExportRecord {
  id: string;
  file: string;
  name: string;
  composition?: string;
  sourceNodeId?: string;
  sourceDocHash?: string;
  sourceCodeHash?: string;
  sourceFileHashes?: Record<string, string>;
  supersedesExportId?: string;
  registeredOnCanvas?: boolean;
  width?: number;
  height?: number;
  fps?: number;
  duration?: number;
  size?: number;
  at: number;
  [key: string]: unknown;
}

export interface ProductRecord {
  id: string;
  pack: string;
  kind: string;
  file: string;
  name: string;
  productFileHash: string;
  productFileSize?: number;
  productMtimeMs?: number;
  sourceNodeId?: string;
  sourceAsset?: string;
  sourceDocHash?: string;
  sourceCodeHash?: string;
  sourceFileHashes?: Record<string, string>;
  specKey: string;
  specLabel?: string;
  supersedesProductId?: string;
  supersedesExportId?: string;
  nodeId?: string;
  jobId?: string;
  width?: number;
  height?: number;
  fps?: number;
  duration?: number;
  size?: number;
  at: number;
  [key: string]: unknown;
}

export interface ExportCurrentHashes {
  docHash?: string | null;
  codeHash?: string | null;
  sourceExists?: boolean;
  productExists?: boolean;
  productModifiedExternally?: boolean;
}

export interface ExportProductSyncChanges {
  createdProductNodeId?: string;
  createdSourceNodeId?: string;
  createdEdgeIds: string[];
  displacedSupersedeEdge?: CompCanvasEdge;
}

export type ExportGateCheckResult =
  | { ok: true }
  | {
      ok: false;
      error: 'stale_nodes_blocking';
      code: 'stale_nodes_blocking';
      staleNodeIds: string[];
      message: string;
    };

export interface CompCanvasNode {
  id: string;
  asset?: string;
  label?: string;
  role?: string;
  [key: string]: unknown;
}

export interface CompCanvasEdge {
  id?: string;
  from: string;
  to: string;
  kind?: string;
  provenance?: EdgeProvenance;
  exportId?: string;
  [key: string]: unknown;
}

export interface CompStore {
  read(name: string): { data: Record<string, unknown> };
  update(
    name: string,
    fn: (data: Record<string, unknown>) => unknown,
    opts?: Record<string, unknown>,
  ): { result?: unknown } | unknown;
}

export interface CompSpace {
  dir: string;
  store: CompStore;
}

export interface CompCoreApi extends WorkspaceStoragePort {
  bindRequest?: (q: Record<string, string>) => <T>(run: () => T) => T;
  withRequestBinding?: <T>(q: Record<string, string>, run: () => T) => T;
  withActiveBinding?: <T>(dir: string, run: () => T) => T;
  spaceOf(dir?: string): CompSpace;
  markHandledFiles?(dir: string, files: readonly string[]): void;
  canvasOf(dir: string): { canvas: { nodes: CompCanvasNode[]; edges: CompCanvasEdge[] } };
  updateCanvas(
    dir: string,
    patch: Record<string, unknown>,
    opts?: Record<string, unknown>,
  ): Promise<{ canvas: { nodes: CompCanvasNode[] }; created?: string[] }>;
  push(event: string, data: { dir?: string; files?: string[]; reason?: string }): void;
  recordCompEdit?(stateDir: string, entry: string): void;
  recordCompPreview?(stateDir: string, entry: string, hash: string, nowMs: number): unknown;
  recordProduct?(
    dir: string,
    input: Record<string, unknown>,
  ): { record?: ProductRecord; inserted?: boolean; removed?: unknown[] } | undefined;
  removeProductRecord?(dir: string, id: string): unknown;
  syncExportProduct?(input: {
    dir: string;
    exportRecord: ExportRecord | ProductRecord;
    compositionPath: string;
    compositionName?: string;
    actor?: string;
    changes?: ExportProductSyncChanges;
  }): Promise<{
    sourceNodeId: string;
    productNodeId: string;
    supersedesExportId?: string;
    supersedesProductId?: string;
    prevProductNodeId?: string;
    deriveEdgeId?: string;
    supersedeEdgeId?: string;
  }>;
  syncReferenceLink?(input: {
    dir: string;
    refAsset: string;
    refLabel?: string;
    target?: string;
    purpose?: string;
    addNode?: boolean;
    actor?: string;
  }): Promise<{
    refNodeId: string | null;
    targetNodeId: string | null;
    linked: boolean;
    pending: boolean;
    edgeId?: string;
  }>;
  syncPendingRefs?(input: {
    dir: string;
    rootNodeId: string;
    actor?: string;
  }): Promise<{ linkedNodeIds: string[]; edgeIds: string[] }>;
}

export interface CompExecContext {
  agent?: {
    id?: string;
    sessionId?: string;
    sub?: boolean;
    session?: { id?: string; header?: { cwd?: string; origin?: string } };
  };
  actor?: { role?: string };
}

export interface CompAgentRecord {
  id?: string;
  dir?: string;
  kind?: string;
  group?: string;
  label?: string;
  task?: string;
  commentId?: string;
  sessionId?: string;
  [key: string]: unknown;
}

export interface CompLockHit {
  holder?: { workerId?: string };
  group: { id?: string; label: string };
  nodes: string[];
}

export interface CompHttpRequest {
  method?: string;
  url?: string;
  headers?: Record<string, string | string[] | undefined>;
}

export interface CompHttpResponse {
  statusCode: number;
  setHeader(name: string, value: string | number): void;
  end(chunk?: unknown): void;
}

export interface CompRouteCtx {
  q: Record<string, string>;
  assets?: {
    list(input: Record<string, unknown>): Promise<unknown>;
    read(input: Record<string, unknown>): Promise<AssetItem>;
    register(input: Record<string, unknown>): Promise<AssetItem>;
  };
  body: () => Promise<unknown>;
  json: (code: number, body: unknown) => void;
  space: CompSpace;
  withBinding?: <T>(
    dir: string | undefined,
    body: Record<string, unknown> | undefined,
    run: () => T,
  ) => T;
  bindRequest?: (q: Record<string, string>) => <T>(run: () => T) => T;
  err?: (status: number, message: string) => Error & { status?: number };
}

export interface CompVw {
  pack: { name: string; dir?: string };
  dataDir?: string;
  log?: (msg: string) => void;
  emit(event: string, data: unknown): void;
  route(
    name: string,
    handler: (
      req: CompHttpRequest,
      res: CompHttpResponse,
      ctx: CompRouteCtx,
    ) => Promise<void> | void,
  ): void;
  tool(def: Record<string, unknown>): unknown;
  issues?: (fn: (dir: string) => unknown[]) => void;
  validator?: (def: {
    types: string[];
    validate: (dir: string, rel: string, text: string) => string | null;
  }) => void;
  sourceHasher?: (
    fn: (dir: string, compositionPath: string) => ExportCurrentHashes | null | undefined,
  ) => void;
  onSessionDisposed?: (
    fn: (info: { sessionId?: string; dir?: string }) => void,
  ) => (() => void) | void;
  anchor?: (
    kind: string,
    def: { clean: (raw: unknown) => unknown; describe: (anchor: unknown) => string },
  ) => void;
  assets?: {
    type?: (def: AssetType) => void;
    list?: (
      input: { type: string; limit?: number; cursor?: string },
      actor: AssetActor,
    ) => Promise<{ items: AssetItem[]; next?: string }>;
    captureForExecution?: (
      exec: CompExecContext,
      input: Record<string, unknown>,
    ) => Promise<AssetItem>;
    readForExecution?: (
      exec: CompExecContext,
      input: { type: string; id: string },
    ) => Promise<AssetItem>;
  };
  workspace: WorkspaceStoragePort & {
    bindRequest?: (q: Record<string, string>) => <T>(run: () => T) => T;
    withRequestBinding?: <T>(q: Record<string, string>, run: () => T) => T;
    withActiveBinding?: <T>(dir: string, run: () => T) => T;
    open(dir?: string): CompSpace;
    markHandledFiles?: CompCoreApi['markHandledFiles'];
    canvasOf: CompCoreApi['canvasOf'];
    updateCanvas: CompCoreApi['updateCanvas'];
    changed(dir?: string, files?: string[], reason?: string): void;
    checkExportGate?: (dir: string) => ExportGateCheckResult;
    listWorkspaceDirs?: () => string[];
    recordCompEdit?: CompCoreApi['recordCompEdit'];
    recordCompPreview?: CompCoreApi['recordCompPreview'];
    recordProduct?: CompCoreApi['recordProduct'];
    removeProductRecord?: CompCoreApi['removeProductRecord'];
    syncExportProduct?: CompCoreApi['syncExportProduct'];
    rollbackExportProductSync?: (dir: string, changes: ExportProductSyncChanges) => Promise<void>;
    syncReferenceLink?: CompCoreApi['syncReferenceLink'];
    syncPendingRefs?: CompCoreApi['syncPendingRefs'];
  };
  groups: {
    guardAssets(dir: string, files: string[]): void;
    lockedBy(dir: string, ids: string[]): CompLockHit[];
  };
  leases?: {
    acquireOrAssert?(dir: string, ids: string[], holder: unknown): void;
    lockedBy?(dir: string, ids: string[], excludeWorkerId?: string): CompLockHit[];
  };
  agents?: {
    scopeOf?(exec: CompExecContext): Set<string> | null;
    writeScopeOf?(exec: CompExecContext): Set<string> | null;
    deny?(exec: CompExecContext, target: string, write?: boolean): void;
    isSubagent?(exec: CompExecContext): boolean;
    recordOf?(agent: unknown): CompAgentRecord | null;
    runHost?<T>(exec: CompExecContext, fn: () => T | Promise<T>): Promise<T>;
  };
}

export function errorMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

export function errorCode(e: unknown): string {
  return e && typeof e === 'object' && 'code' in e && typeof e.code === 'string' ? e.code : '';
}

export function errorStatus(e: unknown): number | undefined {
  return e && typeof e === 'object' && 'status' in e && typeof e.status === 'number'
    ? e.status
    : undefined;
}
