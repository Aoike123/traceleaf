// 项目包选择只读写 environment.json；损坏时保留最后一次验证成功的快照。
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { acquireFileLock, atomicWrite } from '../project/storage/store.ts';
import {
  lookupWorkspaceStateDir,
  resolveWorkspaceStateDir,
} from '../project/storage/workspace-storage.ts';
import { ContractError, assertRevision, record, revision } from '../shared/contracts.ts';
import { errorCode, errorMessage } from '../adapter/errors.ts';
import type { PackPolicy } from './pack-policy.ts';
export const PACKS_FILE = 'environment.json';
export const PACKS_VERSION = 1;
/** A path lookup never registers an unopened project. */
export function packsFileOf(dir: string, dataDir?: string): string {
  const root = lookupWorkspaceStateDir(dir, dataDir);
  return root ? path.join(root, PACKS_FILE) : '';
}
const validName = (s: unknown): s is string =>
  typeof s === 'string' && /^[a-z0-9][a-z0-9-]{0,39}$/.test(s);
const MAX_CONFIG_BYTES = 1024 * 1024;
function fail(message: string): never {
  throw new ContractError('INVALID_CONTRACT', message);
}

export interface EnvironmentPackageEntry {
  name: string;
  apiVersion: 1;
}

export interface EnvironmentConfig {
  version: 1;
  revision: number;
  projectId: string;
  packages: EnvironmentPackageEntry[];
}

export interface EnvironmentState {
  value: EnvironmentConfig | null;
  source: 'default' | 'local';
  readOnly: boolean;
  diagnostic: string | null;
}

export function validateEnvironment(v: unknown): EnvironmentConfig {
  const obj = record(v, ['version', 'revision', 'projectId', 'packages']);
  if (
    obj.version !== 1 ||
    typeof obj.projectId !== 'string' ||
    !/^[a-zA-Z0-9-]{1,128}$/.test(obj.projectId)
  )
    fail('做法版本或项目身份无效');
  const projectId = obj.projectId;
  const rev = revision(obj.revision, 'revision');
  if (!Array.isArray(obj.packages)) fail('packages 必须是显式选择列表');
  const seen = new Set<string>();
  const packages: EnvironmentPackageEntry[] = [];
  for (const p of obj.packages) {
    const entry = record(p, ['name', 'apiVersion']);
    const pkgName = entry.name;
    if (!validName(pkgName) || seen.has(pkgName) || entry.apiVersion !== 1)
      fail('包选择重复或契约要求不受支持');
    seen.add(pkgName);
    packages.push({ name: pkgName, apiVersion: 1 });
  }
  return { version: 1, revision: rev, projectId, packages };
}
export const DEFAULT_BASIC_PACKS = Object.freeze(['media', 'composition']);

interface CreatePacksOptions {
  dataDir?: string;
  packsOf?: () => Array<{ name: string; riskTier?: 'core' | 'elevated'; [key: string]: unknown }>;
  defaultPackages?: readonly string[];
  policy?: PackPolicy | null;
  log?: (message: string) => void;
}

export function createPacks({
  dataDir,
  packsOf = () => [],
  defaultPackages = DEFAULT_BASIC_PACKS,
  policy = null,
  log = () => {},
}: CreatePacksOptions = {}) {
  const snapshots = new Map<string, EnvironmentConfig>();
  const snapKey = (filePath: string) => {
    const resolved = path.resolve(String(filePath || ''));
    return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
  };
  let available: (name: string) => boolean = () => true;
  const clone = <T>(value: T): T =>
    value === null || value === undefined ? (null as T) : structuredClone(value);
  const projectIdOf = (dir: string) => createHash('sha256').update(dir.toLowerCase()).digest('hex');
  const exists = (target: string) => {
    try {
      fs.lstatSync(target);
      return true;
    } catch (e: unknown) {
      if (errorCode(e) === 'ENOENT') return false;
      throw e;
    }
  };
  function readJsonFile(target: string): unknown {
    let st;
    try {
      st = fs.lstatSync(target);
    } catch (e: unknown) {
      if (errorCode(e) === 'ENOENT') return undefined;
      throw e;
    }
    if (!st.isFile() || st.isSymbolicLink() || st.nlink !== 1 || st.size > MAX_CONFIG_BYTES)
      fail('项目配置文件不是安全的普通文件');
    return JSON.parse(fs.readFileSync(target, 'utf8').replace(/^\uFEFF/, ''));
  }

  function installedNames(): string[] {
    return [...new Set(packsOf().map((p) => p.name))];
  }
  function defaultNames(): string[] {
    const installed = new Set(installedNames());
    return [...new Set(defaultPackages.filter((name) => installed.has(name)))].sort((a, b) =>
      a.localeCompare(b),
    );
  }
  function selectedValue(dir: string, names: string[]): EnvironmentConfig {
    const value = {
      version: 1,
      revision: 0,
      projectId: projectIdOf(dir),
      packages: [...new Set(names)].map((name) => ({ name, apiVersion: 1 })),
    };
    return validateEnvironment(value);
  }
  function failedState(project: string, file: string | null, error: unknown): EnvironmentState {
    log('项目做法不可写：' + errorMessage(error));
    const sk = snapKey(project);
    let localSeen = snapshots.has(sk);
    try {
      localSeen ||= !!file && exists(file);
    } catch {
      /* 权限错误也按已失配的本地来源报告 */ localSeen = true;
    }
    const source = localSeen ? 'local' : 'default';
    const diagnostic =
      source === 'local'
        ? '本地 environment.json 损坏、被删除或无法安全读取，请恢复文件'
        : '项目做法无法安全读取';
    const snap = snapshots.get(sk);
    return { value: snap ? clone(snap) : null, source, readOnly: true, diagnostic };
  }
  function state(dir: string): EnvironmentState {
    if (!dir) return { value: null, source: 'default', readOnly: true, diagnostic: '缺少项目目录' };
    const project = path.resolve(dir),
      sk = snapKey(project);
    let file: string | null = null;
    try {
      const root = lookupWorkspaceStateDir(project, dataDir);
      file = root && path.join(root, PACKS_FILE);
      const local = file ? readJsonFile(file) : undefined;
      if (local === undefined) {
        if (snapshots.has(sk)) fail('做法配置被删除，请恢复文件');
        return {
          value: selectedValue(project, defaultNames()),
          source: 'default',
          readOnly: false,
          diagnostic: null,
        };
      }
      const value = validateEnvironment(local);
      snapshots.set(sk, clone(value));
      return { value, source: 'local', readOnly: false, diagnostic: null };
    } catch (e: unknown) {
      return failedState(project, file, e);
    }
  }
  function disabled(dir: string, opts?: { sessionId?: string }): Set<string> {
    return new Set(
      packsOf()
        .map((p) => p.name)
        .filter((n) => !isEnabled(dir, n, opts) || !available(n)),
    );
  }
  function isEnabled(dir: string, name: string, opts?: { sessionId?: string }) {
    if (policy) {
      const override = policy.resolvePolicyOverride(dir, name, opts);
      if (override !== undefined) return override;
      const s = state(dir);
      if (s.source === 'local') {
        return (s.value?.packages || []).some((p) => p.name === name);
      }
      const pack = packsOf().find((p) => p.name === name);
      return pack?.riskTier === 'core';
    }
    return (state(dir).value?.packages || []).some((p) => p.name === name);
  }
  function toggle(
    dir: string,
    name: string,
    enabled: boolean,
    { revision: expected }: { revision?: unknown } = {},
  ) {
    if (!validName(name) || typeof enabled !== 'boolean') fail('包名或开关无效');
    if (!packsOf().some((p) => p.name === name)) fail('包尚未安装');
    revision(expected, 'baseRevision');
    const project = path.resolve(dir);
    const initial = state(project);
    if (initial.readOnly || !initial.value)
      throw new ContractError('ACCESS_DENIED', initial.diagnostic || '项目做法不可写');
    assertRevision(initial.value.revision, expected);
    const unchanged = initial.value.packages.some((p) => p.name === name) === enabled;
    if (unchanged && !policy)
      return {
        changed: false,
        disabled: [...disabled(project)],
        revision: initial.value.revision,
        source: initial.source,
      };
    // 只有参数、启动前 CAS 和只读状态都通过后才创建项目目录或锁。
    const file = path.join(resolveWorkspaceStateDir(project, dataDir), PACKS_FILE),
      lock = file + '.lock';
    const release = acquireFileLock(
      lock,
      () => new ContractError('REVISION_CONFLICT', '做法正在更新，请刷新后重试'),
    );
    try {
      const s = state(project);
      if (s.readOnly || !s.value)
        throw new ContractError('ACCESS_DENIED', s.diagnostic || '项目做法不可写');
      assertRevision(s.value.revision, expected);
      const before = s.value.packages.some((p) => p.name === name);
      let nextRev = s.value.revision;
      const writeSelection = (policyChanged: boolean) => {
        const tierDefault = packsOf().find((p) => p.name === name)?.riskTier === 'core';
        const needsLocal = s.source === 'default' && tierDefault !== enabled;
        if (before === enabled && !needsLocal && !policyChanged) return;
        const value = clone(s.value!);
        value.packages = value.packages.filter((p) => p.name !== name);
        if (enabled) value.packages.push({ name, apiVersion: 1 });
        value.packages.sort((a, b) => a.name.localeCompare(b.name));
        value.revision++;
        validateEnvironment(value);
        atomicWrite(file, JSON.stringify(value, null, 2) + '\n', release.assertOwned);
        nextRev = value.revision;
      };
      try {
        if (!policy) writeSelection(false);
        else if (enabled) policy.applyProjectSelection(project, name, true, writeSelection);
        else policy.revokeProjectOverride(project, name, writeSelection);
      } catch (error) {
        if (nextRev !== s.value.revision) {
          release.assertOwned();
          if (s.source === 'local') atomicWrite(file, JSON.stringify(s.value, null, 2) + '\n');
          else fs.unlinkSync(file);
        }
        throw error;
      }
      return {
        changed: nextRev !== s.value.revision,
        disabled: [...disabled(project)],
        revision: state(project).value?.revision ?? nextRev,
        source: nextRev !== s.value.revision ? ('local' as const) : s.source,
      };
    } finally {
      release();
    }
  }
  /** 套用环境：把项目的包选择整体换成 names（没安装的不写入，原样返回给调用方提示）。与 toggle 同一把锁。 */
  function replace(
    dir: string,
    names: string[],
    { beforeWrite }: { beforeWrite?: () => () => void } = {},
  ) {
    if (!Array.isArray(names) || names.some((n) => !validName(n))) fail('可用功能列表无效');
    const installed = new Set(installedNames());
    const want = [...new Set(names.filter((n) => installed.has(n)))].sort((a, b) =>
      a.localeCompare(b),
    );
    const missing = names.filter((n) => !installed.has(n));
    const project = path.resolve(dir),
      file = path.join(resolveWorkspaceStateDir(project, dataDir), PACKS_FILE),
      lock = file + '.lock';

    const release = acquireFileLock(
      lock,
      () => new ContractError('REVISION_CONFLICT', '做法正在更新，请稍后重试'),
    );
    let rollback: (() => void) | undefined;
    try {
      const s = state(project);
      if (s.readOnly || !s.value)
        throw new ContractError('ACCESS_DENIED', s.diagnostic || '项目做法不可写');
      const before = s.value.packages.map((p) => p.name).sort((a, b) => a.localeCompare(b));
      const changed = s.source !== 'local' || before.join('\n') !== want.join('\n');
      const value = clone(s.value);
      if (changed) {
        value.packages = want.map((name) => ({ name, apiVersion: 1 }));
        value.revision++;
        validateEnvironment(value);
      }
      // Skill 与能力包共用写锁；只有所有配置校验通过，才允许准备配套文件。
      rollback = beforeWrite?.();
      if (changed) atomicWrite(file, JSON.stringify(value, null, 2) + '\n');
      snapshots.set(snapKey(project), clone(value));
      return { changed, revision: value.revision, packages: want, missing };
    } catch (error: unknown) {
      if (rollback) {
        try {
          rollback();
        } catch (restoreError: unknown) {
          throw new AggregateError([error, restoreError], '做法写入及回滚失败，请检查备份');
        }
      }
      throw error;
    } finally {
      release();
    }
  }
  return {
    policy,
    replace,
    state,
    disabled,
    invalidate: (dir: string) => snapshots.delete(snapKey(dir)),
    setAvailability: (fn: (name: string) => boolean) => {
      available = fn;
    },
    isEnabled,
    isDisabled: (dir: string, name: string, opts?: { sessionId?: string }) =>
      !isEnabled(dir, name, opts) || !available(name),
    enabledNames: <T extends string | { name: string }>(
      dir: string,
      names: Iterable<T>,
      opts?: { sessionId?: string },
    ): T[] => [...names].filter((x) => isEnabled(dir, typeof x === 'string' ? x : x.name, opts)),
    toggle,
    lookupStateDir: (dir: string) => lookupWorkspaceStateDir(dir, dataDir),
    fileOf: (dir: string) => packsFileOf(dir, dataDir),
  };
}
