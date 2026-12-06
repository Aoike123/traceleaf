import fs from 'node:fs';
import { randomUUID } from 'node:crypto';
import { findLayer, parseComposition } from '../../../shared/document.ts';
import type {
  Composition,
  CompositionLayer,
  CompositionSource,
  JsonValue,
  LayerTransform,
} from '../../../shared/document.ts';
import { applyCompositionCommands } from '../../../shared/commands.ts';
import type { CompositionCommand } from '../../../shared/commands.ts';
import type { InstanceStep } from '../../../shared/graph.ts';
import { readProvenance } from '../../compile/provenance.ts';
import { createCompositionDocuments } from '../../storage/documents.ts';
import type { CompositionSnapshot } from '../../storage/documents.ts';
import { compileComposition } from '../../compile/compiler.ts';
import { saveCompositionRevision } from '../../storage/revisions.ts';
import type { CompositionChange } from '../../storage/transactions.ts';
import { contentHash, contentPath } from '../../storage/files.ts';
import { pathKey } from '../../compile/provenance.ts';
import {
  buildInsertAssetCommands,
  DEFAULT_ROOT_COMPOSITION,
  ensureRootComposition,
  linkCompositionAssetsOnCanvas,
  readRootComposition,
} from '../../storage/root.ts';
import {
  extractExposedParamsForDocument,
  validateLayerPropsAgainstParams,
} from '../../compile/exposed-params.ts';
import { probeDuration } from '../../storage/workspace.ts';
import type { CompExecContext } from '../../types.ts';
import { buildCompileBaselineOptions, collectCodeHashes } from './code-graph.ts';
import { resolveInstanceChainAndFork } from './instance-fork.ts';
import { patchCommandSchema, transformSchema, wsProp } from './schemas.ts';
import {
  isPlainObj,
  validateCompositionCommandsShape,
  validateInsertAssetsShape,
  validateInstancePathInput,
  validatePatchId,
  validateRootSettings,
} from './validators.ts';
import {
  assetKey,
  collectLayers,
  fail,
  MAX_PATCH_COMMANDS,
  normalizePosix,
  stableJson,
  toToolFail,
  txIdForPatch,
  type InsertAssetInput,
  type RootSettingsInput,
} from './types.ts';

import type { EditingContext, WriteObservationLease } from '../agent-tools.ts';

export function createPatchTool(ctx: EditingContext) {
  const {
    accepted,
    assertAuthorizedSubagent,
    authorizeFor,
    baselineKey,
    checkIdempotency,
    core,
    guardNodes,
    hasCanvasOnDisk,
    issueObs,
    isSubExec,
    resolveDir,
    scopeOf,
    verifyWritableBaseline,
    writePersistedOp,
  } = ctx;

  return {
    name: 'vw_composition_patch',
    group: 'edit',
    guide:
      '新建根合成传 ensure_root: true；绑定已有合成文件须先 read 并传 expected_hash/observation_id；改已有合成或子合成先 read 拿 document_hash 与 observation_id。commands 每项按 op 分流：insert/remove/move/update/source/settings；update/settings 的修改字段放在 patch 内，图层参数值写 patch.props。',
    description:
      '原子修改合成编排、图层参数值（update patch.props）或直接插入媒体/子合成；首次创作传 ensure_root: true 初始化根合成。公开参数定义（exposedParams）请写在 TSX/GLSL 源码中并用 vw_composition_source 保存。',
    parameters: {
      type: 'object',
      properties: {
        ...wsProp,
        path: { type: 'string', description: '目标合成相对路径；省略则操作作品根合成' },
        ensure_root: { type: 'boolean', description: '为 true 且尚未绑定根合成时自动初始化并绑定' },
        root_settings: {
          type: 'object',
          description: 'ensure_root 初始化新根合成时的初始设置',
          properties: {
            path: { type: 'string' },
            name: { type: 'string' },
            width: { type: 'integer', minimum: 1, maximum: 16384 },
            height: { type: 'integer', minimum: 1, maximum: 16384 },
            fps: { type: 'number', exclusiveMinimum: 0, maximum: 240 },
            duration: { type: 'number', exclusiveMinimum: 0, maximum: 86400 },
          },
          additionalProperties: false,
        },
        patch_id: { type: 'string', description: '幂等提交 ID（≤80 字）；重试同一修改时传相同值' },
        observation_id: {
          type: 'string',
          description: 'vw_composition_read 返回的 observation_id（ensure_root 新建空根时可省）',
        },
        expected_hash: {
          type: 'string',
          description: 'vw_composition_read 返回的 document_hash（ensure_root 新建空根时可省）',
        },
        instance_path: {
          type: 'array',
          minItems: 1,
          maxItems: 16,
          description:
            '可选实例路径 [{ composition, layer }]：定位到嵌套子合成时按 scope=instance 自动派生独立子合成副本',
          items: {
            type: 'object',
            properties: { composition: { type: 'string' }, layer: { type: 'string' } },
            required: ['composition', 'layer'],
            additionalProperties: false,
          },
        },
        scope: {
          type: 'string',
          enum: ['instance', 'shared'],
          description:
            '配合 instance_path 使用：instance（默认，分叉共享子合成）或 shared（直接修改原合成）',
        },
        commands: {
          type: 'array',
          maxItems: MAX_PATCH_COMMANDS,
          description: '合成命令数组（op: insert | remove | move | update | source | settings）',
          items: patchCommandSchema,
        },
        insert_assets: {
          type: 'array',
          maxItems: 50,
          description: '直接把项目媒体（图/音/视频）或子合成加入当前合成',
          items: {
            type: 'object',
            properties: {
              asset_path: { type: 'string' },
              layer_id: { type: 'string' },
              name: { type: 'string' },
              start: { type: 'number' },
              duration: { type: 'number' },
              in: { type: 'number' },
              rate: { type: 'number' },
              parent: { type: 'string' },
              index: { type: 'integer', minimum: 0 },
              transform: transformSchema,
              props: { type: 'object' },
            },
            required: ['asset_path'],
            additionalProperties: false,
          },
        },
      },
      required: ['patch_id'],
      additionalProperties: false,
    },
    async execute(args: Record<string, unknown>, exec: CompExecContext) {
      let lease: WriteObservationLease | undefined;
      try {
        assertAuthorizedSubagent(exec, typeof args?.path === 'string' ? args.path : 'root', true);
        const projectRoot = resolveDir(args.workspace, exec);
        const patchId = validatePatchId(args.patch_id);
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
        if (args.ensure_root !== undefined && typeof args.ensure_root !== 'boolean') {
          return fail('bad_request', 'ensure_root 必须是布尔值');
        }
        if (args.scope !== undefined && args.scope !== 'instance' && args.scope !== 'shared') {
          return fail('bad_request', 'scope 只能是 instance 或 shared');
        }
        const patchScope: 'instance' | 'shared' = args.scope === 'shared' ? 'shared' : 'instance';
        let instanceSteps: InstanceStep[] | null = null;
        if (args.instance_path !== undefined) {
          const parsedIp = validateInstancePathInput(args.instance_path);
          if (parsedIp.error) return parsedIp.error;
          instanceSteps = parsedIp.steps;
        }
        if (args.root_settings !== undefined) {
          const rsErr = validateRootSettings(args.root_settings);
          if (rsErr) return rsErr;
        }
        if (
          args.observation_id !== undefined &&
          args.observation_id !== null &&
          typeof args.observation_id !== 'string'
        ) {
          return fail('bad_request', 'observation_id 必须是字符串');
        }
        if (
          args.expected_hash !== undefined &&
          args.expected_hash !== null &&
          typeof args.expected_hash !== 'string'
        ) {
          return fail('bad_request', 'expected_hash 必须是字符串');
        }
        if (args.commands !== undefined && !Array.isArray(args.commands)) {
          return fail('bad_request', 'commands 必须是数组');
        }
        if (args.insert_assets !== undefined && !Array.isArray(args.insert_assets)) {
          return fail('bad_request', 'insert_assets 必须是数组');
        }
        const commands = Array.isArray(args.commands)
          ? [...(args.commands as CompositionCommand[])]
          : [];
        const rawInsertAssets = Array.isArray(args.insert_assets) ? args.insert_assets : [];
        if (
          !args.ensure_root &&
          commands.length === 0 &&
          rawInsertAssets.length === 0 &&
          args.root_settings &&
          typeof args.root_settings === 'object' &&
          !Array.isArray(args.root_settings)
        ) {
          const rs = args.root_settings as Record<string, unknown>;
          const patch: Record<string, unknown> = {};
          for (const k of ['name', 'width', 'height', 'fps', 'duration'] as const) {
            if (rs[k] !== undefined) patch[k] = rs[k];
          }
          if (Object.keys(patch).length > 0) {
            commands.push({ op: 'settings', patch } as CompositionCommand);
          }
        }
        if (commands.length > MAX_PATCH_COMMANDS) {
          return fail('bad_request', `commands 一次最多 ${MAX_PATCH_COMMANDS} 条`);
        }
        if (rawInsertAssets.length > 50) {
          return fail('bad_request', 'insert_assets 一次最多 50 条');
        }
        const activeInsertedIds = new Set<string>();
        const cmdErr = validateCompositionCommandsShape(commands, activeInsertedIds);
        if (cmdErr) return cmdErr;
        const insErr = validateInsertAssetsShape(rawInsertAssets, activeInsertedIds);
        if (insErr) return insErr;
        const insertAssets = rawInsertAssets as InsertAssetInput[];

        const digest = contentHash(
          stableJson({
            tool: 'vw_composition_patch',
            path: rawPath,
            instance_path: instanceSteps ?? null,
            scope: instanceSteps ? patchScope : null,
            ensure_root: !!args.ensure_root,
            root_settings: args.root_settings ?? null,
            commands,
            insert_assets: insertAssets,
          }),
        );

        const rootState = rawPath
          ? null
          : readRootComposition({ dir: projectRoot, core, authorize: () => {} });
        const isUnboundEnsureInit = !rawPath && !rootState!.bound && !!args.ensure_root;
        if (instanceSteps && isUnboundEnsureInit) {
          return fail('bad_request', '尚未绑定根合成时不能同时传 instance_path');
        }
        if (rawPath) {
          if (!commands.length && !insertAssets.length)
            return fail(
              'bad_request',
              '请提供 commands（如 [{ op: "update", id, patch: { ... } }]）或 insert_assets（如 [{ asset_path }]）',
            );
          if (typeof args.expected_hash !== 'string' || !args.expected_hash.trim()) {
            return fail(
              'bad_request',
              'expected_hash 必填：请先对目标合成调用 vw_composition_read 取得 document_hash（新建作品根合成请不传 path 并传 ensure_root: true；新建子合成请先创建 *.composition.json）',
            );
          }
          if (typeof args.observation_id !== 'string' || !args.observation_id.trim()) {
            return fail(
              'bad_request',
              'observation_id 必填：请先对目标合成调用 vw_composition_read 取得 observation_id',
            );
          }
          const replay = checkIdempotency(projectRoot, patchId, digest, exec);
          if (replay) return { ok: true, text: replay };
        } else if (isUnboundEnsureInit) {
          const replay = checkIdempotency(projectRoot, patchId, digest, exec);
          if (replay) return { ok: true, text: replay };
        } else if (!rootState!.bound) {
          if (!commands.length && !insertAssets.length)
            return fail(
              'bad_request',
              '请提供 commands 或 insert_assets；新建根合成请不传 path 并传 ensure_root: true',
            );
          return fail('unbound_root', '项目尚未绑定作品根合成；请传 ensure_root: true 或指定 path');
        } else if (rootState!.status !== 'ready' || !rootState!.path) {
          return fail('invalid_root', rootState!.diagnostic || '作品根合成缺失或已损坏');
        } else if (
          args.ensure_root &&
          (args.expected_hash === undefined || args.expected_hash === null) &&
          (args.observation_id === undefined || args.observation_id === null)
        ) {
          const replay = checkIdempotency(projectRoot, patchId, digest, exec);
          if (replay) return { ok: true, text: replay };
          if (!commands.length && !insertAssets.length) {
            return fail(
              'bad_request',
              '请提供 commands（如 [{ op: "update", id, patch: { ... } }]）或 insert_assets（如 [{ asset_path }]）',
            );
          }
          return fail(
            'bad_request',
            'expected_hash 必填：请先调用 vw_composition_read 取得 document_hash',
          );
        } else if (!commands.length && !insertAssets.length) {
          if (args.ensure_root) {
            const replay = checkIdempotency(projectRoot, patchId, digest, exec);
            if (replay) return { ok: true, text: replay };
          }
          return fail(
            'bad_request',
            '请提供 commands（如 [{ op: "update", id, patch: { ... } }]）或 insert_assets（如 [{ asset_path }]）',
          );
        } else {
          if (typeof args.expected_hash !== 'string' || !args.expected_hash.trim()) {
            return fail(
              'bad_request',
              'expected_hash 必填：请先调用 vw_composition_read 取得 document_hash',
            );
          }
          if (typeof args.observation_id !== 'string' || !args.observation_id.trim()) {
            return fail(
              'bad_request',
              'observation_id 必填：请先调用 vw_composition_read 取得 observation_id',
            );
          }
          const replay = checkIdempotency(projectRoot, patchId, digest, exec);
          if (replay) return { ok: true, text: replay };
        }

        const extraWrites = new Set<string>();
        const authorize = authorizeFor(projectRoot, exec, extraWrites);
        let entry: string;
        let initializedRoot = false;
        let rootBaseline: CompositionSnapshot | undefined;
        if (rawPath) {
          entry = rawPath;
        } else if (isUnboundEnsureInit) {
          const rs = (
            args.root_settings && typeof args.root_settings === 'object' ? args.root_settings : {}
          ) as RootSettingsInput;
          const rsPath = rs.path !== undefined ? normalizePosix(String(rs.path).trim()) : undefined;
          const candidateEntry = rsPath || DEFAULT_ROOT_COMPOSITION;
          const candidateAbs = contentPath(projectRoot, candidateEntry, 'write', authorize);
          const docsCheck = createCompositionDocuments(projectRoot, authorize, ctx.core);
          let candidateDoc: Composition;
          if (fs.existsSync(candidateAbs)) {
            docsCheck.graph(candidateEntry);
            ({ snapshot: rootBaseline, lease } = verifyWritableBaseline(
              projectRoot,
              candidateEntry,
              args,
              exec,
              authorize,
            ));
            candidateDoc = rootBaseline.document;
          } else {
            if (args.expected_hash != null || args.observation_id != null)
              return fail('bad_request', '新建根合成不能同时传 expected_hash 或 observation_id');
            candidateDoc = parseComposition({
              version: 1,
              id: 'comp_root',
              name: (rs.name !== undefined ? String(rs.name).trim() : '') || '成片',
              width: rs.width ?? 1920,
              height: rs.height ?? 1080,
              fps: rs.fps ?? 30,
              duration: rs.duration ?? 10,
              sources: {},
              layers: [],
            });
          }
          if (commands.length || insertAssets.length) {
            let previewDoc = commands.length
              ? applyCompositionCommands(candidateDoc, commands)
              : structuredClone(candidateDoc);
            for (const item of insertAssets) {
              const built = buildInsertAssetCommands({
                storage: ctx.core,
                projectRoot,
                entryPath: candidateEntry,
                doc: previewDoc,
                authorize,
                assetPath: item.asset_path,
                layerId: item.layer_id,
                name: item.name,
                start: item.start,
                duration: item.duration,
                in: item.in,
                rate: item.rate,
                parent: item.parent,
                index: item.index,
                transform: item.transform as LayerTransform | undefined,
                props: item.props as Record<string, JsonValue> | undefined,
                probeDuration,
              });
              previewDoc = built.nextDocument;
            }
            compileComposition(
              projectRoot,
              candidateEntry,
              authorize,
              {
                [candidateEntry]: JSON.stringify(previewDoc),
              },
              { storage: ctx.core },
            );
          }
          if (!rootBaseline) {
            if (!/\.composition\.json$/i.test(candidateEntry))
              return fail('invalid_path', '作品根合成须为 .composition.json 文件');
            // Claim the absent path using the transaction's expected-null precondition.
            const text = JSON.stringify(candidateDoc, null, 2) + '\n';
            saveCompositionRevision(
              projectRoot,
              candidateEntry,
              'root-init-' + randomUUID(),
              [{ path: candidateEntry, expected: null, text }],
              authorize,
              { storage: core },
            );
            rootBaseline = docsCheck.read(candidateEntry);
            if (rootBaseline.hash !== contentHash(text))
              return fail('stale_base', '新建根合成已变化，请重新读取');
            initializedRoot = true;
          }
          const ensured = await ensureRootComposition({
            dir: projectRoot,
            core,
            authorize,
            path: candidateEntry,
            name: rs.name,
            width: rs.width,
            height: rs.height,
            fps: rs.fps,
            duration: rs.duration,
            actor: scopeOf(exec) ? 'subagent' : 'agent',
          });
          entry = ensured.path;
        } else {
          entry = rootState!.path!;
        }

        let beforeSnap: CompositionSnapshot;
        if (rootBaseline) {
          beforeSnap = rootBaseline;
        } else {
          if (!instanceSteps) authorize(entry, 'write');
          ({ snapshot: beforeSnap, lease } = verifyWritableBaseline(
            projectRoot,
            entry,
            args,
            exec,
            authorize,
          ));
        }

        if (!commands.length && !insertAssets.length) {
          if (!isUnboundEnsureInit && !initializedRoot)
            return fail('bad_request', '请提供 commands 或 insert_assets');
          const codeHashes = collectCodeHashes(
            projectRoot,
            beforeSnap.document,
            authorize,
            entry,
            readProvenance(projectRoot, ctx.core),
          );
          accepted.set(baselineKey(projectRoot, entry), {
            entry,
            docHash: beforeSnap.hash,
            codeHashes,
            document: structuredClone(beforeSnap.document),
          });
          lease?.commit();
          const obs = issueObs(projectRoot, entry, beforeSnap.hash, codeHashes, exec);
          const text = `${initializedRoot ? '已初始化作品根合成' : '已绑定作品根合成'} ${entry}\npath ${entry} · document_hash ${beforeSnap.hash} · observation_id ${obs}`;
          writePersistedOp(projectRoot, {
            version: 1,
            patchId,
            digest,
            entry,
            txId: null,
            resultText: text,
          });
          return { ok: true, text };
        }

        let targetEntry = entry;
        let targetExpectedHash: string | null = beforeSnap.hash;
        let workingDoc = structuredClone(beforeSnap.document);
        let preChanges: CompositionChange[] = [];
        let forkedSubComps: string[] = [];
        let forkedOrigins = new Map<string, string>();

        if (instanceSteps) {
          const inst = resolveInstanceChainAndFork(
            projectRoot,
            entry,
            instanceSteps,
            patchScope,
            authorize,
            extraWrites,
            lease!.instanceHashes,
            ctx.core,
          );
          targetEntry = inst.targetComp;
          targetExpectedHash = inst.targetExpectedHash;
          workingDoc = inst.targetDoc;
          preChanges = inst.preChanges;
          forkedSubComps = inst.forkedSubComps;
          forkedOrigins = inst.forkedOrigins;
        }

        const paramsInfo = extractExposedParamsForDocument(projectRoot, workingDoc, authorize);
        for (const cmd of commands) {
          if (cmd.op === 'update' && cmd.patch?.props && isPlainObj(cmd.patch.props)) {
            const pList = paramsInfo.byLayer[cmd.id];
            if (pList?.length) {
              const pErr = validateLayerPropsAgainstParams(
                pList,
                cmd.patch.props as Record<string, JsonValue>,
              );
              if (pErr) return fail('bad_request', pErr);
            }
          }
        }

        const sameSourceDef = (a: CompositionSource | undefined, b: CompositionSource) =>
          !!a &&
          a.kind === b.kind &&
          pathKey(a.path) === pathKey(b.path) &&
          (a.kind !== 'code' || (b.kind === 'code' && a.export === b.export));
        const authorizeLayerTreeSources = (
          layer: CompositionLayer,
          sourcesMap: Record<string, CompositionSource>,
        ) => {
          if (layer.source && sourcesMap[layer.source]) {
            authorize(normalizePosix(sourcesMap[layer.source].path), 'read');
          }
          if (layer.children) {
            for (const child of layer.children) authorizeLayerTreeSources(child, sourcesMap);
          }
        };
        const preCommandSources = { ...workingDoc.sources };
        const preCommandLayers = collectLayers(workingDoc.layers);
        workingDoc = commands.length ? applyCompositionCommands(workingDoc, commands) : workingDoc;
        for (const cmd of commands) {
          if (cmd.op === 'source' && cmd.value !== null) {
            if (!sameSourceDef(preCommandSources[cmd.id], cmd.value)) {
              authorize(normalizePosix(cmd.value.path), 'read');
            }
          } else if (cmd.op === 'insert') {
            authorizeLayerTreeSources(cmd.layer, workingDoc.sources);
          } else if (cmd.op === 'update' && cmd.patch?.source !== undefined) {
            const prevLayer = preCommandLayers.get(cmd.id)?.layer;
            if (!prevLayer || prevLayer.source !== cmd.patch.source) {
              const refSrc = workingDoc.sources[cmd.patch.source];
              if (refSrc) authorize(normalizePosix(refSrc.path), 'read');
            }
          }
        }
        const insertedLayers: string[] = [];
        const insertedAssets: string[] = [];
        for (const item of insertAssets) {
          const built = buildInsertAssetCommands({
            storage: ctx.core,
            projectRoot,
            entryPath: targetEntry,
            doc: workingDoc,
            authorize,
            assetPath: item.asset_path,
            layerId: item.layer_id,
            name: item.name,
            start: item.start,
            duration: item.duration,
            in: item.in,
            rate: item.rate,
            parent: item.parent,
            index: item.index,
            transform: item.transform as LayerTransform | undefined,
            props: item.props as Record<string, JsonValue> | undefined,
            probeDuration,
          });
          workingDoc = built.nextDocument;
          insertedLayers.push(built.layerId);
          insertedAssets.push(normalizePosix(item.asset_path.trim()));
        }

        const txId = txIdForPatch(patchId);
        const nextText = JSON.stringify(workingDoc, null, 2) + '\n';
        const patchChanges: CompositionChange[] = [
          ...preChanges,
          { path: targetEntry, expected: targetExpectedHash, text: nextText },
        ];
        const compileOptions = buildCompileBaselineOptions(
          projectRoot,
          patchChanges,
          authorize,
          forkedOrigins,
          [entry],
        );
        const targets = patchChanges.map((change) => change.path);
        const op = { version: 1 as const, patchId, digest, entry, txId, targets };
        const { receipt } = saveCompositionRevision(
          projectRoot,
          entry,
          txId,
          patchChanges,
          authorize,
          { ...compileOptions, storage: ctx.core },
          {
            observed: lease?.instanceHashes,
            agentOp: {
              ...op,
              resultText: `已提交合成修订 ${txId}，请重新读取 ${entry}`,
            },
          },
        );
        lease?.commit();
        if (insertedAssets.length) {
          const isSub = isSubExec(exec) || !!scopeOf(exec);
          let canLink = true;
          if (isSub && hasCanvasOnDisk(projectRoot)) {
            const canvasNodes = core.canvasOf(projectRoot).canvas?.nodes || [];
            const assetSet = new Set(insertedAssets.map(assetKey));
            const entryKey = assetKey(targetEntry);
            const assetNodeIds = canvasNodes
              .filter(
                (n) =>
                  assetSet.has(assetKey(n.asset || '')) && assetKey(n.asset || '') !== entryKey,
              )
              .map((n) => n.id);
            if (assetNodeIds.length && guardNodes(projectRoot, assetNodeIds, exec)?.length) {
              canLink = false;
            }
          }
          if (canLink) {
            await linkCompositionAssetsOnCanvas({
              dir: projectRoot,
              core,
              compositionPath: targetEntry,
              assetPaths: insertedAssets,
              actor: isSub ? 'subagent' : 'agent',
              guard: !isSub,
            });
          }
        }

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
        accepted.set(baselineKey(projectRoot, entry), {
          entry,
          docHash: afterSnap.hash,
          codeHashes: afterCodes,
          document: structuredClone(afterSnap.document),
        });
        if (typeof core.resolveStateDir === 'function' && core.recordCompEdit) {
          try {
            const stateDir = core.resolveStateDir(projectRoot);
            core.recordCompEdit(stateDir, targetEntry);
            if (entry !== targetEntry) core.recordCompEdit(stateDir, entry);
          } catch {
            /* ignore */
          }
        }
        core.push('changed', {
          dir: projectRoot,
          files: Object.keys(receipt.hashes),
          reason: 'composition-patch',
        });
        const nextObs = issueObs(projectRoot, entry, afterSnap.hash, afterCodes, exec);
        const subPropTargets: string[] = [];
        for (const cmd of commands) {
          if (cmd.op === 'update' && cmd.patch?.props && isPlainObj(cmd.patch.props)) {
            const foundLayer = findLayer(workingDoc, cmd.id);
            const layerSrc = foundLayer?.layer.source
              ? workingDoc.sources[foundLayer.layer.source]
              : null;
            if (layerSrc?.kind === 'composition') {
              subPropTargets.push(`${cmd.id}(${layerSrc.path})`);
            }
          }
        }
        const subPropHint = subPropTargets.length
          ? `\n提示：${subPropTargets.join('、')} 为子合成引用层，预览与导出运行时读取子合成内部源码层的 props；请同时更新对应子合成内动效图层的 patch.props（传子合成 path 或 instance_path）。`
          : '';
        const forkNote = forkedSubComps.length
          ? `（已按实例派生子合成副本 ${forkedSubComps.join('、')}）`
          : '';
        const summary = [
          `已更新合成 ${targetEntry}${forkNote}（命令 ${commands.length} 条${insertedLayers.length ? `，新增素材图层 ${insertedLayers.join('、')}` : ''}）${subPropHint}`,
          `path ${entry} · document_hash ${afterSnap.hash} · observation_id ${nextObs}`,
        ].join('\n');
        writePersistedOp(projectRoot, {
          ...op,
          resultText: summary,
        });
        return { ok: true, text: summary };
      } catch (error: unknown) {
        if ((error as { code?: string })?.code === 'revision_conflict') lease?.checkDrift();
        return toToolFail(error, typeof args?.path === 'string' ? args.path : undefined);
      } finally {
        lease?.release();
      }
    },
  };
}
