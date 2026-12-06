import { readRawBody as readBodyBytes } from '../adapter/http-body.ts';
// 重型节点包宿主：加载包的 Host 模块、把核心的插拔入口（vw）交给它、
// 管理它注册的路由 / 工具 / 子 agent 提示 / 问题来源，并把浏览器模块发给客户端。
// 核心只认这些入口，不认识任何具体的包；拔掉包 = 它注册的东西全部撤掉。
//
//   /vw-api/p/<包名>/<name>      包路由（前缀路由，鉴权由插件统一做）
//   GET /vw-api/packs            带浏览器模块的包清单 { packs: [{ name, label, v }] }
//   GET /vw-api/packs/project?dir 按项目列全部包（含启用状态 / 类型数 / 工具 / 错误），设置页用
//   POST /vw-api/packs/toggle?dir   { name, enabled } → 项目级节点包开关（见 packages/packs.ts）
//   GET /vw-api/pack-client?pack 包的浏览器模块（包进 __vwPacks.define 工厂）
import fs from 'node:fs';
import { createAssets } from '../assets/assets.ts';
import type { Assets } from '../assets/assets.ts';
import type { AssetActor, AssetType } from '../assets/contracts.ts';
import { createPackConfigs } from './config.ts';
import type { PackConfigDeclaration, PackConfigs } from './config.ts';
import { defaultConfigDir } from '../providers/providers.ts';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { err as projectError, uid, atomicWrite } from '../project/storage/store.ts';
import { hashText, hashFile, hashOf } from '../project/storage/fsops.ts';
import { startMediaServer } from '../media/media-server.ts';
import { registerAnchorKind } from '../project/model/annotations.ts';
import type { AnchorKindDef } from '../project/model/annotations.ts';
import { normalizeAdapter } from '../shared/skill-adapter.ts';
import { resolveType } from '../shared/nodetypes.ts';
import type { NodeTypeDef } from '../shared/nodetypes.ts';
import type { NodePack, NodeType, PackRiskTier } from './nodepacks.ts';
import type { EnvironmentState } from './packs.ts';
import type { GrantCapabilityResult, PackPolicy } from './pack-policy.ts';
import { createCapabilityResolver, normalizePackTool } from './capabilities.ts';
import type {
  CapabilityActor,
  CapabilityCatalogPack,
  CapabilityPacksPort,
  CapabilityResolution,
  NormalizedPackTool,
  PackToolInput,
  ResolvedCapabilityPack,
  ResolvedPackTool,
} from './capabilities.ts';
import { createToolDisclosure, packDisabledPayload } from './tool-disclosure.ts';
import { previewToolDisclosure } from './tool-preview.ts';
import { subagentPatchError } from '../project/groups.ts';
import type { NodeLeaseHolder } from '../project/groups.ts';
import type {
  CanvasData,
  CanvasNode,
  CanvasPatch,
  ExportRecord,
} from '../project/storage/types.ts';
import {
  syncExportProductToCanvas,
  syncPendingRefsToRootComposition,
  syncReferenceLinkToCanvas,
  type ExportCurrentHashes,
  type LineageSyncPort,
} from '../project/model/lineage-sync.ts';
import {
  getBundle,
  sourceHash,
  chromeExecutable,
  chromiumOptions,
  chromiumAttempts,
  rendererFingerprint,
} from '../export/remotion/runtime.ts';
import { errorCode, errorMessage, errorRecord, errorStatus } from '../adapter/errors.ts';
import type {
  HostAgent,
  HostHttpRequest,
  HostHttpResponse,
  HostToolDefinition,
  HostToolExec,
  HostAttachmentPort,
} from '../adapter/types.ts';

export const PACK_ROUTE = '/vw-api/p';
export const SUB_NODE_TYPE_TOOLS: Record<string, readonly string[]> = Object.freeze({
  composition: Object.freeze([
    'vw_composition_read',
    'vw_composition_ack',
    'vw_composition_patch',
    'vw_composition_source',
    'vw_composition_undo',
    'vw_composition_preview',
  ]),
  voice: Object.freeze(['vw_voice_read', 'vw_voice_update', 'vw_voice_services']),
});
export function minimalSubToolsForTypes(nodeTypeIds: Iterable<string>): string[] {
  const out = new Set<string>();
  for (const id of nodeTypeIds) {
    for (const name of SUB_NODE_TYPE_TOOLS[String(id || '')] || []) out.add(name);
  }
  return [...out].sort();
}
const BODY_MAX = 1 << 20;
const err = projectError as (
  status: number,
  message: string,
  extra?: Record<string, unknown>,
) => Error & { status?: number };
const dirKey = (dir: string): string => {
  const resolved = path.resolve(String(dir || ''));
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
};
const sameDir = (a: string, b: string) => {
  if (!a || !b) return false;
  try {
    return dirKey(a) === dirKey(b);
  } catch {
    return false;
  }
};

interface PackConfig extends CapabilityPacksPort {
  disabled(dir: string, opts?: { sessionId?: string }): Set<string>;
  state(dir: string): EnvironmentState;
  isEnabled(dir: string, name: string, opts?: { sessionId?: string }): boolean;
  policy?: PackPolicy | null;
  toggle?(
    dir: string,
    name: string,
    enabled: boolean,
    options?: { revision?: unknown },
  ): { changed: boolean; revision: number; disabled: string[] };
  setAvailability?(check: (name: string) => boolean): void;
}

interface PackWorkspacePort {
  bindRequest?: (q: Record<string, string>) => <T>(run: () => T) => T;
  withRequestBinding?: <T>(q: Record<string, string>, run: () => T) => T;
  withActiveBinding?: <T>(dir: string, run: () => T) => T;
  lookupStateDir?(dir: string): string | null;
  resolveStateDir?(dir: string): string;
  refreshWorkspaceAnchors?(dir: string): void;
  file?(dir: string, rel: string): { dir: string; abs: string; type: NodeTypeDef };
  open?(dir: string): { dir: string; [key: string]: unknown };
  markHandledFiles?(dir: string, files: readonly string[]): void;
  canvasOf?(dir: string): { dir?: string; canvas: CanvasData };
  updateCanvas?(
    dir: string,
    patch: CanvasPatch,
    opts?: { actor?: string; guard?: boolean },
  ): unknown;
  syncExportProduct?(input: {
    dir: string;
    exportRecord: ExportRecord;
    compositionPath: string;
    compositionName?: string;
    actor?: string;
  }): Promise<unknown>;
  syncReferenceLink?(input: {
    dir: string;
    refAsset: string;
    refLabel?: string;
    target?: string;
    purpose?: string;
    addNode?: boolean;
    actor?: string;
  }): Promise<unknown>;
  syncPendingRefs?(input: { dir: string; rootNodeId: string; actor?: string }): Promise<unknown>;
}

interface PackWorkerRecord {
  id?: string;
  kind?: string;
  label?: string;
  task?: string;
  group?: string | null;
  commentId?: string | null;
  sessionId?: string;
  keepGroupIds?: Set<string> | string[];
  [key: string]: unknown;
}

interface PackAgentsPort {
  recordOf?(agent: HostAgent | undefined): PackWorkerRecord | null | undefined;
  isSubagent?(exec: HostToolExec | undefined): boolean;
  scopeOf?(exec: HostToolExec | undefined): Set<string> | null;
  writeScopeOf?(exec: HostToolExec | undefined): Set<string> | null;
  deny?(exec: HostToolExec | undefined, target: string, write?: boolean): unknown;
  runHost?: unknown;
}

interface PackLeaseConflict {
  holder?: NodeLeaseHolder;
  nodes?: string[];
  group?: { id?: string; label?: string };
  lease?: { holder?: NodeLeaseHolder; preemptable?: boolean };
}

interface PackLeasesPort {
  acquireOrAssert(dir: string, nodeIds: string[], holder?: NodeLeaseHolder): unknown;
  heartbeat(dir: string, workerId: string): void;
  releaseByWorker(workerId: string, dir?: string): unknown;
  forceUnlock(
    dir: string,
    target: { groupId?: string; workerId?: string; nodeIds?: string[] },
    actor?: string,
    why?: string,
  ): unknown;
  list(dir?: string): unknown[];
  lockedBy(dir: string, nodeIds: string[], excludeWorkerId?: string): PackLeaseConflict[];
}

interface PackGroupsPort {
  lockedBy?(dir: string, nodeIds: string[]): PackLeaseConflict[];
  forceUnlock?(dir: string, target: string, actor?: string, why?: string): unknown;
  guardAssets?(dir: string, files: string[]): unknown;
  leases?: PackLeasesPort;
}

export interface PackExecutionActor extends CapabilityActor {
  dir?: string;
  mode: string;
  role: string;
  scope?: object;
}

interface PackHostDeps {
  attachments?: HostAttachmentPort;
  configs?: PackConfigs;
  assets?: Assets;
  packsOf: () => NodePack[];
  workspace: PackWorkspacePort;
  agents: PackAgentsPort;
  groups: PackGroupsPort;
  leases?: PackLeasesPort;
  exporting: (dir: string) => unknown;
  push: (event: string, data: unknown) => void;
  registerTool: (definition: HostToolDefinition) => () => void;
  packs?: PackConfig | null;
  packPolicy?: PackPolicy | null;
  onCapabilitiesGrant?: (grant: GrantCapabilityResult) => void;
  typesOf?: () => NodeType[] | Map<string, NodeType>;
  actorOf?: (execution: HostToolExec) => PackExecutionActor;
  reservedTool?: (name: string) => boolean;
  log?: (message: string) => void;
}

interface PackIssueItem {
  id: string;
  title: string;
  kind?: string;
  reason?: string;
  at?: number;
  [key: string]: unknown;
}

interface PackRouteContext {
  q: Record<string, string>;
  assets: {
    list(input: Record<string, unknown>): Promise<unknown>;
    read(input: Record<string, unknown>): Promise<unknown>;
    register(input: Record<string, unknown>): Promise<unknown>;
  };
  readonly space: { dir: string; [key: string]: unknown };
  withBinding?: <T>(
    dir: string | undefined,
    body: Record<string, unknown> | undefined,
    run: () => T,
  ) => T;
  bindRequest?: (q: Record<string, string>) => <T>(run: () => T) => T;
  json(code: number, body: unknown): void;
  body(): Promise<Record<string, unknown>>;
  err: typeof err;
}

type PackRouteHandler = (
  req: HostHttpRequest,
  res: HostHttpResponse,
  ctx: PackRouteContext,
) => unknown;

export interface PackCatalogEntry extends CapabilityCatalogPack {
  name: string;
  label: string;
  description: string;
  summary?: string;
  riskTier?: PackRiskTier;
  origin: string;
  apiVersion: number | null;
  version: string;
  lifecycle: string;
  instanceRevision: number;
  compatible: boolean;
  host: boolean;
  client: boolean;
  types: Array<{ id: string; label: string; match: string[]; editor: string }>;
  tools: NormalizedPackTool[];
  assetTypes: string[];
  config: ReturnType<PackConfigs['summary']>;
  usedBy: unknown[];
  agentLines: string[];
  started: boolean;
  error: string | null;
  errors: string[];
}

interface PackSlot {
  instance: number;
  pack: NodePack;
  routes: Map<string, PackRouteHandler>;
  tools: Array<() => void>;
  toolDefs: NormalizedPackTool[];
  anchors: Array<() => void>;
  assetTypes: string[];
  assetOffs: Array<() => void>;
  configOff?: () => void;
  adapters: ReturnType<typeof normalizeAdapter>[];
  sources: unknown[];
  prompts: string[];
  agentPrompts: string[];
  issues: Array<(dir: string) => PackIssueItem[]>;
  validators: Array<{
    types: string[];
    validate: (dir: string, rel: string, text: string) => string | null;
  }>;
  sourceHashers: Array<
    (dir: string, compositionPath: string) => ExportCurrentHashes | null | undefined
  >;
  sessionDisposedHooks: Array<(info: { sessionId?: string; dir?: string }) => void>;
  dispose: (() => void) | null;
  ready?: boolean;
}

/** 核心的通用小工具（vw.util）。 */
export const packUtil = Object.freeze({ err, uid, atomicWrite, hashText, hashFile, hashOf });

/** 公共渲染设施（vw.remotion）。exporting(dir) 由插件按整片导出状态给出。 */
export function packRemotion({
  exporting = (_dir: string) => null,
}: {
  exporting?: (dir: string) => unknown;
} = {}) {
  return Object.freeze({
    bundle: (entry?: string, sources?: string[]) => getBundle(entry, sources),
    sourceHash: (files?: string[]) => sourceHash(files),
    chromeExecutable,
    chromiumOptions,
    chromiumAttempts,
    fingerprint: rendererFingerprint,
    startMediaServer,
    exporting: (dir: string) => exporting(dir),
  });
}

const sendJson = (res: HostHttpResponse, code: number, body: unknown) => {
  res.statusCode = code;
  res.setHeader('content-type', 'application/json; charset=utf-8');
  res.setHeader('cache-control', 'no-store');
  res.end(JSON.stringify(body));
};
const isPlainObj = (v: unknown): v is Record<string, unknown> =>
  !!v && typeof v === 'object' && !Array.isArray(v);
const readRawBody = async (req: HostHttpRequest): Promise<string> => {
  if (!req[Symbol.asyncIterator]) throw err(400, '请求体不可读');
  return (await readBodyBytes(req, BODY_MAX)).toString('utf8');
};
const parseBodyJson = (raw: string): Record<string, unknown> => {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw || '{}');
  } catch {
    throw err(400, '请求体不是 JSON');
  }
  if (!isPlainObj(parsed)) throw err(400, '请求体必须是 JSON 对象');
  return parsed;
};
const readBody = async (req: HostHttpRequest): Promise<Record<string, unknown>> =>
  parseBodyJson(await readRawBody(req));

/**
 * @param {{
 *   packsOf: () => object[],                     // loadTypes(...).packs
 *   workspace: { open, canvasOf, updateCanvas },
 *   agents: { recordOf, isSubagent, scopeOf, writeScopeOf, deny },
 *   groups: { lockedBy },
 *   exporting: (dir) => object|null,
 *   push: (event, data) => void,
 *   registerTool: (def) => (() => void),
 *   packs?: object,                              // packages/packs.ts 的项目级开关；缺省 = 全部启用
 *   typesOf?: () => object[],                   // 全部节点类型定义（片段源按类型认领节点）
 *   log?: (msg) => void,
 * }} deps
 */
export function createPackHost({
  attachments,
  configs = createPackConfigs({ root: defaultConfigDir() }),
  assets = createAssets({ root: path.join(defaultConfigDir(), 'assets') }),
  packsOf,
  workspace,
  agents,
  groups,
  leases,
  exporting,
  push,
  registerTool,
  packs = null,
  packPolicy = null,
  onCapabilitiesGrant,
  typesOf = () => [],
  actorOf = (exec: HostToolExec) => ({
    dir: exec?.agent?.session?.header?.cwd,
    mode: 'creation',
    role: agents.isSubagent?.(exec) ? 'sub' : 'main',
  }),
  reservedTool = (_name: string) => false,
  log = (_message: string) => {},
}: PackHostDeps) {
  const effectiveLeases: PackLeasesPort =
    leases ||
    groups?.leases ||
    Object.freeze({
      acquireOrAssert(dir: string, nodeIds: string[], holder?: NodeLeaseHolder) {
        const hits = groups?.lockedBy?.(dir, nodeIds) || [];
        const foreignHits = holder?.workerId
          ? hits.filter(
              (x) =>
                (x.holder?.workerId || x.lease?.holder?.workerId || x.group?.id) !==
                holder.workerId,
            )
          : hits;
        if (foreignHits.length) {
          const first = foreignHits[0];
          const conflictHolder = first.holder || {
            workerId: first.lease?.holder?.workerId || first.group?.id || 'locked',
            kind: 'dispatch-group' as const,
            label: first.group?.label || '已锁定',
            ...(first.group?.id ? { groupId: first.group.id } : {}),
          };
          const hitNodes = [...new Set(foreignHits.flatMap((x) => x.nodes || []))];
          throw err(
            423,
            `节点（${hitNodes.join('、')}）正在被「${conflictHolder.label}」锁定，请等待完成或强制解锁`,
            {
              code: 'LEASE_CONFLICT',
              holder: conflictHolder,
              nodeIds: hitNodes,
              preemptable: first.lease?.preemptable ?? true,
            },
          );
        }
        return [];
      },
      heartbeat() {},
      releaseByWorker() {
        return [];
      },
      forceUnlock(
        dir: string,
        target: { groupId?: string; workerId?: string; nodeIds?: string[] },
        actor?: string,
        why?: string,
      ) {
        return groups?.forceUnlock?.(dir, target?.groupId || target?.workerId || '', actor, why);
      },
      list() {
        return [];
      },
      lockedBy(dir: string, nodeIds: string[], excludeWorkerId?: string) {
        const hits = groups?.lockedBy?.(dir, nodeIds) || [];
        return excludeWorkerId
          ? hits.filter((x) => (x.holder?.workerId || x.group?.id) !== excludeWorkerId)
          : hits;
      },
    });
  // 片段源也按项目开关：关掉的包的片段源不可用（和路由 / 工具同一份开关）
  const live = new Map<string, PackSlot>(); // 包名 → { pack, routes, tools, toolDefs, prompts, agentPrompts, issues, dispose }
  const failed = new Map<string, string>(); // 包名 → 启动错误
  let lastPacks: NodePack[] = []; // sync() 最近一次看到的包清单（catalog 用；不在每步重新扫盘）
  const remotion = packRemotion({ exporting });
  let syncing: Promise<void> = Promise.resolve();
  let closed = false;
  let instanceSequence = 0;
  const effectivePolicy = packPolicy ?? packs?.policy ?? null;
  const rawResolver = createCapabilityResolver({ catalog, packs });
  let rawResolveEpoch = -1;
  let rawResolveCache = new Map<string, { envKey: string; value: CapabilityResolution }>();
  const cachedRawResolve = (
    dir = '',
    actor: CapabilityActor = { mode: 'creation', role: 'main' },
  ): CapabilityResolution => {
    if (rawResolveEpoch !== catalogSeq) {
      rawResolveEpoch = catalogSeq;
      rawResolveCache = new Map();
    }
    const k = `${dir ? dirKey(dir) : ''}\u0000${actor?.mode || ''}\u0000${actor?.role || ''}\u0000${actor?.sessionId || ''}`;
    const envKey = envKeyFor(dir, actor);
    const hit = rawResolveCache.get(k);
    if (hit && hit.envKey === envKey) return hit.value;
    const val = rawResolver(dir, actor);
    if (rawResolveCache.size > 64) rawResolveCache.clear();
    rawResolveCache.set(k, { envKey, value: val });
    return val;
  };
  const disclosure = createToolDisclosure({
    resolve: cachedRawResolve,
    onRequestEnable: effectivePolicy
      ? ({ actor, pack, reason, scopeHint }) => {
          const dir = actor.dir || '';
          if (!dir) {
            return {
              ok: false,
              pack: pack.name,
              error: 'missing_workspace',
              code: 'missing_workspace',
              message: '申请启用能力包需要绑定的项目工作区目录。',
            };
          }
          const req = effectivePolicy.requestEnable({
            dir,
            pack: pack.name,
            label: pack.label || pack.name,
            summary: pack.summary || pack.description || pack.label || pack.name,
            riskTier: pack.riskTier === 'core' ? 'core' : 'elevated',
            reason,
            scopeHint,
            sessionId: actor.sessionId,
          });
          push('capability-request', {
            requestId: req.requestId,
            workspaceId: req.workspaceId,
            dir: req.dir,
            ...(req.sessionId ? { sessionId: req.sessionId } : {}),
            pack: req.pack,
            label: req.label,
            summary: req.summary,
            riskTier: req.riskTier,
            reason: req.reason,
            scopeHint: req.scopeHint,
          });
          return {
            ok: true,
            pending: true,
            requestId: req.requestId,
            pack: req.pack,
            scopeHint: req.scopeHint,
          };
        }
      : undefined,
  });
  const resolveCapabilities = disclosure.resolve;
  let catalogSeq = 0;
  let disclosureSeq = 0;
  let capCacheEpoch = '';
  let capCacheByScope = new Map<
    string,
    WeakMap<object, { envKey: string; value: CapabilityResolution }>
  >();
  let capCacheNoScope = new Map<string, { envKey: string; value: CapabilityResolution }>();
  const bumpCatalogSeq = () => {
    catalogSeq++;
    capCacheByScope = new Map();
    capCacheNoScope = new Map();
  };
  const bumpDisclosureSeq = () => {
    disclosureSeq++;
    capCacheByScope = new Map();
    capCacheNoScope = new Map();
  };
  const envKeyFor = (dir: string, actor?: CapabilityActor) => {
    if (!dir || actor?.mode === 'workshop') return '';
    try {
      const envPart = packs?.state ? JSON.stringify(packs.state(dir)) : '';
      const policyPart = effectivePolicy ? effectivePolicy.fingerprint(dir, actor?.sessionId) : '';
      return `${envPart}|${policyPart}`;
    } catch {
      return String(Date.now());
    }
  };
  const resolveCapabilitiesFast = (
    dir = '',
    actor: CapabilityActor = { mode: 'creation', role: 'main' },
  ): CapabilityResolution => {
    const epoch = `${catalogSeq}:${disclosureSeq}`;
    if (capCacheEpoch !== epoch) {
      capCacheEpoch = epoch;
      capCacheByScope = new Map();
      capCacheNoScope = new Map();
    }
    const k = `${dir ? dirKey(dir) : ''}\u0000${actor?.mode || ''}\u0000${actor?.role || ''}\u0000${actor?.sessionId || ''}`;
    const envKey = envKeyFor(dir, actor);
    if (actor?.scope && typeof actor.scope === 'object') {
      let byScope = capCacheByScope.get(k);
      const hit = byScope?.get(actor.scope);
      if (hit && hit.envKey === envKey) return hit.value;
      const val = resolveCapabilities(dir, actor);
      if (!byScope) {
        byScope = new WeakMap();
        capCacheByScope.set(k, byScope);
      }
      byScope.set(actor.scope, { envKey, value: val });
      return val;
    }
    const hit = capCacheNoScope.get(k);
    if (hit && hit.envKey === envKey) return hit.value;
    const val = resolveCapabilities(dir, actor);
    capCacheNoScope.set(k, { envKey, value: val });
    return val;
  };
  const queryCapabilities = (actor: CapabilityActor, args: Record<string, unknown> = {}) => {
    const res = disclosure.query(actor, args);
    if (args?.action === 'open' || args?.action === 'close') bumpDisclosureSeq();
    return res;
  };
  packs?.setAvailability?.((name) => {
    const p = catalog().find((p) => p.name === name);
    return !!p?.started && p.compatible !== false && !p.errors?.length;
  });
  const capability = (
    dir: string,
    actor: CapabilityActor,
    name: string,
  ): ResolvedPackTool | undefined => {
    const res = resolveCapabilitiesFast(dir, actor);
    for (const p of res.packages) {
      for (const t of p.tools) {
        if (t.name === name) return t;
      }
    }
    return undefined;
  };

  function makeVw(pack: NodePack, slot: PackSlot) {
    const name = pack.name;
    return Object.freeze({
      pack: Object.freeze({ name, dir: pack.dir }),
      log: (m: unknown) => log(`[${name}] ${String(m)}`),
      config(def: PackConfigDeclaration) {
        if (slot.configOff) throw err(409, '包配置已声明');
        slot.configOff = configs.register(name, def);
        if (def.kind === 'providers') return configs.providerRoutes(name);
        return {};
      },
      dataDir: configs.dataDir(name),
      ...(attachments ? { attachments } : {}),
      assets: Object.freeze({
        list(input: Record<string, unknown>, actor: AssetActor) {
          if (
            live.get(name) !== slot ||
            typeof input?.type !== 'string' ||
            !slot.assetTypes.includes(input.type)
          )
            throw err(403, '资产类型未注册');
          return assets.list({ ...input, pack: name }, actor);
        },
        binary(input: Record<string, unknown>, actor: AssetActor) {
          if (
            live.get(name) !== slot ||
            typeof input?.type !== 'string' ||
            !slot.assetTypes.includes(input.type)
          )
            throw err(403, '资产类型未注册');
          return assets.binary({ ...input, pack: name }, actor);
        },
        async captureForExecution(exec: HostToolExec, input: Record<string, unknown>) {
          const actor = actorOf(exec);
          const assetActor = (
            actor.mode === 'human' || actor.mode === 'creation' || actor.mode === 'workshop'
              ? actor
              : { ...actor, mode: 'creation' }
          ) as AssetActor;
          const check = () => {
            exec?.signal?.throwIfAborted();
            const current = actorOf(exec),
              p = resolveCapabilities(current.dir || '', current).packages.find(
                (p) => p.name === name,
              );
            if (
              live.get(name) !== slot ||
              !slot.ready ||
              !p?.enabled ||
              p.health !== 'ready' ||
              current.role !== 'main' ||
              !['creation', 'workshop'].includes(current.mode) ||
              !sameDir(current.dir || '', actor.dir || '') ||
              current.mode !== actor.mode ||
              current.role !== actor.role ||
              current.scope !== actor.scope
            )
              throw err(403, '资产保存身份或包能力已撤销');
            if (
              !input ||
              typeof input.type !== 'string' ||
              !slot.assetTypes.includes(input.type) ||
              Object.hasOwn(input, 'pack')
            )
              throw err(400, '只能保存本包声明的资产');
          };
          check();
          return assets.register({ ...input, pack: name }, assetActor, check);
        },
        async readForExecution(exec: HostToolExec, input: Record<string, unknown>) {
          const actor = actorOf(exec);
          const assetActor = (
            actor.mode === 'human' || actor.mode === 'creation' || actor.mode === 'workshop'
              ? actor
              : { ...actor, mode: 'creation' }
          ) as AssetActor;
          const before = resolveCapabilities(actor.dir || '', actor),
            current = before.packages.find((p) => p.name === name);
          if (
            live.get(name) !== slot ||
            !slot.ready ||
            !current?.enabled ||
            current.health !== 'ready'
          )
            throw err(403, '包资产访问已撤销');
          if (
            !input ||
            typeof input !== 'object' ||
            Object.keys(input).some((k) => !['type', 'id'].includes(k)) ||
            typeof input.type !== 'string' ||
            !slot.assetTypes.includes(input.type)
          )
            throw err(400, '只能读取本包声明的资产类型');
          const result = await assets.read(
            { pack: name, type: input.type, id: input.id },
            assetActor,
          );
          const nextActor = actorOf(exec),
            next = resolveCapabilities(nextActor.dir || '', nextActor),
            after = next.packages.find((p) => p.name === name);
          if (
            live.get(name) !== slot ||
            !after?.enabled ||
            after.health !== 'ready' ||
            next.catalogRevision !== before.catalogRevision ||
            !sameDir(nextActor.dir || '', actor.dir || '') ||
            nextActor.mode !== actor.mode ||
            nextActor.role !== actor.role ||
            nextActor.scope !== actor.scope
          )
            throw err(403, '包资产访问已撤销或身份已变化');
          return result;
        },
        type(def: AssetType) {
          const off = assets.registerType(
            name,
            def,
            () =>
              live.get(name) === slot &&
              !!slot.ready &&
              pack.compatible !== false &&
              !pack.errors?.length,
          );
          slot.assetTypes.push(def.type);
          slot.assetOffs.push(off);
        },
      }),
      route(routeName: string, handler: PackRouteHandler) {
        const n = String(routeName || '');
        if (!/^[a-z0-9][a-z0-9-]{0,39}$/.test(n))
          throw new TypeError(`路由名只能是小写字母 / 数字 / -：${n}`);
        if (typeof handler !== 'function') throw new TypeError('route 的 handler 必须是函数');
        if (slot.routes.has(n)) throw new Error(`路由已经注册：${n}`);
        slot.routes.set(n, handler);
      },
      tool(def: PackToolInput) {
        if (live.get(name) !== slot) throw err(403, '包实例已卸载');
        if (
          !def ||
          typeof def.name !== 'string' ||
          !(def.role === 'main' ? /^[a-z][a-z0-9_]+$/ : /^vw_[a-z0-9_]+$/).test(def.name)
        )
          throw new TypeError('工具名必须以 vw_ 开头（子 agent 工具面只放行 vw_*）');
        if (typeof def.execute !== 'function') throw new TypeError(`${def.name}：缺少 execute`);
        if (def.role !== undefined && def.role !== 'main' && def.role !== 'sub')
          throw new TypeError(`${def.name}：role 只能是 main / sub（缺省 = 两边都有）`);
        if (reservedTool(def.name) || toolOwner(def.name))
          throw new Error(`工具别名已被占用：${def.name}`);
        const normalized = normalizePackTool(def, name);
        if (
          [...live.values()].some((s) =>
            s.toolDefs.some((t) => t.contract.id === normalized.contract.id),
          )
        )
          throw new Error(`工具稳定 ID 重复：${normalized.contract.id}`);
        let active = true;
        const inner = def.execute;
        const registered: HostToolDefinition = {
          ...normalized,
          capabilityOwner: name,
          async execute(args: Record<string, unknown>, exec: HostToolExec) {
            const actor = actorOf(exec);
            const resolvedPack = resolveCapabilitiesFast(actor.dir || '', actor).packages.find(
              (p) => p.name === name,
            );
            if (resolvedPack && actor.mode !== 'workshop' && !resolvedPack.enabled) {
              const payload = packDisabledPayload(resolvedPack);
              return { ...payload, text: JSON.stringify(payload) };
            }
            const current = capability(actor.dir || '', actor, def.name);
            if (!active || live.get(name) !== slot || !current?.callable || !actor.dir)
              return { ok: false, text: '包能力已撤销或当前身份不可调用，请刷新能力目录。' };
            if (def.when && !def.when(exec)) return { ok: false, text: '请先打开此工具所属类别' };
            if (args?.workspace && !sameDir(String(args.workspace), actor.dir))
              return { ok: false, text: '不能跨项目调用包工具。' };
            const forwardedExec: HostToolExec = exec?.actor
              ? exec
              : {
                  ...exec,
                  actor: {
                    actorId:
                      (exec?.agent?.id ? String(exec.agent.id) : '') ||
                      `${actor.role === 'sub' ? 'sub' : 'main'}:${actor.mode === 'workshop' ? 'workshop' : 'creation'}:${actor.dir}`,
                    kind: actor.role === 'sub' ? 'subagent' : 'main',
                    workspaceDir: actor.dir,
                    mode: actor.mode === 'workshop' ? 'workshop' : 'creation',
                    role: actor.role === 'sub' ? 'sub' : 'main',
                    ...(actor.scope ? { scope: actor.scope } : {}),
                  },
                };
            return inner(
              { ...args, workspace: actor.dir },
              attachments ? { ...forwardedExec, attachments } : forwardedExec,
            );
          },
        };
        slot.toolDefs.push({
          name: def.name,
          description: String(def.description || ''),
          loading: 'on-demand',
          discoveryGroup: normalized.discoveryGroup,
          contract: normalized.contract,
          legacy: normalized.legacy,
          parameters: normalized.parameters,
          outputSchema: normalized.outputSchema,
          schemaHash: normalized.schemaHash,
          ...(def.guide ? { guide: def.guide } : {}),
          ...(def.role ? { role: def.role } : {}),
          ...(def.group ? { group: def.group } : {}),
          ...(def.guideName ? { guideName: def.guideName } : {}),
          ...(def.modes?.length ? { modes: [...def.modes] } : {}),
          ...(def.supportsProviderOptions !== undefined
            ? { supportsProviderOptions: Boolean(def.supportsProviderOptions) }
            : {}),
          ...(def.modelSchemaKey ? { modelSchemaKey: { ...def.modelSchemaKey } } : {}),
        });
        const row = slot.toolDefs.at(-1);
        const unregister = registerTool(registered);
        const off = () => {
          if (!active) return;
          active = false;
          if (row) {
            const idx = slot.toolDefs.indexOf(row);
            if (idx >= 0) slot.toolDefs.splice(idx, 1);
          }
          const offIdx = slot.tools.indexOf(off);
          if (offIdx >= 0) slot.tools.splice(offIdx, 1);
          unregister?.();
        };
        slot.tools.push(off);
        bumpCatalogSeq();
        return off;
      },
      // 注册一种批注锚点类型（名字必须带「包名:」前缀，如 motion:layer）：
      // clean(raw) 校验并规范化锚点（抛错 = 拒绝这条批注）；describe(anchor) 给 agent 看的短描述。
      // 包撤掉时自动注销；已存在的批注数据不丢，只是显示成「内部一处」。
      anchor(kind: string, def: AnchorKindDef) {
        const n = String(kind || '');
        if (!/^[a-z][a-z0-9-]*:[a-z0-9-]+$/.test(n) || !n.startsWith(`${name}:`))
          throw new TypeError(`锚点类型名要带包名前缀「${name}:」，如 ${name}:layer`);
        if (typeof def?.clean !== 'function') throw new TypeError('锚点类型要有 clean(raw)');
        slot.anchors.push(registerAnchorKind(n, def));
      },
      prompt: Object.freeze({
        subagent: (text: string) => {
          const t = String(text || '').trim();
          if (t) slot.prompts.push(t.slice(0, 600));
        },
        // 主 agent 每轮可见的包提示（M9.1）；和 subagent 分开，子 agent 永远看不到这一行。
        agent: (text: string) => {
          const t = String(text || '').trim();
          if (t) slot.agentPrompts.push(t.slice(0, 600));
        },
      }),
      issues: (fn: (dir: string) => PackIssueItem[]) => {
        if (typeof fn !== 'function') throw new TypeError('issues 要传函数');
        slot.issues.push(fn);
      },
      validator(def: {
        types: string[];
        validate: (dir: string, rel: string, text: string) => string | null;
      }) {
        if (live.get(name) !== slot) throw err(403, '包实例已卸载');
        const ts = Array.isArray(def?.types)
          ? [...new Set(def.types.map((x) => String(x || '').trim()).filter(Boolean))]
          : [];
        if (!ts.length || typeof def?.validate !== 'function')
          throw new TypeError('vw.validator 需要 types 和 validate(dir, rel, text)');
        slot.validators.push({ types: ts, validate: def.validate });
      },
      sourceHasher(
        fn: (dir: string, compositionPath: string) => ExportCurrentHashes | null | undefined,
      ) {
        if (live.get(name) !== slot) throw err(403, '包实例已卸载');
        if (typeof fn !== 'function') throw new TypeError('vw.sourceHasher 需要函数');
        slot.sourceHashers.push(fn);
      },
      onSessionDisposed(fn: (info: { sessionId?: string; dir?: string }) => void) {
        if (live.get(name) !== slot) throw err(403, '包实例已卸载');
        if (typeof fn !== 'function') return () => {};
        slot.sessionDisposedHooks.push(fn);
        return () => {
          const idx = slot.sessionDisposedHooks.indexOf(fn);
          if (idx >= 0) slot.sessionDisposedHooks.splice(idx, 1);
        };
      },
      // skill 转换：声明这个包替代哪种外部引擎、概念怎么对应（id 自动加「包名:」前缀）。见 skills/skill-adapt.ts
      skill: Object.freeze({
        adapter: (def: Parameters<typeof normalizeAdapter>[0]) => {
          slot.adapters.push(normalizeAdapter(def, `${name}:`));
        },
      }),
      emit: (event: string, data?: { dir?: string; [key: string]: unknown }) =>
        push('pack', {
          pack: name,
          ev: String(event),
          data,
          ...(data?.dir ? { dir: data.dir } : {}),
        }),
      workspace: Object.freeze({
        forExecution(exec: HostToolExec) {
          const actor = actorOf(exec);
          if ((!exec?.agent && !exec?.actor) || !actor.dir || actor.mode !== 'creation')
            throw err(403, '需要绑定的创作执行身份');
          const actorDir = actor.dir;
          const check = (write = false) => {
            const current = actorOf(exec);
            if (
              !sameDir(current.dir || '', actorDir) ||
              current.mode !== actor.mode ||
              current.role !== actor.role ||
              live.get(name) !== slot
            )
              throw err(403, '执行身份或包实例已变化');
            const p = resolveCapabilities(actorDir, actor).packages.find((p) => p.name === name);
            if (!p?.enabled || p.health !== 'ready' || (write && packs?.state(actorDir).readOnly))
              throw err(403, '包能力已撤销或配置不可写');
            const opened = workspace.canvasOf?.(actorDir);
            if (!opened) throw err(500, '工作区画布不可用');
            return opened.canvas;
          };
          const readable = () => agents.scopeOf?.(exec) ?? null,
            writable = () => agents.writeScopeOf?.(exec) ?? null;
          return Object.freeze({
            canvas() {
              const canvas = check(),
                scope = readable();
              if (actor.role === 'sub' && !scope) throw err(403, '子任务缺少读取范围');
              if (!scope) return structuredClone(canvas);
              // 子任务仅得到节点副本，不泄露范围外连线、批注或组信息。
              return {
                nodes: structuredClone(canvas.nodes.filter((n: CanvasNode) => scope.has(n.id))),
              };
            },
            update(patch: CanvasPatch) {
              const canvas = check(true),
                write = writable(),
                read = readable();
              if (
                !patch ||
                Object.keys(patch).some((k) => k !== 'update') ||
                !Array.isArray(patch.update) ||
                patch.update.some((u) => !canvas.nodes.some((n: CanvasNode) => n.id === u?.id))
              )
                throw err(400, '带身份入口仅接受已有节点的 update 列表');
              if ((patch as Record<string, unknown>)?.addComments !== undefined)
                throw err(403, '批注只由人创建');
              const touchedIds = [
                ...new Set(patch.update.map((u) => String(u?.id || '')).filter(Boolean)),
              ];
              if (actor.role === 'sub') {
                if (!write || !read) throw err(403, '子任务缺少写入范围');
                const rec = agents.recordOf?.(exec.agent);
                const rawKeep = rec?.keepGroupIds;
                const keepGroupIds =
                  rawKeep instanceof Set
                    ? rawKeep
                    : Array.isArray(rawKeep)
                      ? new Set(rawKeep.map(String))
                      : undefined;
                const reason = subagentPatchError(patch, {
                  writable: write,
                  readable: read,
                  canvas,
                  group: rec?.group,
                  keepGroupIds,
                });
                if (reason) throw err(403, reason);
                const holder: NodeLeaseHolder = {
                  workerId: String(rec?.id || exec?.agent?.id || 'subagent'),
                  kind:
                    rec?.kind === 'comment'
                      ? 'comment'
                      : rec?.group
                        ? 'dispatch-group'
                        : 'dispatch-node',
                  label: String(rec?.label || rec?.task || rec?.id || 'subagent'),
                  ...(rec?.group ? { groupId: rec.group } : {}),
                  ...(rec?.commentId ? { commentId: rec.commentId } : {}),
                  ...(rec?.sessionId ? { sessionId: rec.sessionId } : {}),
                };
                effectiveLeases.acquireOrAssert(actorDir, touchedIds, holder);
              } else {
                const hits = effectiveLeases.lockedBy(actorDir, touchedIds) || [];
                if (hits.length) {
                  const first = hits[0];
                  const hitHolder = first.holder || {
                    workerId: first.lease?.holder?.workerId || first.group?.id || 'locked',
                    kind: 'dispatch-group' as const,
                    label: first.group?.label || '已锁定',
                    ...(first.group?.id ? { groupId: first.group.id } : {}),
                  };
                  const hitNodes = [...new Set(hits.flatMap((x) => x.nodes || touchedIds))];
                  throw err(423, `项目有正在派活的锁定节点（${hitNodes.join('、')}）`, {
                    code: 'LEASE_CONFLICT',
                    holder: hitHolder,
                    nodeIds: hitNodes,
                    preemptable: first.lease?.preemptable ?? true,
                  });
                }
              }
              const res = workspace.updateCanvas?.(actorDir, patch, {
                actor: actor.role === 'sub' ? 'subagent' : 'agent',
                guard: false,
              });
              if (res && typeof (res as PromiseLike<unknown>).then === 'function') {
                return Promise.resolve(res).then(() => ({ ok: true }));
              }
              return { ok: true };
            },
          });
        },
        file(dir: string, filePath: string) {
          if (!dir) throw err(400, '缺少项目目录');
          const file = workspace.file?.(dir, filePath);
          if (!file || live.get(name) !== slot || file.type.pack !== name)
            throw err(403, '文件类型不属于当前包');
          return file;
        },
        changed: (dir: string, files: string[], reason?: string) =>
          push('changed', { dir, files: files?.map((file) => file.replace(/\\/g, '/')), reason }),
        bindRequest: workspace.bindRequest,
        withRequestBinding: workspace.withRequestBinding,
        withActiveBinding: workspace.withActiveBinding,
        lookupStateDir: workspace.lookupStateDir,
        resolveStateDir: workspace.resolveStateDir,
        refreshWorkspaceAnchors: workspace.refreshWorkspaceAnchors,
        open: (dir: string) => workspace.open?.(dir),
        markHandledFiles: (dir: string, files: readonly string[]) =>
          workspace.markHandledFiles?.(dir, files),
        canvasOf: (dir: string) => workspace.canvasOf?.(dir),
        // 批注只由人建：包代码不能借 updateCanvas 建批注
        updateCanvas: (
          dir: string,
          patch: CanvasPatch,
          opts?: { actor?: string; guard?: boolean },
        ) => {
          if (patch?.addComments !== undefined)
            throw Object.assign(new Error('节点包不能建批注：批注只由人建'), { status: 403 });
          return workspace.updateCanvas?.(dir, patch, opts);
        },
        syncExportProduct: (input: {
          dir: string;
          exportRecord: ExportRecord;
          compositionPath: string;
          compositionName?: string;
          actor?: string;
        }) => {
          if (workspace.syncExportProduct) return workspace.syncExportProduct(input);
          const port: LineageSyncPort = {
            spaceOf: (d?: string) =>
              workspace.open!(d || input.dir) as ReturnType<LineageSyncPort['spaceOf']>,
            canvasOf: (d: string) => workspace.canvasOf!(d),
            updateCanvas: (
              d: string,
              patch: CanvasPatch,
              opts?: { actor?: string; guard?: boolean },
            ) =>
              Promise.resolve(workspace.updateCanvas!(d, patch, opts)) as ReturnType<
                LineageSyncPort['updateCanvas']
              >,
          };
          return syncExportProductToCanvas(port, input);
        },
        syncReferenceLink: (input: {
          dir: string;
          refAsset: string;
          refLabel?: string;
          target?: string;
          purpose?: string;
          addNode?: boolean;
          actor?: string;
        }) => {
          if (workspace.syncReferenceLink) return workspace.syncReferenceLink(input);
          const port: LineageSyncPort = {
            spaceOf: (d?: string) =>
              workspace.open!(d || input.dir) as ReturnType<LineageSyncPort['spaceOf']>,
            canvasOf: (d: string) => workspace.canvasOf!(d),
            updateCanvas: (
              d: string,
              patch: CanvasPatch,
              opts?: { actor?: string; guard?: boolean },
            ) =>
              Promise.resolve(workspace.updateCanvas!(d, patch, opts)) as ReturnType<
                LineageSyncPort['updateCanvas']
              >,
          };
          return syncReferenceLinkToCanvas(port, input);
        },
        syncPendingRefs: (input: { dir: string; rootNodeId: string; actor?: string }) => {
          if (workspace.syncPendingRefs) return workspace.syncPendingRefs(input);
          const port: LineageSyncPort = {
            spaceOf: (d?: string) =>
              workspace.open!(d || input.dir) as ReturnType<LineageSyncPort['spaceOf']>,
            canvasOf: (d: string) => workspace.canvasOf!(d),
            updateCanvas: (
              d: string,
              patch: CanvasPatch,
              opts?: { actor?: string; guard?: boolean },
            ) =>
              Promise.resolve(workspace.updateCanvas!(d, patch, opts)) as ReturnType<
                LineageSyncPort['updateCanvas']
              >,
          };
          return syncPendingRefsToRootComposition(port, input);
        },
      }),
      agents: Object.freeze({ ...agents }),
      groups: Object.freeze({
        guardAssets: (dir: string, files: string[]) => groups.guardAssets?.(dir, files),
        lockedBy: (dir: string, ids: string[]) => groups.lockedBy?.(dir, ids) || [],
      }),
      leases: Object.freeze(effectiveLeases),
      providers: Object.freeze({
        runtime: (opts?: { isEnabled?: (dir?: string) => boolean }) =>
          configs.runtime(name, {
            isEnabled: (dir?: string) =>
              (!dir || !packs || packs.isEnabled(dir, name)) &&
              (!opts?.isEnabled || opts.isEnabled(dir)),
          }),
        view: (dir?: string) => configs.providerView(name, dir),
      }),
      remotion,
      util: packUtil,
    });
  }

  async function start(pack: NodePack) {
    const slot: PackSlot = {
      instance: ++instanceSequence,
      pack,
      routes: new Map(),
      tools: [],
      toolDefs: [],
      anchors: [],
      assetTypes: [],
      assetOffs: [],
      adapters: [],
      sources: [],
      prompts: [],
      agentPrompts: [],
      issues: [],
      validators: [],
      sourceHashers: [],
      sessionDisposedHooks: [],
      dispose: null,
    };
    live.set(pack.name, slot);
    try {
      if (!pack.host) throw new Error('包缺少 Host 入口');
      const mod = await import(pathToFileURL(pack.host).href);
      if (typeof mod.setup !== 'function') throw new Error('Host 模块没有导出 setup(vw)');
      const out = await mod.setup(makeVw(pack, slot));
      slot.ready = true;
      await configs
        .read(pack.name)
        .catch((e: unknown) => log(`包配置未就绪：${pack.name} ${errorMessage(e)}`));
      if (out && typeof out.dispose === 'function') slot.dispose = out.dispose;
      failed.delete(pack.name);
      log(`节点包「${pack.name}」已启动：路由 ${slot.routes.size}、工具 ${slot.tools.length}`);
    } catch (e: unknown) {
      stop(pack.name);
      failed.set(pack.name, errorMessage(e));
      log(
        `节点包「${pack.name}」启动失败：${e instanceof Error && e.stack ? e.stack : errorMessage(e)}`,
      );
    }
  }

  function stop(name: string) {
    const slot = live.get(name);
    if (!slot) return;
    live.delete(name);
    slot.configOff?.();
    for (const off of slot.assetOffs) off();
    for (const off of [...slot.tools]) {
      try {
        if (typeof off === 'function') off();
      } catch {
        /* 忽略 */
      }
    }
    for (const off of slot.anchors) {
      try {
        if (typeof off === 'function') off();
      } catch {
        /* 忽略 */
      }
    }
    try {
      slot.dispose?.();
    } catch (e: unknown) {
      log(`节点包「${name}」释放失败：${errorMessage(e)}`);
    }
  }

  /** 按当前包清单启动 / 撤掉 Host 模块（插件启动、registerNodePack 变化时调）。 */
  function sync() {
    bumpCatalogSeq();
    syncing = syncing
      .then(async () => {
        if (closed) return;
        const packs = packsOf();
        lastPacks = packs;
        const want = new Map<string, NodePack>();
        for (const p of packs) {
          if (!p.host) continue;
          if (want.has(p.name)) {
            failed.set(p.name, `包名重复：${p.name}（只启动先加载的那个）`);
            continue;
          }
          want.set(p.name, p);
        }
        for (const name of [...live.keys()]) {
          const cur = live.get(name);
          const next = want.get(name);
          if (!next || !cur || next.host !== cur.pack.host || next.version !== cur.pack.version)
            stop(name);
        }
        for (const name of [...failed.keys()]) if (!want.has(name)) failed.delete(name);
        for (const [name, p] of want) if (!live.has(name) && !failed.has(name)) await start(p);
        bumpCatalogSeq();
      })
      .catch((e: unknown) => log(`节点包同步失败：${errorMessage(e)}`));
    return syncing;
  }

  function dispose() {
    closed = true;
    disclosure.clear();
    for (const name of [...live.keys()]) stop(name);
  }

  // ── 路由 ──
  /** 这个工作区关掉的包（Set）；判断不了（没有开关注入 / 没给 dir）就是空。 */
  const disabledIn = (dir: string): Set<string> =>
    dir && packs ? packs.disabled(dir) : new Set<string>();

  const bindingQuery = (
    q: Record<string, string>,
    dirOverride?: string,
    body?: Record<string, unknown>,
  ): Record<string, string> => {
    const out: Record<string, string> = { ...q };
    if (dirOverride !== undefined) out.dir = dirOverride;
    if (body && body.expectedWorkspaceId !== undefined && out.expectedWorkspaceId === undefined) {
      out.expectedWorkspaceId = String(body.expectedWorkspaceId);
    }
    if (body && body.expectedGeneration !== undefined && out.expectedGeneration === undefined) {
      out.expectedGeneration = String(body.expectedGeneration);
    }
    return out;
  };
  const runWithBinding = <T>(q: Record<string, string>, run: () => T): T =>
    workspace.withRequestBinding ? workspace.withRequestBinding(q, run) : run();

  async function handle(req: HostHttpRequest, res: HostHttpResponse) {
    try {
      const u = new URL(req.url || '/', 'http://x');
      const parts = u.pathname.slice(PACK_ROUTE.length).split('/').filter(Boolean);
      const slot = live.get(parts[0] || '');
      const handler = slot?.routes.get(parts[1] || '');
      if (!slot?.ready || !handler || parts.length !== 2)
        return sendJson(res, 404, { error: `没有这个功能模块路由：${u.pathname}` });
      const q = Object.fromEntries(u.searchParams);
      const currentSlot = slot;
      const shouldInspectBodyBinding =
        !['GET', 'HEAD'].includes(req.method || '') &&
        Boolean(q.dir) &&
        (q.expectedWorkspaceId === undefined || q.expectedGeneration === undefined) &&
        typeof req[Symbol.asyncIterator] === 'function';
      const rawBody = shouldInspectBodyBinding ? await readRawBody(req) : null;
      let bodyHint: Record<string, unknown> | undefined;
      if (rawBody !== null) {
        try {
          bodyHint = parseBodyJson(rawBody);
        } catch {
          bodyHint = undefined;
        }
      }
      const effectiveQ = bodyHint ? bindingQuery(q, undefined, bodyHint) : q;
      const boundReq: HostHttpRequest =
        rawBody !== null
          ? new Proxy(req, {
              get(target, prop) {
                if (prop === Symbol.asyncIterator || prop === 'iterator') {
                  return async function* () {
                    if (rawBody.length > 0) yield Buffer.from(rawBody, 'utf8');
                  };
                }
                const val = Reflect.get(target, prop, target);
                return typeof val === 'function' ? val.bind(target) : val;
              },
            })
          : req;
      const runBound = workspace.bindRequest
        ? workspace.bindRequest(effectiveQ)
        : <T>(run: () => T) => run();
      await runBound(async () => {
        // 项目级开关：带 dir 时，关掉的包的宿路由一律 403（浏览器模块照常加载，组件自己显示「已关闭」空态）
        if (q.dir && slot && disabledIn(q.dir).has(slot.pack.name)) {
          return sendJson(res, 403, {
            error: `功能模块「${slot.pack.label || slot.pack.name}」在本项目已关闭（可在「添加节点 → 管理功能模块…」中开启）`,
            code: 'pack_disabled',
          });
        }
        if (q.dir && packs?.state(q.dir).readOnly && !['GET', 'HEAD'].includes(req.method || ''))
          return sendJson(res, 403, { error: '环境配置异常，功能模块写操作暂停' });
        const runAsset =
          <T>(
            fn: (input: Record<string, unknown>, actor: AssetActor) => Promise<T>,
            withCaptureCheck = false,
          ) =>
          async (input: Record<string, unknown>): Promise<T> => {
            const check = () => {
              if (
                live.get(currentSlot.pack.name) !== currentSlot ||
                !currentSlot.ready ||
                typeof input?.type !== 'string' ||
                !currentSlot.assetTypes.includes(input.type) ||
                Object.hasOwn(input, 'pack')
              )
                throw err(403, '功能模块资产访问已撤销或类型不属于本模块');
            };
            check();
            const arg = { ...input, pack: currentSlot.pack.name };
            const result = withCaptureCheck
              ? await (fn as (v: unknown, actor: AssetActor, check?: () => void) => Promise<T>)(
                  arg,
                  { mode: 'human' },
                  check,
                )
              : await fn(arg, { mode: 'human' });
            check();
            return result;
          };
        const ctx: PackRouteContext = {
          q,
          assets: Object.freeze({
            list: runAsset(assets.list),
            read: runAsset(assets.read),
            register: runAsset(assets.register, true),
          }),
          get space() {
            if (!q.dir) throw err(400, '缺少项目目录');
            const opened = workspace.open?.(q.dir);
            if (!opened) throw err(500, '工作区不可用');
            return opened;
          },
          withBinding: <T>(
            dir: string | undefined,
            b: Record<string, unknown> | undefined,
            run: () => T,
          ): T => runWithBinding(bindingQuery(q, dir, b), run),
          bindRequest: (bq: Record<string, string>) =>
            workspace.bindRequest ? workspace.bindRequest(bq) : <T>(run: () => T) => run(),
          json: (code: number, body: unknown) => sendJson(res, code, body),
          body: async () => (rawBody !== null ? parseBodyJson(rawBody) : readBody(boundReq)),
          err,
        };
        await handler(boundReq, res, ctx);
      });
    } catch (e: unknown) {
      if (!res.headersSent) {
        const status = errorStatus(e) || 500;
        const rec = errorRecord(e);
        const code = errorCode(e);
        const payload: Record<string, unknown> = {
          error: errorMessage(e),
          ...(code ? { code } : {}),
        };
        if (status === 423 && rec) {
          if (rec.holder !== undefined) payload.holder = rec.holder;
          if (rec.nodeIds !== undefined) payload.nodeIds = rec.nodeIds;
          if (rec.preemptable !== undefined) payload.preemptable = rec.preemptable;
        }
        sendJson(res, status, payload);
      } else {
        try {
          res.end();
        } catch {
          /* 忽略 */
        }
      }
    }
  }

  const clientPacks = () =>
    packsOf().filter((p) => p.client && !failed.has(p.name) && (!p.host || live.has(p.name)));

  /** 一个包在设置页里的样子（dir 给了才谈启用状态）。所有包均按项目选择启停。 */
  const packInfo = (p: CapabilityCatalogPack | ResolvedCapabilityPack, dir: string) => ({
    name: p.name,
    label: p.label || p.name,
    description: p.description || '',
    summary: p.summary || p.description || p.label || p.name,
    riskTier: (p.riskTier === 'core' ? 'core' : 'elevated') as PackRiskTier,
    enabled:
      'enabled' in p && typeof p.enabled === 'boolean'
        ? p.enabled
        : packs
          ? packs.isEnabled(dir, p.name)
          : true,
    configReady:
      'configReady' in p && typeof p.configReady === 'boolean'
        ? p.configReady
        : p.config && typeof p.config === 'object' && 'configured' in p.config
          ? Boolean((p.config as { configured?: unknown }).configured)
          : true,
    config: p.config || null,
    origin: String(p.origin || ''),
    host: !!p.host,
    client: !!p.client,
    nodeTypes: (Array.isArray(p.types) ? p.types : []).length,
    tools: (Array.isArray(p.tools) ? p.tools : [])
      .map((t) => String(t?.name || ''))
      .filter(Boolean),
    ...(p.error ? { error: p.error } : {}),
    ...(Array.isArray(p.errors) && p.errors.length ? { errors: p.errors } : {}),
  });

  const openDir = (dir: string) => {
    const s = workspace.open?.(dir);
    if (!s) throw err(500, '工作区不可用');
    return s.dir;
  };

  const configRoute =
    (test = false) =>
    async (req: HostHttpRequest, res: HostHttpResponse) => {
      try {
        if (test ? req.method !== 'POST' : !['GET', 'POST'].includes(req.method || ''))
          throw err(405, '请求方法不支持');
        const b: Record<string, unknown> =
          req.method === 'POST'
            ? await readBody(req)
            : Object.fromEntries(new URL(req.url || '/', 'http://x').searchParams);
        if (typeof b.pack !== 'string' || !b.pack) throw err(400, '缺少 pack');
        if (!catalog().some((p) => p.name === b.pack && p.started))
          throw err(404, '功能模块不存在或尚未启动');
        sendJson(
          res,
          200,
          test
            ? await configs.test(b.pack)
            : req.method === 'POST'
              ? await configs.write(b.pack, b)
              : await configs.read(b.pack),
        );
      } catch (e: unknown) {
        sendJson(res, errorStatus(e) || 500, { error: errorMessage(e) });
      }
    };
  const routes: Record<string, (req: HostHttpRequest, res: HostHttpResponse) => unknown> = {
    '/vw-api/packs/tool-preview': (req, res) => {
      try {
        if (req.method !== 'GET') throw err(405, '只接受 GET');
        const q = Object.fromEntries(new URL(req.url || '/', 'http://x').searchParams);
        if (Object.keys(q).some((k) => !['pack', 'role', 'tool', 'opening', 'section'].includes(k)))
          throw err(400, '预览参数无效');
        const pack = catalog().find((p) => p.name === q.pack);
        if (!pack) throw err(404, '功能模块不存在');
        sendJson(res, 200, previewToolDisclosure(pack, q));
      } catch (e: unknown) {
        sendJson(res, errorStatus(e) || 400, { error: errorMessage(e) });
      }
    },
    '/vw-api/packs/config': configRoute(),
    '/vw-api/packs/config/test': configRoute(true),
    // 页面加载要的浏览器模块清单，v 是模块 mtime 缓存键。
    // 不看 dir：宿主 / 预览会给每个请求补 dir，按有没有 dir 分叉会把这里变成设置页的清单
    '/vw-api/packs': (_req, res) => {
      const packs: Array<{ name: string; label: string; summary?: string; v: number }> = [];
      for (const p of clientPacks()) {
        if (!p.client) continue;
        let v = 0;
        try {
          v = Math.round(fs.statSync(p.client).mtimeMs);
        } catch {
          continue;
        }
        packs.push({ name: p.name, label: p.label, summary: p.summary, v });
      }
      sendJson(res, 200, { packs });
    },
    // 设置页：全部包 + 这个项目的启用状态（关掉的也在里面）
    '/vw-api/packs/project': (req, res) => {
      const q = Object.fromEntries(new URL(req.url || '/', 'http://x').searchParams);
      const dir = q.dir || '';
      if (!dir) return sendJson(res, 400, { error: '缺少 dir（工作区绝对路径）' });
      try {
        const payload = runWithBinding(q, () => {
          const target = openDir(dir);
          const resolved = resolveCapabilities(target);
          return {
            dir: target,
            revision: resolved.environmentRevision,
            readOnly: resolved.readOnly,
            diagnostic: resolved.diagnostic,
            disabled: [...disabledIn(target)],
            packs: resolved.packages.map((p) => ({
              ...packInfo(p, target),
              health: p.health,
              reasons: p.reasons,
            })),
          };
        });
        sendJson(res, 200, payload);
      } catch (e: unknown) {
        const code = errorCode(e);
        return sendJson(res, errorStatus(e) || 400, {
          error: errorMessage(e),
          ...(code ? { code } : {}),
        });
      }
    },
    // 项目级开关：{ name, enabled } → 写工作区 environment.json，推 changed
    '/vw-api/packs/toggle': async (req, res) => {
      try {
        if (req.method !== 'POST') return sendJson(res, 405, { error: '只接受 POST' });
        if (!packs?.toggle) return sendJson(res, 501, { error: '这个宿主没有项目级功能模块开关' });
        const q = Object.fromEntries(new URL(req.url || '/', 'http://x').searchParams);
        const dir = q.dir || '';
        if (!dir) return sendJson(res, 400, { error: '缺少 dir（工作区绝对路径）' });
        const b = await readBody(req);
        const name = String(b.name || '');
        if (!name) return sendJson(res, 400, { error: '缺少 name（模块名）' });
        if (typeof b.enabled !== 'boolean')
          return sendJson(res, 400, { error: 'enabled 要是 true / false' });
        const payload = runWithBinding(bindingQuery(q, dir, b), () => {
          const target = openDir(dir);
          if (!catalog().some((p) => p.name === name)) throw err(404, `没有这个功能模块：${name}`);
          const r = packs.toggle!(target, name, b.enabled as boolean, { revision: b.revision });
          bumpCatalogSeq();
          if (r.changed)
            push('changed', { dir: target, files: ['environment.json'], reason: 'packs' });
          return {
            dir: target,
            changed: r.changed,
            revision: r.revision,
            disabled: r.disabled,
            packs: catalog().map((p) => packInfo(p, target)),
          };
        });
        sendJson(res, 200, payload);
      } catch (e: unknown) {
        const code = errorCode(e);
        if (!res.headersSent)
          sendJson(res, errorStatus(e) || 500, {
            error: errorMessage(e),
            ...(code ? { code } : {}),
          });
        else res.end();
      }
    },
    '/vw-api/capabilities/grant': async (req, res) => {
      try {
        if (req.method !== 'POST') return sendJson(res, 405, { error: '只接受 POST' });
        if (!effectivePolicy)
          return sendJson(res, 501, { error: '当前宿主未配置能力包权限策略服务' });
        const q = Object.fromEntries(new URL(req.url || '/', 'http://x').searchParams);
        const b = await readBody(req);
        const rawDir = String(b.dir || q.dir || '');
        if (!rawDir) return sendJson(res, 400, { error: '缺少 dir（工作区绝对路径）' });
        const packName = typeof b.pack === 'string' ? b.pack.trim() : '';
        if (!packName || !catalog().some((p) => p.name === packName)) {
          return sendJson(res, 404, { error: `未知能力包：${packName}`, code: 'unknown_pack' });
        }
        const scope = b.scope;
        if (scope !== 'session' && scope !== 'project' && scope !== 'deny') {
          return sendJson(res, 400, {
            error: '无效的授权作用域（scope 只能是 session、project 或 deny）',
            code: 'invalid_scope',
          });
        }
        const sessionId =
          typeof b.sessionId === 'string' && b.sessionId.trim() ? b.sessionId.trim() : undefined;
        const requestId =
          typeof b.requestId === 'string' && b.requestId.trim() ? b.requestId.trim() : undefined;
        const result = runWithBinding(bindingQuery(q, rawDir, b), () => {
          const target = openDir(rawDir);
          const granted = effectivePolicy.grant({
            dir: target,
            pack: packName,
            scope,
            ...(sessionId ? { sessionId } : {}),
            ...(requestId ? { requestId } : {}),
          });
          bumpCatalogSeq();
          invalidateWorkspace(target);
          onCapabilitiesGrant?.(granted);
          push('capability-grant', {
            workspaceId: granted.workspaceId,
            dir: granted.dir,
            ...(granted.requestId ? { requestId: granted.requestId } : {}),
            pack: granted.pack,
            scope: granted.scope,
            ...(granted.sessionId ? { sessionId: granted.sessionId } : {}),
          });
          if (granted.policyFileChanged) {
            push('changed', {
              dir: granted.dir,
              workspaceId: granted.workspaceId,
              files: ['policy/packs.json'],
              reason: 'packs',
            });
          }
          return granted;
        });
        sendJson(res, 200, result);
      } catch (e: unknown) {
        const code = errorCode(e);
        if (!res.headersSent) {
          sendJson(res, errorStatus(e) || 500, {
            error: errorMessage(e),
            ...(code ? { code } : {}),
          });
        } else {
          res.end();
        }
      }
    },
    '/vw-api/capabilities': async (req, res) => {
      try {
        if (req.method !== 'GET') return sendJson(res, 405, { error: '只接受 GET' });
        const params = new URL(req.url || '/', 'http://x').searchParams;
        const q = Object.fromEntries(params);
        const dir = params.get('dir');
        if (!dir) return sendJson(res, 400, { error: '缺少项目目录' });
        const runBound = workspace.bindRequest
          ? workspace.bindRequest(q)
          : <T>(fn: () => T) => fn();
        await runBound(async () => {
          const target = openDir(dir);
          const resolved = resolveCapabilities(target);
          const operation = params.get('operation') || '';
          const model = params.get('model') || undefined;
          const mode = params.get('mode') || undefined;
          const includeSchemas = params.get('includeSchemas') === '1' || Boolean(operation);
          if (!includeSchemas) return sendJson(res, 200, resolved);
          const providerSchemas: Record<string, unknown> = {};
          for (const pkg of resolved.packages) {
            if (!pkg.enabled || pkg.health !== 'ready') continue;
            const rt = configs.runtime(pkg.name);
            if (!rt) continue;
            try {
              if (operation && rt.resolveSchema) {
                const s = await rt.resolveSchema({ dir: target, operation, model, mode });
                if (s) providerSchemas[pkg.name] = s;
              } else {
                providerSchemas[pkg.name] = await rt.capabilities(target);
              }
            } catch {
              /* ignore unconfigured provider schema lookup */
            }
          }
          sendJson(res, 200, { ...resolved, providerSchemas });
        });
      } catch (e: unknown) {
        const code = errorCode(e);
        sendJson(res, errorStatus(e) || 500, {
          error: errorMessage(e),
          ...(code ? { code } : {}),
        });
      }
    },
    '/vw-api/pack-client': (req, res) => {
      const name = new URL(req.url || '/', 'http://x').searchParams.get('pack') || '';
      const p = clientPacks().find((x) => x.name === name);
      if (!p?.client) return sendJson(res, 404, { error: `没有这个功能模块的浏览器模块：${name}` });
      let body: string;
      try {
        body = fs.readFileSync(p.client, 'utf8');
      } catch {
        return sendJson(res, 404, { error: `浏览器模块还没构建：${name}` });
      }
      res.statusCode = 200;
      res.setHeader('content-type', 'text/javascript; charset=utf-8');
      res.setHeader('cache-control', 'no-cache');
      res.setHeader('x-content-type-options', 'nosniff');
      res.end(
        `window.__vwPacks&&window.__vwPacks.define(${JSON.stringify(name)},function(require){var module={exports:{}};(function(module,exports,require){\n${body}\n})(module,module.exports,require);return module.exports;});\n`,
      );
    },
  };

  /** 各包声明的 skill adapter（按包名排序）；dir 给了就跳过这个项目关掉的包。 */
  const skillAdapters = (dir = '') => {
    const off = disabledIn(dir);
    return [...live.entries()]
      .filter(([name]) => !off.has(name))
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
      .flatMap(([, s]) => s.adapters);
  };

  /** 子 agent 提示词里的包提示（每包最多几行）；dir 给了就跳过这个项目关掉的包。 */
  const subagentLines = (dir = '') => {
    const off = disabledIn(dir);
    return [...live.entries()].filter(([name]) => !off.has(name)).flatMap(([, s]) => s.prompts);
  };

  /** 哪个包注册了这个工具（前置拦截判断包开关用）；不是包工具返回 null。 */
  function toolOwner(toolName: string) {
    const name = String(toolName || '');
    if (!name) return null;
    for (const s of live.values()) if (s.toolDefs.some((t) => t.name === name)) return s.pack;
    return null;
  }

  /** 主 agent 提示词里的包提示（按包名稳定排序、去重、最多 20 行）。 */
  const agentLines = () =>
    [...live.entries()]
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
      .flatMap(([, s]) => s.agentPrompts)
      .filter(Boolean)
      .filter((x, i, arr) => arr.indexOf(x) === i)
      .slice(0, 20);

  let typesCache: { at: number; list: NodeType[] | Map<string, NodeType> } = { at: 0, list: [] };
  const typesNow = () => {
    if (Date.now() - typesCache.at < 500) return typesCache.list;
    let list: NodeType[] | Map<string, NodeType> = [];
    try {
      list = typesOf() || [];
    } catch {
      list = [];
    }
    typesCache = { at: Date.now(), list };
    return list;
  };

  /**
   * 统一包目录：轻型包 + 重型包 + 启动失败，合并成一份稳定形状，给 guide 与 vw_status 用。
   * 以 sync() 最近一次看到的清单为准；sync 还没跑过时才回退到 packsOf()。
   */
  function catalog(): PackCatalogEntry[] {
    const base = lastPacks.length ? lastPacks : packsOf();
    const out = new Map<string, PackCatalogEntry>();
    const entry = (p: NodePack, s: PackSlot | undefined): PackCatalogEntry => ({
      name: p.name,
      label: p.label || p.name,
      description: p.description || '',
      summary: p.summary,
      riskTier: p.riskTier || 'elevated',
      origin: p.origin || '',
      apiVersion: p.apiVersion ?? null,
      version: p.version || '0.0.0',
      lifecycle: p.lifecycle || 'drain',
      instanceRevision: s?.instance || 0,
      compatible: p.compatible !== false,
      host: !!p.host,
      client: !!p.client,
      types: (Array.isArray(p.types) ? p.types : [])
        .map((t) => ({ id: t.id, label: t.label || t.id, match: t.match, editor: t.editor }))
        .filter((t) => t.id)
        .sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0)),
      tools: (s?.ready ? s.toolDefs : [])
        .slice()
        .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0)),
      assetTypes: assets.types({ mode: 'human' }, p.name).types.map((t) => t.type),
      config: configs.summary(p.name),
      usedBy: [],
      agentLines: s ? [...new Set(s.agentPrompts.filter(Boolean))] : [],
      started: p.compatible === false ? false : p.host ? !!s?.ready : true,
      error: failed.has(p.name)
        ? '功能模块启动失败，查看宿主日志'
        : p.compatible === false
          ? '功能模块契约不兼容或声明无效'
          : null,
      errors: p.errors?.length ? ['功能模块声明或类型校验失败，查看宿主日志'] : [],
    });
    for (const p of base) out.set(p.name, entry(p, live.get(p.name)));
    // sync 还没把某个已启动的包写进 lastPacks：用 slot 自带的 pack 兜底
    for (const [name, s] of live) if (!out.has(name)) out.set(name, entry(s.pack, s));
    return [...out.values()].sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  }

  /** catalog 按项目过滤：关掉的包不出现（指引 / 状态 / 派活都按这个算）。dir 缺省 = 全部。 */
  function catalogFor(dir = '', actor: CapabilityActor = { mode: 'creation', role: 'main' }) {
    return resolveCapabilities(dir, actor)
      .packages.filter((p) => p.enabled && p.health === 'ready')
      .map((p) => ({
        ...p,
        error: p.error ?? undefined,
        tools: p.tools.filter((t) => (actor.scope ? t.callable : t.eligible)),
      }));
  }

  /** 汇进「问题」：包自己报的 + 包启动失败。关掉的包不在这个项目里报问题。 */
  function issues(dir: string): PackIssueItem[] {
    const out: PackIssueItem[] = [];
    const off = disabledIn(dir);
    for (const [name, msg] of failed)
      out.push({
        id: `packhost:${name}:${hashText(msg).slice(0, 10)}`,
        kind: 'pack',
        title: `功能模块「${name}」没启动`,
        reason: msg,
        at: 0,
      });
    for (const [name, s] of live) {
      if (off.has(name)) continue;
      for (const fn of s.issues) {
        try {
          for (const x of fn(dir) || [])
            if (x && x.id && x.title) out.push({ kind: name, ...x, id: String(x.id) });
        } catch (e: unknown) {
          out.push({
            id: `packhost:${name}:issues`,
            kind: 'pack',
            title: `功能模块「${name}」问题列表出错`,
            reason: errorMessage(e),
            at: 0,
          });
        }
      }
    }
    return out;
  }

  function preopenSubTools(dir: string, actor: CapabilityActor, wantedTools: string[]): string[] {
    if (!dir || !actor?.scope || actor.role !== 'sub' || actor.mode !== 'creation') return [];
    const wanted = new Set((wantedTools || []).map(String).filter(Boolean));
    if (!wanted.size) return [];
    const cap = resolveCapabilitiesFast(dir, actor);
    const opened: string[] = [];
    for (const p of cap.packages) {
      if (!p.enabled || p.health !== 'ready') continue;
      for (const t of p.tools) {
        if (!wanted.has(t.name)) continue;
        if (!t.discoverable || !t.eligible || t.loading !== 'on-demand') continue;
        if (t.opened) {
          opened.push(t.name);
          continue;
        }
        try {
          disclosure.query(actor, { action: 'open', tool: t.name });
          opened.push(t.name);
        } catch {
          // Respect DISCLOSURE_LIMIT and byte budget without crashing agent creation
        }
      }
    }
    if (opened.length) bumpDisclosureSeq();
    return opened.sort();
  }

  function validateFile(dir: string, rel: string, text: string): string | null {
    if (!rel) return null;
    let t: NodeType;
    try {
      t = resolveType(typesNow(), String(rel));
    } catch {
      return null;
    }
    if (!t?.id || t.id === 'file') return null;
    const off = disabledIn(dir);
    for (const [packName, s] of [...live.entries()].sort(([a], [b]) =>
      a < b ? -1 : a > b ? 1 : 0,
    )) {
      if (!s.ready || off.has(packName)) continue;
      for (const v of s.validators) {
        if (!v.types.includes(t.id) && !v.types.includes(`${packName}.${t.id}`)) continue;
        const msg = v.validate(dir, rel, text);
        if (msg) return String(msg);
      }
    }
    return null;
  }

  function sourceHashes(dir: string, compositionPath: string): ExportCurrentHashes | null {
    if (!dir || !compositionPath) return null;
    const off = disabledIn(dir);
    for (const [packName, s] of [...live.entries()].sort(([a], [b]) =>
      a < b ? -1 : a > b ? 1 : 0,
    )) {
      if (!s.ready || off.has(packName)) continue;
      for (const fn of s.sourceHashers) {
        try {
          const hit = fn(dir, compositionPath);
          if (hit) return hit;
        } catch {
          /* ignore */
        }
      }
    }
    return null;
  }

  function notifySessionDisposed(info: { sessionId?: string; dir?: string }) {
    if (info?.sessionId && effectivePolicy) {
      effectivePolicy.clearSession(info.sessionId);
      bumpCatalogSeq();
    }
    for (const s of live.values()) {
      if (!s.ready) continue;
      for (const fn of [...s.sessionDisposedHooks]) {
        try {
          fn(info);
        } catch {
          /* 忽略 */
        }
      }
    }
  }

  function invalidateWorkspace(dir: string) {
    bumpCatalogSeq();
    const prefix = dirKey(dir) + '\u0000';
    for (const cache of [rawResolveCache, capCacheNoScope, capCacheByScope]) {
      for (const key of cache.keys()) if (key.startsWith(prefix)) cache.delete(key);
    }
  }

  return {
    invalidateWorkspace,
    sync,
    assets: { types: assets.types },
    dispose,
    handle,
    routes,
    subagentLines,
    agentLines,
    skillAdapters,
    catalog,
    catalogFor,
    resolveCapabilities: resolveCapabilitiesFast,
    capability,
    queryCapabilities,
    preopenSubTools,
    validateFile,
    sourceHashes,
    notifySessionDisposed,
    toolOwner,
    issues,
    live: () => [...live.keys()],
    failed: () => Object.fromEntries(failed),
  };
}
