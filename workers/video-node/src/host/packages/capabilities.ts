import path from 'node:path';
import { createHash } from 'node:crypto';
import { CONTRACT_VERSION, ContractError, toolContract } from '../shared/contracts.ts';
import type { HostToolExec } from '../adapter/types.ts';
import type { PackRiskTier } from './nodepacks.ts';

export type NormalizedToolContract = ReturnType<typeof toolContract>;

export interface PackToolInput {
  name: string;
  description?: string;
  parameters?: Record<string, unknown>;
  role?: string;
  group?: string;
  guide?: string | { main?: string; sub?: string; [key: string]: string | undefined };
  guideName?: string;
  discoveryGroup?: string;
  loading?: string;
  disclosure?: string;
  modes?: string[];
  supportsProviderOptions?: boolean;
  modelSchemaKey?: { operation: string; category?: string };
  contract?: unknown;
  output?: {
    schema?: Record<string, unknown>;
    render?: (args: Record<string, unknown>, value: unknown) => unknown;
    [key: string]: unknown;
  };
  when?: (exec: HostToolExec) => boolean;
  execute?: (args: Record<string, unknown>, exec: HostToolExec) => Promise<unknown> | unknown;
  [key: string]: unknown;
}

export interface NormalizedPackTool extends PackToolInput {
  contract: NormalizedToolContract;
  legacy: boolean;
  parameters: Record<string, unknown>;
  discoveryGroup: string;
  outputSchema: Record<string, unknown>;
  schemaHash: string;
}

export interface ResolvedPackTool extends NormalizedPackTool {
  discoverable: boolean;
  opened: boolean;
  callable: boolean;
  eligible?: boolean;
  reasons: string[];
}

export interface CapabilityCatalogPack {
  name: string;
  label?: string;
  description?: string;
  summary?: string;
  riskTier?: PackRiskTier;
  config?: unknown;
  installed?: boolean;
  compatible?: boolean;
  started?: boolean;
  errors?: string[];
  types?: Array<{
    id?: string;
    label?: string;
    match?: string | string[];
    editor?: string;
    [key: string]: unknown;
  }>;
  tools?: NormalizedPackTool[];
  agentLines?: string[];
  error?: string | null;
  [key: string]: unknown;
}

export interface ResolvedCapabilityPack {
  name: string;
  label?: string;
  description?: string;
  summary?: string;
  riskTier?: PackRiskTier;
  origin?: string;
  host?: boolean;
  client?: boolean;
  config?: unknown;
  configReady?: boolean;
  compatible?: boolean;
  started?: boolean;
  errors?: string[];
  types?: Array<{
    id?: string;
    label?: string;
    match?: string | string[];
    editor?: string;
    [key: string]: unknown;
  }>;
  agentLines?: string[];
  error?: string | null;
  installed: boolean;
  enabled: boolean;
  health: 'missing' | 'incompatible' | 'failed' | 'ready';
  nextAction?: string;
  reasons: string[];
  tools: ResolvedPackTool[];
  [key: string]: unknown;
}

export interface CapabilityResolution {
  contractVersion: string;
  projectId: string | null;
  catalogRevision: number;
  environmentRevision: number | null;
  readOnly: boolean;
  diagnostic: string | null;
  packages: ResolvedCapabilityPack[];
}

export interface CapabilityActor {
  dir?: string;
  mode: string;
  role?: string;
  kind?: 'main' | 'subagent' | 'external-mcp' | 'ui';
  sessionId?: string;
  scope?: object;
}

export interface CapabilityPacksPort {
  state?(dir: string): {
    value?: {
      revision?: number;
      projectId?: string | null;
      packages?: Array<{ name: string; apiVersion?: number }>;
    } | null;
    source?: 'default' | 'local';
    readOnly: boolean;
    diagnostic?: string | null;
  };
  isEnabled?(dir: string, name: string, opts?: { sessionId?: string }): boolean;
  policy?: {
    fingerprint?(dir: string, sessionId?: string): string;
  } | null;
}

const dirKey = (dir: string) => {
  const r = path.resolve(String(dir || ''));
  return process.platform === 'win32' ? r.toLowerCase() : r;
};
const canonical = (v: unknown): unknown =>
  Array.isArray(v)
    ? v.map(canonical)
    : v && typeof v === 'object'
      ? Object.fromEntries(
          Object.keys(v)
            .sort()
            .map((k) => [k, canonical((v as Record<string, unknown>)[k])]),
        )
      : v;
export const schemaHash = (v: unknown) =>
  createHash('sha256')
    .update(JSON.stringify(canonical(v)))
    .digest('hex');
export function normalizePackTool(def: PackToolInput, owner: string): NormalizedPackTool {
  const legacy = !def.contract;
  const contract = toolContract(
    def.contract || {
      id: `${owner}.${def.name}`,
      owner,
      schemaVersion: 1,
      modes: ['creation'],
      roles: def.role ? [def.role] : ['main', 'sub'],
      effect: 'workspace-write',
      resourceAccess: [],
    },
    owner,
  );
  if ((contract.modes as readonly string[]).includes('workshop'))
    throw new ContractError('UNSUPPORTED_CONTRACT', '当前做法库只查询包契约，尚不执行包 Host 工具');
  if (def.role && (contract.roles.length !== 1 || contract.roles[0] !== def.role))
    throw new ContractError('INVALID_CONTRACT', 'role 与 contract.roles 不一致');
  if (
    contract.resourceAccess.length ||
    ['resource-draft', 'resource-write'].includes(contract.effect)
  )
    throw new ContractError('UNSUPPORTED_CONTRACT', '资源执行权限将在资源服务阶段启用');
  const parameters = structuredClone(def.parameters || { type: 'object', properties: {} });
  const discoveryGroup = def.discoveryGroup ?? 'general';
  if (typeof discoveryGroup !== 'string' || !/^[a-z][a-z0-9_-]{0,39}$/.test(discoveryGroup))
    throw new ContractError('INVALID_CONTRACT', 'discoveryGroup 必须是简短的能力组 ID');
  const output = structuredClone(
    def.output?.schema || {
      type: 'object',
      properties: { ok: { type: 'boolean' }, text: { type: 'string' } },
      required: ['ok', 'text'],
    },
  );
  return {
    ...def,
    contract,
    legacy,
    parameters,
    discoveryGroup,
    output: def.output,
    outputSchema: output,
    schemaHash: schemaHash({ contract, parameters, output }),
  };
}
export function createCapabilityResolver({
  catalog,
  packs,
}: {
  catalog: () => CapabilityCatalogPack[];
  packs?: CapabilityPacksPort | null;
}) {
  const revisions = new Map<string, { hash: string; revision: number }>();
  return function resolve(
    dir: string,
    actor: CapabilityActor = { mode: 'creation', role: 'main' },
  ): CapabilityResolution {
    const env = (actor.mode !== 'workshop' && packs?.state?.(dir)) || {
      value: {
        revision: 0,
        projectId: null,
        packages: catalog().map((p) => ({ name: p.name, apiVersion: 1 })),
      },
      readOnly: !dir,
    };
    const selected = new Map((env.value?.packages || []).map((p) => [p.name, p]));
    const all = catalog();
    for (const name of selected.keys())
      if (!all.some((p) => p.name === name))
        all.push({ name, installed: false, types: [], tools: [], started: false });
    const packages: ResolvedCapabilityPack[] = all.map((p) => {
      const installed = p.installed !== false;
      const riskTier: PackRiskTier = p.riskTier === 'core' ? 'core' : 'elevated';
      const enabled =
        actor.mode === 'workshop'
          ? selected.has(p.name)
          : packs?.isEnabled
            ? packs.isEnabled(dir, p.name, { sessionId: actor.sessionId })
            : selected.has(p.name);
      const health: ResolvedCapabilityPack['health'] = !installed
        ? 'missing'
        : p.compatible === false
          ? 'incompatible'
          : !p.started || p.errors?.length
            ? 'failed'
            : 'ready';
      const cfg =
        p.config && typeof p.config === 'object' && 'configured' in p.config
          ? (p.config as { configured?: unknown })
          : null;
      const configReady = cfg ? Boolean(cfg.configured) : true;
      const nextAction =
        health !== 'ready'
          ? '包状态异常，请检查宿主日志或包配置'
          : !enabled
            ? '需先经用户授权，可用 vw_capabilities request_enable 申请启用'
            : !configReady
              ? '尚未配置服务商凭据，请前往项目设置配置服务商与 API key'
              : 'tools';
      const available = enabled && health === 'ready';
      const reasons = [
        ...(!enabled ? ['项目未启用'] : []),
        ...(health !== 'ready' ? [`包状态：${health}`] : []),
        ...(!configReady ? ['尚未配置服务商凭据'] : []),
        ...(env.diagnostic ? [env.diagnostic] : []),
      ];
      return {
        ...p,
        riskTier,
        installed,
        enabled,
        health,
        configReady,
        nextAction,
        reasons,
        tools: (p.tools || []).map((t) => {
          const allowed =
            !!actor.role &&
            (t.contract.roles as readonly string[]).includes(actor.role) &&
            (t.contract.modes as readonly string[]).includes(actor.mode);
          const callable = available && allowed && (!env.readOnly || t.contract.effect === 'read');
          return {
            ...t,
            discoverable: available && (allowed || actor.mode === 'workshop'),
            opened: true,
            callable,
            reasons: [
              ...reasons,
              ...(!allowed ? ['当前模式或角色不可调用'] : []),
              ...(env.readOnly && t.contract.effect !== 'read' ? ['配置异常，写操作暂停'] : []),
            ],
          };
        }),
      };
    });
    const fingerprint = schemaHash({
      env,
      packages: all,
      resolved: packages.map((p) => ({
        name: p.name,
        enabled: p.enabled,
        riskTier: p.riskTier,
        configReady: p.configReady,
        health: p.health,
      })),
    });
    const revisionKey =
      actor.mode === 'workshop'
        ? '@workshop'
        : `${dir ? dirKey(dir) : ''}\u0000${actor.sessionId || ''}`;
    const prev = revisions.get(revisionKey);
    const rev = !prev ? 1 : prev.hash === fingerprint ? prev.revision : prev.revision + 1;
    revisions.set(revisionKey, { hash: fingerprint, revision: rev });
    return {
      contractVersion: CONTRACT_VERSION,
      projectId: env.value?.projectId || null,
      catalogRevision: rev,
      environmentRevision: env.value?.revision ?? null,
      readOnly: env.readOnly,
      diagnostic: env.diagnostic || null,
      packages,
    };
  };
}
