import path from 'node:path';
import crypto from 'node:crypto';
import { findLayer, validCompositionId } from '../../../shared/document.ts';
import type {
  CompositionLayer,
  CompositionSource,
  JsonValue,
  LayerTransform,
} from '../../../shared/document.ts';
import { applyCompositionCommands } from '../../../shared/commands.ts';
import type { CompositionCommand } from '../../../shared/commands.ts';
import type { InstanceStep } from '../../../shared/graph.ts';
import { createCompositionDocuments } from '../../storage/documents.ts';
import { compileComposition } from '../../compile/compiler.ts';
import { ALLOWED_RUNTIME_PACKAGES } from '../../compile/runtime-contract.ts';
import { saveCompositionRevision } from '../../storage/revisions.ts';
import type { CompositionChange } from '../../storage/transactions.ts';
import { contentHash, contentPath, readBytes } from '../../storage/files.ts';
import {
  collectExplicitCodeOwners,
  listProjectCompositions,
  makeCompositionTier,
  readProvenance,
} from '../../compile/provenance.ts';
import {
  detectUndeclaredPropsHint,
  extractExposedParamsFromSource,
} from '../../compile/exposed-params.ts';
import type { CompExecContext } from '../../types.ts';
import {
  allocateForkPath,
  allocateUniqueSourceId,
  buildCompileBaselineOptions,
  collectCodeClosure,
  collectCodeHashes,
  parseRelativeImportsSafe,
  rewriteRelativeImports,
} from './code-graph.ts';
import { resolveInstanceChainAndFork } from './instance-fork.ts';
import { timeSchema, transformSchema, wsProp } from './schemas.ts';
import {
  applySourceEdits,
  MAX_SOURCE_FILE_BYTES,
  SOURCE_SPLIT_HINT_BYTES,
  validateSourceFilesInput,
} from './source-edits.ts';
import {
  EXPORT_NAME_RE,
  isPlainObj,
  validateCreateLayerShape,
  validateInstancePathInput,
  validateJsonValueShape,
  validatePatchId,
} from './validators.ts';
import {
  assetKey,
  canReadWith,
  collectLayers,
  explicitCodeKeysOf,
  fail,
  isCodeEntryExt,
  normalizePosix,
  stableJson,
  toToolFail,
  txIdForPatch,
  type CreateLayerInput,
} from './types.ts';

import type { EditingContext, WriteObservationLease } from '../agent-tools.ts';

export function createSourceTool(ctx: EditingContext) {
  const {
    accepted,
    assertAuthorizedSubagent,
    authorizeFor,
    baselineKey,
    captureCleanBaselines,
    checkIdempotency,
    core,
    issueObs,
    refreshCleanBaselines,
    resolveDir,
    resolveEntryForRead,
    verifyWritableBaseline,
    writePersistedOp,
  } = ctx;

  return {
    name: 'vw_composition_source',
    group: 'edit',
    guide: `先 read 拿 observation_id 与 expected_hash（初次写 TSX 先 read view="runtime"）；files[].expected_hash 填 read 返回的 file_hash（新建填 null）。沙盒仅允许导入 ${ALLOWED_RUNTIME_PACKAGES.join('、')}（@remotion/motion-blur 仅含 CameraMotionBlur）及相对路径，禁止 staticFile()/fetch()/第三方 npm。单文件建议 <= 3KB（约 80–100 行，复杂特效拆相对模块）；改既有文件先 view="source" 再传 edits 局部替换（与 text 二选一）。公开参数须导出 export const exposedParams = [...] 或 // @vw-param；仅写 *Props/defaultProps 不会显示在属性面板。`,
    description: `创建或修改图层原生 TSX/Remotion/GLSL 源码（沙盒仅允许 ${ALLOWED_RUNTIME_PACKAGES.join('、')} 及相对导入，禁止 staticFile/fetch）。新建或整文件覆写传 files[].text（建议 <= 3KB）；改既有大文件先 read view="source" 再传 files[].edits 局部替换（与 text 二选一）。公开参数须导出 export const exposedParams 或 // @vw-param；默认 scope=instance 按实例分叉，scope=shared 同步修改引用方。`,
    parameters: {
      type: 'object',
      properties: {
        ...wsProp,
        path: { type: 'string', description: '目标合成相对路径；省略则使用作品根合成' },
        patch_id: { type: 'string', description: '幂等提交 ID（≤80 字）' },
        observation_id: {
          type: 'string',
          description: 'vw_composition_read 返回的 observation_id',
        },
        expected_hash: { type: 'string', description: 'vw_composition_read 返回的 document_hash' },
        layer_id: {
          type: 'string',
          description: '目标图层 ID；修改共享源码且 scope=instance 时必填以派生独立副本',
        },
        instance_path: {
          type: 'array',
          minItems: 1,
          maxItems: 16,
          description:
            '可选实例路径 [{ composition, layer }]：自动定位嵌套子合成图层并在 scope=instance 时派生子合成与源码副本',
          items: {
            type: 'object',
            properties: { composition: { type: 'string' }, layer: { type: 'string' } },
            required: ['composition', 'layer'],
            additionalProperties: false,
          },
        },
        source_id: { type: 'string', description: '来源 ID（新建或修改来源）' },
        scope: {
          type: 'string',
          enum: ['instance', 'shared'],
          description:
            '修改范围：instance（默认，仅当前图层/实例）或 shared（显式修改共享源并校验所有引用方）',
        },
        export_name: { type: 'string', description: '源码导出名（新建或改导出符号时填）' },
        props: { type: 'object', description: '同时更新目标图层的 JSON props' },
        create_layer: {
          type: 'object',
          description: '创建新源码来源时一并插入图层',
          properties: {
            id: { type: 'string' },
            name: { type: 'string' },
            time: timeSchema,
            parent: { type: 'string' },
            index: { type: 'integer', minimum: 0 },
            transform: transformSchema,
          },
          required: ['time'],
          additionalProperties: false,
        },
        files: {
          type: 'array',
          minItems: 1,
          maxItems: 50,
          description: '要创建或修改的源码/Shader/数据文件列表（每项在 text 与 edits 之间二选一）',
          items: {
            type: 'object',
            properties: {
              path: { type: 'string' },
              expected_hash: { type: ['string', 'null'] },
              text: {
                type: 'string',
                description:
                  '整文件写入（与 edits 二选一，建议 <= 3KB）；TSX 如需公开参数请导出 export const exposedParams = [{ key: "title", label: "标题", type: "string", defaultValue: "示例" }, { key: "accentColor", label: "主色", type: "color", defaultValue: "#7c3aed" }, { key: "scale", label: "缩放", type: "number", defaultValue: 1, min: 0.2, max: 3, step: 0.1 }]（type: number/string/boolean/color/select）',
              },
              edits: {
                type: 'array',
                minItems: 1,
                maxItems: 50,
                description:
                  '修改既有文件时的顺序精确替换列表（与 text 二选一，expected_hash 不能为 null）；请先 vw_composition_read view="source" 核对原文',
                items: {
                  type: 'object',
                  properties: {
                    old_text: { type: 'string', description: '原文件中的唯一精确片段（非空）' },
                    new_text: { type: 'string', description: '替换为的新文本' },
                  },
                  required: ['old_text', 'new_text'],
                  additionalProperties: false,
                },
              },
            },
            required: ['path', 'expected_hash'],
            additionalProperties: false,
          },
        },
      },
      required: ['patch_id', 'observation_id', 'expected_hash', 'files'],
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
        if (typeof args.observation_id !== 'string' || !args.observation_id.trim()) {
          return fail(
            'bad_request',
            'observation_id 必填：请先对目标合成调用 vw_composition_read 取得 observation_id',
          );
        }
        if (typeof args.expected_hash !== 'string' || !args.expected_hash.trim()) {
          return fail(
            'bad_request',
            'expected_hash 必填：请先对目标合成调用 vw_composition_read 取得 document_hash',
          );
        }
        if (args.scope !== undefined && args.scope !== 'instance' && args.scope !== 'shared') {
          return fail('bad_request', 'scope 只能是 instance 或 shared');
        }
        let instanceSteps: InstanceStep[] | null = null;
        if (args.instance_path !== undefined) {
          const parsedIp = validateInstancePathInput(args.instance_path);
          if (parsedIp.error) return parsedIp.error;
          instanceSteps = parsedIp.steps;
        }
        if (args.layer_id !== undefined && typeof args.layer_id !== 'string') {
          return fail('bad_request', 'layer_id 必须是字符串');
        }
        if (
          typeof args.layer_id === 'string' &&
          args.layer_id.trim() &&
          !validCompositionId(args.layer_id.trim())
        ) {
          return fail('bad_request', 'layer_id 无效');
        }
        if (args.source_id !== undefined && typeof args.source_id !== 'string') {
          return fail('bad_request', 'source_id 必须是字符串');
        }
        if (
          typeof args.source_id === 'string' &&
          args.source_id.trim() &&
          !validCompositionId(args.source_id.trim())
        ) {
          return fail('bad_request', 'source_id 无效');
        }
        if (
          args.export_name !== undefined &&
          (typeof args.export_name !== 'string' ||
            (args.export_name.trim() && !EXPORT_NAME_RE.test(args.export_name.trim())))
        ) {
          return fail('bad_request', 'export_name 必须是合法导出标识符');
        }
        if (args.props !== undefined) {
          if (!isPlainObj(args.props)) return fail('bad_request', 'props 必须是对象');
          const pe = validateJsonValueShape(args.props, 'props');
          if (pe) return pe;
        }
        if (args.create_layer !== undefined) {
          const clErr = validateCreateLayerShape(args.create_layer);
          if (clErr) return clErr;
        }
        const scope = args.scope === 'shared' ? 'shared' : 'instance';
        const filesValidation = validateSourceFilesInput(args.files);
        if (!filesValidation.ok) return filesValidation.error;
        const parsedFiles = filesValidation.files;
        const hasSourceId = typeof args.source_id === 'string' && !!args.source_id.trim();
        const hasLayerId = typeof args.layer_id === 'string' && !!args.layer_id.trim();
        if (
          !hasSourceId &&
          !hasLayerId &&
          !instanceSteps &&
          !parsedFiles.some((f) => isCodeEntryExt(f.path))
        ) {
          return fail(
            'bad_request',
            `源码入口须为 .ts/.tsx/.js/.jsx/.mjs 文件：${parsedFiles[0].path}`,
          );
        }

        const digest = contentHash(
          stableJson({
            tool: 'vw_composition_source',
            path: rawPath,
            instance_path: instanceSteps ?? null,
            layer_id: args.layer_id ?? null,
            source_id: args.source_id ?? null,
            scope,
            export_name: args.export_name ?? null,
            props: args.props ?? null,
            create_layer: args.create_layer ?? null,
            files: args.files,
          }),
        );
        const replay = checkIdempotency(projectRoot, patchId, digest, exec);
        if (replay) return { ok: true, text: replay };

        const extraWrites = new Set<string>();
        const authorize = authorizeFor(projectRoot, exec, extraWrites);
        const resolved = resolveEntryForRead(projectRoot, rawPath, authorize);
        if (!resolved.entry) return fail('unbound_root', '项目尚未绑定作品根合成');
        const entry = resolved.entry;
        if (!instanceSteps) authorize(entry, 'write');

        const verified = verifyWritableBaseline(projectRoot, entry, args, exec, authorize);

        lease = verified.lease;
        const beforeSnap = verified.snapshot;
        let targetComp = entry;
        let targetCompExpected: string | null = beforeSnap.hash;
        let doc = beforeSnap.document;
        let preChanges: CompositionChange[] = [];
        let forkedSubComps: string[] = [];
        let forkedOrigins = new Map<string, string>();
        let isForkedSubComp = false;
        let sourceComp = entry;
        let targetLayer: CompositionLayer | null = null;

        if (instanceSteps) {
          const inst = resolveInstanceChainAndFork(
            projectRoot,
            entry,
            instanceSteps,
            scope,
            authorize,
            extraWrites,
            lease.instanceHashes,
            ctx.core,
          );
          targetComp = inst.targetComp;
          targetCompExpected = inst.targetExpectedHash;
          doc = inst.targetDoc;
          preChanges = inst.preChanges;
          forkedSubComps = inst.forkedSubComps;
          forkedOrigins = inst.forkedOrigins;
          isForkedSubComp = inst.isForkedSubComp;
          sourceComp = inst.sourceComp;
          if (
            typeof args.layer_id === 'string' &&
            args.layer_id.trim() &&
            args.layer_id.trim() !== inst.targetLayer.id
          ) {
            return fail(
              'bad_request',
              `layer_id（${args.layer_id}）与 instance_path 末步图层（${inst.targetLayer.id}）不一致`,
            );
          }
          if (inst.targetLayer.children) {
            return fail('invalid_command', `图层「${inst.targetLayer.id}」是组，不能直接绑定源码`);
          }
          targetLayer = inst.targetLayer;
        } else if (typeof args.layer_id === 'string' && args.layer_id.trim()) {
          const found = findLayer(doc, args.layer_id.trim());
          if (!found) return fail('not_found', `找不到图层：${args.layer_id}`);
          if (found.layer.children)
            return fail('invalid_command', `图层「${args.layer_id}」是组，不能直接绑定源码`);
          targetLayer = found.layer;
        }

        const canRead = canReadWith(authorize);
        const stagedOverrides: Record<string, string> = {};
        const existingDiskHashes = new Map<string, string | null>();
        const normFiles: Array<{ path: string; expected: string | null; text: string }> = [];
        const deferredCreates: Array<{ path: string; expected: string | null; text: string }> = [];
        for (const f of parsedFiles) {
          if (!canRead(f.path)) {
            if (f.expected !== null) {
              authorize(f.path, 'read');
            }
            const resolved = { path: f.path, expected: f.expected, text: f.text ?? '' };
            normFiles.push(resolved);
            deferredCreates.push(resolved);
            stagedOverrides[f.path] = resolved.text;
            continue;
          }
          const abs = contentPath(projectRoot, f.path, 'read', authorize);
          const diskBytes = readBytes(abs, MAX_SOURCE_FILE_BYTES);
          const diskHash = diskBytes ? contentHash(diskBytes) : null;
          if (diskHash !== f.expected) {
            lease.checkDrift();
            return fail(
              'revision_conflict',
              `源码文件在读取后已变化：${f.path}（期望 ${f.expected ?? 'null'}，当前 ${diskHash ?? 'null'}）`,
            );
          }
          let nextText: string;
          if (f.edits !== undefined) {
            if (!diskBytes) {
              return fail('missing_source', `源码文件不存在：${f.path}`);
            }
            const diskText = diskBytes.toString('utf8');
            if (!Buffer.from(diskText).equals(diskBytes)) {
              return fail('invalid_source', `源码不是 UTF-8：${f.path}`);
            }
            const applied = applySourceEdits(f.path, diskText, f.edits);
            if (!applied.ok) return applied.error;
            if (Buffer.byteLength(applied.text, 'utf8') > MAX_SOURCE_FILE_BYTES) {
              return fail('source_budget', `源码文件超过 4 MiB 上限：${f.path}`);
            }
            nextText = applied.text;
          } else {
            nextText = f.text ?? '';
          }
          existingDiskHashes.set(assetKey(f.path), diskHash);
          stagedOverrides[f.path] = nextText;
          normFiles.push({ path: f.path, expected: f.expected, text: nextText });
        }

        let sourceId =
          typeof args.source_id === 'string' && args.source_id.trim() ? args.source_id.trim() : '';
        if (!sourceId && targetLayer?.source) sourceId = targetLayer.source;
        const existingSource =
          sourceId && doc.sources[sourceId]?.kind === 'code'
            ? (doc.sources[sourceId] as Extract<CompositionSource, { kind: 'code' }>)
            : null;

        let entryCodePath = existingSource ? normalizePosix(existingSource.path) : '';
        if (!entryCodePath) {
          const matchedSource = Object.entries(doc.sources).find(
            ([, s]) =>
              s.kind === 'code' && normFiles.some((f) => assetKey(f.path) === assetKey(s.path)),
          );
          if (matchedSource) {
            if (!sourceId) sourceId = matchedSource[0];
            entryCodePath = normalizePosix(matchedSource[1].path);
          } else {
            const firstCode = normFiles.find((f) => isCodeEntryExt(f.path)) || normFiles[0];
            entryCodePath = firstCode.path;
          }
        }
        if (!isCodeEntryExt(entryCodePath)) {
          return fail('bad_request', `源码入口须为 .ts/.tsx/.js/.jsx/.mjs 文件：${entryCodePath}`);
        }
        const exportName =
          typeof args.export_name === 'string' && args.export_name.trim()
            ? args.export_name.trim()
            : existingSource?.export || 'default';

        // 确认传入的新建文件确实位于目标源码的静态依赖闭包内，防止借道写入无关文件。
        const provenance = readProvenance(projectRoot, ctx.core);
        const explicitOwnersByKey = collectExplicitCodeOwners(projectRoot);
        const sourceTier = makeCompositionTier(
          provenance,
          explicitOwnersByKey,
          targetComp,
          explicitCodeKeysOf(doc),
          isForkedSubComp && sourceComp ? [sourceComp] : [],
        );
        const stagedClosure = collectCodeClosure(
          projectRoot,
          entryCodePath,
          stagedOverrides,
          canRead,
          sourceTier,
        );
        const stagedClosureKeys = new Set([...stagedClosure].map(assetKey));
        for (const f of deferredCreates) {
          if (!stagedClosureKeys.has(assetKey(f.path))) {
            return fail(
              'invalid_revision',
              `新增文件 ${f.path} 未被源码入口 ${entryCodePath} 引用`,
            );
          }
          const abs = contentPath(projectRoot, f.path, 'read', () => {});
          const diskBytes = readBytes(abs, 4 * 1024 * 1024);
          if (diskBytes) {
            authorize(f.path, 'read');
            return fail(
              'revision_conflict',
              `源码文件在读取后已变化：${f.path}（期望 null，当前已存在）`,
            );
          }
          existingDiskHashes.set(assetKey(f.path), null);
          extraWrites.add(f.path);
        }
        for (const f of normFiles) {
          if (existingDiskHashes.get(assetKey(f.path)) === null && !extraWrites.has(f.path)) {
            if (!stagedClosureKeys.has(assetKey(f.path))) {
              return fail(
                'invalid_revision',
                `新增文件 ${f.path} 未被源码入口 ${entryCodePath} 引用`,
              );
            }
            extraWrites.add(f.path);
          }
        }

        // 盘点项目内全部合成对 modifiedPaths 的引用情况，确保实例分叉 vs 共享修改的边界清晰。
        const modifiedKeys = new Set(normFiles.map((f) => assetKey(f.path)));
        const { paths, truncated } = listProjectCompositions(projectRoot);
        if (truncated && scope === 'shared')
          return fail('scan_truncated', '无法核对全部共享引用方');
        const allCompPaths = [...new Set([targetComp, ...paths])];
        const externalConsumers: Array<{ comp: string; layers: string[] }> = [];
        const docs = createCompositionDocuments(projectRoot, () => {}, ctx.core);
        for (const compPath of allCompPaths) {
          if (assetKey(compPath) === assetKey(targetComp)) continue;
          try {
            const otherDoc = docs.read(compPath).document;
            const otherTier = makeCompositionTier(
              provenance,
              explicitOwnersByKey,
              compPath,
              explicitCodeKeysOf(otherDoc),
            );
            const hitSources = new Set<string>();
            for (const [sid, s] of Object.entries(otherDoc.sources)) {
              if (s.kind !== 'code') continue;
              const closure = collectCodeClosure(projectRoot, s.path, {}, undefined, otherTier);
              if ([...closure].some((p) => modifiedKeys.has(assetKey(p)))) hitSources.add(sid);
            }
            if (hitSources.size) {
              const hitLayers = [...collectLayers(otherDoc.layers).values()]
                .filter((x) => x.layer.source && hitSources.has(x.layer.source))
                .map((x) => x.layer.id);
              externalConsumers.push({ comp: compPath, layers: hitLayers });
            }
          } catch {
            /* 无关损坏文件不影响当前合成检查 */
          }
        }

        const internalClosureCache = new Map<string, Set<string>>();
        const closureOfSource = (sPath: string) => {
          const norm = normalizePosix(sPath);
          const k = assetKey(norm);
          if (!internalClosureCache.has(k))
            internalClosureCache.set(
              k,
              collectCodeClosure(projectRoot, norm, {}, canRead, sourceTier),
            );
          return internalClosureCache.get(k)!;
        };
        const sameEntryLayers = [...collectLayers(doc.layers).values()]
          .filter(({ layer }) => {
            if (!layer.source) return false;
            const src = doc.sources[layer.source];
            if (!src || src.kind !== 'code') return false;
            return [...closureOfSource(src.path)].some((p) => modifiedKeys.has(assetKey(p)));
          })
          .map((x) => x.layer.id);

        const sharedElsewhere =
          truncated ||
          externalConsumers.length > 0 ||
          (targetLayer
            ? sameEntryLayers.some((id) => id !== targetLayer.id)
            : sameEntryLayers.length > 1);
        const commands: CompositionCommand[] = [];
        const changes: CompositionChange[] = [...preChanges];
        let finalDoc = structuredClone(doc);

        if (sharedElsewhere && scope === 'instance') {
          if (!targetLayer) {
            return fail(
              'shared_source',
              '目标源码被多个图层或其它合成共用：请提供 layer_id 以只为当前实例派生副本，或显式传 scope: "shared" 同步修改全部引用方',
            );
          }
          const tag = targetLayer.id;
          const reserved = new Set<string>(normFiles.map((f) => assetKey(f.path)));
          const forkMap = new Map<string, string>();
          const fileMap = new Map(normFiles.map((f) => [assetKey(f.path), f]));

          // 只要是已有共享文件被修改，先为其分配独立副本，再把沿静态依赖链依赖它的祖先模块一并分叉。
          for (const f of normFiles) {
            if (truncated || f.expected !== null) {
              const forked = allocateForkPath(projectRoot, f.path, tag, reserved);
              forkMap.set(assetKey(f.path), forked);
              extraWrites.add(forked);
            }
          }
          const stagedSet = new Set(Object.keys(stagedOverrides).map(assetKey));
          const entryCodeKey = assetKey(entryCodePath);
          const allMods = [
            ...collectCodeClosure(projectRoot, entryCodePath, stagedOverrides, canRead, sourceTier),
          ];
          let expanded = true;
          while (expanded) {
            expanded = false;
            for (const mod of allMods) {
              const modKey = assetKey(mod);
              if (forkMap.has(modKey) || existingDiskHashes.get(modKey) === null) continue;
              const modOverride = fileMap.get(modKey)?.text;
              const deps = parseRelativeImportsSafe(
                projectRoot,
                mod,
                modOverride,
                stagedSet,
                canRead,
                sourceTier,
              );
              if (modKey === entryCodeKey || deps.some((d) => forkMap.has(assetKey(d)))) {
                const forked = allocateForkPath(projectRoot, mod, tag, reserved);
                forkMap.set(modKey, forked);
                extraWrites.add(forked);
                if (!fileMap.has(modKey)) {
                  const origBytes = readBytes(
                    contentPath(projectRoot, mod, 'read', authorize),
                    4 * 1024 * 1024,
                  );
                  if (!origBytes) return fail('missing_source', `依赖源码不存在：${mod}`);
                  fileMap.set(modKey, {
                    path: mod,
                    expected: contentHash(origBytes),
                    text: origBytes.toString('utf8'),
                  });
                }
                expanded = true;
              }
            }
          }

          const finalEntryPath = forkMap.get(entryCodeKey) || entryCodePath;
          for (const [origKey, forkedPath] of forkMap) {
            const item = fileMap.get(origKey)!;
            const rewritten = rewriteRelativeImports(
              item.text,
              item.path,
              forkMap,
              projectRoot,
              canRead,
              sourceTier,
            );
            changes.push({ path: forkedPath, expected: null, text: rewritten });
          }
          for (const f of normFiles) {
            if (!forkMap.has(assetKey(f.path))) {
              const rewritten = rewriteRelativeImports(
                f.text,
                f.path,
                forkMap,
                projectRoot,
                canRead,
                sourceTier,
              );
              changes.push({ path: f.path, expected: f.expected, text: rewritten });
            }
          }

          const newSourceId = allocateUniqueSourceId(finalDoc, `${sourceId || 'code'}_${tag}`);
          commands.push({
            op: 'source',
            id: newSourceId,
            value: { kind: 'code', path: finalEntryPath, export: exportName },
          });
          commands.push({
            op: 'update',
            id: targetLayer.id,
            patch: {
              source: newSourceId,
              ...(args.props !== undefined
                ? { props: args.props as Record<string, JsonValue> }
                : {}),
            },
          });
          finalDoc = applyCompositionCommands(finalDoc, commands);
          changes.push({
            path: targetComp,
            expected: targetCompExpected,
            text: JSON.stringify(finalDoc, null, 2) + '\n',
          });
        } else {
          if (sharedElsewhere && scope === 'shared') {
            for (const ext of externalConsumers) authorize(ext.comp, 'write');
          }
          for (const f of normFiles) {
            authorize(f.path, 'write');
            changes.push({ path: f.path, expected: f.expected, text: f.text });
          }

          let docChanged = false;
          if (!sourceId)
            sourceId = allocateUniqueSourceId(
              finalDoc,
              path.posix.basename(entryCodePath, path.posix.extname(entryCodePath)),
            );
          if (
            !existingSource ||
            assetKey(existingSource.path) !== assetKey(entryCodePath) ||
            existingSource.export !== exportName
          ) {
            commands.push({
              op: 'source',
              id: sourceId,
              value: { kind: 'code', path: entryCodePath, export: exportName },
            });
            docChanged = true;
          }
          if (args.create_layer && !targetLayer) {
            const cl = args.create_layer as CreateLayerInput;
            const layerId = cl.id ? String(cl.id) : `l_${crypto.randomBytes(4).toString('hex')}`;
            const newLayer: CompositionLayer = {
              id: layerId,
              name:
                String(cl.name || '').trim() ||
                path.posix.basename(entryCodePath, path.posix.extname(entryCodePath)),
              time: cl.time,
              ...(cl.transform !== undefined ? { transform: cl.transform as LayerTransform } : {}),
              ...(args.props !== undefined
                ? { props: args.props as Record<string, JsonValue> }
                : {}),
              source: sourceId,
            };
            commands.push({
              op: 'insert',
              layer: newLayer,
              ...(cl.parent !== undefined ? { parent: cl.parent } : {}),
              ...(cl.index !== undefined ? { index: cl.index } : {}),
            });
            docChanged = true;
          } else if (targetLayer && (targetLayer.source !== sourceId || args.props !== undefined)) {
            commands.push({
              op: 'update',
              id: targetLayer.id,
              patch: {
                ...(targetLayer.source !== sourceId ? { source: sourceId } : {}),
                ...(args.props !== undefined
                  ? { props: args.props as Record<string, JsonValue> }
                  : {}),
              },
            });
            docChanged = true;
          }
          if (docChanged || isForkedSubComp) {
            if (commands.length) finalDoc = applyCompositionCommands(finalDoc, commands);
            changes.push({
              path: targetComp,
              expected: targetCompExpected,
              text: JSON.stringify(finalDoc, null, 2) + '\n',
            });
          }

          if (sharedElsewhere && scope === 'shared' && externalConsumers.length) {
            const overrides = Object.fromEntries(changes.map((c) => [c.path, c.text]));
            const extCompileOptions = buildCompileBaselineOptions(
              projectRoot,
              changes,
              authorize,
              forkedOrigins,
              externalConsumers.map((x) => x.comp),
            );
            for (const ext of externalConsumers) {
              compileComposition(projectRoot, ext.comp, authorize, overrides, {
                ...extCompileOptions,
                storage: ctx.core,
              });
            }
          }
        }

        const cleanOtherBaselines = captureCleanBaselines(projectRoot, entry);
        const txId = txIdForPatch(patchId);
        const compileOptions = buildCompileBaselineOptions(
          projectRoot,
          changes,
          authorize,
          forkedOrigins,
          [entry],
        );
        const targets = [
          ...new Set([
            targetComp,
            ...changes.map((c) => c.path),
            ...(scope === 'shared' ? externalConsumers.map((c) => c.comp) : []),
          ]),
        ];
        const op = { version: 1 as const, patchId, digest, entry, txId, targets };
        const { receipt } = saveCompositionRevision(
          projectRoot,
          entry,
          txId,
          changes,
          authorize,
          {
            ...compileOptions,
            storage: ctx.core,
          },
          {
            observed: lease.instanceHashes,
            agentOp: {
              ...op,
              resultText: `已提交源码修订 ${txId}，请重新读取 ${entry}`,
            },
          },
        );
        lease?.commit();
        const afterAuthorize = authorizeFor(projectRoot, exec);
        const docsRead = createCompositionDocuments(projectRoot, afterAuthorize, ctx.core);
        const afterSnap = docsRead.read(entry);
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
        refreshCleanBaselines(projectRoot, cleanOtherBaselines, receipt.hashes);
        if (typeof core.resolveStateDir === 'function' && core.recordCompEdit) {
          try {
            const stateDir = core.resolveStateDir(projectRoot);
            core.recordCompEdit(stateDir, targetComp);
            if (entry !== targetComp) core.recordCompEdit(stateDir, entry);
            for (const ext of externalConsumers) core.recordCompEdit(stateDir, ext.comp);
          } catch {
            /* ignore */
          }
        }

        core.push('changed', {
          dir: projectRoot,
          files: Object.keys(receipt.hashes),
          reason: 'composition-source',
        });
        const nextObs = issueObs(projectRoot, entry, afterSnap.hash, afterCodes, exec);
        const impacted =
          scope === 'shared' && externalConsumers.length
            ? `\n共享修改影响范围：${[
                `${targetComp}（图层 ${sameEntryLayers.join('、') || '新建'}）`,
                ...externalConsumers.map(
                  (x) => `${x.comp}（图层 ${x.layers.join('、') || '未知'}）`,
                ),
              ].join('；')}`
            : '';
        const forkedNote =
          (sharedElsewhere && scope === 'instance') || forkedSubComps.length
            ? `（已自动为当前图层派生独立源码副本${forkedSubComps.length ? `，含子合成 ${forkedSubComps.join('、')}` : ''}，未改动共享原件）`
            : '';
        const savedEntryFile =
          normFiles.find((f) => assetKey(f.path) === assetKey(entryCodePath)) ||
          normFiles.find((f) => isCodeEntryExt(f.path));
        const savedCodeText = savedEntryFile?.text ?? '';
        const savedCodePath = savedEntryFile?.path ?? entryCodePath;
        const recognizedParams = savedCodeText
          ? extractExposedParamsFromSource(savedCodePath, savedCodeText)
          : [];
        const undeclaredHint =
          !recognizedParams.length && savedCodeText
            ? detectUndeclaredPropsHint(savedCodePath, savedCodeText) || args.props !== undefined
            : false;
        const paramsStatusLine = recognizedParams.length
          ? `\n已识别公开参数（${recognizedParams.length}）：${recognizedParams.map((p) => `${p.key}(${p.type})`).join('、')}`
          : undeclaredHint
            ? '\n提示：检测到组件声明了 props/defaultProps，但未导出 exposedParams 或 // @vw-param，属性面板将不会显示可调参数；如需开放参数请导出 export const exposedParams = [{ key, label, type, defaultValue }]。'
            : '';
        const largeFiles = normFiles.filter(
          (f) => Buffer.byteLength(f.text, 'utf8') > SOURCE_SPLIT_HINT_BYTES,
        );
        const sizeHintLine = largeFiles.length
          ? `\n提示：${largeFiles.map((f) => f.path).join('、')} 超过 4KB；建议后续改用 edits 局部替换，或拆分为 <= 3KB 的独立模块再相对导入。`
          : '';
        const summary = [
          `已保存源码修订 ${Object.keys(receipt.hashes).join('、')}${forkedNote}${impacted}${paramsStatusLine}${sizeHintLine}`,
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
