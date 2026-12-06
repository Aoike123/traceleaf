import { Readable } from 'node:stream';
import {
  EXT_MIME,
  asObject,
  bearerAuth,
  checkHttpBase,
  clamp,
  err,
  errorMessage,
  errorRecord,
  errorStatus,
  extOfUrl,
  sleep,
  stripTrailingSlash,
  takeJsonObject,
} from '../shared/http.ts';
import { applyParameterPolicy, resolveProviderOptions } from '../shared/parameters.ts';
import type {
  ProtocolDriver,
  ProviderArtifact,
  ProviderCategory,
  ProviderConfig,
  ProviderIO,
  ProviderModels,
  ProviderPollResult,
  ProviderState,
  ProviderSubmitResult,
  ProviderToolArgs,
  ProviderWarning,
} from '../shared/types.ts';
import {
  BUILTIN_MODELS,
  IMAGE_MODELS,
  SPEECH_AUDIO_KEYS,
  SPEECH_FORMATS,
  SPEECH_MODELS,
  TASK_STATES,
  VIDEO_MODELS,
  VIDEO_RATIOS,
  normalizeImageSize,
  resolveArkSchema,
  seedanceFamily,
  seedreamFamily,
} from './ark.profiles.ts';

const DEFAULT_BASE = 'https://ark.cn-beijing.volces.com/api/v3';
const DEFAULT_SPEECH_BASE = 'https://openspeech.bytedance.com/api/v3';
const IMAGE_TIMEOUT = 120000;
const VIDEO_TIMEOUT = 60000;
const SPEECH_TIMEOUT = 120000;
const MAX_INPUT_IMAGE = 30 * 2 ** 20;
const MAX_VIDEO_BODY = 64 * 2 ** 20;

const baseOf = (p?: ProviderConfig) => stripTrailingSlash(p && p.base ? p.base : DEFAULT_BASE);
const speechBaseOf = (p?: ProviderConfig) =>
  stripTrailingSlash(p && p.speechBase ? p.speechBase : DEFAULT_SPEECH_BASE);
const bearer = (io: ProviderIO) => bearerAuth(io.key);

function withApiV3(base: unknown) {
  let b = checkHttpBase(base);
  b = b
    .replace(/\/images\/generations$/, '')
    .replace(/\/contents\/generations\/tasks$/, '')
    .replace(/\/tts\/unidirectional$/, '');
  if (b.endsWith('/api/v3')) return b;
  let pathname = '';
  try {
    pathname = new URL(b).pathname;
  } catch {
    pathname = '';
  }
  return pathname === '/' ? `${b}/api/v3` : b;
}

function refsOf(v: unknown): unknown[] {
  if (v === undefined || v === null || v === '') return [];
  return Array.isArray(v) ? v.filter(Boolean) : [v];
}

function refUrl(a: unknown, video: boolean): string {
  const u =
    typeof a === 'string'
      ? a
      : a && typeof a === 'object'
        ? (a as { remote?: unknown }).remote
        : undefined;
  if (typeof u !== 'string' || !u)
    throw err(400, '参考素材没有交给服务商（检查服务商类型是否声明了 inlineAssets）');
  if (u.startsWith('data:image/') && u.includes(';base64,')) return u;
  if (u.startsWith('http://') || u.startsWith('https://')) return u;
  if (video && u.startsWith('asset://')) return u;
  throw err(
    400,
    video
      ? '方舟视频的图片要公网 URL、data:image/...;base64 或 asset://<ID>'
      : '方舟图片只收公网 URL 或 data:image/...;base64（没有上传接口）',
  );
}

function assertImageSizes(items: unknown[]) {
  for (const a of items) {
    if (a && typeof a === 'object') {
      const item = a as { size?: unknown; id?: unknown; rel?: unknown };
      if (typeof item.size === 'number' && item.size > MAX_INPUT_IMAGE) {
        throw err(
          400,
          `输入图片 ${item.id || item.rel || ''} 约 ${(item.size / 2 ** 20).toFixed(1)}MB，方舟单张要小于 30MB`,
        );
      }
    }
  }
}

function imageFromUrl(url: string): ProviderArtifact {
  const ext = extOfUrl(url);
  const mime = EXT_MIME[ext];
  if (mime && mime.startsWith('image/')) return { kind: 'image', mime, ext, url };
  return { kind: 'image', mime: 'image/jpeg', ext: '.jpg', url };
}

function arkStatus(code: unknown, message: unknown) {
  const s = `${code || ''} ${message || ''}`;
  if (/SensitiveContent|InvalidParameter|MissingParameter|InvalidRequest/i.test(s)) return 400;
  if (/Authentication/i.test(s)) return 401;
  if (/AccessDenied|AccountOverdue/i.test(s)) return 403;
  if (/RateLimit|QuotaExceeded|RequestBurstTooFast|TooManyRequests/i.test(s)) return 429;
  if (/ServiceConnectionRefused|NoAvailableService/i.test(s)) return 503;
  return 502;
}

function arkFail(e: unknown, what: string) {
  const o = typeof e === 'string' ? { message: e } : asObject(e);
  const code = o.code ? `${o.code}：` : '';
  const msg = o.message || o.msg || '未知错误';
  return err(arkStatus(o.code, msg), `${what}：${code}${msg}`, { body: o });
}

function speechFail(code: number, message: unknown, body: unknown) {
  const s = String(message || '');
  let status = 502;
  if (code === 40402003) status = 400;
  else if (code === 45000000) status = /concurr|rate|qps|too many|并发|限流/i.test(s) ? 429 : 400;
  return err(status, `方舟语音返回 ${code}：${message}`, { body });
}

function speechRate(speed: unknown) {
  const s = Number(speed);
  if (!Number.isFinite(s) || s <= 0) throw err(400, `speed 要是正数倍率：${speed}`);
  return clamp(Math.round((s - 1) * 100), -50, 100);
}

function clampSpeechRate(n: unknown) {
  const v = Number(n);
  if (!Number.isFinite(v)) throw err(400, `speech_rate 要是数字：${n}`);
  return clamp(Math.round(v), -50, 100);
}

function strictCheck(strict: boolean, warnings: ProviderWarning[]) {
  if (strict && warnings.length) {
    throw err(
      400,
      `严格参数校验未通过：${warnings.map((w) => w.detail || `${w.field} (${w.code})`).join('；')}`,
      { code: 'UNSUPPORTED_PARAMETERS', warnings, retryableOnFallback: true },
    );
  }
}

async function submitImage(
  io: ProviderIO,
  args: ProviderToolArgs,
  model?: string,
): Promise<ProviderSubmitResult> {
  const mdl = model || IMAGE_MODELS[0].id;
  const opts = resolveProviderOptions('ark', args);
  const strict = Boolean(args.strictParameters);
  const imageRules = resolveArkSchema('generate_image', mdl).rules;
  const policy = applyParameterPolicy({
    rules: imageRules,
    coreArgs: args as Record<string, unknown>,
    strictParameters: false,
  });
  const warnings: ProviderWarning[] = [...policy.warnings];
  if (opts.stream === true || opts.stream === 'true') {
    throw err(
      400,
      '图片流式（options.stream=true）暂不支持：适配器按同步整包取结果；要出相关组图请用 sequential_image_generation',
    );
  }
  const body: Record<string, unknown> = { ...opts, model: mdl };
  if (!args.prompt) throw err(400, '方舟图片生成需要 prompt');
  body.prompt = String(args.prompt);
  if (policy.applied.negative_prompt) body.negative_prompt = String(policy.applied.negative_prompt);
  const fam = seedreamFamily(mdl);
  const refs = refsOf(policy.applied.reference_asset_ids);
  if (refs.length) {
    const max = fam === '5hf' ? 10 : fam === '5lite' || fam === '45' || fam === '40' ? 14 : 0;
    if (max && refs.length > max)
      throw err(400, `模型 ${mdl} 最多 ${max} 张参考图（收到 ${refs.length} 张）`);
    assertImageSizes(refs);
    const urls = refs.map((a) => refUrl(a, false));
    body.image = urls.length === 1 ? urls[0] : urls;
  }
  if (policy.applied.size !== undefined && policy.applied.size !== '') {
    try {
      body.size = normalizeImageSize(mdl, policy.applied.size);
    } catch (e) {
      if (strict) {
        const w: ProviderWarning = {
          code: 'unsupported',
          field: 'size',
          requested: policy.applied.size,
          detail: errorMessage(e),
        };
        throw err(400, errorMessage(e), {
          code: 'UNSUPPORTED_PARAMETERS',
          warnings: [...warnings, w],
          retryableOnFallback: true,
        });
      }
      throw e;
    }
  }
  if (body.sequential_image_generation === 'auto' && fam === '5hf')
    throw err(400, 'Seedream 5.0 pro/flash 不支持组图；要组图用 5.0 lite / 4.5 / 4.0');
  if (body.sequential_image_generation === 'auto' && refs.length) {
    const seq = { ...asObject(body.sequential_image_generation_options) };
    const limit = 15 - refs.length;
    const max = Number(seq.max_images);
    if (!Number.isFinite(max)) seq.max_images = limit;
    else if (max < 1 || max > limit)
      throw err(400, `组图时参考图数 + max_images 不能超过 15（现在 ${refs.length} + ${max}）`);
    body.sequential_image_generation_options = seq;
  }
  if (body.output_format === 'png') {
    if (fam === '45' || fam === '40')
      throw err(400, 'Seedream 4.5 / 4.0 只支持 jpeg；output_format 不要设 png');
    if (mdl.includes('seedream-5-0') && !fam)
      throw err(400, 'png 只支持 Seedream 5.0 pro / flash / lite');
  }
  strictCheck(strict, warnings);

  const j = await io.http<{
    error?: unknown;
    data?: Array<{ error?: unknown; output_format?: string; url?: string; b64_json?: string }>;
    model?: string;
    usage?: unknown;
  }>(`${baseOf(io.p)}/images/generations`, {
    method: 'POST',
    headers: bearer(io),
    json: body,
    timeout: IMAGE_TIMEOUT,
  });
  if (j && j.error) throw arkFail(j.error, '方舟图片生成失败');
  const fmtDefault = body.output_format === 'png' ? 'png' : 'jpeg';
  const artifacts: ProviderArtifact[] = [];
  const failed: unknown[] = [];
  for (const d of j && Array.isArray(j.data) ? j.data : []) {
    if (d && d.error) {
      failed.push(d.error);
      continue;
    }
    const fmt = d && d.output_format ? d.output_format : fmtDefault;
    const mime = fmt === 'png' ? 'image/png' : 'image/jpeg';
    const ext = fmt === 'png' ? '.png' : '.jpg';
    if (d && d.url) artifacts.push({ kind: 'image', mime, ext, url: d.url });
    else if (d && typeof d.b64_json === 'string' && d.b64_json)
      artifacts.push({ kind: 'image', mime, ext, data: Buffer.from(d.b64_json, 'base64') });
  }
  if (!artifacts.length) {
    if (failed.length)
      throw arkFail(failed[0], `方舟图片没有生成出来（${failed.length} 张都失败）`);
    throw err(502, '方舟没有返回图片（data 为空）', {
      body: j,
      ambiguous: true,
      phase: 'response',
    });
  }
  return {
    state: 'succeeded',
    artifacts,
    ...(warnings.length ? { warnings } : {}),
    info: {
      model: (j && j.model) || mdl,
      usage: j && j.usage,
      failed: failed.length ? failed : undefined,
    },
  };
}

async function submitVideo(
  io: ProviderIO,
  args: ProviderToolArgs,
  model?: string,
): Promise<ProviderSubmitResult> {
  const mdl = model || VIDEO_MODELS[0].id;
  const fam = seedanceFamily(mdl);
  const opts = resolveProviderOptions('ark', args);
  const strict = Boolean(args.strictParameters);
  if (!args.prompt) throw err(400, '方舟视频生成需要 prompt');
  const allowAutoDuration = Number(args.duration_seconds) === -1 && fam !== '10';
  const schema = resolveArkSchema('generate_video', mdl);
  const policy = applyParameterPolicy({
    rules: schema.rules,
    coreArgs: allowAutoDuration
      ? { ...(args as Record<string, unknown>), duration_seconds: undefined }
      : (args as Record<string, unknown>),
    strictParameters: false,
  });
  const warnings: ProviderWarning[] = [...policy.warnings];
  const setWarning = (next: ProviderWarning) => {
    const idx = warnings.findIndex((w) => w.field === next.field && w.code === next.code);
    if (idx >= 0) warnings[idx] = next;
    else warnings.push(next);
  };
  const body: Record<string, unknown> = { ...opts, model: mdl };
  const content: Array<{
    type: string;
    text?: string;
    image_url?: { url: string };
    role?: string;
  }> = [{ type: 'text', text: String(args.prompt) }];
  const first = policy.applied.first_frame_asset_id;
  const last = policy.applied.last_frame_asset_id;
  const refs = refsOf(policy.applied.reference_asset_ids);
  if ((first || last) && refs.length)
    throw err(400, '首帧 / 首尾帧和 reference_asset_ids 是互斥场景，不能同时给');
  if (last && !first) throw err(400, '给了 last_frame_asset_id 就要同时给 first_frame_asset_id');
  if (first || last) {
    assertImageSizes([first, last]);
    content.push({
      type: 'image_url',
      image_url: { url: refUrl(first, true) },
      role: 'first_frame',
    });
    if (last)
      content.push({
        type: 'image_url',
        image_url: { url: refUrl(last, true) },
        role: 'last_frame',
      });
  } else if (refs.length) {
    const max = fam === '25' ? 30 : fam === '20' ? 9 : 0;
    if (max && refs.length > max)
      throw err(400, `模型 ${mdl} 最多 ${max} 张参考图（收到 ${refs.length} 张）`);
    assertImageSizes(refs);
    for (const a of refs)
      content.push({
        type: 'image_url',
        image_url: { url: refUrl(a, true) },
        role: 'reference_image',
      });
  }
  body.content = content;
  if (allowAutoDuration && body.frames === undefined) {
    body.duration = -1;
  } else if (
    args.duration_seconds !== undefined &&
    args.duration_seconds !== '' &&
    body.frames === undefined
  ) {
    const rawD = Number(args.duration_seconds);
    if (rawD === -1 && fam === '10') {
      const detail = 'Seedance 1.0 不支持 duration=-1；请给 2 到 12 秒';
      if (strict) {
        setWarning({ code: 'unsupported', field: 'duration_seconds', requested: rawD, detail });
      } else {
        throw err(400, detail);
      }
    } else if (
      policy.applied.duration_seconds !== undefined &&
      policy.applied.duration_seconds !== ''
    ) {
      let d = Number(policy.applied.duration_seconds);
      if (!Number.isFinite(d)) throw err(400, 'duration_seconds 要是数字');
      d = Math.round(d);
      if (fam === '25') d = clamp(d, 4, 30);
      else if (fam === '20') d = clamp(d, 4, 15);
      else if (fam === '10') d = clamp(d, 2, 12);
      else if (d < 1) throw err(400, 'duration_seconds 要是正数（-1 表示让模型自选）');
      if (d !== rawD) {
        setWarning({
          code: 'clamped',
          field: 'duration_seconds',
          requested: rawD,
          applied: d,
          detail: `duration_seconds 已调整为 ${d}s`,
        });
      }
      body.duration = d;
    }
  }
  if (policy.applied.aspect_ratio !== undefined && policy.applied.aspect_ratio !== '') {
    const r = String(policy.applied.aspect_ratio);
    if (!VIDEO_RATIOS.has(r))
      throw err(400, `方舟视频的画幅只能是 ${[...VIDEO_RATIOS].join(' / ')}`);
    body.ratio = r;
  }
  if (fam === '25' && (first || last)) {
    if (body.ratio && body.ratio !== 'adaptive') {
      warnings.push({
        code: 'mapped',
        field: 'aspect_ratio',
        requested: body.ratio,
        applied: 'adaptive',
        detail: 'Seedance 2.5 首帧/首尾帧强制 ratio=adaptive',
      });
    }
    body.ratio = 'adaptive';
  }
  if (fam === '10' && !first && !last && !refs.length && body.ratio === 'adaptive') {
    const detail = 'Seedance 1.0 文生视频不支持 adaptive；请给具体画幅或省略';
    if (strict) {
      warnings.push({ code: 'unsupported', field: 'aspect_ratio', requested: 'adaptive', detail });
    } else {
      throw err(400, detail);
    }
  }
  if (policy.applied.resolution !== undefined && policy.applied.resolution !== '') {
    const r = String(policy.applied.resolution);
    if (r !== '480p' && r !== '720p' && r !== '1080p' && !(fam === '20' && r === '4k'))
      throw err(400, 'resolution 只能是 480p / 720p / 1080p');
    body.resolution = r;
  }
  if (body.resolution !== undefined) {
    const r = String(body.resolution);
    if (fam === '25' && r === '4k') throw err(400, 'Seedance 2.5 不支持 4k');
    if (
      fam === '20' &&
      (mdl.includes('seedance-2-0-fast') || mdl.includes('seedance-2-0-mini')) &&
      r !== '480p' &&
      r !== '720p'
    ) {
      throw err(400, `模型 ${mdl} 只支持 480p / 720p`);
    }
  }
  if (typeof policy.applied.generate_audio === 'boolean' && body.generate_audio === undefined) {
    body.generate_audio = policy.applied.generate_audio;
  }
  if (policy.applied.seed !== undefined && policy.applied.seed !== '')
    body.seed = policy.applied.seed;
  if (body.frames !== undefined) {
    if (fam && fam !== '10') throw err(400, 'frames 只支持 Seedance 1.0 系列；2.x 请用 duration');
    const n = Number(body.frames);
    if (!Number.isInteger(n) || n < 29 || n > 289 || (n - 25) % 4 !== 0)
      throw err(400, 'frames 要在 29 到 289 之间，且满足 25+4n');
    body.frames = n;
    delete body.duration;
  }
  if (body.draft === true) {
    if (fam && fam !== '25') throw err(400, 'draft 只有 Seedance 2.5 支持');
    if (!body.resolution) body.resolution = '480p';
    else if (String(body.resolution) !== '480p')
      throw err(400, 'Seedance 2.5 的 draft 只能配 480p');
  }
  if (body.output_format === 'mov' && fam && fam !== '25')
    throw err(400, 'output_format=mov 只有 Seedance 2.5 支持');

  strictCheck(strict, warnings);

  const size = Buffer.byteLength(JSON.stringify(body));
  if (size > MAX_VIDEO_BODY)
    throw err(
      400,
      `视频请求体约 ${(size / 2 ** 20).toFixed(1)}MB，超过方舟 64MB 上限；大图请用公网 URL，不要 base64`,
    );
  const j = await io.http<{ error?: unknown; id?: string }>(
    `${baseOf(io.p)}/contents/generations/tasks`,
    { method: 'POST', headers: bearer(io), json: body, timeout: VIDEO_TIMEOUT },
  );
  if (j && j.error) throw arkFail(j.error, '方舟视频提交失败');
  if (!j || !j.id)
    throw err(502, '方舟没有返回视频任务号', { body: j, ambiguous: true, phase: 'response' });
  return {
    id: j.id,
    handle: j.id,
    state: 'queued',
    ...(warnings.length ? { warnings } : {}),
    info: { model: mdl },
  };
}

const MAX_SPEECH_BYTES = 64 * 1024 * 1024;

async function readSpeech(
  res: Response,
  fmt: { mime: string; ext: string },
): Promise<ProviderSubmitResult> {
  if (!res || !res.body)
    throw err(502, '方舟语音没有返回响应体', { network: true, ambiguous: true, phase: 'response' });
  const chunks: Buffer[] = [];
  let audioBytes = 0;
  let done = false;
  let usage: unknown = null;
  let subtitles = 0;
  let buf = '';
  let bufferedBytes = 0;
  const decoder = new TextDecoder();
  try {
    const body = res.body as ReadableStream<Uint8Array> & { getReader?: unknown };
    const stream =
      typeof body.getReader === 'function'
        ? Readable.fromWeb(body as unknown as Parameters<typeof Readable.fromWeb>[0])
        : (body as unknown as Readable);
    const overflow = () => {
      stream.destroy?.();
      return err(502, '方舟语音响应超过 64 MiB', { ambiguous: true, phase: 'response' });
    };
    for await (const chunk of stream as AsyncIterable<Uint8Array | string>) {
      bufferedBytes += typeof chunk === 'string' ? Buffer.byteLength(chunk) : chunk.byteLength;
      if (bufferedBytes > MAX_SPEECH_BYTES) throw overflow();
      buf += typeof chunk === 'string' ? chunk : decoder.decode(chunk, { stream: true });
      const beforeParsing = buf.length;
      while (true) {
        const one = takeJsonObject(buf);
        if (!one) break;
        buf = one.rest;
        let obj: Record<string, unknown>;
        try {
          obj = JSON.parse(one.raw) as Record<string, unknown>;
        } catch {
          throw err(502, '方舟语音返回了非 JSON 数据', {
            network: true,
            ambiguous: true,
            phase: 'response',
          });
        }
        const code = obj && obj.code !== undefined ? Number(obj.code) : 0;
        if (code === 0) {
          if (typeof obj.data === 'string' && obj.data) {
            const audio = Buffer.from(obj.data, 'base64');
            audioBytes += audio.length;
            if (audioBytes > MAX_SPEECH_BYTES) throw overflow();
            chunks.push(audio);
          }
          if (obj.sentence) subtitles += 1;
          continue;
        }
        if (code === 20000000) {
          done = true;
          usage = obj.usage || null;
          break;
        }
        throw speechFail(code, obj.message || obj.msg || '未知错误', obj);
      }
      if (done) break;
      if (buf.length < beforeParsing) bufferedBytes = Buffer.byteLength(buf);
    }
  } catch (e: unknown) {
    if (errorStatus(e)) throw e;
    throw err(503, `读取「方舟语音」响应失败：${errorMessage(e)}`, {
      network: true,
      ambiguous: true,
      phase: 'response',
    });
  }
  if (!done)
    throw err(502, '方舟语音没有返回结束块（code=20000000），音频可能不完整', {
      network: true,
      ambiguous: true,
      phase: 'response',
    });
  if (!chunks.length)
    throw err(502, '方舟语音没有返回音频数据', {
      network: true,
      ambiguous: true,
      phase: 'response',
    });
  return {
    state: 'succeeded',
    artifacts: [{ kind: 'audio', mime: fmt.mime, ext: fmt.ext, data: Buffer.concat(chunks) }],
    info: { format: fmt.ext.slice(1), usage, subtitles: subtitles || undefined },
  };
}

async function submitSpeech(
  io: ProviderIO,
  args: ProviderToolArgs,
  model?: string,
): Promise<ProviderSubmitResult> {
  const opts = resolveProviderOptions('ark', args);
  const audioParams = asObject(opts.audio_params);
  const resource = String(model || SPEECH_MODELS[0].id);
  if (resource === 'doubao-seed-tts-2.0')
    throw err(400, 'doubao-seed-tts-2.0 不是官方 resource id；用 seed-tts-2.0');
  const rawFmt = args.format || opts.format || audioParams.format || 'mp3';
  const strict = Boolean(args.strictParameters);
  const policy = applyParameterPolicy({
    rules: resolveArkSchema('generate_speech', resource).rules,
    coreArgs: {
      ...(args as Record<string, unknown>),
      ...(String(rawFmt) === 'wav' ? { format: 'mp3' } : {}),
    },
    strictParameters: false,
  });
  let format = String(rawFmt);
  const warnings: ProviderWarning[] = [...policy.warnings];
  let wavMapped = false;
  if (format === 'wav') {
    format = 'mp3';
    wavMapped = true;
    warnings.push({
      code: 'mapped',
      field: 'format',
      requested: 'wav',
      applied: 'mp3',
      detail: '方舟语音没有 wav 输出，已映射为 mp3',
    });
  }
  const fmt = SPEECH_FORMATS[format];
  if (!fmt) {
    const detail = `方舟语音不支持格式 ${rawFmt}：mp3 / ogg_opus / pcm（统一里的 wav 会映射成 mp3）`;
    if (strict) {
      strictCheck(true, warnings);
    }
    throw err(400, detail);
  }

  strictCheck(strict, warnings);

  const speaker = args.voice || opts.speaker || opts.voice;
  if (!speaker) throw err(400, '方舟语音需要 voice（音色 id，如 zh_female_vv_uranus_bigtts）');
  if (/^(artifact|asset|job)_/.test(String(speaker)) || String(speaker).includes('__artifact_'))
    throw err(400, '方舟语音的 voice 要用方舟音色 id，不能用本机网关的音色作品 id');
  if (!args.text && !opts.ssml) throw err(400, '语音合成要 text（或 options.ssml）');

  const audio: Record<string, unknown> = { ...audioParams };
  for (const k of SPEECH_AUDIO_KEYS)
    if (opts[k] !== undefined && audio[k] === undefined) audio[k] = opts[k];
  audio.format = format;
  let rate: number | undefined;
  if (policy.applied.speed !== undefined && policy.applied.speed !== '')
    rate = speechRate(policy.applied.speed);
  else if (opts.speech_rate !== undefined) rate = clampSpeechRate(opts.speech_rate);
  if (rate !== undefined) audio.speech_rate = rate;

  const req: {
    speaker: string;
    audio_params: Record<string, unknown>;
    text?: string;
    ssml?: string;
    model?: string;
    additions?: string;
    mix_speaker?: Record<string, unknown>;
  } = { speaker: String(speaker), audio_params: audio };
  if (args.text) req.text = String(args.text);
  if (typeof opts.ssml === 'string' && opts.ssml) req.ssml = opts.ssml;
  if (typeof opts.req_model === 'string' && opts.req_model) req.model = opts.req_model;
  let additions: string | undefined;
  if (typeof opts.additions === 'string') {
    const t = opts.additions.trim();
    if (t) {
      try {
        JSON.parse(t);
        additions = t;
      } catch {
        throw err(400, 'additions 是字符串时必须是合法 JSON');
      }
    }
  } else {
    const o = asObject(opts.additions);
    if (Object.keys(o).length) additions = JSON.stringify(o);
  }
  if (additions) req.additions = additions;
  const mix = asObject(opts.mix_speaker);
  if (Object.keys(mix).length) req.mix_speaker = mix;

  const headers: Record<string, string> = {
    'X-Api-Key': io.key,
    'X-Api-Resource-Id': resource,
    'X-Control-Require-Usage-Tokens-Return': '*',
  };
  const rid = String(args.request_id || '');
  if (/^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/.test(rid))
    headers['X-Api-Request-Id'] = rid;
  const j = await io.http(`${speechBaseOf(io.p)}/tts/unidirectional`, {
    method: 'POST',
    headers,
    json: { user: { uid: String(opts.uid || 'video-workbench') }, req_params: req },
    raw: true,
    timeout: SPEECH_TIMEOUT,
  });
  const r = await readSpeech(j, fmt);
  if (warnings.length) r.warnings = warnings;
  if (wavMapped) r.info = { ...(r.info || {}), note: '方舟语音没有 wav 输出，已按 mp3 生成' };
  return r;
}

function videoPollResult(j: Record<string, unknown>): ProviderPollResult {
  const errObj =
    j?.error && typeof j.error === 'object'
      ? (j.error as { code?: unknown; message?: unknown })
      : undefined;
  const status = typeof j?.status === 'string' ? j.status : '';
  if (errObj && !status) {
    return {
      state: 'failed',
      error: `${errObj.code ? `${errObj.code}：` : ''}${errObj.message || '查询任务失败'}`,
      info: {},
    };
  }
  const state: ProviderState = TASK_STATES[status] || 'unknown';
  const out: ProviderPollResult = {
    state,
    info: {
      status: j?.status,
      model: j?.model,
      usage: j?.usage,
      created_at: j?.created_at,
      updated_at: j?.updated_at,
    },
  };
  if (state === 'succeeded') {
    const content = asObject(j?.content);
    const url = typeof content.video_url === 'string' ? content.video_url : '';
    if (!url) return { state: 'failed', error: '方舟任务成功但没有返回视频地址', info: out.info };
    const fmt = j.output_format === 'mov' ? 'mov' : 'mp4';
    out.artifacts = [
      {
        kind: 'video',
        mime: fmt === 'mov' ? 'video/quicktime' : 'video/mp4',
        ext: fmt === 'mov' ? '.mov' : '.mp4',
        url,
      },
    ];
    if (typeof content.last_frame_url === 'string' && content.last_frame_url)
      out.artifacts.push(imageFromUrl(content.last_frame_url));
  }
  if (state === 'failed' || state === 'canceled') {
    if (state === 'canceled') out.error = '任务已取消';
    else if (status === 'expired') out.error = '任务已过期（超过执行时限）';
    else if (errObj)
      out.error = `${errObj.code ? `${errObj.code}：` : ''}${errObj.message || '失败'}`;
    else out.error = '任务失败（方舟没有给出原因）';
  }
  return out;
}

export const arkKind: ProtocolDriver = {
  id: 'ark',
  label: '火山引擎方舟（Ark）',
  description:
    '支持 Seedream 图像与 Seedance 视频生成，以及火山语音合成。若语音合成与图像/视频使用不同密钥，请为语音单独添加一条服务商配置并仅挂载到语音能力。',
  ownsParameterPolicy: true,
  fields: [
    {
      key: 'base',
      label: '方舟地址',
      default: DEFAULT_BASE,
      placeholder:
        '国内 https://ark.cn-beijing.volces.com/api/v3；国际版 https://ark.ap-southeast.bytepluses.com/api/v3',
    },
    {
      key: 'speechBase',
      label: '语音合成地址',
      default: DEFAULT_SPEECH_BASE,
      placeholder: 'https://openspeech.bytedance.com/api/v3',
    },
  ],
  normalize(p) {
    return {
      ...p,
      base: withApiV3(p.base || DEFAULT_BASE),
      speechBase: withApiV3(p.speechBase || DEFAULT_SPEECH_BASE),
    };
  },
  modes: {
    generate_image: ['t2i', 'i2i'],
    generate_video: ['t2v', 'i2v', 'kf2v', 'r2v'],
    generate_speech: ['tts'],
  },
  models: BUILTIN_MODELS,
  supports: {
    generate_image: ['prompt', 'negative_prompt', 'reference_asset_ids', 'size'],
    generate_video: [
      'prompt',
      'first_frame_asset_id',
      'last_frame_asset_id',
      'reference_asset_ids',
      'duration_seconds',
      'aspect_ratio',
      'resolution',
      'generate_audio',
      'seed',
    ],
    generate_speech: ['text', 'voice', 'speed', 'format'],
  },
  inlineAssets: true,
  assetTransport: {
    mode: 'inline-only',
    maxInlineBytes: MAX_INPUT_IMAGE,
    acceptedFormats: ['data-uri', 'url'],
  },
  resolveSchema(_io, query) {
    return resolveArkSchema(query.operation, query.model, query.mode);
  },

  async listModels(io) {
    const j = await io.http<{
      data?: Array<{
        id?: string;
        domain?: string;
        status?: string;
        name?: string;
        modalities?: { output_modalities?: string[] };
      }>;
    }>(`${baseOf(io.p)}/models`, { headers: bearer(io), timeout: 20000 });
    const data = Array.isArray(j?.data) ? j.data : [];
    const models: ProviderModels = {};
    const seen = new Set<string>();
    const infer = (id: string): ProviderCategory[] => {
      const s = String(id).toLowerCase();
      if (/seedream/.test(s)) return ['image'];
      if (/seedance/.test(s)) return ['video'];
      if (/seed-(tts|icl)|tts/.test(s)) return ['speech'];
      return [];
    };
    for (const m of data) {
      const id = m?.id;
      if (!id) continue;
      const domain = String(m.domain || '').toLowerCase();
      const cats: ProviderCategory[] = domain.includes('image')
        ? ['image']
        : domain.includes('video')
          ? ['video']
          : domain === 'audio'
            ? ['speech']
            : infer(id);
      const bits = [
        m.domain,
        m.status === 'Retiring' ? '即将下线' : '',
        ...(Array.isArray(m.modalities?.output_modalities) ? m.modalities.output_modalities : []),
      ].filter(Boolean);
      const note = bits.join(' · ');
      for (const c of cats) {
        if (seen.has(`${c}:${id}`)) continue;
        seen.add(`${c}:${id}`);
        (models[c] ||= []).push({
          id,
          ...(m.name && m.name !== id ? { label: String(m.name) } : {}),
          ...(note ? { note } : {}),
        });
      }
    }
    return { models, source: 'api', note: '来自 /api/v3/models（账号可见的模型）' };
  },

  optionsDoc: {
    image:
      'output_format(png|jpeg) / response_format(url|b64_json) / watermark / sequential_image_generation=auto + sequential_image_generation_options.max_images / background / layer_decomposition。stream 暂不支持。',
    video:
      'generate_audio / watermark / camera_fixed(仅 1.0) / output_format(mov 仅 2.5) / return_last_frame / callback_url / draft(仅 2.5，480p) / frames(仅 1.0，25+4n)。',
    speech:
      'audio_params.* / additions / req_model(仅 seed-icl-2.0) / uid / mix_speaker。统一 format=wav 会映射成 mp3。',
  },

  async probe(io) {
    const t = Date.now();
    const url = `${baseOf(io.p)}/contents/generations/tasks/probe-invalid-task`;
    try {
      await io.http(url, { headers: bearer(io), timeout: 10000 });
      return { ms: Date.now() - t, note: '方舟接口可达，鉴权通过（任务查询返回 200）' };
    } catch (e: unknown) {
      const status = errorStatus(e);
      if (status === 401) throw e;
      if (status === 400 || status === 404 || status === 405 || status === 422) {
        const body = errorRecord(errorRecord(e)?.body);
        if (status === 404 && typeof body?.raw === 'string') {
          throw err(404, `「${io.p.label}」地址不像方舟：${body.raw.slice(0, 120)}`);
        }
        return { ms: Date.now() - t, note: `方舟接口可达，鉴权通过（测试任务返回 ${status}）` };
      }
      throw e;
    }
  },

  async submit(io, { tool, args, model }) {
    if (tool === 'generate_image') return submitImage(io, args || {}, model);
    if (tool === 'generate_video') return submitVideo(io, args || {}, model);
    if (tool === 'generate_speech') return submitSpeech(io, args || {}, model);
    throw err(400, `方舟没有这个工具：${tool}`);
  },

  async poll(io, { handle, wait = 0 }) {
    const url = `${baseOf(io.p)}/contents/generations/tasks/${encodeURIComponent(handle)}`;
    const deadline = Date.now() + Math.max(0, Math.min(20, Number(wait) || 0)) * 1000;
    for (;;) {
      let j: Record<string, unknown>;
      try {
        j = await io.http(url, { headers: bearer(io), timeout: VIDEO_TIMEOUT });
      } catch (e: unknown) {
        if (errorStatus(e) === 404)
          return {
            state: 'failed',
            error: '任务不存在或记录已过期（方舟任务记录保留 7 天，cancelled 只保留 24 小时）',
          };
        throw e;
      }
      const r = videoPollResult(j);
      if (r.state !== 'queued' && r.state !== 'running') return r;
      if (Date.now() >= deadline) return r;
      await sleep(Math.min(3000, deadline - Date.now()));
    }
  },

  async cancel(io, { handle }) {
    return io.http(`${baseOf(io.p)}/contents/generations/tasks/${encodeURIComponent(handle)}`, {
      method: 'DELETE',
      headers: bearer(io),
      timeout: VIDEO_TIMEOUT,
    });
  },
};

export const arkDriver = arkKind;
