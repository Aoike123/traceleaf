import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { errorCode, errorMessage } from '../adapter/errors.ts';
import { resolveDataDir } from '../project/storage/data-dir.ts';
import { acquireFileLock, atomicWrite } from '../project/storage/store.ts';
import {
  lookupWorkspaceEntry,
  resolveWorkspaceEntry,
} from '../project/storage/workspace-storage.ts';
import type { PackRiskTier } from './nodepacks.ts';

export type PackGrantScope = 'session' | 'project' | 'deny';

export interface PackPolicyFile {
  version: 1;
  globalDefaults: Record<string, boolean>;
  projectGrants: Record<string, Record<string, boolean>>;
}

export interface PendingCapabilityRequest {
  requestId: string;
  workspaceId: string;
  dir: string;
  sessionId?: string;
  pack: string;
  label: string;
  summary: string;
  riskTier: PackRiskTier;
  reason: string;
  scopeHint: 'session' | 'project';
  createdAt: number;
}

export interface GrantCapabilityInput {
  dir: string;
  pack: string;
  scope: PackGrantScope;
  sessionId?: string;
  requestId?: string;
}

export interface GrantCapabilityResult {
  ok: true;
  workspaceId: string;
  dir: string;
  pack: string;
  scope: PackGrantScope;
  enabled: boolean;
  sessionId?: string;
  requestId?: string;
  policyFileChanged: boolean;
}

const MAX_POLICY_BYTES = 1024 * 1024;

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function emptyPolicy(): PackPolicyFile {
  return { version: 1, globalDefaults: {}, projectGrants: {} };
}

function sanitizeBoolMap(raw: unknown): Record<string, boolean> {
  if (!isPlainRecord(raw)) return {};
  const out: Record<string, boolean> = {};
  for (const [key, val] of Object.entries(raw)) {
    if (typeof val === 'boolean' && key) out[key] = val;
  }
  return out;
}

function sanitizePolicy(raw: unknown): PackPolicyFile {
  if (!isPlainRecord(raw) || raw.version !== 1) {
    throw new Error('pack policy must be a version 1 object');
  }
  const globalDefaults = sanitizeBoolMap(raw.globalDefaults);
  const projectGrants: Record<string, Record<string, boolean>> = {};
  if (isPlainRecord(raw.projectGrants)) {
    for (const [workspaceId, grants] of Object.entries(raw.projectGrants)) {
      if (!workspaceId) continue;
      projectGrants[workspaceId] = sanitizeBoolMap(grants);
    }
  }
  return { version: 1, globalDefaults, projectGrants };
}

export function packPolicyFilePath(dataDir?: string): string {
  return path.join(resolveDataDir(dataDir), 'policy', 'packs.json');
}

export function createPackPolicy({
  dataDir,
  log = () => {},
}: {
  dataDir?: string;
  log?: (message: string) => void;
} = {}) {
  const root = resolveDataDir(dataDir);
  const filePath = packPolicyFilePath(root);
  const lockPath = path.join(path.dirname(filePath), '.packs.json.lock');
  const sessionGrants = new Map<string, Map<string, boolean>>();
  const pendingRequests = new Map<string, PendingCapabilityRequest>();
  let policyRevision = 0;

  const sessionKey = (workspaceId: string, sessionId?: string) =>
    `${workspaceId}\u0000${sessionId && sessionId.trim() ? sessionId.trim() : '__default__'}`;

  function readPolicy(): { policy: PackPolicyFile; malformed: boolean } {
    let st: fs.Stats;
    try {
      st = fs.lstatSync(filePath);
    } catch (e: unknown) {
      if (errorCode(e) === 'ENOENT') return { policy: emptyPolicy(), malformed: false };
      log(`无法读取包权限策略：${errorMessage(e)}`);
      return { policy: emptyPolicy(), malformed: true };
    }
    if (!st.isFile() || st.isSymbolicLink() || st.size > MAX_POLICY_BYTES) {
      log(`包权限策略文件不安全：${filePath}`);
      return { policy: emptyPolicy(), malformed: true };
    }
    try {
      const parsed = JSON.parse(fs.readFileSync(filePath, 'utf8').replace(/^\uFEFF/, ''));
      return { policy: sanitizePolicy(parsed), malformed: false };
    } catch (e: unknown) {
      log(`包权限策略格式损坏（已按默认收紧策略处理）：${errorMessage(e)}`);
      return { policy: emptyPolicy(), malformed: true };
    }
  }

  function lookupWorkspaceId(dir: string): string | null {
    if (!dir) return null;
    try {
      return lookupWorkspaceEntry(dir, root)?.workspaceId ?? null;
    } catch (e: unknown) {
      if (errorCode(e) === 'workspace_root_overlap') return null;
      throw e;
    }
  }

  function ensureWorkspaceId(dir: string): { workspaceId: string; dir: string } {
    const entry = resolveWorkspaceEntry(dir, root);
    return { workspaceId: entry.workspaceId, dir: entry.dir };
  }

  function resolvePolicyOverride(
    dir: string,
    packName: string,
    opts?: { sessionId?: string },
  ): boolean | undefined {
    const workspaceId = lookupWorkspaceId(dir);
    if (workspaceId) {
      const sessMap = sessionGrants.get(sessionKey(workspaceId, opts?.sessionId));
      if (sessMap?.has(packName)) return sessMap.get(packName);
      // Fallback to default session bucket only when no explicit sessionId was passed
      if (opts?.sessionId) {
        // Explicit sessionId does NOT inherit another session's grant; check project/global below
      }
    }
    const { policy } = readPolicy();
    if (workspaceId) {
      const projMap = policy.projectGrants[workspaceId];
      if (projMap && Object.hasOwn(projMap, packName)) {
        return projMap[packName];
      }
    }
    if (Object.hasOwn(policy.globalDefaults, packName)) {
      return policy.globalDefaults[packName];
    }
    return undefined;
  }

  function isEnabled(
    dir: string,
    packName: string,
    opts?: {
      riskTier?: PackRiskTier;
      sessionId?: string;
      localEnvOverride?: boolean;
    },
  ): boolean {
    const override = resolvePolicyOverride(dir, packName, { sessionId: opts?.sessionId });
    if (override !== undefined) return override;
    if (opts?.localEnvOverride !== undefined) return opts.localEnvOverride;
    return opts?.riskTier === 'core';
  }

  function requestEnable(input: {
    dir: string;
    pack: string;
    label: string;
    summary: string;
    riskTier: PackRiskTier;
    reason: string;
    scopeHint?: 'session' | 'project';
    sessionId?: string;
  }): PendingCapabilityRequest {
    const bound = ensureWorkspaceId(input.dir);
    const requestId = `capreq_${randomUUID().replace(/-/g, '').slice(0, 12)}`;
    const req: PendingCapabilityRequest = {
      requestId,
      workspaceId: bound.workspaceId,
      dir: bound.dir,
      ...(input.sessionId ? { sessionId: input.sessionId } : {}),
      pack: input.pack,
      label: input.label,
      summary: input.summary,
      riskTier: input.riskTier,
      reason: input.reason,
      scopeHint: input.scopeHint === 'session' ? 'session' : 'project',
      createdAt: Date.now(),
    };
    if (pendingRequests.size >= 256) {
      const oldest = pendingRequests.keys().next().value;
      if (oldest !== undefined) pendingRequests.delete(oldest);
    }
    pendingRequests.set(requestId, req);
    return req;
  }

  function updateProjectGrant(
    workspaceId: string,
    name: string,
    select: (policy: PackPolicyFile) => boolean | undefined,
    beforeWrite?: (changed: boolean) => void,
  ): boolean {
    fs.mkdirSync(path.dirname(filePath), { recursive: true });
    const release = acquireFileLock(lockPath, () => new Error('包权限策略正在更新，请稍后重试'));
    try {
      const { policy, malformed } = readPolicy();
      if (malformed) {
        throw Object.assign(new Error('权限策略文件损坏或不可读，请先修复文件再授权'), {
          status: 409,
          code: 'invalid_pack_policy',
        });
      }
      const value = select(policy);
      const grants = policy.projectGrants[workspaceId] ?? {};
      if (grants[name] === value) {
        beforeWrite?.(false);
        return false;
      }
      if (value === undefined) delete grants[name];
      else grants[name] = value;
      if (Object.keys(grants).length) policy.projectGrants[workspaceId] = grants;
      else delete policy.projectGrants[workspaceId];
      const serialized = `${JSON.stringify(policy, null, 2)}\n`;
      if (Buffer.byteLength(serialized) > MAX_POLICY_BYTES) {
        throw Object.assign(new Error('包权限策略超过文件大小限制'), { status: 413 });
      }
      beforeWrite?.(true);
      atomicWrite(filePath, serialized, release.assertOwned);
      return true;
    } finally {
      release();
    }
  }

  function applyProjectSelection(
    dir: string,
    name: string,
    enabled: boolean,
    beforeWrite?: (changed: boolean) => void,
  ) {
    const { workspaceId } = ensureWorkspaceId(dir);
    // Let environment.json own the selection unless a global policy would override it.
    const revokedSessions = [...sessionGrants].filter(
      ([key, grants]) => !enabled && key.startsWith(workspaceId + '\u0000') && grants.has(name),
    );
    const changed = updateProjectGrant(
      workspaceId,
      name,
      (policy) => {
        const current = policy.projectGrants[workspaceId]?.[name];
        if (enabled && current === true) return true;
        return policy.globalDefaults[name] === !enabled ? enabled : undefined;
      },
      (changed) => beforeWrite?.(changed || revokedSessions.length > 0),
    );
    for (const [key, grants] of revokedSessions) {
      grants.delete(name);
      if (!grants.size) sessionGrants.delete(key);
    }
    if (changed || revokedSessions.length) policyRevision++;
  }

  function revokeProjectOverride(
    dir: string,
    name: string,
    beforeWrite?: (changed: boolean) => void,
  ) {
    applyProjectSelection(dir, name, false, beforeWrite);
  }

  function grant(input: GrantCapabilityInput): GrantCapabilityResult {
    const pending = input.requestId ? pendingRequests.get(input.requestId) : undefined;
    if (input.requestId && !pending) {
      throw Object.assign(new Error('授权请求已失效，请重新申请'), {
        status: 409,
        code: 'capability_request_expired',
      });
    }
    if (
      pending &&
      (pending.workspaceId !== lookupWorkspaceId(input.dir) ||
        pending.pack !== input.pack ||
        (pending.sessionId !== undefined &&
          input.sessionId !== undefined &&
          pending.sessionId !== input.sessionId))
    ) {
      throw Object.assign(new Error('授权对象与原请求不符'), {
        status: 409,
        code: 'capability_request_mismatch',
      });
    }
    const bound = ensureWorkspaceId(input.dir);
    const effectiveSessionId = input.sessionId || pending?.sessionId;
    let policyFileChanged = false;

    if (input.scope === 'project') {
      policyFileChanged = updateProjectGrant(bound.workspaceId, input.pack, () => true);
      // Clear any prior session denial for this pack so project approval takes effect cleanly
      const sessMap = sessionGrants.get(sessionKey(bound.workspaceId, effectiveSessionId));
      if (sessMap?.get(input.pack) === false) sessMap.delete(input.pack);
      const defaultSessMap = sessionGrants.get(sessionKey(bound.workspaceId, undefined));
      if (defaultSessMap?.get(input.pack) === false) defaultSessMap.delete(input.pack);
    } else if (input.scope === 'session') {
      const key = sessionKey(bound.workspaceId, effectiveSessionId);
      let sessMap = sessionGrants.get(key);
      if (!sessMap) {
        sessMap = new Map();
        sessionGrants.set(key, sessMap);
      }
      sessMap.set(input.pack, true);
    } else {
      const key = sessionKey(bound.workspaceId, effectiveSessionId);
      let sessMap = sessionGrants.get(key);
      if (!sessMap) {
        sessMap = new Map();
        sessionGrants.set(key, sessMap);
      }
      sessMap.set(input.pack, false);
    }

    if (input.requestId) pendingRequests.delete(input.requestId);
    policyRevision++;

    return {
      ok: true,
      workspaceId: bound.workspaceId,
      dir: bound.dir,
      pack: input.pack,
      scope: input.scope,
      enabled: input.scope !== 'deny',
      ...(effectiveSessionId ? { sessionId: effectiveSessionId } : {}),
      ...(input.requestId ? { requestId: input.requestId } : {}),
      policyFileChanged,
    };
  }

  function fingerprint(dir: string, sessionId?: string): string {
    const st = fs.lstatSync(filePath, { throwIfNoEntry: false });
    const fileTag = st ? `${st.mtimeMs}:${st.size}` : '0:0';
    const workspaceId = lookupWorkspaceId(dir) || '';
    const sessMap = workspaceId ? sessionGrants.get(sessionKey(workspaceId, sessionId)) : undefined;
    const sessTag = sessMap
      ? [...sessMap.entries()]
          .sort(([a], [b]) => a.localeCompare(b))
          .map(([k, v]) => `${k}=${v ? 1 : 0}`)
          .join(',')
      : '';
    return `${policyRevision}|${fileTag}|${workspaceId}|${sessionId || ''}|${sessTag}`;
  }

  function clearSession(sessionId: string): void {
    const suffix = `\u0000${sessionId}`;
    for (const key of sessionGrants.keys()) {
      if (key.endsWith(suffix)) sessionGrants.delete(key);
    }
    for (const [id, request] of pendingRequests) {
      if (request.sessionId === sessionId) pendingRequests.delete(id);
    }
    policyRevision++;
  }

  return {
    filePath,
    readPolicy: () => readPolicy().policy,
    resolvePolicyOverride,
    revokeProjectOverride,
    applyProjectSelection,
    isEnabled,
    requestEnable,
    grant,
    getPending: (requestId: string) => pendingRequests.get(requestId),
    listPending: (dir?: string) => {
      const wid = dir ? lookupWorkspaceId(dir) : null;
      return [...pendingRequests.values()].filter((r) => !dir || r.workspaceId === wid);
    },
    fingerprint,
    clearSession,
  };
}

export type PackPolicy = ReturnType<typeof createPackPolicy>;
