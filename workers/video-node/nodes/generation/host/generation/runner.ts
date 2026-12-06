import crypto from 'node:crypto';
import {
  normalizeProviderJobState,
  type ProviderCategory,
  type ProviderRuntime,
  type ProviderRuntimeArtifact,
  type ProviderRuntimeAssetInput,
  type ProviderRuntimeInvocation,
  type ProviderRuntimeJobResult,
} from '../../../../src/shared/provider-runtime.ts';
import {
  TERMINAL_STATES,
  err,
  errorMessage,
  hex,
  infoText,
  notesText,
  pinsOf,
  prefixDeep,
  resultNotes,
  savedText,
  split,
  text,
  type DiscoveredDefs,
  type GenerationJob,
  type SavedArtifact,
  type ToolExecContext,
  type ToolResult,
} from './types.ts';
import type { GenerationStore } from './store.ts';

export interface GenerationRunnerDeps {
  providers: ProviderRuntime & {
    cancel(
      req: Parameters<ProviderRuntime['cancel']>[0] & { signal?: AbortSignal },
      opts?: { signal?: AbortSignal },
    ): ReturnType<ProviderRuntime['cancel']>;
  };
  store: GenerationStore;
  getDefs: () => DiscoveredDefs;
  categoryOfTool: (name: string) => ProviderCategory | undefined;
  isJobTool: (name: string) => boolean;
}

function canonicalJson(input: unknown) {
  return JSON.stringify(input, (_key, value: unknown) => {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return value;
    const object = value as Record<string, unknown>;
    return Object.fromEntries(
      Object.keys(object)
        .sort()
        .map((key) => [key, object[key]]),
    );
  });
}

function pollDetails({ progress, jobId, artifacts }: ProviderRuntimeJobResult) {
  const outputs = artifacts?.map(({ data, ...meta }) =>
    data ? { ...meta, sha256: crypto.createHash('sha256').update(data).digest('hex') } : meta,
  );
  return {
    ...(progress != null && { progress }),
    ...(jobId && { remoteId: jobId }),
    ...(outputs && { outputs }),
  };
}

function deliveryResult(job: GenerationJob, detail = ''): ToolResult {
  const ids = [
    ...new Set([
      ...(job.artifactIds || []),
      ...Object.keys(job.artifacts || {}),
      ...Object.keys(job.saved || {}),
    ]),
  ];
  const failures = ids.filter(
    (id) =>
      job.saved?.[id]?.phase !== 'committed' || job.saved[id].error || job.saved[id].publication,
  );
  if (!ids.length || failures.length) {
    const reasons = failures.map(
      (id) => id + '：' + (job.saved?.[id]?.error || job.saved?.[id]?.phase || '缺少落盘记录'),
    );
    const retry = failures.map(
      (artifact_id) => 'get_artifact ' + JSON.stringify({ artifact_id, download: true }),
    );
    return {
      ok: false,
      text:
        '任务 ' +
        job.id +
        ' 本地交付未完成：' +
        (reasons.join('；') || '服务商没有返回作品') +
        '\n' +
        [...retry, 'get_job ' + JSON.stringify({ job_id: job.id })].join('；') +
        detail,
    };
  }
  return { ok: true, text: '任务 ' + job.id + '：succeeded' + savedText(job) + detail };
}

function terminalResult(job: GenerationJob, detail = notesText(job.notes)): ToolResult {
  const state = normalizeProviderJobState(job.state);
  return state === 'succeeded'
    ? deliveryResult(job, detail)
    : { ok: false, text: `任务 ${job.id}：${state}${job.error || ''}${detail}` };
}

function needsDeliveryPoll(job: GenerationJob) {
  if (normalizeProviderJobState(job.state) !== 'succeeded' || !job.handle) return false;
  if (!Object.keys(job.artifacts || {}).length && !Object.keys(job.saved || {}).length) return true;
  return (
    job.deliveryPending && job.artifactIds?.some((id) => job.saved?.[id]?.phase !== 'committed')
  );
}

export function createGenerationRunner({
  providers,
  store,
  getDefs,
  categoryOfTool,
  isJobTool,
}: GenerationRunnerDeps) {
  function buildInvocation(
    dir: string,
    tool: string,
    args0: Record<string, unknown>,
    rid: string | null,
    saveTo?: string,
  ): {
    invocation: ProviderRuntimeInvocation;
    inputAssetIds: string[];
    pinnedProvider?: string;
  } {
    const pins = pinsOf(args0);
    if (pins.size > 1)
      throw err(
        400,
        `参数里的 id 来自不同服务商（${[...pins].join('、')}）：一次任务只能用同一家的`,
      );
    const pinnedProvider = pins.size ? [...pins][0] : undefined;

    const assets: ProviderRuntimeAssetInput[] = [];
    const inputAssetIds: string[] = [];
    const addAsset = (rawId: unknown, role: ProviderRuntimeAssetInput['role']) => {
      if (typeof rawId !== 'string' || !rawId.trim())
        throw err(400, `素材 id 必须是字符串：${String(rawId)}`);
      const resolved = store.resolveAssetInput(dir, rawId, role);
      assets.push(resolved);
      inputAssetIds.push(rawId);
    };

    if (args0.first_frame_asset_id !== undefined && args0.first_frame_asset_id !== '')
      addAsset(args0.first_frame_asset_id, 'first_frame');
    if (args0.last_frame_asset_id !== undefined && args0.last_frame_asset_id !== '')
      addAsset(args0.last_frame_asset_id, 'last_frame');
    if (args0.reference_asset_ids !== undefined) {
      const refs = Array.isArray(args0.reference_asset_ids)
        ? args0.reference_asset_ids
        : [args0.reference_asset_ids];
      for (const r of refs) if (r !== undefined && r !== null && r !== '') addAsset(r, 'reference');
    }

    const isCanonical =
      getDefs().canonical.has(tool) || tool === 'generate_image' || tool === 'generate_video';
    const extraFields: Record<string, unknown> = {};
    if (!isCanonical) {
      for (const [k, v] of Object.entries(args0)) {
        if (
          [
            'request_id',
            'model',
            'options',
            'providerOptions',
            'strictParameters',
            'prompt',
            'negative_prompt',
          ].includes(k)
        )
          continue;
        extraFields[k] = v;
      }
    }

    const invocation: ProviderRuntimeInvocation = {
      dir,
      operation: tool,
      requestId: rid || `req_${hex()}`,
      inputs: {
        ...(typeof args0.prompt === 'string' ? { prompt: args0.prompt } : {}),
        ...(typeof args0.negative_prompt === 'string'
          ? { negativePrompt: args0.negative_prompt }
          : {}),
        ...(assets.length ? { assets } : {}),
        ...(Object.keys(extraFields).length ? { extra: extraFields } : {}),
      },
      parameters: {
        ...(typeof args0.aspect_ratio === 'string' ? { aspectRatio: args0.aspect_ratio } : {}),
        ...(typeof args0.size === 'string' ? { size: args0.size } : {}),
        ...(typeof args0.n === 'number' ? { n: args0.n } : {}),
        ...(typeof args0.seed === 'number' ? { seed: args0.seed } : {}),
        ...(typeof args0.duration_seconds === 'number'
          ? { durationSeconds: args0.duration_seconds }
          : {}),
        ...(typeof args0.resolution === 'string' ? { resolution: args0.resolution } : {}),
        ...(typeof args0.fps === 'number' ? { fps: args0.fps } : {}),
        ...(typeof args0.generate_audio === 'boolean'
          ? { generateAudio: args0.generate_audio }
          : {}),
        ...(args0.providerOptions &&
        typeof args0.providerOptions === 'object' &&
        !Array.isArray(args0.providerOptions)
          ? {
              providerOptions: args0.providerOptions as Record<string, Record<string, unknown>>,
            }
          : {}),
        ...(typeof args0.strictParameters === 'boolean'
          ? { strictParameters: args0.strictParameters }
          : {}),
        ...(args0.options && typeof args0.options === 'object' && !Array.isArray(args0.options)
          ? { options: args0.options as Record<string, unknown> }
          : {}),
      },
      output: {
        kind: (['image', 'video', 'audio', 'text', 'file'].includes(categoryOfTool(tool) || '')
          ? categoryOfTool(tool)
          : 'file') as NonNullable<ProviderRuntimeInvocation['output']>['kind'],
        ...(saveTo ? { saveTo } : {}),
      },
      providerSelection: {
        ...(pinnedProvider ? { providerId: pinnedProvider, allowFallback: false } : {}),
        ...(typeof args0.model === 'string' && args0.model.trim()
          ? { model: args0.model.trim() }
          : {}),
      },
    };

    return { invocation, inputAssetIds: [...new Set(inputAssetIds)], pinnedProvider };
  }

  async function submit(
    dir: string,
    tool: string,
    args0: Record<string, unknown>,
    saveTo?: string,
    signal?: AbortSignal,
  ): Promise<ToolResult> {
    const category = categoryOfTool(tool);
    if (!category) throw err(400, `未找到工具对应的生成类别：${tool}`);
    const rid =
      typeof args0.request_id === 'string' && args0.request_id.trim()
        ? args0.request_id.trim()
        : null;
    if (saveTo !== undefined) store.safeRel(dir, saveTo);
    const payload = { tool, args0: rid ? { ...args0, request_id: rid } : args0, saveTo };
    const canonical = canonicalJson(payload);
    const digest = 'v2:' + crypto.createHash('sha256').update(canonical).digest('hex');

    signal?.throwIfAborted();
    const ledgerJobId = 'pending__job_' + hex();
    const prev = store.reserve(dir, {
      id: ledgerJobId,
      reservationId: ledgerJobId,
      tool,
      category,
      request_id: rid,
      digest,
      state: 'unknown',
      at: Date.now(),
    });
    if (prev) {
      const expected = prev.digest?.startsWith('v2:')
        ? digest
        : crypto
            .createHash('sha256')
            .update(JSON.stringify({ tool, args0, saveTo }))
            .digest('hex')
            .slice(0, 16);
      if (prev.tool !== tool || prev.digest !== expected)
        throw err(409, `request_id「${rid}」已经用来提交过不同的内容：换一个 request_id`);
      const normState = normalizeProviderJobState(prev.state);
      if (normState === 'unknown') {
        return {
          ok: false,
          text: `（request_id「${rid}」正在提交或响应未确认，为避免重复扣费请勿重提）任务 ${prev.id}，状态 unknown${prev.handle ? '，可用 get_job 查询' : ''}${savedText(prev)}`,
        };
      }
      if (normState === 'succeeded') return deliveryResult(prev, notesText(prev.notes));
      if (normState === 'failed' || normState === 'canceled') {
        return {
          ok: false,
          text: `（request_id 已提交过，不重复提交）任务 ${prev.id}，状态 ${normState}${prev.error ? `（${prev.error}）` : ''}${savedText(prev)}`,
        };
      }
      return {
        ok: true,
        text: `（request_id 已提交过，不重复提交）任务 ${prev.id}，状态 ${normState}${savedText(prev)}`,
      };
    }

    let beforeDispatched = false;
    let r: ProviderRuntimeJobResult;
    try {
      const { invocation, inputAssetIds } = buildInvocation(dir, tool, args0, rid, saveTo);
      store.record(dir, (data) => {
        const job = data.jobs!.find((row) => row.id === ledgerJobId)!;
        Object.assign(job, {
          request: invocation,
          request_id: invocation.requestId,
          inputs: inputAssetIds,
          prompt: invocation.inputs.prompt,
          saveTo,
        });
      });
      r = await providers.invoke(invocation, {
        signal,
        onBeforeDispatch: ({ providerId, model }) => {
          signal?.throwIfAborted();
          store.record(dir, (data) => {
            const job = data.jobs!.find((row) => row.id === ledgerJobId)!;
            Object.assign(job, { provider: providerId, model });
          });
          beforeDispatched = true;
        },
      });
    } catch (error) {
      store.record(dir, (data) => {
        if (!beforeDispatched) data.jobs = data.jobs!.filter((row) => row.id !== ledgerJobId);
        else {
          const job = data.jobs!.find((row) => row.id === ledgerJobId)!;
          job.error = errorMessage(error);
          const failure = error as { ambiguous?: boolean; name?: string; handle?: unknown } | null;
          job.state =
            signal?.aborted || failure?.name === 'AbortError' || failure?.ambiguous
              ? 'unknown'
              : 'failed';
          if (typeof failure?.handle === 'string') job.handle = failure.handle;
        }
      });
      throw error;
    }

    const finalId = r.jobId || ledgerJobId.replace(/^pending__/, r.providerId + '__');
    const notes = resultNotes(r);
    const info = infoText(r.providerId, r.info);
    const state =
      beforeDispatched && signal?.aborted ? 'unknown' : normalizeProviderJobState(r.state);

    store.record(dir, (g) => {
      const baseJob = g.jobs!.find((row) => row.id === ledgerJobId)!;
      baseJob.id = finalId;
      baseJob.provider = r.providerId;
      baseJob.model = r.model || null;
      baseJob.handle = r.handle ?? null;
      baseJob.state = state;
      if (!TERMINAL_STATES.has(state)) Object.assign(baseJob, pollDetails(r));
      if (state === 'succeeded' && r.handle && !r.artifacts?.length) baseJob.deliveryPending = true;
      if (r.ambiguous) baseJob.ambiguous = true;
      if (r.error) baseJob.error = r.error;
      if (notes.length) baseJob.notes = [...new Set([...(baseJob.notes || []), ...notes])];
    });

    const head = notes.length ? `${notes.join('\n')}\n` : '';
    if (state === 'unknown' || r.ambiguous) {
      return {
        ok: false,
        text: `${head}「${r.providerLabel}」提交后响应丢失（状态 unknown）：${r.error || '响应未到达'}（任务 ${finalId}；为避免重复扣费不自动重提）${info}`,
      };
    }

    const persistedJob = (store.genData(dir).jobs || []).find((j) => j.id === finalId)!;
    if (state === 'succeeded') {
      if (r.artifacts?.length) await store.saveAll(dir, r.providerId, persistedJob, r.artifacts);
      return deliveryResult(
        store.genData(dir).jobs!.find((row) => row.id === finalId)!,
        head + info,
      );
    }
    if (state === 'failed' || state === 'canceled') {
      return {
        ok: false,
        text: `${head}「${r.providerLabel}」${state === 'canceled' ? '生成已取消' : '生成失败'}${r.error ? '：' + r.error : ''}（任务 ${finalId}）${info}`,
      };
    }
    return {
      ok: true,
      text: `${head}已提交到「${r.providerLabel}」（${r.model || '默认模型'}）：任务 ${finalId}，状态 ${state}。用 get_job 轮询。${info}`,
    };
  }

  async function recoverIncompleteArtifacts(
    dir: string,
    pid: string,
    job: GenerationJob,
  ): Promise<void> {
    const incomplete = Object.entries(job.saved || {}).filter(
      ([, x]) => x.error || x.publication || x.phase !== 'committed',
    );
    if (!incomplete.length) return;
    const recovered: Record<string, SavedArtifact> = { ...(job.saved || {}) };
    for (const [aid, entry] of incomplete) {
      const src = job.artifacts?.[aid];
      if (
        entry.publication ||
        entry.phase === 'downloaded' ||
        entry.phase === 'node_created' ||
        src?.url ||
        src?.remoteId ||
        store.hasStagedArtifact(dir, job.id, aid)
      ) {
        try {
          const art: ProviderRuntimeArtifact = {
            kind: (src?.kind as ProviderRuntimeArtifact['kind']) || 'file',
            mime: src?.mime,
            ext: src?.ext,
            url: src?.url,
            remoteId: src?.remoteId,
          };
          recovered[aid] = await store.commitArtifact(dir, job.provider || pid, art, job, aid);
        } catch (e: unknown) {
          recovered[aid] = { ...entry, error: `恢复失败：${errorMessage(e)}` };
        }
      }
    }
    job.saved = recovered;
  }

  async function getJob(args: Record<string, unknown>, exec: ToolExecContext): Promise<ToolResult> {
    const dir = await store.dirOf(args, exec);
    const { pid, raw } = split(args.job_id);
    const job = (store.genData(dir).jobs || []).find(
      (j) => j.id === args.job_id || j.reservationId === args.job_id,
    );
    if (!job) throw err(404, '这个项目没有此生成任务');

    const currentState = normalizeProviderJobState(job.state);
    if (currentState !== job.state) {
      store.record(dir, (g) => {
        const j = g.jobs!.find((x) => x.id === job.id);
        if (j && j.state === job.state) j.state = currentState;
      });
    }

    if (currentState === 'succeeded') {
      await recoverIncompleteArtifacts(dir, pid, job);
    }

    if (TERMINAL_STATES.has(currentState) && !needsDeliveryPoll(job)) {
      return terminalResult(job);
    }

    if (currentState === 'unknown' && !job.handle) {
      return {
        ok: false,
        text: `任务 ${job.id}：unknown（上次提交响应丢失且无服务商句柄，无法轮询，不自动重提）${notesText(job.notes)}`,
      };
    }

    const waitSeconds = Math.max(0, Math.min(20, Number(args.wait_seconds) || 0));
    const category = (job.category || categoryOfTool(job.tool) || 'image') as ProviderCategory;
    const r = await providers.poll(
      {
        dir,
        providerId: job.provider || pid,
        handle: job.handle || raw,
        operation: job.tool,
        category,
        waitSeconds,
      },
      { signal: exec.signal },
    );

    const nextState = normalizeProviderJobState(r.state);
    const pollNotes = resultNotes(r);

    const stored: GenerationJob & ReturnType<typeof pollDetails> = store
      .genData(dir)
      .jobs!.find((row) => row.id === job.id)!;
    const storedState = normalizeProviderJobState(stored.state);
    if (TERMINAL_STATES.has(storedState) && !needsDeliveryPoll(stored))
      return terminalResult(stored);
    if (nextState === 'succeeded' && r.artifacts?.length) {
      await store.saveAll(dir, r.providerId, job, r.artifacts, pollNotes);
    } else if (!TERMINAL_STATES.has(storedState)) {
      const details = pollDetails(r);
      if (
        storedState !== nextState ||
        (r.progress != null && r.progress !== stored.progress) ||
        (r.error != null && r.error !== stored.error) ||
        (r.handle && r.handle !== stored.handle) ||
        (details.remoteId && details.remoteId !== (stored.remoteId ?? stored.id)) ||
        (details.outputs &&
          canonicalJson(details.outputs) !== canonicalJson(stored.outputs ?? [])) ||
        pollNotes.some((note) => !stored.notes?.includes(note))
      ) {
        store.record(dir, (g) => {
          const j = g.jobs!.find((x) => x.id === job.id);
          if (!j || TERMINAL_STATES.has(normalizeProviderJobState(j.state))) return;
          Object.assign(j, {
            state: nextState,
            ...details,
            ...(r.error != null && { error: r.error }),
            ...(r.handle && { handle: r.handle }),
          });
          if (pollNotes.length) j.notes = [...new Set([...(j.notes || []), ...pollNotes])];
        });
      }
    }

    const info = infoText(pid, r.info);
    const notes = [...new Set([...(job.notes || []), ...pollNotes])];
    const latest = store.genData(dir).jobs!.find((row) => row.id === job.id)!;
    if (TERMINAL_STATES.has(normalizeProviderJobState(latest.state)))
      return terminalResult(latest, info + notesText(notes));
    return {
      ok: nextState !== 'failed' && nextState !== 'canceled' && nextState !== 'unknown',
      text: `任务 ${args.job_id}：${nextState}${r.progress != null ? `（${r.progress}%）` : ''}${r.error ? `（${r.error}）` : ''}${info}${notesText(notes)}`,
    };
  }

  async function cancelJob(
    args: Record<string, unknown>,
    exec: ToolExecContext,
  ): Promise<ToolResult> {
    const dir = await store.dirOf(args, exec);
    const { pid, raw } = split(args.job_id);
    const job = (store.genData(dir).jobs || []).find(
      (j) => j.id === args.job_id || j.reservationId === args.job_id,
    );
    if (!job) throw err(404, '这个项目没有此生成任务');
    const currentState = normalizeProviderJobState(job.state);
    if (TERMINAL_STATES.has(currentState))
      return { ok: true, text: `任务 ${job.id} 已结束，状态 ${currentState}` };
    if (currentState === 'unknown' && !job.handle)
      return { ok: false, text: '任务 ' + job.id + ' 尚无可取消的服务商句柄，请勿重提' };
    const category = (job.category || categoryOfTool(job.tool) || 'image') as ProviderCategory;
    exec.signal?.throwIfAborted();
    const r = await providers.cancel(
      {
        dir,
        providerId: job.provider || pid,
        handle: job.handle || raw,
        operation: job.tool,
        category,
        signal: exec.signal,
      },
      { signal: exec.signal },
    );
    const nextState = normalizeProviderJobState(r.state || 'canceling');
    store.record(dir, (g) => {
      const j = g.jobs!.find((x) => x.id === job.id);
      if (j && !TERMINAL_STATES.has(normalizeProviderJobState(j.state))) {
        j.state = nextState;
        if (nextState === 'succeeded') {
          j.handle ||= job.handle || raw;
          if (needsDeliveryPoll(j)) j.deliveryPending = true;
        }
      }
    });
    return {
      ok: true,
      text: `已请求取消 ${args.job_id}（状态 ${nextState}）${r.info && Object.keys(r.info).length ? `：${text(prefixDeep(pid, r.info))}` : ''}`,
    };
  }

  async function run(
    name: string,
    args0: Record<string, unknown>,
    exec: ToolExecContext,
  ): Promise<ToolResult> {
    const { workspace: _w, save_to: rawSaveTo, ...args } = args0;
    const saveTo = typeof rawSaveTo === 'string' ? rawSaveTo : undefined;
    const dir = await store.dirOf(args0, exec);
    if (isJobTool(name)) return submit(dir, name, args, saveTo, exec.signal);
    const x = getDefs().extras.get(name);
    if (!x) return { ok: false, text: `不认识的工具：${name}` };
    const { invocation } = buildInvocation(dir, name, args, null, saveTo);
    const r = await providers.invoke(invocation, { signal: exec.signal });
    const info = r.info ? prefixDeep(r.providerId, r.info) : r;
    return { ok: r.state !== 'failed', text: text(info) };
  }

  return {
    buildInvocation,
    submit,
    getJob,
    cancelJob,
    run,
  };
}

export type GenerationRunner = ReturnType<typeof createGenerationRunner>;
