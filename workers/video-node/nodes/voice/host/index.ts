import { providerRouteIds } from '../../../src/shared/provider-runtime.ts';
import type { ServerResponse } from 'node:http';
import path from 'node:path';
import { pipeline } from 'node:stream/promises';
import { createVoiceAssets, createVoiceLibrary } from './voice-assets.ts';
import { createVoiceService } from './voice-service.ts';
import { createVoiceNodes, pruneVoiceStaging } from './nodes.ts';
import { validateVoice } from '../shared/voice.ts';
import type { VoiceSetupContext } from './types.ts';

const errorMessage = (e: unknown): string => (e instanceof Error ? e.message : String(e));
const formatToolError = (e: unknown): string => {
  const code =
    e && typeof e === 'object' && 'code' in e && typeof e.code === 'string' ? e.code : '';
  const msg = errorMessage(e);
  return code ? `${code}：${msg}` : msg;
};

const dirKey = (dir: string) => {
  const resolved = path.resolve(String(dir || ''));
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
};
const sameDir = (a: string, b: string) => {
  if (!a || !b) return false;
  try {
    return dirKey(a) === dirKey(b);
  } catch {
    return false;
  }
};

export function setup(vw: VoiceSetupContext) {
  const routes = vw.config({ kind: 'providers', categories: ['speech', 'audio'] });
  for (const [name, handler] of Object.entries(routes || {})) vw.route(name, handler);
  vw.assets.type(createVoiceAssets());
  const library = createVoiceLibrary(vw.assets, vw.dataDir);
  vw.route('preview', library.preview);
  const providers = vw.providers?.runtime?.();
  const media = providers ? createVoiceService(providers, library) : {};
  const nodes = createVoiceNodes({ ...vw, media, library });
  try {
    for (const stateDir of vw.workspace.listWorkspaceStateDirs?.() ?? []) {
      pruneVoiceStaging(path.join(stateDir, 'voice-claims'));
    }
  } catch (error) {
    console.warn('配音暂存清理失败：' + errorMessage(error));
  }
  vw.issues?.((dir: string) => nodes.issues(dir));
  for (const action of [
    'read',
    'create',
    'waveform',
    'update',
    'generate',
    'job',
    'cancel',
  ] as const)
    vw.route(action, async (req, _res, ctx) => {
      const { q, body, json, err } = ctx;
      const write = ['create', 'update', 'generate', 'cancel'].includes(action);
      if (req.method !== (write ? 'POST' : 'GET')) throw err(405, '请求方法不支持');
      const args: Record<string, unknown> = write ? await body() : q;
      if (!args || typeof args !== 'object' || Array.isArray(args))
        throw err(400, '请求体必须是 JSON 对象');
      const run = () => {
        const space = ctx.space;
        return action === 'read'
          ? nodes.read(space, args.path)
          : action === 'create'
            ? nodes.create(space, args, { actor: 'human' })
            : action === 'waveform'
              ? nodes.waveform(space, args.path, args.sentence, args.points)
              : action === 'job'
                ? nodes.job(space.dir, String(args.id || ''))
                : action === 'cancel'
                  ? nodes.cancel(space.dir, String(args.id || ''))
                  : action === 'update'
                    ? nodes.update(space, args)
                    : nodes.generate(space, args);
      };
      const result = await (ctx.withBinding ? ctx.withBinding(q.dir, args, run) : run());
      json(200, result);
    });
  vw.route('audio', (req, res, { space, q, err }) => {
    if (!['GET', 'HEAD'].includes(req.method || '')) throw err(405, '只接受 GET / HEAD');
    const { size, etag, stream } = nodes.audio(space, q.path, q.sentence);
    res.setHeader('etag', etag);
    res.setHeader('cache-control', 'private, no-store');
    if (req.headers['if-none-match'] === etag) {
      res.statusCode = 304;
      return res.end();
    }
    let start = 0,
      end = size - 1;
    const rangeHeader = typeof req.headers.range === 'string' ? req.headers.range : undefined;
    if (rangeHeader) {
      const m = /^bytes=(\d*)-(\d*)$/.exec(rangeHeader);
      if (!m || (!m[1] && !m[2])) throw err(416, 'Range 无效');
      start = m[1] ? Number(m[1]) : Math.max(0, size - Number(m[2]));
      end = m[1] && m[2] ? Math.min(Number(m[2]), end) : end;
      if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start > end || start < 0)
        throw err(416, 'Range 越界');
      res.statusCode = 206;
      res.setHeader('content-range', `bytes ${start}-${end}/${size}`);
    } else res.statusCode = 200;
    res.setHeader('content-type', 'audio/wav');
    res.setHeader('content-length', end - start + 1);
    res.setHeader('accept-ranges', 'bytes');
    res.setHeader('x-content-type-options', 'nosniff');
    if (req.method === 'HEAD') return res.end();
    return pipeline(stream(start, end), res as ServerResponse);
  });
  vw.tool({
    name: 'vw_voice_services',
    group: 'read',
    description: '查询声音包为语音合成或识别配置的服务商。',
    parameters: {
      type: 'object',
      properties: { category: { type: 'string', enum: ['speech', 'audio'] } },
      additionalProperties: false,
    },
    contract: {
      id: 'voice.services',
      owner: 'voice',
      schemaVersion: 1,
      modes: ['creation'],
      roles: ['main', 'sub'],
      effect: 'read',
      resourceAccess: [],
    },
    async execute(args, exec) {
      try {
        vw.workspace.forExecution(exec).canvas();
        const category =
          typeof args.category === 'string' && args.category ? args.category : 'speech';
        if (!['speech', 'audio'].includes(category)) throw new Error('只能打开声音包的类别');
        const rec = vw.agents?.recordOf?.(exec?.agent);
        if (rec?.dir && args?.workspace && !sameDir(String(args.workspace), rec.dir)) {
          return { ok: false, text: '子 agent 不能跨工作区查询声音服务商。' };
        }
        const dir =
          rec?.dir ||
          (typeof args.workspace === 'string' ? args.workspace : undefined) ||
          exec?.agent?.session?.header?.cwd;
        const view = await vw.providers?.view?.(dir);
        if (!view) throw new Error('声音包服务商视图不可用');
        const labels = providerRouteIds(view, category)
          .map((id) => view.providers.find((p) => p.id === id && !p.unavailable)?.label)
          .filter(Boolean);
        return {
          ok: true,
          text: labels.length
            ? labels.join('、')
            : '声音包尚未为此类别配置服务商。请前往项目设置配置语音服务商与 API key。',
        };
      } catch (e: unknown) {
        return { ok: false, text: errorMessage(e) };
      }
    },
  });
  vw.tool({
    name: 'vw_voice_create',
    group: 'write',
    role: 'main',
    description: '新建 *.voice.json 配音文件，可选同时加入画布节点与初始句表。',
    parameters: {
      type: 'object',
      properties: {
        path: { type: 'string' },
        title: { type: 'string' },
        voice: { type: ['string', 'null'] },
        sentences: {
          type: 'array',
          items: {
            type: 'object',
            properties: {
              id: { type: 'string' },
              text: { type: 'string' },
              voice: { type: 'string' },
              gapAfter: { type: 'number' },
            },
            required: ['text'],
            additionalProperties: false,
          },
        },
        addNode: { type: 'boolean' },
        x: { type: 'number' },
        y: { type: 'number' },
      },
      required: ['path'],
      additionalProperties: false,
    },
    contract: {
      id: 'voice.create',
      owner: 'voice',
      schemaVersion: 1,
      modes: ['creation'],
      roles: ['main'],
      effect: 'workspace-write',
      resourceAccess: [],
    },
    async execute(args, exec) {
      try {
        vw.workspace.forExecution(exec).canvas();
        const rec = vw.agents?.recordOf?.(exec?.agent);
        if (rec) return { ok: false, text: '子任务不能新建配音文件' };
        const dir =
          (typeof args.workspace === 'string' ? args.workspace : undefined) ||
          exec?.agent?.session?.header?.cwd;
        const space = vw.workspace.open(dir);
        const result = await nodes.create(space, args, { actor: 'agent' });
        return { ok: true, text: JSON.stringify(result) };
      } catch (e: unknown) {
        return { ok: false, text: formatToolError(e) };
      }
    },
  });
  for (const action of ['read', 'update', 'generate', 'job'] as const)
    vw.tool({
      name: `vw_voice_${action}`,
      group: action === 'read' ? 'read' : 'write',
      description:
        action === 'job'
          ? '按任务 ID 查询进度或取消配音。'
          : action === 'read'
            ? '读取声音节点、句级时间与识别差异。'
            : action === 'update'
              ? '修改声音文稿、音色和句序；必须带读取的 revision。'
              : '逐句生成声音；支持 speed/format/seed/model/providerOptions/strictParameters 透传，返回可取消的任务 ID。',
      ...(action === 'generate'
        ? {
            modes: ['tts', 'voice_clone'],
            supportsProviderOptions: true,
            modelSchemaKey: { operation: 'generate_speech', category: 'speech' },
          }
        : {}),
      parameters:
        action === 'job'
          ? {
              type: 'object',
              properties: {
                action: { type: 'string', enum: ['status', 'cancel'] },
                id: { type: 'string' },
              },
              required: ['action', 'id'],
              additionalProperties: false,
            }
          : {
              type: 'object',
              properties: {
                path: { type: 'string' },
                revision: { type: 'string' },
                patch: { type: 'object' },
                ids: { type: 'array', items: { type: 'string' } },
                ...(action === 'generate'
                  ? {
                      speed: { type: 'number', description: '语速倍率（如 0.5–2.0）' },
                      format: {
                        type: 'string',
                        description: '音频格式（如 wav、mp3、opus、flac、aac、pcm）',
                      },
                      seed: { type: 'integer', description: '随机种子（服务商支持时生效）' },
                      model: {
                        type: 'string',
                        description: '模型 ID（仅项目设置设为「由助手自动选择」时生效）',
                      },
                      providerOptions: {
                        type: 'object',
                        description: '按驱动 ID 命名空间隔离的服务商特有参数',
                      },
                      options: {
                        type: 'object',
                        description: '兼容旧调用的扩展参数（建议改用 providerOptions[driverId]）',
                      },
                      strictParameters: {
                        type: 'boolean',
                        description: '为 true 时，若目标模型原生不支持所传参数则拒绝或尝试下一路由',
                      },
                    }
                  : {}),
              },
              required: action === 'read' ? ['path'] : ['path', 'revision'],
              additionalProperties: false,
            },
      contract: {
        id: `voice.${action}`,
        owner: 'voice',
        schemaVersion: 1,
        modes: ['creation'],
        roles: ['main', 'sub'],
        effect: action === 'read' ? 'read' : 'workspace-write',
        resourceAccess: [],
      },
      async execute(args, exec) {
        try {
          vw.workspace.forExecution(exec).canvas();
          const rec = vw.agents?.recordOf?.(exec?.agent);
          const isSub = !!vw.agents?.isSubagent?.(exec) || !!rec;
          if (rec?.dir && args?.workspace && !sameDir(String(args.workspace), rec.dir)) {
            return { ok: false, text: '子 agent 不能跨工作区操作声音节点。' };
          }
          const dir =
            rec?.dir ||
            (typeof args.workspace === 'string' ? args.workspace : undefined) ||
            exec?.agent?.session?.header?.cwd;
          const space = vw.workspace.open(dir);
          if (
            action === 'job' &&
            (typeof args.id !== 'string' || !['status', 'cancel'].includes(String(args.action)))
          )
            throw new Error('需要有效的 action 和任务 ID');
          if (action === 'job') {
            const boundDir = rec?.dir || exec?.agent?.session?.header?.cwd;
            if (
              (isSub && !boundDir) ||
              (args.workspace && !sameDir(String(args.workspace), boundDir || ''))
            )
              throw new Error('不能跨工作区查询或取消声音任务');
          }
          const job = action === 'job' ? nodes.job(space.dir, String(args.id)) : undefined;
          const rel = space.fs.norm(job?.path ?? String(args.path || ''));
          const assetKey = (p: string) =>
            process.platform === 'win32' ? String(p || '').toLowerCase() : String(p || '');
          const relKey = assetKey(rel);
          if (action === 'read' || (action === 'job' && args.action === 'status')) {
            const rScope = vw.agents?.scopeOf?.(exec);
            if (isSub && !rScope) {
              vw.agents?.deny?.(exec, rel, false);
              return { ok: false, text: '子任务缺少读取范围' };
            }
            if (rScope) {
              const canvas = vw.workspace.canvasOf(space.dir).canvas;
              if (
                !canvas.nodes.some((n) => assetKey(n.asset || '') === relKey && rScope.has(n.id))
              ) {
                vw.agents?.deny?.(exec, rel, false);
                return { ok: false, text: `声音节点不在可读范围内：${rel}` };
              }
            }
          } else {
            const wScope = vw.agents?.writeScopeOf?.(exec);
            if (isSub && !wScope) {
              vw.agents?.deny?.(exec, rel, true);
              return { ok: false, text: '子任务缺少写入范围' };
            }
            if (wScope) {
              const canvas = vw.workspace.canvasOf(space.dir).canvas;
              if (
                !canvas.nodes.some((n) => assetKey(n.asset || '') === relKey && wScope.has(n.id))
              ) {
                vw.agents?.deny?.(exec, rel, true);
                return { ok: false, text: `声音节点不在可写范围内：${rel}` };
              }
            }
          }
          if (job)
            return {
              ok: true,
              text: JSON.stringify(
                args.action === 'cancel' ? nodes.cancel(space.dir, job.id) : job,
              ),
            };
          const actor = isSub ? 'subagent' : 'agent';
          const holder =
            isSub || rec
              ? {
                  workerId: String(rec?.id || exec?.agent?.id || 'subagent'),
                  kind: (rec?.kind === 'comment'
                    ? 'comment'
                    : rec?.group
                      ? 'dispatch-group'
                      : 'dispatch-node') as 'comment' | 'dispatch-group' | 'dispatch-node',
                  label: String(rec?.label || rec?.task || rec?.id || 'subagent'),
                  ...(rec?.group ? { groupId: rec.group } : {}),
                  ...(rec?.commentId ? { commentId: rec.commentId } : {}),
                  ...(rec?.sessionId ? { sessionId: rec.sessionId } : {}),
                }
              : undefined;
          const result =
            action === 'read'
              ? await nodes.read(space, args.path)
              : action === 'update'
                ? await nodes.update(space, args, { actor, holder })
                : nodes.generate(space, args, { actor, holder });
          return {
            ok: true,
            text: JSON.stringify(
              action === 'generate' && 'id' in result
                ? {
                    ...result,
                    hint:
                      'vw_voice_job({ action: "status" | "cancel", id: "' +
                      result.id +
                      '" }) 查询进度或取消',
                  }
                : result,
            ),
          };
        } catch (e: unknown) {
          return { ok: false, text: formatToolError(e) };
        }
      },
    });
  vw.prompt.agent(
    '声音文件为 *.voice.json；用 vw_voice_create / vw_voice_read / vw_voice_update / vw_voice_generate 维护。音色只能来自 voice.timbre；声音本身是配音成品，句级时间可供字幕使用。',
  );
  vw.validator?.({
    types: ['voice'],
    validate(_dir, rel, text) {
      let raw: unknown;
      try {
        raw = JSON.parse(String(text || '').replace(/^\uFEFF/, ''));
      } catch (e: unknown) {
        return `声音文件 ${rel} 不是合法 JSON：${errorMessage(e)}`;
      }
      try {
        validateVoice(raw);
        return null;
      } catch (e: unknown) {
        return `声音文件 ${rel} 结构校验未通过：${errorMessage(e)}`;
      }
    },
  });
  return { dispose: nodes.dispose };
}
