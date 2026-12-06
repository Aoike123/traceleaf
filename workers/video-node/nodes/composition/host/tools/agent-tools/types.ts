import path from 'node:path';
import { sourceExtensions } from '../../compile/source-imports.ts';
import type {
  Composition,
  CompositionLayer,
  CompositionSource,
  JsonValue,
  LayerTransform,
} from '../../../shared/document.ts';
import type { CompositionSnapshot } from '../../storage/documents.ts';
export type { PersistedAgentOp } from '../../storage/transactions.ts';
import type { PersistedAgentOp, CompositionChange } from '../../storage/transactions.ts';
import { contentHash } from '../../storage/files.ts';
import type { CompositionAccess } from '../../storage/files.ts';
import {
  errorCode,
  errorMessage,
  errorStatus,
  type CompAgentRecord,
  type CompCoreApi,
  type CompExecContext,
  type CompLockHit,
} from '../../types.ts';

export const TEXT_BUDGET = 8000;
export const OBS_TTL = 15 * 60 * 1000;
export const MAX_PATCH_COMMANDS = 200;

export const fail = (code: string, text: string) => ({
  ok: false as const,
  text: `${code}：${text}`,
});

export const toToolFail = (error: unknown, entryHint?: string) => {
  const code = errorCode(error);
  if (code === 'ENOENT') {
    const label = entryHint ? `（${entryHint}）` : '';
    return fail(
      'not_found',
      `合成或关联文件不存在${label}；初始化作品根合成请不传 path 并传 ensure_root: true，操作子合成请先创建 *.composition.json`,
    );
  }
  return fail(code || 'rejected', errorMessage(error));
};

export const cap = (s: string) =>
  s.length > TEXT_BUDGET
    ? `${s.slice(0, TEXT_BUDGET - 48)}\n…（超出 ${TEXT_BUDGET} 字，已截断；请用参数缩小范围）`
    : s;

export const normalizePosix = (p: string) =>
  String(p || '')
    .replace(/\\/g, '/')
    .replace(/^\.\//, '');

export const assetKey = (p: string) => {
  const norm = normalizePosix(p);
  return process.platform === 'win32' ? norm.toLowerCase() : norm;
};

export const dirKey = (dir: string) => {
  const resolved = path.resolve(String(dir || ''));
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
};

export const sameDir = (a: string, b: string) => {
  if (!a || !b) return false;
  try {
    return dirKey(a) === dirKey(b);
  } catch {
    return false;
  }
};

export const txIdForPatch = (patchId: string) => `ag_${contentHash(patchId).slice(0, 32)}`;

export const isCodeEntryExt = (rel: string) =>
  sourceExtensions.has(path.posix.extname(rel).toLowerCase());

export function stableJson(value: unknown): string {
  if (value === null || typeof value !== 'object') return JSON.stringify(value);
  if (Array.isArray(value)) return '[' + value.map(stableJson).join(',') + ']';
  const keys = Object.keys(value as Record<string, unknown>).sort();
  return (
    '{' +
    keys
      .map((k) => JSON.stringify(k) + ':' + stableJson((value as Record<string, unknown>)[k]))
      .join(',') +
    '}'
  );
}

export function collectLayers(
  list: CompositionLayer[],
  prefix = '',
): Map<string, { layer: CompositionLayer; pathLabel: string }> {
  const map = new Map<string, { layer: CompositionLayer; pathLabel: string }>();
  for (const l of list) {
    const label = prefix ? `${prefix} › ${l.name}` : l.name;
    map.set(l.id, { layer: l, pathLabel: label });
    if (l.children) {
      for (const [id, entry] of collectLayers(l.children, label)) map.set(id, entry);
    }
  }
  return map;
}

export function canReadWith(authorize: CompositionAccess): (rel: string) => boolean {
  const allows = (
    authorize as CompositionAccess & {
      allows?: (file: string, action: 'read' | 'write') => boolean;
    }
  ).allows;
  if (typeof allows === 'function') return (rel: string) => !!allows(rel, 'read');
  return (rel: string) => {
    try {
      authorize(rel, 'read');
      return true;
    } catch (e: unknown) {
      if (errorCode(e) === 'access_denied') return false;
      throw e;
    }
  };
}

export function canWriteWith(authorize: CompositionAccess): (rel: string) => boolean {
  const allows = (
    authorize as CompositionAccess & {
      allows?: (file: string, action: 'read' | 'write') => boolean;
    }
  ).allows;
  if (typeof allows === 'function') return (rel: string) => !!allows(rel, 'write');
  return (rel: string) => {
    try {
      authorize(rel, 'write');
      return true;
    } catch (e: unknown) {
      const code = errorCode(e);
      if (code === 'access_denied' || errorStatus(e) === 423 || code === 'LEASE_CONFLICT')
        return false;
      throw e;
    }
  };
}

export function explicitCodeKeysOf(doc: Composition): Set<string> {
  const keys = new Set<string>();
  for (const s of Object.values(doc.sources)) {
    if (s.kind === 'code') keys.add(assetKey(s.path));
  }
  return keys;
}

export interface Observation {
  dir: string;
  entry: string;
  docHash: string;
  codeHashes: Record<string, string | null>;
  instanceHashes: Record<string, string>;
  at: number;
  agent: string;
}

export interface AcceptedBaseline {
  entry: string;
  docHash: string;
  codeHashes: Record<string, string | null>;
  document: Composition;
}

export interface CleanAcceptedSnapshot {
  key: string;
  entry: string;
  docHash: string;
  codeHashes: Record<string, string | null>;
}

export interface CompositionToolsDeps {
  core: CompCoreApi;
  scopeOf?: (exec: CompExecContext) => Set<string> | null;
  writeScopeOf?: (exec: CompExecContext) => Set<string> | null;
  isSubagent?: (exec: CompExecContext) => boolean;
  recordOf?: (agent: unknown) => CompAgentRecord | null;
  acquireLease?: (dir: string, nodeIds: string[], exec: CompExecContext) => void;
  guardNodes?: (dir: string, nodeIds: string[], exec: CompExecContext) => CompLockHit[];
  guardAssets?: (dir: string, rels: string[], exec: CompExecContext) => void;
  denyScope?: (exec: CompExecContext, target: string, write?: boolean) => void;
  now?: () => number;
}

export interface ResolvedCompositionToolsDeps {
  core: CompCoreApi;
  scopeOf: (exec: CompExecContext) => Set<string> | null;
  writeScopeOf: (exec: CompExecContext) => Set<string> | null;
  isSubagent?: (exec: CompExecContext) => boolean;
  recordOf?: (agent: unknown) => CompAgentRecord | null;
  acquireLease?: (dir: string, nodeIds: string[], exec: CompExecContext) => void;
  guardNodes: (dir: string, nodeIds: string[], exec: CompExecContext) => CompLockHit[];
  guardAssets: (dir: string, rels: string[], exec: CompExecContext) => void;
  denyScope: (exec: CompExecContext, target: string, write?: boolean) => void;
  now: () => number;
}

export interface InsertAssetInput {
  asset_path: string;
  layer_id?: string;
  name?: string;
  start?: number;
  duration?: number;
  in?: number;
  rate?: number;
  parent?: string;
  index?: number;
  transform?: LayerTransform;
  props?: Record<string, JsonValue>;
}

export interface RootSettingsInput {
  path?: string;
  name?: string;
  width?: number;
  height?: number;
  fps?: number;
  duration?: number;
}

export interface CreateLayerInput {
  id?: string;
  name?: string;
  time: { start: number; duration: number; in?: number; rate?: number };
  parent?: string;
  index?: number;
  transform?: LayerTransform;
}

export interface ResolvedInstanceTarget {
  entrySnap: CompositionSnapshot;
  targetComp: string;
  targetSnap: CompositionSnapshot;
  targetDoc: Composition;
  targetLayer: CompositionLayer;
  targetSource: CompositionSource | null;
  preChanges: CompositionChange[];
  forkedSubComps: string[];
  forkedOrigins: Map<string, string>;
  isForkedSubComp: boolean;
  sourceComp: string;
  targetExpectedHash: string | null;
  ownerCompToAuthorize: string;
}

export interface AuthHelpers {
  agentKey: (exec: CompExecContext | undefined) => string;
  baselineKey: (projectRoot: string, entry: string) => string;
  isSubExec: (exec: CompExecContext | undefined) => boolean;
  assertAuthorizedSubagent: (exec: CompExecContext, target?: string, write?: boolean) => void;
  resolveDir: (workspaceArg: unknown, exec?: CompExecContext) => string;
  hasCanvasOnDisk: (projectRoot: string) => boolean;
  authorizeFor: (
    projectRoot: string,
    exec: CompExecContext,
    extraWrites?: Set<string>,
  ) => CompositionAccess;
}

export interface CompositionToolsContext extends AuthHelpers {
  core: CompCoreApi;
  scopeOf: (exec: CompExecContext) => Set<string> | null;
  writeScopeOf: (exec: CompExecContext) => Set<string> | null;
  guardNodes: (dir: string, nodeIds: string[], exec: CompExecContext) => CompLockHit[];
  accepted: Map<string, AcceptedBaseline>;
  issueObs: (
    dir: string,
    entry: string,
    docHash: string,
    codeHashes: Record<string, string | null>,
    exec: CompExecContext,
    instanceHashes?: Record<string, string>,
  ) => string;
  takeObs: (
    observationId: unknown,
    dir: string,
    entry: string,
    exec: CompExecContext,
  ) => Observation;
  readPersistedOp: (projectRoot: string, patchId: string) => PersistedAgentOp | null;
  writePersistedOp: (projectRoot: string, record: PersistedAgentOp) => void;
  checkIdempotency: (
    projectRoot: string,
    patchId: string,
    digest: string,
    exec: CompExecContext,
  ) => string | null;
  resolveEntryForRead: (
    projectRoot: string,
    rawPath: unknown,
    authorize: CompositionAccess,
  ) => { entry: string | null; isRoot: boolean; unboundText?: string };
  hasUnacknowledgedChange: (
    projectRoot: string,
    entry: string,
    docHash: string,
    codeHashes: Record<string, string | null>,
  ) => boolean;
  captureCleanBaselines: (projectRoot: string, excludeEntry: string) => CleanAcceptedSnapshot[];
  refreshCleanBaselines: (
    projectRoot: string,
    cleanBaselines: CleanAcceptedSnapshot[],
    receiptHashes: Record<string, string | null>,
  ) => void;
  verifyWritableBaseline: (
    projectRoot: string,
    entry: string,
    args: Record<string, unknown>,
    exec: CompExecContext,
    authorize: CompositionAccess,
  ) => { snapshot: CompositionSnapshot; codeHashes: Record<string, string | null> };
}
