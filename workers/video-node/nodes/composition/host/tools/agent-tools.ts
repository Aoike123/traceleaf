import { createCompositionTransactions } from '../storage/transactions.ts';
import crypto from 'node:crypto';
import { workspaceStorage } from '../storage/workspace.ts';
import { createCompositionDocuments } from '../storage/documents.ts';
import { checkedPath, compositionError, contentHash, readBytes } from '../storage/files.ts';
import type { CompositionAccess } from '../storage/files.ts';
import {
  collectExplicitCodeOwners,
  makeCompositionTier,
  readProvenance,
} from '../compile/provenance.ts';
import type { CompExecContext } from '../types.ts';
import {
  createAuthHelpers,
  resolveEntryForRead as resolveEntryForReadWithCore,
} from './agent-tools/auth.ts';
import { collectCodeClosure, collectCodeHashes } from './agent-tools/code-graph.ts';
import { createPatchTool } from './agent-tools/patch-tool.ts';
import { createReadTools } from './agent-tools/read-tools.ts';
import { createSourceTool } from './agent-tools/source-tool.ts';
import {
  assetKey,
  dirKey,
  explicitCodeKeysOf,
  normalizePosix,
  OBS_TTL,
  sameDir,
  stableJson,
  type AcceptedBaseline,
  type CleanAcceptedSnapshot,
  type CompositionToolsContext,
  type CompositionToolsDeps,
  type Observation,
  type PersistedAgentOp,
  type ResolvedCompositionToolsDeps,
} from './agent-tools/types.ts';
import { createUndoTool } from './agent-tools/undo-tool.ts';

export type { CompositionToolsDeps };

export interface ObservationLease {
  commit(): void;
  release(): void;
}

export interface WriteObservationLease extends ObservationLease {
  instanceHashes: Record<string, string>;
  checkDrift(): void;
}

export interface EditingContext extends CompositionToolsContext {
  takeObs(...args: Parameters<CompositionToolsContext['takeObs']>): Observation & ObservationLease;
  verifyWritableBaseline(
    ...args: Parameters<CompositionToolsContext['verifyWritableBaseline']>
  ): ReturnType<CompositionToolsContext['verifyWritableBaseline']> & {
    lease: WriteObservationLease;
  };
}

class AcceptedBaselines extends Map<string, AcceptedBaseline> {
  override get(key: string) {
    const entry = super.get(key);
    if (entry) this.set(key, entry);
    return entry;
  }

  override set(key: string, entry: AcceptedBaseline) {
    this.delete(key);
    super.set(key, entry);
    if (this.size > 32) this.delete(this.keys().next().value!);
    return this;
  }
}

export function createCompositionTools({
  core,
  scopeOf = (_exec?: CompExecContext) => null,
  writeScopeOf = scopeOf,
  isSubagent,
  recordOf,
  acquireLease,
  guardNodes = (_dir: string, _ids: string[], _exec: CompExecContext) => [],
  guardAssets = (_dir: string, _rels: string[], _exec: CompExecContext) => {},
  denyScope = (_exec: CompExecContext, _target: string, _write?: boolean) => {},
  now = () => Date.now(),
}: CompositionToolsDeps) {
  const resolvedDeps: ResolvedCompositionToolsDeps = {
    core,
    scopeOf,
    writeScopeOf,
    isSubagent,
    recordOf,
    acquireLease,
    guardNodes,
    guardAssets,
    denyScope,
    now,
  };
  const auth = createAuthHelpers(resolvedDeps);
  const observations = new Map<string, Observation>();
  const inFlight = new Set<string>();
  const accepted = new AcceptedBaselines();

  function issueObs(
    dir: string,
    entry: string,
    docHash: string,
    codeHashes: Record<string, string | null>,
    exec: CompExecContext,
    instanceHashes: Record<string, string> = { [entry]: docHash },
  ): string {
    const t = now();
    for (const [k, o] of observations) if (t - o.at > OBS_TTL) observations.delete(k);
    const id = `cobs_${crypto.randomBytes(6).toString('hex')}`;
    observations.set(id, {
      dir,
      entry,
      docHash,
      codeHashes,
      instanceHashes,
      at: t,
      agent: auth.agentKey(exec),
    });
    return id;
  }

  function borrowObs(
    observationId: unknown,
    dir: string,
    entry: string,
    exec: CompExecContext,
  ): Observation & ObservationLease {
    const key = String(observationId || '').trim();
    const o = observations.get(key);
    if (!o)
      throw compositionError(
        'stale_observation',
        'observation_id 不存在、已用过或已过期：先 vw_composition_read',
      );
    if (
      !sameDir(o.dir, dir) ||
      assetKey(o.entry) !== assetKey(entry) ||
      o.agent !== auth.agentKey(exec)
    ) {
      throw compositionError(
        'stale_observation',
        'observation_id 与当前工作区/合成/会话不匹配：先 vw_composition_read',
      );
    }
    if (now() - o.at > OBS_TTL) {
      observations.delete(key);
      throw compositionError('stale_observation', 'observation_id 已过期：先 vw_composition_read');
    }
    if (inFlight.has(key)) throw compositionError('observation_busy', 'observation_id 正在使用');
    inFlight.add(key);
    return {
      ...o,
      commit: () => {
        observations.delete(key);
        inFlight.delete(key);
      },
      release: () => {
        inFlight.delete(key);
      },
    };
  }

  function opRecordFile(state: string, patchId: string): string {
    return checkedPath(state, `composition-history/agent-op-${contentHash(patchId)}.json`);
  }

  function readPersistedOp(projectRoot: string, patchId: string): PersistedAgentOp | null {
    const state = workspaceStorage(core).lookupStateDir(projectRoot);
    if (!state) return null;
    const abs = opRecordFile(state, patchId);
    const bytes = readBytes(abs, 1024 * 1024);
    if (!bytes) return null;
    const parsed = JSON.parse(bytes.toString('utf8'));
    if (!parsed || parsed.version !== 1 || parsed.patchId !== patchId) return null;
    if (parsed.txId) {
      const receiptAbs = checkedPath(
        state,
        `composition-history/receipt-${contentHash(parsed.txId)}.json`,
      );
      const receiptBytes = readBytes(receiptAbs, 1024 * 1024);
      const receipt = receiptBytes ? JSON.parse(receiptBytes.toString('utf8')) : null;
      if (receipt?.state !== 'committed') return null;
      parsed.targets ??= [...new Set([parsed.entry, ...Object.keys(receipt.hashes ?? {})])];
    }
    return parsed as PersistedAgentOp;
  }

  function writePersistedOp(projectRoot: string, record: PersistedAgentOp) {
    createCompositionTransactions(projectRoot, () => {}, { storage: core }).saveAgentOp(record);
  }

  function checkIdempotency(
    projectRoot: string,
    patchId: string,
    digest: string,
    exec: CompExecContext,
  ): string | null {
    const saved = readPersistedOp(projectRoot, patchId);
    if (!saved) return null;
    const access = auth.authorizeFor(projectRoot, exec);
    access(saved.entry, 'read');
    for (const target of saved.targets ?? [saved.entry]) access(target, 'write');
    if (saved.digest !== digest) {
      throw compositionError(
        'idempotency_conflict',
        `相同 patch_id「${patchId}」带了不同的请求参数，请换一个新的 patch_id`,
      );
    }
    return `（patch_id 已提交过，原样返回上次回执）\n${saved.resultText}`;
  }

  function resolveEntryForRead(
    projectRoot: string,
    rawPath: unknown,
    authorize: CompositionAccess,
  ): { entry: string | null; isRoot: boolean; unboundText?: string } {
    return resolveEntryForReadWithCore(core, projectRoot, rawPath, authorize);
  }

  function hasUnacknowledgedChange(
    projectRoot: string,
    entry: string,
    docHash: string,
    codeHashes: Record<string, string | null>,
  ): boolean {
    const acc = accepted.get(auth.baselineKey(projectRoot, entry));
    if (!acc) return false;
    return acc.docHash !== docHash || stableJson(acc.codeHashes) !== stableJson(codeHashes);
  }

  function captureCleanBaselines(
    projectRoot: string,
    excludeEntry: string,
  ): CleanAcceptedSnapshot[] {
    const prefix = `${dirKey(projectRoot)}\u0000`;
    const excludeKey = auth.baselineKey(projectRoot, excludeEntry);
    const docsInternal = createCompositionDocuments(projectRoot, () => {}, core);
    const provenance = readProvenance(projectRoot, core);
    const explicitOwnersByKey = collectExplicitCodeOwners(projectRoot);
    const out: CleanAcceptedSnapshot[] = [];
    for (const [key, acc] of accepted) {
      if (!key.startsWith(prefix) || key === excludeKey) continue;
      try {
        const snap = docsInternal.read(acc.entry);
        if (snap.hash !== acc.docHash) continue;
        const codeHashes = collectCodeHashes(
          projectRoot,
          snap.document,
          () => {},
          acc.entry,
          provenance,
          explicitOwnersByKey,
        );
        if (stableJson(codeHashes) !== stableJson(acc.codeHashes)) continue;
        out.push({ key, entry: acc.entry, docHash: snap.hash, codeHashes });
      } catch {
        /* 无法读取或已损坏时视为非干净基线，不刷新 */
      }
    }
    return out;
  }

  function refreshCleanBaselines(
    projectRoot: string,
    cleanBaselines: CleanAcceptedSnapshot[],
    receiptHashes: Record<string, string | null>,
  ): void {
    if (!cleanBaselines.length) return;
    const changedKeys = new Set(Object.keys(receiptHashes).map(assetKey));
    if (!changedKeys.size) return;
    const docsInternal = createCompositionDocuments(projectRoot, () => {}, core);
    const provenance = readProvenance(projectRoot, core);
    const explicitOwnersByKey = collectExplicitCodeOwners(projectRoot);
    for (const prev of cleanBaselines) {
      try {
        const afterSnap = docsInternal.read(prev.entry);
        if (afterSnap.hash !== prev.docHash && !changedKeys.has(assetKey(prev.entry))) continue;
        const afterCodes = collectCodeHashes(
          projectRoot,
          afterSnap.document,
          () => {},
          prev.entry,
          provenance,
          explicitOwnersByKey,
        );
        const beforeByKey = new Map(
          Object.entries(prev.codeHashes).map(([k, v]) => [assetKey(k), v]),
        );
        const afterByKey = new Map(Object.entries(afterCodes).map(([k, v]) => [assetKey(k), v]));
        const touchesPrev =
          changedKeys.has(assetKey(prev.entry)) ||
          [...beforeByKey.keys()].some((k) => changedKeys.has(k)) ||
          [...afterByKey.keys()].some((k) => changedKeys.has(k));
        if (!touchesPrev) continue;

        let unexpectedExternalEdit = false;
        const hasTxFileInBefore = [...beforeByKey.keys()].some((bk) => changedKeys.has(bk));
        const deletedFromBefore = [...beforeByKey.keys()].some(
          (bk) => changedKeys.has(bk) && !afterByKey.has(bk),
        );
        for (const [k, beforeHash] of beforeByKey) {
          if (afterByKey.has(k)) {
            if (afterByKey.get(k) !== beforeHash && !changedKeys.has(k)) {
              unexpectedExternalEdit = true;
              break;
            }
          } else if (
            !changedKeys.has(k) &&
            !hasTxFileInBefore &&
            !changedKeys.has(assetKey(prev.entry))
          ) {
            unexpectedExternalEdit = true;
            break;
          }
        }
        if (unexpectedExternalEdit) continue;

        if (!changedKeys.has(assetKey(prev.entry)) && !deletedFromBefore) {
          let reachableFromTx: Set<string> | null = null;
          for (const [k] of afterByKey) {
            if (beforeByKey.has(k) || changedKeys.has(k)) continue;
            if (!reachableFromTx) {
              reachableFromTx = new Set<string>();
              const compTier = makeCompositionTier(
                provenance,
                explicitOwnersByKey,
                prev.entry,
                explicitCodeKeysOf(afterSnap.document),
              );
              for (const afterRel of Object.keys(afterCodes)) {
                if (!changedKeys.has(assetKey(afterRel))) continue;
                for (const m of collectCodeClosure(
                  projectRoot,
                  afterRel,
                  {},
                  undefined,
                  compTier,
                )) {
                  reachableFromTx.add(assetKey(m));
                }
              }
            }
            if (!reachableFromTx.has(k)) {
              unexpectedExternalEdit = true;
              break;
            }
          }
        }
        if (unexpectedExternalEdit) continue;

        accepted.set(prev.key, {
          entry: prev.entry,
          docHash: afterSnap.hash,
          codeHashes: afterCodes,
          document: structuredClone(afterSnap.document),
        });
      } catch {
        /* 失败时不刷新，保留原基线 */
      }
    }
  }

  function verifyWritableBaseline(
    projectRoot: string,
    entry: string,
    args: Record<string, unknown>,
    exec: CompExecContext,
    authorize: CompositionAccess,
  ) {
    if (typeof args.expected_hash !== 'string' || !args.expected_hash.trim()) {
      throw compositionError(
        'bad_request',
        'expected_hash 必填：请先对目标合成调用 vw_composition_read 取得 document_hash（新建子合成请先创建 *.composition.json，新建作品根合成请不传 path 并传 ensure_root: true）',
      );
    }
    const obs = borrowObs(args.observation_id, projectRoot, entry, exec);
    try {
      const docs = createCompositionDocuments(projectRoot, authorize, core);
      const snapshot = docs.read(entry);
      const codeHashes = collectCodeHashes(
        projectRoot,
        snapshot.document,
        authorize,
        entry,
        readProvenance(projectRoot, core),
      );

      if (obs.docHash !== snapshot.hash || stableJson(obs.codeHashes) !== stableJson(codeHashes)) {
        obs.commit();
        throw compositionError(
          'stale_base',
          `合成或关联源码在你读取后已变化（当前 document_hash ${snapshot.hash}）：请重新 vw_composition_read`,
        );
      }
      if (args.expected_hash !== snapshot.hash) {
        throw compositionError('stale_base', 'expected_hash 与观察到的合成版本不匹配');
      }
      if (hasUnacknowledgedChange(projectRoot, entry, snapshot.hash, codeHashes)) {
        throw compositionError(
          'ack_required',
          '合成或关联源码在你上次认可后被外部修改：请先 vw_composition_read 看清改动，再调用 vw_composition_ack 接纳',
        );
      }
      const lease: WriteObservationLease = {
        instanceHashes: obs.instanceHashes,
        commit: obs.commit,
        release: obs.release,
        checkDrift() {
          // A caller's expected file hash may itself be wrong. Compare the observed baseline.
          try {
            const current = docs.read(entry);
            if (
              current.hash !== obs.docHash ||
              stableJson(
                collectCodeHashes(
                  projectRoot,
                  current.document,
                  authorize,
                  entry,
                  readProvenance(projectRoot, core),
                ),
              ) !== stableJson(obs.codeHashes)
            ) {
              obs.commit();
            }
          } catch (error) {
            if ((error as NodeJS.ErrnoException)?.code === 'ENOENT') obs.commit();
          }
        },
      };
      return { snapshot, codeHashes, lease };
    } catch (error) {
      obs.release();
      throw error;
    }
  }

  const ctx: EditingContext = {
    ...auth,
    core,
    scopeOf,
    writeScopeOf,
    guardNodes,
    accepted,
    issueObs,
    takeObs: borrowObs,
    readPersistedOp,
    writePersistedOp,
    checkIdempotency,
    resolveEntryForRead,
    hasUnacknowledgedChange,
    captureCleanBaselines,
    refreshCleanBaselines,
    verifyWritableBaseline,
  };

  return [
    ...createReadTools(ctx),
    createPatchTool(ctx),
    createSourceTool(ctx),
    createUndoTool(ctx),
  ];
}
