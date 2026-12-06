import fs from 'node:fs';
import path from 'node:path';
import {
  normalizeProviderJobState,
  providerRouteIds,
  type ProviderRuntime,
  type ProviderRuntimeArtifact,
} from '../../../../src/shared/provider-runtime.ts';
import {
  DEFAULT_DIR,
  FILE,
  MAX_IMPORT,
  SEP,
  categoryMetaOf,
  err,
  hex,
  split,
  text,
  type DiscoveredDefs,
  type GenerationDispatcher,
  type ProviderCapabilitiesView,
  type StaticToolDefinition,
  type ToolExecContext,
  type ToolResult,
} from './types.ts';
import type { GenerationStore } from './store.ts';
import type { GenerationRunner } from './runner.ts';

export interface DynamicToolSpec {
  def: Record<string, unknown>;
  cat: string;
  sig: string;
  modes?: string[];
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  Boolean(v && typeof v === 'object' && !Array.isArray(v));

function resolveJsonRef(
  ref: string,
  root: Record<string, unknown>,
): Record<string, unknown> | null {
  if (!ref.startsWith('#/')) return null;
  let cur: unknown = root;
  for (const rawSeg of ref.slice(2).split('/')) {
    const seg = rawSeg.replace(/~1/g, '/').replace(/~0/g, '~');
    if (!isObj(cur) || !(seg in cur)) return null;
    cur = cur[seg];
  }
  return isObj(cur) ? cur : null;
}

export function sanitizeDeepSeekFlatSchema(
  node: unknown,
  root?: Record<string, unknown>,
  seenRefs = new Set<string>(),
): Record<string, unknown> {
  if (!isObj(node)) return { type: 'object', properties: {} };
  const rootObj = root || node;
  let cur: Record<string, unknown> = { ...node };

  if (typeof cur.$ref === 'string') {
    const ref = cur.$ref;
    delete cur.$ref;
    if (!seenRefs.has(ref)) {
      seenRefs.add(ref);
      const target = resolveJsonRef(ref, rootObj);
      if (target) {
        const resolved = sanitizeDeepSeekFlatSchema(target, rootObj, seenRefs);
        cur = { ...resolved, ...cur };
      }
      seenRefs.delete(ref);
    }
  }

  delete cur.$defs;
  delete cur.definitions;

  if (Array.isArray(cur.allOf)) {
    const mergedProps: Record<string, unknown> = isObj(cur.properties) ? { ...cur.properties } : {};
    const mergedReq = new Set<string>(Array.isArray(cur.required) ? cur.required.map(String) : []);
    for (const part of cur.allOf) {
      const clean = sanitizeDeepSeekFlatSchema(part, rootObj, seenRefs);
      if (isObj(clean.properties)) Object.assign(mergedProps, clean.properties);
      if (Array.isArray(clean.required)) {
        for (const r of clean.required) mergedReq.add(String(r));
      }
      for (const [k, v] of Object.entries(clean)) {
        if (k === 'properties' || k === 'required') continue;
        if (cur[k] === undefined) cur[k] = v;
      }
    }
    delete cur.allOf;
    if (Object.keys(mergedProps).length) cur.properties = mergedProps;
    if (mergedReq.size) cur.required = [...mergedReq];
  }

  if (Object.hasOwn(cur, 'const')) {
    const val = cur.const;
    delete cur.const;
    if (!Array.isArray(cur.enum)) cur.enum = [val];
  }

  if (Array.isArray(cur.oneOf)) {
    const branches = cur.oneOf.map((b) => sanitizeDeepSeekFlatSchema(b, rootObj, seenRefs));
    delete cur.oneOf;
    const enumVals: unknown[] = [];
    const types: string[] = [];
    let allEnums = branches.length > 0;
    let allTypes = branches.length > 0;
    for (const b of branches) {
      if (Array.isArray(b.enum) && b.enum.length) enumVals.push(...b.enum);
      else allEnums = false;
      if (typeof b.type === 'string' && !b.properties) types.push(b.type);
      else allTypes = false;
    }
    if (allEnums && enumVals.length) {
      cur.enum = [...new Set(enumVals)];
      if (!cur.type && typeof enumVals[0] === 'string') cur.type = 'string';
    } else if (allTypes && types.length) {
      const uniq = [...new Set(types)];
      cur.type = uniq.length === 1 ? uniq[0] : uniq;
    } else if (branches.length) {
      cur.anyOf = branches;
    }
  }

  if (isObj(cur.properties)) {
    const nextProps: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(cur.properties)) {
      nextProps[k] = isObj(v) ? sanitizeDeepSeekFlatSchema(v, rootObj, seenRefs) : v;
    }
    cur.properties = nextProps;
  }
  if (isObj(cur.items)) {
    cur.items = sanitizeDeepSeekFlatSchema(cur.items, rootObj, seenRefs);
  }
  if (isObj(cur.additionalProperties)) {
    cur.additionalProperties = sanitizeDeepSeekFlatSchema(
      cur.additionalProperties,
      rootObj,
      seenRefs,
    );
  }
  if (Array.isArray(cur.anyOf)) {
    cur.anyOf = cur.anyOf.map((b) =>
      isObj(b) ? sanitizeDeepSeekFlatSchema(b, rootObj, seenRefs) : b,
    );
  }
  return cur;
}

export function buildDynamicToolSpecs(defs: DiscoveredDefs): Map<string, DynamicToolSpec> {
  const want = new Map<string, DynamicToolSpec>();
  const addProps = (
    schema: Record<string, unknown> | undefined,
    job: boolean,
  ): Record<string, unknown> => {
    const s = sanitizeDeepSeekFlatSchema(
      structuredClone(schema || { type: 'object', properties: {} }),
    );
    const rawProps =
      s.properties && typeof s.properties === 'object' && !Array.isArray(s.properties)
        ? (s.properties as Record<string, unknown>)
        : {};
    const nextProps: Record<string, unknown> = {
      ...rawProps,
      workspace: { type: 'string', description: '工作区绝对路径；缺省 = 当前会话的目录' },
    };
    if (job)
      nextProps.save_to = {
        type: 'string',
        description: `作品存到工作区的哪个文件夹（相对路径），缺省 ${DEFAULT_DIR}/`,
      };
    s.properties = nextProps;
    return s;
  };
  for (const [n, cap] of defs.canonical) {
    const def = {
      name: n,
      description: `${cap.description} 成功后作品自动存进工作区并在画布上建节点。`,
      parameters: addProps(cap.parametersSchema, true),
    };
    want.set(n, {
      def,
      cat: cap.category,
      modes: cap.modes,
      sig: JSON.stringify(def) + cap.category,
    });
  }
  for (const [n, cap] of defs.extras) {
    const def = {
      name: n,
      description: `${cap.description}${cap.job ? ' 成功后作品自动存进工作区并在画布上建节点。' : ''}`,
      parameters: addProps(cap.parametersSchema, cap.job),
    };
    want.set(n, {
      def,
      cat: cap.category,
      modes: cap.modes,
      sig: JSON.stringify(def) + cap.category,
    });
  }
  return want;
}

export interface GenerationToolsDeps {
  providers: ProviderRuntime;
  dispatcher?: GenerationDispatcher;
  store: GenerationStore;
  runner: GenerationRunner;
  capabilitiesOf: (dir?: string, fresh?: boolean) => Promise<ProviderCapabilitiesView>;
  rebuild: (fresh?: boolean) => Promise<void>;
  getDefs: () => DiscoveredDefs;
}

export function createGenerationTools({
  providers,
  dispatcher,
  store,
  runner,
  capabilitiesOf,
  rebuild,
  getDefs,
}: GenerationToolsDeps) {
  async function importMedia(
    args: Record<string, unknown>,
    exec: ToolExecContext,
  ): Promise<ToolResult> {
    const dir = await store.dirOf(args, exec);
    if (!['image', 'video'].includes(String(args.kind)))
      throw err(400, 'kind 只能是 image / video');
    const requestedPath = String(args.path || '');
    const abs = store.safeRel(
      dir,
      path.isAbsolute(requestedPath) ? path.relative(dir, requestedPath) : requestedPath,
    );
    const rel = path.relative(dir, abs).split(path.sep).join('/');
    const rec = dispatcher?.recordOf?.(exec?.agent);
    if (rec && !rec.scope.items.some((it) => it.asset === rel))
      throw err(403, `不在你的可读范围：${rel}`);
    const st = fs.statSync(abs, { throwIfNoEntry: false });
    if (!st?.isFile() || st.size <= 0 || st.size > MAX_IMPORT)
      throw err(400, `要导入的必须是工作区里非空、≤128 MiB 的文件：${rel}`);
    const kind = String(args.kind);
    const prev = (store.genData(dir).assets || []).find((a) => a.path === rel && a.kind === kind);
    const id = prev?.id || `${FILE}${SEP}asset_${hex()}`;
    if (!prev)
      store.record(dir, (g) => {
        g.assets!.push({ id, kind, path: rel, at: Date.now() });
        if (g.assets!.length > 1000) g.assets!.splice(0, g.assets!.length - 1000);
      });
    return {
      ok: true,
      text: `已登记：asset_id ${id}（${rel}，${(st.size / 1024).toFixed(0)} KB）。生成时传这个 id；提交时按需交给链上那家服务商，作品会从这个文件的节点连「派生」。`,
    };
  }

  async function describeSchemaRules(
    dir: string,
    providerId: string,
    operation: string,
    model?: string,
    modes?: string[],
  ): Promise<string[]> {
    if (!providers.resolveSchema) return [];
    const targets = modes?.length ? modes : [undefined];
    const lines: string[] = [];
    for (const mode of targets.slice(0, 4)) {
      try {
        const s = await providers.resolveSchema({ dir, providerId, operation, model, mode });
        if (!s) continue;
        const core = new Set(s.coreFields || []);
        const coreRules = (s.rules || []).filter((r) => core.has(r.key));
        const advRules = (s.rules || []).filter((r) => !core.has(r.key));
        const fmtRule = (r: { key: string; enum?: unknown[]; min?: number; max?: number }) =>
          `${r.key}${r.enum?.length ? `(${r.enum.join('/')})` : r.min !== undefined || r.max !== undefined ? `[${r.min ?? ''}..${r.max ?? ''}]` : ''}`;
        const tag = mode ? `[${mode}]` : '';
        if (coreRules.length)
          lines.push(`      ${operation}${tag} 核心：${coreRules.map(fmtRule).join('、')}`);
        if (advRules.length)
          lines.push(`      ${operation}${tag} 高级：${advRules.map(fmtRule).join('、')}`);
        if (s.providerOptionsSchema)
          lines.push(`      ${operation}${tag} 支持 providerOptions & strictParameters`);
      } catch {
        /* 忽略动态 schema 查询失败 */
      }
    }
    return lines;
  }

  async function listModels(
    args: Record<string, unknown>,
    exec: ToolExecContext,
  ): Promise<ToolResult> {
    const dir = await store.dirOf(args, exec);
    const summaryView = providers.providers(dir);
    const capsView = await capabilitiesOf(dir);
    const allCatIds = [
      ...new Set([
        ...Object.keys(summaryView.effective || {}),
        ...capsView.providers.flatMap((p) => p.categories || []),
        ...(providers.categories || []),
      ]),
    ];
    const cats = allCatIds
      .filter((id) =>
        args.category ? id === args.category : providerRouteIds(summaryView, id).length > 0,
      )
      .map(categoryMetaOf);
    if (!cats.length) {
      if (!args.category) {
        return {
          ok: true,
          configured: false,
          text: '尚未配置生图或视频服务商凭据。请前往项目设置配置服务商与 API key 后再查看可用模型。',
        };
      }
      throw err(400, `没有这一类：${args.category}`);
    }

    const lines: string[] = [];
    for (const c of cats) {
      const chainIds = providerRouteIds(summaryView, c.id);
      const chainProviders = chainIds
        .map((id) => summaryView.providers.find((p) => p.id === id))
        .filter((p): p is NonNullable<typeof p> => Boolean(p && !p.unavailable));
      lines.push(
        `【${c.label}】服务商链：${chainProviders.map((p) => p.label).join(' → ') || '没有配置'}`,
      );
      for (const p of chainProviders) {
        const capInfo = capsView.providers.find((x) => x.id === p.id);
        if (!capInfo) {
          const errMsg = capsView.errors.find((e) => e.providerId === p.id)?.message || '读取失败';
          lines.push(`  ［${p.label}］读取失败：${errMsg}`);
          continue;
        }
        const pref = summaryView.preferredModels?.[c.id];
        const chosen = String(
          (pref?.providerId === p.id ? pref.model : undefined) ||
            summaryView.effectiveModels?.[p.id]?.[c.id] ||
            '',
        ).trim();
        const allowAgent = chosen === providers.agentModelToken;
        const models = capInfo.models?.[c.id] || [];
        const current = allowAgent ? '' : chosen || models[0]?.id || '';
        const optionsDoc = capInfo.optionsDoc?.[c.id];
        const catCaps = capInfo.capabilities.filter((cap) => cap.category === c.id);
        const primaryOp = catCaps[0]?.operation;

        if (args.model && !allowAgent) {
          const m = models.find((x) => x.id === (current || args.model));
          const ruleLines = primaryOp
            ? await describeSchemaRules(
                dir,
                p.id,
                primaryOp,
                m?.id || current || undefined,
                catCaps[0]?.modes,
              )
            : [];
          return {
            ok: true,
            text: `［${p.label}］模型由用户在项目设置里选定：${current || '服务商默认'}${m?.note ? `（${m.note}）` : ''}\nagent 指定的「${args.model}」没有使用；要由助手自动选择，把项目的模型（或服务商默认模型）设为「由助手自动选择」。${optionsDoc ? `\noptions：${optionsDoc}` : ''}${ruleLines.length ? `\n${ruleLines.join('\n')}` : ''}`,
          };
        }
        if (args.model) {
          const m = models.find((x) => x.id === args.model);
          if (m) {
            const ruleLines = primaryOp
              ? await describeSchemaRules(dir, p.id, primaryOp, m.id, catCaps[0]?.modes)
              : [];
            return {
              ok: true,
              text: `［${p.label}］${m.id}：${m.note || ''}${optionsDoc ? `\noptions：${optionsDoc}` : ''}${ruleLines.length ? `\n${ruleLines.join('\n')}` : ''}`,
            };
          }
          continue;
        }

        const currentText = allowAgent ? '由助手自动选择（任务里指定）' : current || '服务商默认';
        lines.push(`  ［${p.label}］当前模型 ${currentText}`);
        for (const cap of catCaps.filter((x) => x.canonical)) {
          lines.push(
            `    ${cap.operation}${cap.modes?.length ? ` [${cap.modes.join('/')}]` : ''} 支持：${(cap.supportsFields || []).join('、')}`,
          );
          const ruleLines = await describeSchemaRules(
            dir,
            p.id,
            cap.operation,
            current || undefined,
            cap.modes,
          );
          lines.push(...ruleLines);
        }
        for (const cap of catCaps.filter((x) => !x.canonical)) {
          lines.push(`    专属工具 ${cap.operation}`);
        }
        if (allowAgent) {
          for (const m of models.slice(0, 8))
            lines.push(`    模型 ${m.id}${m.note ? `：${m.note}` : ''}`);
        } else {
          const m = models.find((x) => x.id === current);
          if (m?.note) lines.push(`    模型说明：${m.note}`);
        }
        if (optionsDoc) lines.push(`    options：${optionsDoc}`);
      }
    }
    if (args.model) throw err(404, `链上没有这个模型：${args.model}`);
    lines.push('带 model 查某个模型的说明 / 完整参数。');
    return { ok: true, text: lines.join('\n') };
  }

  async function browse(args: Record<string, unknown>, exec: ToolExecContext): Promise<ToolResult> {
    await rebuild().catch(() => {});
    const dir = await store.dirOf(args, exec);
    const summaryView = providers.providers(dir);
    const capsView = await capabilitiesOf(dir);

    const candidateIds = [
      ...new Set([
        ...Object.keys(summaryView.effective || {}),
        ...capsView.providers.flatMap((p) => p.categories || []),
        ...(providers.categories || []),
      ]),
    ];
    const avail = candidateIds
      .filter((catId) => {
        const chainIds = providerRouteIds(summaryView, catId);
        return chainIds.some((id) => {
          const p = capsView.providers.find((x) => x.id === id);
          return Boolean(p && p.capabilities.some((cap) => cap.category === catId));
        });
      })
      .map(categoryMetaOf);

    const chainLabels = (cat: string) =>
      providerRouteIds(summaryView, cat)
        .map((id) => summaryView.providers.find((p) => p.id === id)?.label || id)
        .join(' → ');

    if (!args.category) {
      if (!avail.length)
        return {
          ok: false,
          text: '还没有可用的生成能力：请先到右上角「设置 → 模型与服务商」配置服务商与密钥。',
        };
      return {
        ok: true,
        text: [
          '可用类别（传 category 查看工具和服务商链）：',
          ...avail.map((c) => `  ${c.id}：${c.label}——${c.summary}（${chainLabels(c.id)}）`),
        ].join('\n'),
      };
    }

    const c = avail.find((x) => x.id === args.category);
    if (!c) throw err(400, `没有这一类或没配服务商：${args.category}`);

    const defs = getDefs();
    const names = [
      ...[...defs.canonical.values()].filter((x) => x.category === c.id).map((x) => x.operation),
      ...[...defs.extras.values()].filter((x) => x.category === c.id).map((x) => x.operation),
    ];
    const out = [
      `「${c.label}」：${names.join('、')}。调用前用 vw_capabilities 的 open 操作打开所需工具。`,
      `服务商链：${chainLabels(c.id)}（前一家不可用时自动换下一家；不支持的字段会被忽略并告诉你，可用 strictParameters=true 严格校验）`,
      '流程：import_media 登记工作区里的参考素材 → 提交生成 → get_job 轮询（同步出图的会直接完成）；成功后作品自动存进工作区并在画布建节点（提示词写在节点上，从输入素材连「派生」）。同一件事重试用同一个 request_id。',
    ];
    if (args.schemas) {
      out.push(
        text(
          names.map((n) => {
            const cap = defs.canonical.get(n) || defs.extras.get(n);
            return {
              name: n,
              parameters: sanitizeDeepSeekFlatSchema(cap?.parametersSchema),
              ...(cap?.modes?.length ? { modes: cap.modes } : {}),
              ...(cap?.parameterRules?.length ? { parameterRules: cap.parameterRules } : {}),
              ...(cap?.providerOptionsSchema
                ? { providerOptionsSchema: cap.providerOptionsSchema }
                : {}),
            };
          }),
        ),
      );
    }
    return { ok: true, text: out.join('\n') };
  }

  async function getArtifact(
    args: Record<string, unknown>,
    exec: ToolExecContext,
  ): Promise<ToolResult> {
    const dir = await store.dirOf(args, exec);
    const artifactId = String(args.artifact_id || '');
    const requestedPath =
      typeof args.path === 'string' && args.path.trim() ? args.path.trim() : undefined;
    const { pid } = split(artifactId);
    const job = (store.genData(dir).jobs || []).find((j) => j.saved && artifactId in j.saved);
    if (!job) throw err(404, '这个项目没有此生成作品');
    const done = job.saved?.[artifactId];
    const local = done?.path ? store.safeRel(dir, done.path) : undefined;
    const available = !!local && (await store.validArtifact(local, done?.sha256));
    if (
      done?.phase === 'committed' &&
      !done.publication &&
      !done.error &&
      available &&
      (!requestedPath || store.safeRel(dir, requestedPath) === local)
    ) {
      return {
        ok: true,
        text: `已在工作区：${done.path}${done.node ? `（画布节点 ${done.node}）` : ''}`,
      };
    }
    if (
      done?.phase === 'committed' &&
      !done.publication &&
      !available &&
      !requestedPath &&
      !args.download
    )
      return {
        ok: false,
        text: `作品文件缺失或摘要不符：${done.path}；可用 download=true 尝试重新下载`,
      };

    const src = job.artifacts?.[artifactId];
    const providerId = job.provider || pid;
    if (
      (requestedPath && available) ||
      done?.publication ||
      done?.phase === 'downloaded' ||
      done?.phase === 'node_created' ||
      src?.url ||
      src?.remoteId ||
      store.hasStagedArtifact(dir, job.id, artifactId)
    ) {
      const art: ProviderRuntimeArtifact = {
        kind: (src?.kind as ProviderRuntimeArtifact['kind']) || 'file',
        mime: src?.mime,
        ext: src?.ext,
        url: src?.url,
        remoteId: src?.remoteId,
      };
      const s = await store.commitArtifact(dir, providerId, art, job, artifactId, requestedPath);
      if (s.error)
        return { ok: false, text: `取件未完成：${s.error}${s.path ? `（文件 ${s.path}）` : ''}` };
      return {
        ok: true,
        text: `已提交到工作区：${s.path}${s.node ? `（画布节点 ${s.node}）` : ''}`,
      };
    }
    throw err(
      404,
      done?.error ? `之前下载失败，临时链接可能已过期：${done.error}` : '找不到可恢复的作品来源',
    );
  }

  async function listJobs(
    args: Record<string, unknown>,
    exec: ToolExecContext,
  ): Promise<ToolResult> {
    const dir = await store.dirOf(args, exec);
    const limit = Math.min(50, typeof args.limit === 'number' ? args.limit : 10);
    const offset = typeof args.offset === 'number' ? args.offset : 0;
    const mine = (store.genData(dir).jobs || [])
      .slice()
      .reverse()
      .slice(offset, offset + limit)
      .map(
        (j) =>
          `${j.id}  ${normalizeProviderJobState(j.state)}  ${j.tool}  ${j.request_id || ''}  ${new Date(j.at).toISOString()}${Object.keys(j.saved || {}).length ? '  已存' : ''}`,
      );
    const out = mine.length ? ['这个工作区提交的：', ...mine] : ['这个工作区还没有提交过生成任务'];
    return { ok: true, text: out.join('\n') };
  }

  const wsProp = {
    workspace: { type: 'string', description: '工作区绝对路径；缺省 = 当前会话的目录' },
  };
  const staticTools: StaticToolDefinition[] = [
    {
      name: 'browse_media',
      role: 'main',
      group: 'gen',
      guide:
        '图像 / 视频都从这里开始：查看类别，再用 vw_capabilities 打开工具；参考素材先 import_media，提交后 get_job 轮询到成功，作品自动存进工作区、带提示词上画布并从参考连「派生」。别混用其它 MCP 的生成工具。',
      description:
        '生成能力（图像 / 视频）的入口。不带参数：列出可做的事和服务商链；带 category：列出这一类的工具；schemas=true 同时返回这些工具的参数定义。',
      parameters: {
        type: 'object',
        properties: { ...wsProp, category: { type: 'string' }, schemas: { type: 'boolean' } },
        additionalProperties: false,
      },
      execute: browse,
    },
    {
      name: 'list_media_models',
      description:
        '已配置分类在每个服务商上的默认模型、支持的字段、可选模型；带 model 返回该模型的说明 / 完整参数。不启动模型。',
      parameters: {
        type: 'object',
        properties: { ...wsProp, category: { type: 'string' }, model: { type: 'string' } },
        additionalProperties: false,
      },
      execute: listModels,
    },
    {
      name: 'import_media',
      description:
        '登记工作区里的一张图 / 一段视频作为生成的输入，返回 asset_id（file__asset_…）。path = 工作区相对路径。提交生成时按需交给服务商；作品会从它的节点连「派生」。',
      parameters: {
        type: 'object',
        properties: {
          ...wsProp,
          path: { type: 'string' },
          kind: { type: 'string', enum: ['image', 'video'] },
        },
        required: ['path', 'kind'],
        additionalProperties: false,
      },
      execute: importMedia,
    },
    {
      name: 'get_job',
      description:
        '查询一个任务，可短等待（wait_seconds ≤ 20）。成功时自动把作品存进工作区并在画布上建节点。',
      parameters: {
        type: 'object',
        properties: { ...wsProp, job_id: { type: 'string' }, wait_seconds: { type: 'number' } },
        required: ['job_id'],
        additionalProperties: false,
      },
      execute: runner.getJob,
    },
    {
      name: 'list_jobs',
      description: '列出这个工作区提交的生成任务（新的在前）。',
      parameters: {
        type: 'object',
        properties: { ...wsProp, offset: { type: 'integer' }, limit: { type: 'integer' } },
        additionalProperties: false,
      },
      execute: listJobs,
    },
    {
      name: 'cancel_job',
      description: '取消任务（各家支持程度不同：多数只能取消排队中的）。',
      parameters: {
        type: 'object',
        properties: { ...wsProp, job_id: { type: 'string' } },
        required: ['job_id'],
        additionalProperties: false,
      },
      execute: runner.cancelJob,
    },
    {
      name: 'get_artifact',
      description:
        '作品在工作区的位置；download=true 或给 path（工作区相对路径）时恢复/下载进工作区并建节点。',
      parameters: {
        type: 'object',
        properties: {
          ...wsProp,
          artifact_id: { type: 'string' },
          download: { type: 'boolean' },
          path: { type: 'string' },
        },
        required: ['artifact_id'],
        additionalProperties: false,
      },
      execute: getArtifact,
    },
  ];

  return { importMedia, listModels, browse, listJobs, getArtifact, staticTools };
}
