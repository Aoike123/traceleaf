import { findLayer } from '../../../shared/document.ts';
import type { Composition } from '../../../shared/document.ts';
import { layerTime } from '../../../shared/clock.ts';
import { compositionAt, locateCompositionTarget } from '../../../shared/graph.ts';
import { createCompositionDocuments } from '../../storage/documents.ts';
import { contentHash, contentPath, readBytes } from '../../storage/files.ts';
import {
  collectExplicitCodeOwners,
  makeCompositionTier,
  readProvenance,
} from '../../compile/provenance.ts';
import {
  extractExposedParamsForDocument,
  extractNestedExposedParamsForDocument,
} from '../../compile/exposed-params.ts';
import { buildRuntimeContractText } from '../../compile/runtime-contract.ts';
import type { CompExecContext } from '../../types.ts';
import {
  collectCodeClosure,
  collectCodeHashes,
  formatCompositionDiff,
  summarizeLayerTree,
} from './code-graph.ts';
import { wsProp } from './schemas.ts';
import { validateInstancePathInput } from './validators.ts';
import {
  assetKey,
  canReadWith,
  cap,
  TEXT_BUDGET,
  collectLayers,
  explicitCodeKeysOf,
  fail,
  normalizePosix,
  stableJson,
  toToolFail,
} from './types.ts';

import type { EditingContext, ObservationLease } from '../agent-tools.ts';

export function createReadTools(ctx: EditingContext) {
  const {
    accepted,
    assertAuthorizedSubagent,
    authorizeFor,
    baselineKey,
    hasUnacknowledgedChange,
    issueObs,
    resolveDir,
    resolveEntryForRead,
    takeObs,
  } = ctx;

  return [
    {
      name: 'vw_composition_read',
      group: 'look',
      guideName: 'vw_composition_*',
      guide:
        '操作根/子合成与原生源码：先 vw_composition_read 拿 document_hash 与 observation_id；首次编写 TSX 前先传 view="runtime" 查运行时契约与模板；外部改动后先 vw_composition_ack 接纳再写；结构、素材入层与图层 props 用 vw_composition_patch（新建根合成传 ensure_root: true），原生 TSX/GLSL 源码用 vw_composition_source（改既有源码优先 view="source" 后用 edits 局部替换；公开参数须导出 export const exposedParams = [...] 或 // @vw-param），跨文件回退用 vw_composition_undo。',
      description:
        '读取作品根或子合成摘要、图层明细、嵌套实例局部时间/帧、原生源码分页或 TSX 沙盒运行时契约（view="runtime"）。',
      parameters: {
        type: 'object',
        properties: {
          ...wsProp,
          path: {
            type: 'string',
            description: '合成相对路径（*.composition.json）；省略则读取项目作品根合成',
          },
          view: {
            type: 'string',
            enum: ['summary', 'layers', 'instance', 'source', 'runtime'],
            description:
              'summary（默认）| layers | instance（嵌套路径换算）| source（源码分页）| runtime（TSX 沙盒运行时契约与模板）',
          },
          from: { type: 'number', description: 'view=layers 过滤起始秒' },
          to: { type: 'number', description: 'view=layers 过滤结束秒' },
          layer_ids: {
            type: 'array',
            items: { type: 'string' },
            description: 'view=layers 只看这些图层 id',
          },
          instance_path: {
            type: 'array',
            description: 'view=instance 必填：从当前合成出发的实例路径 [{composition, layer}]',
            items: {
              type: 'object',
              properties: { composition: { type: 'string' }, layer: { type: 'string' } },
              required: ['composition', 'layer'],
              additionalProperties: false,
            },
          },
          at: { type: 'number', description: 'view=instance 查询时间（当前合成秒数，缺省 0）' },
          source_id: { type: 'string', description: 'view=source 目标来源 id' },
          layer_id: { type: 'string', description: 'view=source 目标图层 id（可替代 source_id）' },
          module_path: {
            type: 'string',
            description: 'view=source 读取该源码静态依赖闭包内的相对模块路径',
          },
          offset: { type: 'integer', minimum: 0, description: 'view=source 字符偏移，缺省 0' },
          limit: {
            type: 'integer',
            minimum: 1,
            maximum: 24000,
            description: 'view=source 单页字符数，缺省 12000',
          },
        },
        additionalProperties: false,
      },
      async execute(args: Record<string, unknown>, exec: CompExecContext) {
        try {
          assertAuthorizedSubagent(
            exec,
            typeof args?.path === 'string' ? args.path : 'root',
            false,
          );
          const projectRoot = resolveDir(args.workspace, exec);
          const authorize = authorizeFor(projectRoot, exec);
          const view = typeof args.view === 'string' && args.view ? args.view : 'summary';
          if (view === 'runtime') {
            return { ok: true, text: buildRuntimeContractText() };
          }
          const resolved = resolveEntryForRead(projectRoot, args.path, authorize);
          if (!resolved.entry) {
            if (view !== 'summary')
              return fail(
                'unbound_root',
                '项目尚未绑定作品根合成；请先传 ensure_root: true 初始化，或传 path 读取子合成',
              );
            return { ok: true, text: resolved.unboundText! };
          }
          const entry = resolved.entry;
          const docs = createCompositionDocuments(projectRoot, authorize, ctx.core);
          return docs.consistent(() => {
            const snap = docs.read(entry);
            const doc = snap.document;
            const codeHashes = collectCodeHashes(
              projectRoot,
              doc,
              authorize,
              entry,
              readProvenance(projectRoot, ctx.core),
            );
            const instanceHashes = { [entry]: snap.hash };
            const obsId = issueObs(projectRoot, entry, snap.hash, codeHashes, exec, instanceHashes);
            const unacked = hasUnacknowledgedChange(projectRoot, entry, snap.hash, codeHashes);
            const loadedDocs = new Map<string, Composition>([[assetKey(entry), doc]]);
            const loadObservedDoc = (rel: string) => {
              const key = assetKey(rel);
              if (!loadedDocs.has(key)) {
                const child = docs.read(rel);
                instanceHashes[rel] = child.hash;
                loadedDocs.set(key, child.document);
              }
              return loadedDocs.get(key)!;
            };
            const lines = [
              `path ${entry}${resolved.isRoot ? ' [作品根]' : ''} · document_hash ${snap.hash} · observation_id ${obsId}`,
              ...(unacked
                ? ['⚠ 合成或关联源码在你上次认可之后被别人改过：先 vw_composition_ack 接纳，再写。']
                : []),
            ];

            if (view === 'summary') {
              const paramsInfo = extractExposedParamsForDocument(projectRoot, doc, authorize);
              const nestedParams = extractNestedExposedParamsForDocument(
                projectRoot,
                entry,
                doc,
                authorize,
              );
              lines.push(
                `合成 ${doc.id}「${doc.name}」 · ${doc.width}×${doc.height} · ${doc.fps} fps · ${doc.duration} s`,
              );
              const entries = Object.entries(doc.sources);
              lines.push(`来源（${entries.length}）：`);
              for (const [id, s] of entries) {
                const pList = paramsInfo.bySource[id];
                const paramTag = pList?.length
                  ? ` · exposedParams=[${pList.map((p) => `${p.key}:${p.type}`).join(', ')}]`
                  : '';
                const nestedList = s.kind === 'composition' ? nestedParams.bySource[id] : undefined;
                const nestedTag = nestedList?.length
                  ? ` · subExposedParams=[${nestedList.map((t) => `${t.compositionPath}#${t.layerId}(${t.params.map((p) => `${p.key}:${p.type}`).join(',')})`).join('; ')}]`
                  : '';
                const extra =
                  s.kind === 'code'
                    ? ` 导出 ${s.export} (${(codeHashes[normalizePosix(s.path)] || '缺失').slice(0, 12)})${paramTag}`
                    : nestedTag;
                lines.push(`  - ${id} [${s.kind}] ${s.path}${extra}`);
              }
              lines.push(`图层树（${collectLayers(doc.layers).size} 项）：`);
              lines.push(
                ...(doc.layers.length ? summarizeLayerTree(doc.layers, doc) : ['  （空）']),
              );
              return { ok: true, text: cap(lines.join('\n')) };
            }

            if (view === 'layers') {
              const paramsInfo = extractExposedParamsForDocument(projectRoot, doc, authorize);
              const nestedParams = extractNestedExposedParamsForDocument(
                projectRoot,
                entry,
                doc,
                authorize,
              );
              const from =
                args.from !== undefined && Number.isFinite(Number(args.from))
                  ? Number(args.from)
                  : -Infinity;
              const to =
                args.to !== undefined && Number.isFinite(Number(args.to))
                  ? Number(args.to)
                  : Infinity;
              const wantIds =
                Array.isArray(args.layer_ids) && args.layer_ids.length
                  ? new Set(args.layer_ids.map(String))
                  : null;
              const all = collectLayers(doc.layers);
              let count = 0;
              for (const [id, { layer, pathLabel }] of all) {
                if (wantIds && !wantIds.has(id)) continue;
                const end = layer.time.start + layer.time.duration;
                if (end <= from || layer.time.start >= to) continue;
                count++;
                const src = layer.source ? doc.sources[layer.source] : null;
                const srcDetail = src
                  ? `source=${layer.source} (${src.kind}:${src.path}${src.kind === 'code' ? `#${src.export} hash=${codeHashes[normalizePosix(src.path)] || 'none'}` : ''})`
                  : '组容器';
                lines.push(
                  `- ${id} 「${pathLabel}」 start=${layer.time.start}s dur=${layer.time.duration}s${layer.time.in !== undefined ? ` in=${layer.time.in}s` : ''}${layer.time.rate !== undefined ? ` rate=${layer.time.rate}` : ''}${layer.hidden ? ' [隐藏]' : ''} · ${srcDetail}`,
                );
                if (layer.transform)
                  lines.push(`    transform: ${JSON.stringify(layer.transform)}`);
                if (layer.props) {
                  const pJson = JSON.stringify(layer.props);
                  lines.push(
                    `    props: ${pJson.length > 400 ? `${pJson.slice(0, 400)}…` : pJson}`,
                  );
                }
                if (paramsInfo.byLayer[id]?.length) {
                  const epJson = JSON.stringify(paramsInfo.byLayer[id]);
                  lines.push(
                    `    exposedParams: ${epJson.length > 600 ? `${epJson.slice(0, 600)}…` : epJson}`,
                  );
                }
                if (nestedParams.byLayer[id]?.length) {
                  const subEpJson = JSON.stringify(nestedParams.byLayer[id]);
                  lines.push(
                    `    subExposedParams: ${subEpJson.length > 600 ? `${subEpJson.slice(0, 600)}…` : subEpJson}`,
                  );
                }
              }
              if (!count) lines.push('（没有匹配条件的图层）');
              return { ok: true, text: cap(lines.join('\n')) };
            }

            if (view === 'instance') {
              const parsedIp = validateInstancePathInput(args.instance_path);
              if (parsedIp.error) return parsedIp.error;
              const steps = parsedIp.steps;
              const at = args.at === undefined ? 0 : Number(args.at);
              if (!Number.isFinite(at)) return fail('bad_request', 'at 须为有限秒数');
              const loadDoc = loadObservedDoc;
              const located = locateCompositionTarget(entry, steps, loadDoc);
              let curTime = at;
              let active = at >= 0 && at < doc.duration;
              let compSeconds = at;
              for (let i = 0; i < steps.length; i++) {
                const step = steps[i];
                const stepDoc = loadDoc(step.composition);
                if (i === 0 || assetKey(step.composition) !== assetKey(steps[i - 1].composition)) {
                  compSeconds = curTime;
                  active = active && curTime >= 0 && curTime < stepDoc.duration;
                }
                const found = findLayer(stepDoc, step.layer)!;
                const lt = layerTime(found.layer, curTime);
                active = active && lt.active;
                curTime = lt.seconds;
              }
              let targetComp = located.composition;
              let targetFps = located.doc.fps;
              let targetCompSeconds = compSeconds;
              if (located.source?.kind === 'composition') {
                const childDoc = loadDoc(located.source.path);
                targetComp = located.source.path;
                targetFps = childDoc.fps;
                targetCompSeconds = curTime;
              }
              const r6 = (v: number) => Math.round(v * 1e6) / 1e6;
              const localFrame = r6(targetCompSeconds * targetFps);
              const canRead = canReadWith(authorize);
              const loadReadableDoc = (p: string): Composition => {
                const norm = normalizePosix(p);
                if (!canRead(norm)) {
                  return {
                    version: 1,
                    id: '_unreadable',
                    name: '',
                    width: 1,
                    height: 1,
                    fps: 30,
                    duration: 0,
                    sources: {},
                    layers: [],
                  };
                }
                return loadedDocs.get(assetKey(norm)) ?? docs.read(norm).document;
              };
              const activeLeaves =
                at >= 0 && at < doc.duration
                  ? compositionAt(entry, at, loadReadableDoc).filter(
                      (leaf) =>
                        leaf.target.length >= steps.length &&
                        steps.every(
                          (s, idx) =>
                            assetKey(leaf.target[idx].composition) === assetKey(s.composition) &&
                            leaf.target[idx].layer === s.layer,
                        ),
                    )
                  : [];
              lines.push(
                `实例路径：${steps.map((s) => `${s.composition}#${s.layer}`).join(' -> ')}`,
              );
              lines.push(`输入时间 at=${at}s · active=${active}`);
              lines.push(
                `所在合成：${located.composition}（${located.doc.fps} fps） · 目标图层：${located.layer.id}「${located.layer.name}」`,
              );
              if (located.source?.kind === 'composition') {
                lines.push(
                  `子合成：${targetComp}（${targetFps} fps） · local_seconds=${r6(targetCompSeconds)} · local_frame=${localFrame}`,
                );
              } else {
                lines.push(
                  `合成局部：${targetComp}（${targetFps} fps） · composition_seconds=${r6(compSeconds)} · composition_frame=${r6(compSeconds * located.doc.fps)} · layer_seconds=${r6(curTime)}`,
                );
              }
              const instParams = extractExposedParamsForDocument(
                projectRoot,
                located.doc,
                authorize,
              );
              if (instParams.byLayer[located.layer.id]?.length) {
                lines.push(
                  `exposedParams: ${JSON.stringify(instParams.byLayer[located.layer.id])}`,
                );
              }
              if (located.source?.kind === 'composition') {
                const nestedInst = extractNestedExposedParamsForDocument(
                  projectRoot,
                  located.composition,
                  located.doc,
                  authorize,
                );
                if (nestedInst.byLayer[located.layer.id]?.length) {
                  lines.push(
                    `subExposedParams: ${JSON.stringify(nestedInst.byLayer[located.layer.id])}`,
                  );
                }
              }
              lines.push(
                `该时间活跃叶层（${activeLeaves.length}）：${activeLeaves.map((x) => `${x.composition}#${x.layer.id}(frame=${r6(x.frame)})`).join('、') || '无'}`,
              );
              return { ok: true, text: cap(lines.join('\n')) };
            }

            if (view === 'source') {
              let targetEntry = entry;
              let targetDoc = doc;
              let sourceId =
                typeof args.source_id === 'string' && args.source_id.trim()
                  ? args.source_id.trim()
                  : '';
              if (Array.isArray(args.instance_path) && args.instance_path.length) {
                const { steps, error: ipErr } = validateInstancePathInput(args.instance_path);
                if (ipErr) return ipErr;
                const loadDoc = loadObservedDoc;
                const located = locateCompositionTarget(entry, steps, loadDoc);
                targetEntry = located.composition;
                targetDoc = located.doc;
                if (!located.layer.source)
                  return fail('invalid_source', `图层「${located.layer.id}」是组，没有源码来源`);
                if (!sourceId) sourceId = located.layer.source;
              }
              if (!sourceId && typeof args.layer_id === 'string' && args.layer_id.trim()) {
                const found = findLayer(targetDoc, args.layer_id.trim());
                if (!found)
                  return fail(
                    'not_found',
                    `找不到图层：${args.layer_id}（当前读取 ${targetEntry}；若图层在子合成内请传 path）`,
                  );
                if (!found.layer.source)
                  return fail('invalid_source', `图层「${args.layer_id}」是组，没有源码来源`);
                sourceId = found.layer.source;
              }
              if (!sourceId) {
                const codes = Object.entries(targetDoc.sources).filter(
                  ([, s]) => s.kind === 'code',
                );
                if (codes.length === 1) sourceId = codes[0][0];
                else return fail('bad_request', 'view=source 请指定 source_id 或 layer_id');
              }
              const src = targetDoc.sources[sourceId];
              if (!src || src.kind !== 'code')
                return fail('invalid_source', `来源 ${sourceId} 不是源码类型`);
              const offset = args.offset === undefined ? 0 : Number(args.offset);
              const limit = args.limit === undefined ? 12000 : Number(args.limit);
              if (
                !Number.isInteger(offset) ||
                offset < 0 ||
                !Number.isInteger(limit) ||
                limit < 1 ||
                limit > 24000
              ) {
                return fail('bad_request', 'offset 须 >= 0 且 limit 须为 1–24000 的整数');
              }
              const compTier = makeCompositionTier(
                readProvenance(projectRoot, ctx.core),
                collectExplicitCodeOwners(projectRoot),
                targetEntry,
                explicitCodeKeysOf(targetDoc),
              );
              const closure = collectCodeClosure(
                projectRoot,
                src.path,
                {},
                canReadWith(authorize),
                compTier,
              );
              const closureKeys = new Set([...closure].map(assetKey));
              let targetFile = normalizePosix(src.path);
              let sliceInfo: {
                path: string;
                export: string;
                hash: string;
                text: string;
                offset: number;
                next: number | null;
              };
              if (typeof args.module_path === 'string' && args.module_path.trim()) {
                targetFile = normalizePosix(args.module_path.trim());
                if (!closureKeys.has(assetKey(targetFile))) {
                  return fail(
                    'access_denied',
                    `模块 ${targetFile} 不在 ${src.path} 的静态依赖闭包内`,
                  );
                }
                const abs = contentPath(projectRoot, targetFile, 'read', authorize);
                const bytes = readBytes(abs, 4 * 1024 * 1024);
                if (!bytes) return fail('missing_source', `源码文件不存在：${targetFile}`);
                const fullText = bytes.toString('utf8');
                sliceInfo = {
                  path: targetFile,
                  export: src.export,
                  hash: contentHash(bytes),
                  text: fullText.slice(offset, offset + limit),
                  offset,
                  next: offset + limit < fullText.length ? offset + limit : null,
                };
              } else {
                sliceInfo = docs.source(targetEntry, sourceId, { offset, limit });
              }
              const srcParams = extractExposedParamsForDocument(projectRoot, targetDoc, authorize);
              const deps = [...closure].filter((p) => assetKey(p) !== assetKey(src.path));
              lines.push(
                `composition ${targetEntry} · source_id ${sourceId} · entry ${src.path} · export ${src.export}`,
              );
              const fileHeader = `file ${sliceInfo.path} · file_hash ${sliceInfo.hash} · offset ${sliceInfo.offset} · next `;
              const details = [];
              if (srcParams.bySource[sourceId]?.length)
                details.push(`exposedParams: ${JSON.stringify(srcParams.bySource[sourceId])}`);
              if (deps.length)
                details.push(`相对依赖（可用 module_path 分页读取）：${deps.join('、')}`);
              // Bound optional metadata too, so even a large module graph leaves room for source.
              const prefix = lines.join('\n') + '\n' + fileHeader;
              const reserved = Math.max(3, String(offset + sliceInfo.text.length).length);
              const metadataBudget =
                TEXT_BUDGET - prefix.length - reserved - 7 - Math.min(1000, sliceInfo.text.length);
              const allDetails = details.join('\n');
              const metadata =
                allDetails.length <= metadataBudget
                  ? allDetails
                  : allDetails.slice(0, Math.max(0, metadataBudget - 1)) + '…';
              const separator = (metadata ? '\n' + metadata : '') + '\n---\n';
              const remaining = TEXT_BUDGET - prefix.length - reserved - separator.length;
              if (remaining < 1) return fail('source_budget', '源码页元数据超过输出上限');
              const body = sliceInfo.text.slice(0, remaining);
              const next =
                body.length < sliceInfo.text.length ? offset + body.length : sliceInfo.next;
              return { ok: true, text: prefix + (next ?? 'EOF') + separator + body };
            }

            return fail('bad_request', `未知 view：${view}`);
          });
        } catch (error: unknown) {
          return toToolFail(error, typeof args?.path === 'string' ? args.path : undefined);
        }
      },
    },
    {
      name: 'vw_composition_ack',
      group: 'look',
      guide:
        '当读/写提示外部改动需接纳时，先 vw_composition_read 看清改动，再传返回的 observation_id 调用本工具刷新基线，最后继续 patch/source。',
      description:
        '接纳人工或外部会话对合成或源码的修改，输出差异摘要并签发新 observation_id；未先 read 看清则不能 ack。',
      parameters: {
        type: 'object',
        properties: {
          ...wsProp,
          path: { type: 'string', description: '合成相对路径；省略则使用作品根合成' },
          observation_id: {
            type: 'string',
            description: '最近一次 vw_composition_read 返回的 observation_id',
          },
        },
        required: ['observation_id'],
        additionalProperties: false,
      },
      async execute(args: Record<string, unknown>, exec: CompExecContext) {
        let lease: ObservationLease | undefined;
        try {
          assertAuthorizedSubagent(
            exec,
            typeof args?.path === 'string' ? args.path : 'root',
            false,
          );
          const projectRoot = resolveDir(args.workspace, exec);
          const authorize = authorizeFor(projectRoot, exec);
          const resolved = resolveEntryForRead(projectRoot, args.path, authorize);
          if (!resolved.entry) return fail('unbound_root', '项目尚未绑定作品根合成');
          const entry = resolved.entry;
          const obs = takeObs(args.observation_id, projectRoot, entry, exec);
          lease = obs;
          const docs = createCompositionDocuments(projectRoot, authorize, ctx.core);
          const snap = docs.read(entry);
          const codeHashes = collectCodeHashes(
            projectRoot,
            snap.document,
            authorize,
            entry,
            readProvenance(projectRoot, ctx.core),
          );
          if (obs.docHash !== snap.hash || stableJson(obs.codeHashes) !== stableJson(codeHashes)) {
            obs.commit();
            return fail('stale_base', '合成或源码在刚读取后又变化了，请重新 vw_composition_read');
          }
          const key = baselineKey(projectRoot, entry);
          const prev = accepted.get(key);
          accepted.set(key, {
            entry,
            docHash: snap.hash,
            codeHashes,
            document: structuredClone(snap.document),
          });
          obs.commit();
          const nextObs = issueObs(
            projectRoot,
            entry,
            snap.hash,
            codeHashes,
            exec,
            obs.instanceHashes,
          );
          const headLine = `path ${entry} · document_hash ${snap.hash} · observation_id ${nextObs}`;
          if (
            !prev ||
            (prev.docHash === snap.hash && stableJson(prev.codeHashes) === stableJson(codeHashes))
          ) {
            return { ok: true, text: `没有需要接纳的外部改动。\n${headLine}` };
          }
          const diffs = formatCompositionDiff(
            prev.document,
            snap.document,
            prev.codeHashes,
            codeHashes,
          );
          return {
            ok: true,
            text: cap(
              [
                `已接纳外部改动（${diffs.length} 处），可继续按新基线修改：`,
                ...diffs,
                headLine,
              ].join('\n'),
            ),
          };
        } catch (error: unknown) {
          return toToolFail(error, typeof args?.path === 'string' ? args.path : undefined);
        } finally {
          lease?.release();
        }
      },
    },
  ];
}
