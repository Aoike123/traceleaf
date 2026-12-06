import fs from 'node:fs';
import path from 'node:path';
import { workspaceStorage } from '../../storage/workspace.ts';
import { createCompositionDocuments } from '../../storage/documents.ts';
import { MAX_HISTORY_RECORD_BYTES } from '../../storage/transactions.ts';
import { checkedPath, contentHash, readBytes } from '../../storage/files.ts';
import {
  collectExplicitCodeOwners,
  listProjectCompositions,
  makeCompositionTier,
  readProvenance,
} from '../../compile/provenance.ts';
import type { CompExecContext } from '../../types.ts';
import { collectCodeClosure, collectCodeHashes } from './code-graph.ts';
import { wsProp } from './schemas.ts';
import { validatePatchId } from './validators.ts';
import {
  assetKey,
  explicitCodeKeysOf,
  fail,
  normalizePosix,
  stableJson,
  toToolFail,
  txIdForPatch,
  type CompositionToolsContext,
} from './types.ts';

export function createUndoTool(ctx: CompositionToolsContext) {
  const {
    accepted,
    assertAuthorizedSubagent,
    authorizeFor,
    baselineKey,
    captureCleanBaselines,
    checkIdempotency,
    core,
    hasCanvasOnDisk,
    issueObs,
    readPersistedOp,
    refreshCleanBaselines,
    resolveDir,
    resolveEntryForRead,
    writePersistedOp,
    writeScopeOf,
  } = ctx;

  return {
    name: 'vw_composition_undo',
    group: 'edit',
    guide:
      '传入要撤销的 target_patch_id 与新的幂等 undo_id，跨文件原子回退上次 vw_composition_patch 或 vw_composition_source 提交；传入上次 undo_id 可重做。',
    description:
      '跨文件原子撤销（或重做）一次 vw_composition_patch / vw_composition_source 提交；若文件之后已被修改则拒绝覆盖。',
    parameters: {
      type: 'object',
      properties: {
        ...wsProp,
        path: { type: 'string', description: '目标合成相对路径；省略则使用作品根合成' },
        target_patch_id: {
          type: 'string',
          description: '要撤销的提交 patch_id（传上次 undo_id 即可重做）',
        },
        undo_id: { type: 'string', description: '本次撤销的幂等 ID（≤80 字）' },
      },
      required: ['target_patch_id', 'undo_id'],
      additionalProperties: false,
    },
    async execute(args: Record<string, unknown>, exec: CompExecContext) {
      try {
        assertAuthorizedSubagent(exec, typeof args?.path === 'string' ? args.path : 'root', true);
        const projectRoot = resolveDir(args.workspace, exec);
        const targetPatchId = validatePatchId(args.target_patch_id, 'target_patch_id');
        const undoId = validatePatchId(args.undo_id, 'undo_id');
        if (args.path !== undefined && args.path !== null && typeof args.path !== 'string') {
          return fail('bad_request', 'path 必须是字符串');
        }
        const rawPath =
          typeof args.path === 'string' && args.path.trim()
            ? normalizePosix(args.path.trim())
            : null;
        if (rawPath && !/\.composition\.json$/i.test(rawPath)) {
          return fail('invalid_path', 'path 须为 .composition.json 文件');
        }
        const digest = contentHash(
          stableJson({
            tool: 'vw_composition_undo',
            path: rawPath,
            target_patch_id: targetPatchId,
          }),
        );
        const replay = checkIdempotency(projectRoot, undoId, digest, exec);
        if (replay) return { ok: true, text: replay };

        const extraWrites = new Set<string>();
        const authorize = authorizeFor(projectRoot, exec, extraWrites);
        const resolved = resolveEntryForRead(projectRoot, rawPath, authorize);
        if (!resolved.entry) return fail('unbound_root', '项目尚未绑定作品根合成');
        const entry = resolved.entry;
        authorize(entry, 'write');

        const savedTarget = readPersistedOp(projectRoot, targetPatchId);
        const targetTxId = savedTarget?.txId || txIdForPatch(targetPatchId);
        if (savedTarget && !savedTarget.txId) {
          return fail('invalid_undo', `提交「${targetPatchId}」没有可回退的文档修改`);
        }
        // 若重做将重新创建此前撤销删掉的独立源码文件，确保同一可写合成作用域放行重建。
        const state = workspaceStorage(ctx.core).lookupStateDir(projectRoot);
        if (!state) return fail('invalid_undo', '此工作区没有已提交修订');
        const txBytes = readBytes(
          checkedPath(state, `composition-history/tx-${contentHash(targetTxId)}.json`),
          MAX_HISTORY_RECORD_BYTES,
        );
        if (txBytes) {
          const txParsed = JSON.parse(txBytes.toString('utf8')) as {
            entry?: unknown;
            changes?: Array<{ path?: unknown }>;
          };
          const txPaths: string[] = Array.isArray(txParsed?.changes)
            ? txParsed.changes.map((c) => normalizePosix(String(c?.path || '')))
            : [];
          const txEntryMatches =
            (typeof txParsed?.entry === 'string' && assetKey(txParsed.entry) === assetKey(entry)) ||
            (!!savedTarget?.entry && assetKey(savedTarget.entry) === assetKey(entry)) ||
            txPaths.some((p) => assetKey(p) === assetKey(entry));
          if (txEntryMatches) {
            const wScope = writeScopeOf(exec);
            const canvasNodes =
              wScope && hasCanvasOnDisk(projectRoot)
                ? core.canvasOf(projectRoot).canvas?.nodes || []
                : [];
            const isOutsideCanvas = (p: string) => {
              if (!wScope) return false;
              const k = assetKey(p);
              const owners = canvasNodes.filter((n) => assetKey(n.asset || '') === k);
              return owners.length > 0 && !owners.some((n) => wScope.has(n.id));
            };
            for (const p of txPaths) {
              if (p && !fs.existsSync(path.join(projectRoot, p)) && !isOutsideCanvas(p))
                extraWrites.add(p);
            }
          }
          const receiptBytes = readBytes(
            checkedPath(state, `composition-history/receipt-${contentHash(targetTxId)}.json`),
            1024 * 1024,
          );
          const receiptParsed = receiptBytes ? JSON.parse(receiptBytes.toString('utf8')) : null;
          if (receiptParsed?.state === 'committed') {
            const txCodeKeys = new Set(
              txPaths.filter((p) => p && !/\.composition\.json$/i.test(p)).map(assetKey),
            );
            if (txCodeKeys.size > 0) {
              const provenance = readProvenance(projectRoot, ctx.core);
              const explicitOwnersByKey = collectExplicitCodeOwners(projectRoot);
              const docsInternal = createCompositionDocuments(projectRoot, () => {}, ctx.core);
              const txCompKeys = new Set(
                txPaths.filter((p) => /\.composition\.json$/i.test(p)).map(assetKey),
              );
              txCompKeys.add(assetKey(entry));
              const consumersToCheck: string[] = [];
              const { paths, truncated } = listProjectCompositions(projectRoot);
              if (truncated) return fail('scan_truncated', '无法核对全部共享引用方');
              for (const compPath of paths) {
                if (txCompKeys.has(assetKey(compPath))) continue;
                try {
                  const otherDoc = docsInternal.read(compPath).document;
                  const otherTier = makeCompositionTier(
                    provenance,
                    explicitOwnersByKey,
                    compPath,
                    explicitCodeKeysOf(otherDoc),
                  );
                  for (const s of Object.values(otherDoc.sources)) {
                    if (s.kind !== 'code') continue;
                    const closure = collectCodeClosure(
                      projectRoot,
                      s.path,
                      {},
                      undefined,
                      otherTier,
                    );
                    if ([...closure].some((p) => txCodeKeys.has(assetKey(p)))) {
                      consumersToCheck.push(compPath);
                      break;
                    }
                  }
                } catch {
                  /* 无关损坏合成文件不影响当前回退检查 */
                }
              }
              for (const compPath of consumersToCheck) authorize(compPath, 'write');
            }
          }
        }

        const entryKey = baselineKey(projectRoot, entry);
        const prevEntryAcc = accepted.get(entryKey);
        let entryWasDirty = false;
        if (prevEntryAcc) {
          try {
            const preSnap = createCompositionDocuments(projectRoot, authorize, ctx.core).read(
              entry,
            );
            const preCodes = collectCodeHashes(
              projectRoot,
              preSnap.document,
              authorize,
              entry,
              readProvenance(projectRoot, ctx.core),
            );
            entryWasDirty =
              preSnap.hash !== prevEntryAcc.docHash ||
              stableJson(preCodes) !== stableJson(prevEntryAcc.codeHashes);
          } catch {
            entryWasDirty = true;
          }
        }
        const cleanOtherBaselines = captureCleanBaselines(projectRoot, entry);

        const docs = createCompositionDocuments(projectRoot, authorize, ctx.core);
        const txId = txIdForPatch(undoId);
        const receipt = docs.undo(targetTxId, txId);

        const afterAuthorize = authorizeFor(projectRoot, exec);
        const afterSnap = createCompositionDocuments(projectRoot, afterAuthorize, ctx.core).read(
          entry,
        );
        const afterCodes = collectCodeHashes(
          projectRoot,
          afterSnap.document,
          afterAuthorize,
          entry,
          readProvenance(projectRoot, ctx.core),
        );
        if (!entryWasDirty) {
          accepted.set(entryKey, {
            entry,
            docHash: afterSnap.hash,
            codeHashes: afterCodes,
            document: structuredClone(afterSnap.document),
          });
        }
        refreshCleanBaselines(projectRoot, cleanOtherBaselines, receipt.hashes);
        core.push('changed', {
          dir: projectRoot,
          files: Object.keys(receipt.hashes),
          reason: 'composition-undo',
        });
        const nextObs = issueObs(projectRoot, entry, afterSnap.hash, afterCodes, exec);
        const summary = [
          `已跨文件撤销提交「${targetPatchId}」（涉及 ${Object.keys(receipt.hashes).join('、')}）`,
          `path ${entry} · document_hash ${afterSnap.hash} · observation_id ${nextObs}`,
        ].join('\n');
        writePersistedOp(projectRoot, {
          version: 1,
          patchId: undoId,
          digest,
          entry,
          txId,
          resultText: summary,
        });
        return { ok: true, text: summary };
      } catch (error: unknown) {
        return toToolFail(error, typeof args?.path === 'string' ? args.path : undefined);
      }
    },
  };
}
