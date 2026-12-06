import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import type { CompositionExporter, PublicExportJob } from '../render/export.ts';
import {
  errorCode,
  errorMessage,
  errorStatus,
  type CompCoreApi,
  type CompExecContext,
  type ExportGateCheckResult,
} from '../types.ts';

const STATUS_LABEL: Record<string, string> = {
  running: '导出中',
  done: '完成',
  failed: '失败',
  canceled: '已取消',
};
const WAIT_MAX = 120;
const ERROR_SHOWN = 1200;
const LIST_SHOWN = 20;

const pad2 = (n: number) => String(n).padStart(2, '0');
const pctOf = (job: PublicExportJob) =>
  Math.max(0, Math.min(100, Math.round(job.progress?.percent || 0)));
const secOf = (job: PublicExportJob) =>
  Math.max(0, ((job.finishedAt || Date.now()) - job.startedAt) / 1000);
const mbOf = (n: unknown) => `${(Number(n) / 1048576).toFixed(1)} MB`;
const tailOf = (s: unknown, max: number) => {
  const t = String(s || '').trim();
  return t.length > max ? `…${t.slice(-max)}` : t;
};
const waitOf = (v: unknown) => Math.max(0, Math.min(WAIT_MAX, Number(v) || 0));
const timeOf = (t: unknown) => {
  const d = new Date(Number(t) || 0);
  return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
};
const failed = (job: PublicExportJob) => job.status === 'failed' || job.status === 'canceled';

function jobText(job: PublicExportJob, dir: string) {
  const lines = [
    `导出 ${job.id}：${STATUS_LABEL[job.status] || job.status}，${pctOf(job)}%，已用 ${secOf(job).toFixed(1)} 秒`,
  ];
  if (job.name)
    lines.push(
      `文件：${job.name}（${job.width}×${job.height} @ ${job.fps}fps${job.progress?.total ? `，时长 ${job.progress.total} 秒` : ''}）`,
    );
  if (job.composition) lines.push(`合成：${job.composition}`);
  if (job.status === 'done' && job.file)
    lines.push(`成片：${path.join(dir, job.file)}${job.size ? `（${mbOf(job.size)}）` : ''}`);
  if (job.status === 'failed') lines.push(`错误：\n${tailOf(job.error, ERROR_SHOWN)}`);
  if (job.status === 'running' && job.progress?.stage) lines.push(`阶段：${job.progress.stage}`);
  if (job.status === 'running')
    lines.push(
      `还没跑完。再调 vw_export { action: "status", id: "${job.id}", wait_seconds: 60 } 继续等——不要用 bash sleep 轮询，也不要自己写脚本调用导出器。`,
    );
  return lines.join('\n');
}

const DESCRIPTION =
  '仅在最终交付成片时把合成（*.composition.json）导出成 mp4（默认导出项目主合成，也可指定 path）：渲染与混音在服务进程里跑，进度同步到界面。若只需核验画面或动效效果，请改用 vw_composition_preview（禁止用 vw_export + ffmpeg 抽帧）。action = start（开始）| status（看进度，可带 wait_seconds）| cancel | list（导出记录）。';

const GUIDE =
  '仅在最终成片交付时调用 vw_export；检查画面、排版、遮挡或动效时序请先调用 vw_composition_preview，禁止用 vw_export + ffmpeg 抽帧。合成编排和素材都就位后再 start（省略 path 默认导出主合成）。启动后带 wait_seconds（例如 60）调 status 等结果，不要在 bash 里 sleep 轮询，也不要自己写脚本调用导出器。一个工作区同时只能跑一个导出。失败先看错误，改完合成再重导。';

export function createCompositionExportTools({
  core,
  exporter,
  block = null,
  runHost = (_exec, fn) => Promise.resolve(fn()),
  checkExportGate,
}: {
  core: Pick<CompCoreApi, 'spaceOf'>;
  exporter: CompositionExporter;
  block?: ((exec: CompExecContext) => string) | null;
  runHost?: <T>(exec: CompExecContext, action: () => T | Promise<T>) => Promise<T>;
  checkExportGate?: (dir: string) => ExportGateCheckResult;
}) {
  async function waitJob(dir: string, job: PublicExportJob, seconds: number, signal?: AbortSignal) {
    const deadline = Date.now() + seconds * 1000;
    let cur = job;
    while (cur.status === 'running' && Date.now() < deadline) {
      try {
        await sleep(Math.max(200, Math.min(1000, deadline - Date.now())), undefined, { signal });
      } catch (error) {
        if (signal?.aborted) break;
        throw error;
      }
      try {
        cur = exporter.get(dir, cur.id);
      } catch {
        break;
      }
    }
    return cur;
  }

  return [
    {
      name: 'vw_export',
      role: 'main' as const,
      group: 'coord',
      description: DESCRIPTION,
      guide: GUIDE,
      timeoutMs: (WAIT_MAX + 60) * 1000,
      parameters: {
        type: 'object',
        properties: {
          workspace: {
            type: 'string',
            description: '工作区绝对路径；缺省 = 这个会话自己的工作目录',
          },
          action: {
            type: 'string',
            enum: ['start', 'status', 'cancel', 'list'],
            description: 'start 开始导出 | status 看进度（缺省）| cancel 取消 | list 导出记录',
          },
          id: {
            type: 'string',
            description:
              '导出任务 id（status / cancel 用；status 缺省 = 当前正在跑的，没有就给最近一个）',
          },
          path: {
            type: 'string',
            description: 'start：要导出的合成文件路径（*.composition.json，缺省 = 项目主合成）',
          },
          name: {
            type: 'string',
            description: 'start：成片文件名（可选，默认「<工作区名>_<时间>.mp4」）',
          },
          res: {
            type: 'string',
            enum: ['1080p', '720p', '4k', 'square'],
            description: 'start：分辨率预设，缺省沿用合成画幅',
          },
          width: { type: 'number', description: 'start：自定义宽（160–4096）' },
          height: { type: 'number', description: 'start：自定义高（160–4096）' },
          fps: { type: 'number', description: 'start：帧率（1–240），缺省沿用合成帧率' },
          register_on_canvas: {
            type: 'boolean',
            description:
              'start：是否在画布自动登记成片节点并关联来源合成（默认 true；显式草稿可传 false）',
          },
          wait_seconds: {
            type: 'number',
            description: `start / status：在服务进程里最多等这么多秒（0–${WAIT_MAX}，默认 0 = 立刻返回）`,
          },
        },
        required: ['action'],
        additionalProperties: false,
      },
      async execute(
        args: Record<string, unknown>,
        exec: CompExecContext & { signal?: AbortSignal },
      ) {
        const why = block?.(exec);
        if (why) return { ok: false, text: why };
        const action = String(args.action || 'status');
        const wait = waitOf(args.wait_seconds);
        const workspaceDir = typeof args.workspace === 'string' ? args.workspace : undefined;

        if (action === 'start') {
          const phase1 = await runHost(exec, async () => {
            const space = core.spaceOf(workspaceDir);
            const dir = space.dir;
            try {
              const gate = checkExportGate?.(dir);
              if (gate && !gate.ok) {
                return {
                  done: true as const,
                  result: {
                    ok: false,
                    error: gate.error,
                    code: gate.code,
                    staleNodeIds: gate.staleNodeIds,
                    text: JSON.stringify({
                      ok: false,
                      error: gate.error,
                      code: gate.code,
                      staleNodeIds: gate.staleNodeIds,
                      message: gate.message,
                    }),
                  },
                };
              }
              const job = await exporter.start(dir, {
                path: typeof args.path === 'string' ? args.path : undefined,
                name: typeof args.name === 'string' ? args.name : undefined,
                res: typeof args.res === 'string' ? args.res : undefined,
                width:
                  typeof args.width === 'number' || typeof args.width === 'string'
                    ? args.width
                    : undefined,
                height:
                  typeof args.height === 'number' || typeof args.height === 'string'
                    ? args.height
                    : undefined,
                fps:
                  typeof args.fps === 'number' || typeof args.fps === 'string'
                    ? args.fps
                    : undefined,
                registerOnCanvas: args.register_on_canvas !== false,
                actor: 'agent',
              });
              return { done: false as const, dir, job };
            } catch (e: unknown) {
              if (errorCode(e) === 'stale_nodes_blocking') {
                const staleNodeIds =
                  e && typeof e === 'object' && 'staleNodeIds' in e && Array.isArray(e.staleNodeIds)
                    ? (e.staleNodeIds as string[])
                    : [];
                const msg = errorMessage(e);
                return {
                  done: true as const,
                  result: {
                    ok: false,
                    error: 'stale_nodes_blocking',
                    code: 'stale_nodes_blocking',
                    staleNodeIds,
                    text: JSON.stringify({
                      ok: false,
                      error: 'stale_nodes_blocking',
                      code: 'stale_nodes_blocking',
                      staleNodeIds,
                      message: msg,
                    }),
                  },
                };
              }
              const conflictId =
                e && typeof e === 'object' && 'id' in e && typeof e.id === 'string' ? e.id : '';
              if (errorStatus(e) === 409 && conflictId) {
                return {
                  done: true as const,
                  result: {
                    ok: false,
                    text: `这个工作区已经有一个导出在跑：${conflictId}。用 vw_export { action: "status", id: "${conflictId}", wait_seconds: 60 } 等它跑完，或先 action:"cancel" id:"${conflictId}"。`,
                  },
                };
              }
              return { done: true as const, result: { ok: false, text: errorMessage(e) } };
            }
          });
          if (phase1.done) return phase1.result;
          let job = phase1.job;
          if (wait > 0 && job.status === 'running') {
            job = await waitJob(phase1.dir, job, wait, exec?.signal);
            if (exec?.signal?.aborted)
              return {
                ok: !failed(job),
                text: '已停止等待，后台任务不受影响。' + jobText(job, phase1.dir),
              };
            job = await runHost(exec, () => {
              try {
                return exporter.get(phase1.dir, job.id);
              } catch {
                return job;
              }
            });
          }
          return { ok: !failed(job), text: jobText(job, phase1.dir) };
        }

        if (action === 'status') {
          const phase1 = await runHost(exec, () => {
            const space = core.spaceOf(workspaceDir);
            const dir = space.dir;
            try {
              let job: PublicExportJob | null;
              if (args.id) job = exporter.get(dir, String(args.id));
              else {
                const st = exporter.state(dir);
                job = st.running || st.jobs[0] || null;
              }
              return { error: null as string | null, dir, job };
            } catch (e: unknown) {
              return { error: errorMessage(e), dir, job: null };
            }
          });
          if (phase1.error) return { ok: false, text: phase1.error };
          if (!phase1.job)
            return {
              ok: true,
              text: '这个工作区还没有导出任务。合成准备好后用 action:"start" 开始导出。',
            };
          let job = phase1.job;
          if (wait > 0 && job.status === 'running') {
            job = await waitJob(phase1.dir, job, wait, exec?.signal);
            if (exec?.signal?.aborted)
              return {
                ok: !failed(job),
                text: '已停止等待，后台任务不受影响。' + jobText(job, phase1.dir),
              };
            job = await runHost(exec, () => {
              try {
                return exporter.get(phase1.dir, job.id);
              } catch {
                return job;
              }
            });
          }
          return { ok: !failed(job), text: jobText(job, phase1.dir) };
        }

        if (action === 'cancel') {
          const phase1 = await runHost(exec, () => {
            const space = core.spaceOf(workspaceDir);
            const dir = space.dir;
            try {
              const st = exporter.state(dir);
              const id = args.id ? String(args.id) : st.running?.id;
              if (!id) return { error: null as string | null, dir, id: '', job: null };
              const job = exporter.cancel(dir, id);
              return { error: null as string | null, dir, id, job };
            } catch (e: unknown) {
              return { error: errorMessage(e), dir, id: '', job: null };
            }
          });
          if (phase1.error) return { ok: false, text: phase1.error };
          if (!phase1.id || !phase1.job)
            return {
              ok: false,
              text: '没有正在跑的导出。用 action:"list" 看导出记录，或 action:"start" 开始导出。',
            };
          let job = phase1.job;
          if (job.status === 'running') {
            job = await waitJob(phase1.dir, job, 5, exec?.signal);
            job = await runHost(exec, () => {
              try {
                return exporter.get(phase1.dir, phase1.id);
              } catch {
                return job;
              }
            });
          }
          if (job.status === 'canceled')
            return {
              ok: true,
              text: `已取消导出 ${phase1.id}（已用 ${secOf(job).toFixed(1)} 秒）。`,
            };
          if (job.status === 'running')
            return {
              ok: false,
              text: `已请求取消，但任务还没停（可能卡在渲染收尾）：\n${jobText(job, phase1.dir)}`,
            };
          return { ok: false, text: `这个导出已经结束了，取消不到：\n${jobText(job, phase1.dir)}` };
        }

        if (action === 'list') {
          return runHost(exec, () => {
            const space = core.spaceOf(workspaceDir);
            const rows = exporter.list(space.dir);
            if (!rows.length)
              return {
                ok: true,
                text: '这个工作区还没有导出记录（成片在 成片/ 文件夹，记录可通过 vw_export 查询）。用 action:"start" 开始导出。',
              };
            const lines = [`导出记录（${rows.length} 条，新的在前）：`];
            for (const r of rows.slice(0, LIST_SHOWN)) {
              lines.push(
                `  ${r.file}${r.exists ? '' : '（文件已不在）'}  ${r.width}×${r.height} @ ${r.fps}fps  ${r.duration} 秒  ${mbOf(r.size)}  ${timeOf(r.at)}  ${r.id}`,
              );
            }
            if (rows.length > LIST_SHOWN) lines.push(`  ……还有 ${rows.length - LIST_SHOWN} 条`);
            return { ok: true, text: lines.join('\n') };
          });
        }

        return { ok: false, text: `不认识的 action：${action}（start / status / cancel / list）` };
      },
    },
  ];
}
