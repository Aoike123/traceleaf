import { createHash } from 'node:crypto';
import {
  EXT_MIME,
  asObject,
  bearerAuth,
  checkHttpBase,
  clamp,
  decodeBase64Artifact,
  decodeHexArtifact,
  err,
  errorMessage,
  errorRecord,
  errorStatus,
  extOfUrl,
  parseWxHSize,
  pickHttpUrl,
  sleep,
  stripTrailingSlash,
  toStringArray,
} from '../shared/http.ts';
import {
  CORE_PARAMETER_KEYS,
  applyParameterPolicy,
  resolveProviderOptions,
} from '../shared/parameters.ts';
import { resolveVoiceWithStrategy } from '../shared/voice.ts';
import type {
  ProtocolDriver,
  ProviderArtifact,
  ProviderAsset,
  ProviderCategory,
  ProviderIO,
  ProviderModels,
  ProviderPollResult,
  ProviderState,
  ProviderSubmitResult,
  ProviderToolArgs,
  ProviderWarning,
} from '../shared/types.ts';
import {
  AUDIO_FORMATS,
  BUILTIN_MODELS,
  IMAGE_MODELS,
  IMAGE_RATIOS,
  SPEECH_MODELS,
  V1_STATUS,
  V1_VIDEO_STATES,
  V2_RATIOS,
  V2_VIDEO_STATES,
  VIDEO_MODELS,
  nearestDuration,
  nearestResolution,
  resolveMinimaxSchema,
  v1AllowedResolutions,
  v2Duration,
  v2Ratio,
  v2Resolution,
} from './minimax.profiles.ts';

const DEFAULT_BASE = 'https://api.minimax.cn';
const IMAGE_TIMEOUT = 120000;
const VIDEO_TIMEOUT = 60000;
const SPEECH_TIMEOUT = 120000;
const POLL_TIMEOUT = 60000;
const PROBE_TIMEOUT = 15000;

const IMAGE_REF_MAX = 10 * 2 ** 20;
const VIDEO_FRAME_MAX = 20 * 2 ** 20;
const V2_IMAGE_MAX = 30 * 2 ** 20;
const V2_BODY_MAX = 64 * 2 ** 20;

const baseOf = (io: ProviderIO) =>
  stripTrailingSlash(io.p?.base || DEFAULT_BASE).replace(/\/(v1|v2)$/i, '');
const auth = (io: ProviderIO) => bearerAuth(io.key);
const enc = encodeURIComponent;

function nameExt(name: unknown) {
  const m = /\.([a-z0-9]+)$/i.exec(String(name || ''));
  return m ? `.${m[1].toLowerCase()}` : '';
}

function imageUrlArtifact(url: string): ProviderArtifact {
  const ext = extOfUrl(url);
  const mime = EXT_MIME[ext];
  if (mime && mime.startsWith('image/')) return { kind: 'image', mime, ext, url };
  return { kind: 'image', url };
}

function audioFromUrl(url: string, format: string, filename?: unknown): ProviderArtifact {
  const ext = extOfUrl(url) || nameExt(filename) || AUDIO_FORMATS[format]?.ext || '.mp3';
  const mime = EXT_MIME[ext] || AUDIO_FORMATS[format]?.mime || 'audio/mpeg';
  return { kind: 'audio', mime, ext, url };
}

function speechInfo(mdl: string, j: Record<string, unknown>, format: string) {
  const x = asObject(j?.extra_info);
  return {
    model: mdl,
    format: x.audio_format || format,
    trace_id: j?.trace_id,
    audio_length: x.audio_length,
    audio_sample_rate: x.audio_sample_rate,
    audio_size: x.audio_size,
    usage_characters: x.usage_characters,
  };
}

function assetUrl(a: unknown): string {
  if (typeof a === 'string' && a) return a;
  const asset = a && typeof a === 'object' ? (a as Partial<ProviderAsset>) : undefined;
  if (asset) {
    if (typeof asset.remote === 'string' && asset.remote) return asset.remote;
    if (typeof asset.dataUri === 'function') {
      const u = asset.dataUri();
      if (u) return u;
    }
  }
  throw err(
    400,
    `素材「${(asset && (asset.rel || asset.id)) || '?'}」没有可用的内容（先 import_media）`,
  );
}

function assetImageUrl(a: unknown, what: string, maxBytes: number): string {
  if (a && typeof a === 'object') {
    const asset = a as Partial<ProviderAsset>;
    if (asset.kind && asset.kind !== 'image') throw err(400, `${what}只收图片，收到 ${asset.kind}`);
    if (asset.size && asset.size > maxBytes) {
      throw err(
        400,
        `${what} ${asset.rel || asset.id || ''} 约 ${(asset.size / 2 ** 20).toFixed(1)}MB，超过 MiniMax ${(maxBytes / 2 ** 20).toFixed(0)}MB 上限`,
      );
    }
  }
  const u = assetUrl(a);
  if (!/^(https?:\/\/|data:image\/)/i.test(u))
    throw err(400, `${what}只收公网 URL 或 data:image/...;base64，收到：${u.slice(0, 80)}`);
  return u;
}

function checkV1<T extends Record<string, unknown>>(j: T, what: string): T {
  const bp =
    j && typeof j === 'object' && j.base_resp && typeof j.base_resp === 'object'
      ? (j.base_resp as { status_code?: unknown; status_msg?: unknown })
      : null;
  if (!bp || bp.status_code === undefined) return j;
  const code = Number(bp.status_code);
  if (code === 0) return j;
  const status = V1_STATUS[code] || 502;
  const msg = String(bp.status_msg || '').slice(0, 300);
  throw err(status, `「MiniMax」${what}失败（${code}）：${msg || '未知错误'}`, {
    code,
    trace_id: j?.trace_id,
  });
}

function v2BodyError(j: Record<string, unknown>, what: string) {
  const e = asObject(j?.error);
  let code = Number(e.http_code) || 502;
  if (code < 400) code = 502;
  return err(
    code === 401 || code === 403 ? 401 : code,
    `「MiniMax」${what}失败：${e.message || e.type || '未知错误'}`,
    { body: { error: e } },
  );
}

function makeHandle(proto: string, id: string, tag = '') {
  return `${proto}:${id}${tag ? `#${tag}` : ''}`;
}

function parseHandle(h: unknown) {
  const s = String(h || '');
  const i = s.indexOf(':');
  if (i <= 0) return { proto: '', id: s, tag: '' };
  const proto = s.slice(0, i);
  if (!['v1', 'v2', 't2a'].includes(proto)) return { proto: '', id: s, tag: '' };
  let rest = s.slice(i + 1);
  let tag = '';
  if (proto === 't2a') {
    const k = rest.lastIndexOf('#');
    if (k >= 0) {
      tag = rest.slice(k + 1);
      rest = rest.slice(0, k);
    }
  }
  return { proto, id: rest, tag };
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

function v2ModeOf(content: unknown) {
  const roles = new Set<string>();
  for (const item of Array.isArray(content) ? content : []) {
    const role = String(asObject(item).role || '');
    if (role) roles.add(role);
  }
  const frames = roles.has('first_frame') || roles.has('last_frame');
  const refs = [...roles].some((r) => r.startsWith('reference_'));
  if (frames && refs)
    throw err(
      400,
      '首帧 / 尾帧与参考素材（reference_image / reference_video / reference_audio）是互斥场景，不能同时给',
    );
  return frames ? 'frames' : refs ? 'reference' : 'text';
}

function contentUrl(content: unknown): string {
  if (!content) return '';
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) {
    for (const c of content) {
      const u: string = contentUrl(c);
      if (u) return u;
    }
    return '';
  }
  return typeof content === 'object' && typeof (content as { url?: unknown }).url === 'string'
    ? (content as { url: string }).url
    : '';
}

async function retrieveFile(io: ProviderIO, fileId: unknown, what: string) {
  const j = await io.http(`${baseOf(io)}/v1/files/retrieve?file_id=${enc(String(fileId))}`, {
    headers: auth(io),
    timeout: POLL_TIMEOUT,
  });
  checkV1(j, what);
  const file = asObject(j?.file);
  const url = file.download_url || j?.download_url;
  if (typeof url !== 'string' || !url)
    throw err(502, `「MiniMax」${what}没有返回下载地址`, { body: { base_resp: j?.base_resp } });
  return { url, file };
}

async function listVoices(io: ProviderIO, voiceType = 'system') {
  const j = await io.http(`${baseOf(io)}/v1/get_voice`, {
    method: 'POST',
    headers: auth(io),
    json: { voice_type: voiceType },
    timeout: PROBE_TIMEOUT,
  });
  checkV1(j, '读取音色列表');
  return j;
}

async function resolveMinimaxVoice(io: ProviderIO, voice: unknown): Promise<string> {
  if (typeof voice === 'string') return voice;
  return resolveVoiceWithStrategy(io, voice, async (sample, identity) => {
    const cached = sample.cached(identity);
    if (cached) return cached;
    const bytes = Buffer.from(sample.base64(), 'base64');
    const fd = new FormData();
    fd.append('purpose', 'voice_clone');
    fd.append('file', new Blob([bytes], { type: sample.mime || 'audio/wav' }), `${sample.id}.wav`);
    const uploaded = await io.http<{
      file?: { file_id?: string | number };
      file_id?: string | number;
    }>(`${baseOf(io)}/v1/files/upload`, {
      preflight: true,
      method: 'POST',
      headers: auth(io),
      body: fd,
      timeout: 120000,
    });
    checkV1(uploaded, '上传样音文件');
    const fileId = uploaded?.file?.file_id ?? uploaded?.file_id;
    if (!fileId) throw err(502, 'MiniMax /v1/files/upload 未返回 file_id');
    const voiceId =
      'vw_' +
      createHash('sha256')
        .update(JSON.stringify([sample.id, sample.sha256, sample.transcript]))
        .digest('hex')
        .slice(0, 32);
    const cloned = await io.http<{ voice_id?: string }>(`${baseOf(io)}/v1/voice_clone`, {
      method: 'POST',
      headers: auth(io),
      json: {
        file_id: fileId,
        voice_id: voiceId,
        ...(sample.transcript ? { text: sample.transcript } : {}),
      },
      timeout: 60000,
    });
    checkV1(cloned, '音色复刻注册');
    const finalVoiceId = String(cloned?.voice_id || voiceId);
    sample.cached(identity, finalVoiceId);
    return finalVoiceId;
  });
}

async function submitImage(
  io: ProviderIO,
  args: ProviderToolArgs,
  model?: string,
): Promise<ProviderSubmitResult> {
  const mdl = String(model || IMAGE_MODELS[0].id);
  const prompt = typeof args.prompt === 'string' ? args.prompt : '';
  if (!prompt.trim()) throw err(400, '缺少 prompt');
  const opts = resolveProviderOptions('minimax', args);
  const strict = Boolean(args.strictParameters);
  const isImage01 = /^image-01$/i.test(mdl);
  const live = /^image-01-live$/i.test(mdl);
  if (live && !asObject(opts.style).style_type) {
    throw err(
      400,
      'image-01-live 要在 options.style.style_type 里给风格（漫画 / 元气 / 中世纪 / 水彩）',
    );
  }

  const schema = resolveMinimaxSchema('generate_image', mdl);
  const policy = applyParameterPolicy({
    rules: schema.rules,
    coreArgs: args as Record<string, unknown>,
    strictParameters: false,
  });
  const notes: string[] = [];
  const warnings: ProviderWarning[] = [...policy.warnings];
  const body: Record<string, unknown> = { model: mdl, prompt };

  let ratio = '';
  if (policy.applied.aspect_ratio !== undefined && policy.applied.aspect_ratio !== '') {
    ratio = String(policy.applied.aspect_ratio).trim();
    body.aspect_ratio = ratio;
  }
  if (policy.applied.size !== undefined && policy.applied.size !== '') {
    const wh = parseWxHSize(policy.applied.size);
    if (wh && isImage01) {
      if (!ratio) {
        if (wh.width < 512 || wh.width > 2048 || wh.height < 512 || wh.height > 2048) {
          const msg = `width/height 要在 512–2048 之间：${policy.applied.size}`;
          if (strict) {
            warnings.push({
              code: 'unsupported',
              field: 'size',
              requested: policy.applied.size,
              detail: msg,
            });
          } else {
            throw err(400, msg);
          }
        } else if (wh.width % 8 || wh.height % 8) {
          const msg = `width/height 要是 8 的倍数：${policy.applied.size}`;
          if (strict) {
            warnings.push({
              code: 'unsupported',
              field: 'size',
              requested: policy.applied.size,
              detail: msg,
            });
          } else {
            throw err(400, msg);
          }
        } else {
          body.width = wh.width;
          body.height = wh.height;
        }
      } else {
        const msg =
          '同时给了 size 和 aspect_ratio：按厂商规则 aspect_ratio 优先，已不发 width/height';
        notes.push(msg);
        warnings.push({
          code: 'unsupported',
          field: 'size',
          requested: policy.applied.size,
          detail: msg,
        });
      }
    } else {
      const msg = !wh
        ? `size「${policy.applied.size}」不是 宽x高 写法（如 2K），没有对应字段，已忽略`
        : `模型 ${mdl} 没有 width/height 的文档，size 已忽略`;
      notes.push(msg);
      warnings.push({
        code: 'unsupported',
        field: 'size',
        requested: policy.applied.size,
        detail: msg,
      });
    }
  }
  if (policy.applied.n !== undefined) {
    body.n = policy.applied.n;
  }
  if (policy.applied.seed !== undefined) {
    body.seed = policy.applied.seed;
  }

  const rawRefs = Array.isArray(args.reference_asset_ids)
    ? args.reference_asset_ids.filter(Boolean)
    : [];
  const refs = Array.isArray(policy.applied.reference_asset_ids)
    ? policy.applied.reference_asset_ids.filter(Boolean)
    : [];
  if (rawRefs.length > 1) {
    const msg = `参考图只用了第 1 张，其余 ${rawRefs.length - 1} 张被忽略（接口没有多图参考的文档）`;
    notes.push(msg);
    const wIdx = warnings.findIndex(
      (w) => w.field === 'reference_asset_ids' && w.code === 'clamped',
    );
    if (wIdx >= 0) warnings[wIdx] = { ...warnings[wIdx], detail: msg };
  }

  strictCheck(strict, warnings);

  if (refs.length) {
    body.subject_reference = [
      { type: 'character', image_file: assetImageUrl(refs[0], '参考图', IMAGE_REF_MAX) },
    ];
  }

  Object.assign(body, opts);
  body.model = mdl;
  body.prompt = prompt;

  const j = await io.http(`${baseOf(io)}/v1/image_generation`, {
    method: 'POST',
    headers: auth(io),
    timeout: IMAGE_TIMEOUT,
    json: body,
  });
  checkV1(j, '图片生成');
  if (!j?.data || typeof j.data !== 'object')
    throw err(502, '「MiniMax」图片生成没有返回 data', {
      body: { base_resp: j?.base_resp },
      ambiguous: true,
      phase: 'response',
    });
  const data = asObject(j.data);
  const meta = asObject(j?.metadata || data.metadata);
  const artifacts = [
    ...toStringArray(data.image_urls).map(imageUrlArtifact),
    ...toStringArray(data.image_base64).map((b64) => decodeBase64Artifact(b64, 'image')),
  ];
  if (!artifacts.length) {
    const ok = Number(meta?.success_count);
    const fail = Number(meta?.failed_count);
    const detail =
      Number.isFinite(ok) || Number.isFinite(fail)
        ? `（成功 ${Number.isFinite(ok) ? ok : '?'} / 失败 ${Number.isFinite(fail) ? fail : '?'}）`
        : '';
    throw err(502, `「MiniMax」图片生成没有返回图片${detail}`, {
      body: { base_resp: j?.base_resp, metadata: meta },
      ambiguous: !(fail > 0 && ok === 0),
      phase: 'response',
    });
  }
  const count = (v: unknown) => {
    const n = Number(v);
    return Number.isFinite(n) ? n : undefined;
  };
  return {
    state: 'succeeded',
    artifacts,
    ...(warnings.length ? { warnings } : {}),
    info: {
      id: j?.id,
      model: mdl,
      count: artifacts.length,
      success_count: count(meta?.success_count),
      failed_count: count(meta?.failed_count),
      ...(notes.length ? { note: notes.join('；') } : {}),
    },
  };
}

async function submitVideoV1(
  io: ProviderIO,
  args: ProviderToolArgs,
  mdl: string,
): Promise<ProviderSubmitResult> {
  const prompt = typeof args.prompt === 'string' ? args.prompt : '';
  if (!prompt.trim()) throw err(400, '缺少 prompt');
  const opts = resolveProviderOptions('minimax', args);
  const isT2V = /^T2V-01(-Director)?$/i.test(mdl);
  const isI2V = /^I2V-01(-Director|-live)?$/i.test(mdl);
  const isS2V = /^S2V-01$/i.test(mdl);
  const isHailuo02 = /^MiniMax-Hailuo-02$/i.test(mdl);
  const isHailuoFast = /^MiniMax-Hailuo-2\.3-Fast$/i.test(mdl);
  const first = args.first_frame_asset_id;
  const last = args.last_frame_asset_id;
  const refs = Array.isArray(args.reference_asset_ids)
    ? args.reference_asset_ids.filter(Boolean)
    : [];
  const strict = Boolean(args.strictParameters);
  const notes: string[] = [];
  const warnings: ProviderWarning[] = [];
  const supportedV1Keys = new Set([
    'first_frame_asset_id',
    'last_frame_asset_id',
    'reference_asset_ids',
    'duration_seconds',
    'aspect_ratio',
    'resolution',
  ]);
  for (const key of CORE_PARAMETER_KEYS) {
    const val = (args as Record<string, unknown>)[key];
    if (val === undefined || val === '' || (Array.isArray(val) && val.length === 0)) continue;
    if (!supportedV1Keys.has(key)) {
      warnings.push({
        code: 'unsupported',
        field: key,
        requested: val,
        detail: `目标模型不支持参数 ${key}`,
      });
    }
  }

  if (last && !isHailuo02) {
    const msg = '尾帧（last_frame_asset_id）只有 MiniMax-Hailuo-02 支持';
    if (strict) {
      warnings.push({
        code: 'unsupported',
        field: 'last_frame_asset_id',
        requested: last,
        detail: msg,
      });
    } else {
      throw err(400, msg);
    }
  }
  if (last && !first) throw err(400, '给了 last_frame_asset_id 也要给 first_frame_asset_id');
  if (isT2V) {
    if (first || last) {
      const msg = `${mdl} 是文生视频模型，不收首帧 / 尾帧；图生视频请换 I2V 或 Hailuo 模型`;
      if (strict) {
        if (first)
          warnings.push({
            code: 'unsupported',
            field: 'first_frame_asset_id',
            requested: first,
            detail: msg,
          });
        if (last)
          warnings.push({
            code: 'unsupported',
            field: 'last_frame_asset_id',
            requested: last,
            detail: msg,
          });
      } else {
        throw err(400, msg);
      }
    }
    if (refs.length) {
      const msg = `${mdl} 不支持主体参考；S2V-01 才收 reference_asset_ids`;
      if (strict) {
        warnings.push({
          code: 'unsupported',
          field: 'reference_asset_ids',
          requested: refs,
          detail: msg,
        });
      } else {
        throw err(400, msg);
      }
    }
  }
  if (isI2V || isHailuoFast) {
    if (!first) throw err(400, `${mdl} 只能做图生视频，要给 first_frame_asset_id`);
    if (refs.length) {
      const msg = `${mdl} 不支持主体参考；S2V-01 才收 reference_asset_ids`;
      if (strict) {
        warnings.push({
          code: 'unsupported',
          field: 'reference_asset_ids',
          requested: refs,
          detail: msg,
        });
      } else {
        throw err(400, msg);
      }
    }
  }
  if (isS2V) {
    if (first || last) {
      const msg = 'S2V-01 是主体参考模式，不收首帧 / 尾帧';
      if (strict) {
        if (first)
          warnings.push({
            code: 'unsupported',
            field: 'first_frame_asset_id',
            requested: first,
            detail: msg,
          });
        if (last)
          warnings.push({
            code: 'unsupported',
            field: 'last_frame_asset_id',
            requested: last,
            detail: msg,
          });
      } else {
        throw err(400, msg);
      }
    }
    if (!refs.length) throw err(400, 'S2V-01 需要 reference_asset_ids（主体参考图，1 张人像）');
    if (refs.length > 1) {
      const msg = `主体参考只用了第 1 张，其余 ${refs.length - 1} 张被忽略`;
      notes.push(msg);
      warnings.push({
        code: 'clamped',
        field: 'reference_asset_ids',
        requested: refs.length,
        applied: 1,
        detail: msg,
      });
    }
  } else if (refs.length && !isT2V && !isI2V && !isHailuoFast) {
    const msg = `主体参考只有 S2V-01 支持；${mdl} 不收 reference_asset_ids`;
    if (strict) {
      warnings.push({
        code: 'unsupported',
        field: 'reference_asset_ids',
        requested: refs,
        detail: msg,
      });
    } else {
      throw err(400, msg);
    }
  }

  const body: Record<string, unknown> = { model: mdl, prompt };
  const hasFirst = Boolean(first);
  const hasLast = Boolean(last);

  let resolution = isS2V ? '720P' : undefined;
  if (isS2V) {
    if (args.resolution !== undefined && args.resolution !== '') {
      const msg = 'S2V-01 固定 720P，resolution 不能设，已忽略';
      notes.push(msg);
      warnings.push({
        code: 'unsupported',
        field: 'resolution',
        requested: args.resolution,
        detail: msg,
      });
    }
    if (args.duration_seconds !== undefined && args.duration_seconds !== '') {
      const msg = 'S2V-01 固定 6 秒，duration_seconds 不能设，已忽略';
      notes.push(msg);
      warnings.push({
        code: 'unsupported',
        field: 'duration_seconds',
        requested: args.duration_seconds,
        detail: msg,
      });
    }
  } else {
    if (args.resolution !== undefined && args.resolution !== '') {
      resolution = nearestResolution(
        args.resolution,
        v1AllowedResolutions(mdl, { hasFirst, hasLast }),
      );
      if (resolution) {
        body.resolution = resolution;
        if (String(args.resolution).toLowerCase() !== resolution.toLowerCase()) {
          warnings.push({
            code: 'mapped',
            field: 'resolution',
            requested: args.resolution,
            applied: resolution,
            detail: `resolution 已映射为 ${resolution}`,
          });
        }
      } else {
        const msg = `resolution「${args.resolution}」不是 480p / 720p / 1080p，已忽略`;
        notes.push(msg);
        warnings.push({
          code: 'unsupported',
          field: 'resolution',
          requested: args.resolution,
          detail: msg,
        });
      }
    }
    if (args.duration_seconds !== undefined && args.duration_seconds !== '') {
      if (typeof args.duration_seconds !== 'number' || !Number.isFinite(args.duration_seconds)) {
        const msg = 'duration_seconds 必须是有效数字';
        notes.push(msg);
        warnings.push({
          code: 'unsupported',
          field: 'duration_seconds',
          requested: args.duration_seconds,
          detail: msg,
        });
      } else {
        const d = nearestDuration(args.duration_seconds, resolution, mdl, isT2V, isI2V);
        if (d !== undefined) {
          body.duration = d;
          if (args.duration_seconds !== d) {
            warnings.push({
              code: 'clamped',
              field: 'duration_seconds',
              requested: args.duration_seconds,
              applied: d,
              detail: `duration_seconds 已调整为 ${d}s`,
            });
          }
        }
      }
    }
  }
  if (args.aspect_ratio !== undefined && args.aspect_ratio !== '') {
    const msg = 'v1 视频没有 aspect_ratio，画幅由模型 / 首帧决定，已忽略';
    notes.push(msg);
    warnings.push({
      code: 'unsupported',
      field: 'aspect_ratio',
      requested: args.aspect_ratio,
      detail: msg,
    });
  }

  strictCheck(Boolean(args.strictParameters), warnings);

  if (first) body.first_frame_image = assetImageUrl(first, '首帧图', VIDEO_FRAME_MAX);
  if (last) body.last_frame_image = assetImageUrl(last, '尾帧图', VIDEO_FRAME_MAX);
  if (isS2V && refs.length) {
    body.subject_reference = [
      { type: 'character', image: [assetImageUrl(refs[0], '主体参考图', VIDEO_FRAME_MAX)] },
    ];
  }

  Object.assign(body, opts);
  if (isS2V) {
    delete body.resolution;
    delete body.duration;
  }
  body.model = mdl;
  body.prompt = prompt;

  const j = await io.http(`${baseOf(io)}/v1/video_generation`, {
    method: 'POST',
    headers: auth(io),
    timeout: VIDEO_TIMEOUT,
    json: body,
  });
  checkV1(j, '视频任务提交');
  const id = j?.task_id;
  if (id === undefined || id === null || id === '')
    throw err(502, '「MiniMax」视频任务提交没有返回 task_id', {
      body: { base_resp: j?.base_resp },
      ambiguous: true,
      phase: 'response',
    });
  const sid = String(id);
  return {
    id: sid,
    handle: makeHandle('v1', sid),
    state: 'queued',
    ...(warnings.length ? { warnings } : {}),
    info: {
      task_id: sid,
      model: mdl,
      resolution: isS2V ? '720P' : body.resolution,
      duration: isS2V ? 6 : body.duration,
      ...(notes.length ? { note: notes.join('；') } : {}),
    },
  };
}

async function submitVideoV2(
  io: ProviderIO,
  args: ProviderToolArgs,
  mdl: string,
): Promise<ProviderSubmitResult> {
  const prompt = typeof args.prompt === 'string' ? args.prompt : '';
  if (!prompt.trim()) throw err(400, '缺少 prompt');
  const opts = resolveProviderOptions('minimax', args);
  const isBase = /^MiniMax-H3$/i.test(mdl);
  const isMax = /^MiniMax-H3-Max$/i.test(mdl);
  const isLite = /^MiniMax-H3-Lite$/i.test(mdl);
  const first = args.first_frame_asset_id;
  const last = args.last_frame_asset_id;
  const refs = Array.isArray(args.reference_asset_ids)
    ? args.reference_asset_ids.filter(Boolean)
    : [];
  const strict = Boolean(args.strictParameters);
  const warnings: ProviderWarning[] = [];
  const supportedV2Keys = new Set([
    'first_frame_asset_id',
    'last_frame_asset_id',
    'reference_asset_ids',
    'duration_seconds',
    'aspect_ratio',
    'resolution',
  ]);
  for (const key of CORE_PARAMETER_KEYS) {
    const val = (args as Record<string, unknown>)[key];
    if (val === undefined || val === '' || (Array.isArray(val) && val.length === 0)) continue;
    if (!supportedV2Keys.has(key)) {
      warnings.push({
        code: 'unsupported',
        field: key,
        requested: val,
        detail: `目标模型不支持参数 ${key}`,
      });
    }
  }
  if ((first || last) && refs.length) throw err(400, '首帧 / 尾帧与参考图是互斥场景，不能同时给');
  if (last && !first) throw err(400, '给了 last_frame_asset_id 也要给 first_frame_asset_id');
  if (refs.length > 9) {
    const msg = `参考图最多 9 张（现在 ${refs.length} 张）`;
    if (strict) {
      warnings.push({
        code: 'clamped',
        field: 'reference_asset_ids',
        requested: refs.length,
        applied: 9,
        detail: msg,
      });
    } else {
      throw err(400, msg);
    }
  }

  const content: Array<{
    type: string;
    text?: string;
    image_url?: { url: string };
    role?: string;
  }> = [{ type: 'text', text: prompt }];
  if (first)
    content.push({
      type: 'image_url',
      image_url: { url: assetImageUrl(first, '首帧图', V2_IMAGE_MAX) },
      role: 'first_frame',
    });
  if (last)
    content.push({
      type: 'image_url',
      image_url: { url: assetImageUrl(last, '尾帧图', V2_IMAGE_MAX) },
      role: 'last_frame',
    });
  for (const r of refs)
    content.push({
      type: 'image_url',
      image_url: { url: assetImageUrl(r, '参考图', V2_IMAGE_MAX) },
      role: 'reference_image',
    });

  const { content: extraContent, ...rest } = opts;
  const body: Record<string, unknown> = { model: mdl, content, ...rest };
  body.model = mdl;
  if (!Array.isArray(body.content) || !body.content.length) body.content = content;
  if (Array.isArray(extraContent) && extraContent.length)
    body.content = [...content, ...extraContent];

  const mode = v2ModeOf(body.content);
  let ratio: string | undefined;
  try {
    ratio = v2Ratio(mdl, args.aspect_ratio, mode, isLite);
  } catch (e) {
    if (strict) {
      warnings.push({
        code: 'unsupported',
        field: 'aspect_ratio',
        requested: args.aspect_ratio,
        detail: errorMessage(e),
      });
    } else {
      throw e;
    }
  }
  if (mode === 'frames' && args.aspect_ratio && args.aspect_ratio !== 'adaptive') {
    warnings.push({
      code: 'mapped',
      field: 'aspect_ratio',
      requested: args.aspect_ratio,
      applied: 'adaptive',
      detail: 'v2 首帧/首尾帧强制画幅 adaptive',
    });
  }
  const resInfo = v2Resolution(mdl, args.resolution);
  if (resInfo.mapped && args.resolution !== undefined && args.resolution !== '') {
    warnings.push({
      code: 'mapped',
      field: 'resolution',
      requested: args.resolution,
      applied: resInfo.resolved,
      detail: `「${mdl}」将 resolution ${String(args.resolution)} 映射为 ${resInfo.resolved}`,
    });
  }
  let duration = v2Duration(undefined, isMax);
  if (args.duration_seconds !== undefined && args.duration_seconds !== '') {
    if (typeof args.duration_seconds !== 'number' || !Number.isFinite(args.duration_seconds)) {
      warnings.push({
        code: 'unsupported',
        field: 'duration_seconds',
        requested: args.duration_seconds,
        detail: 'duration_seconds 必须是有效数字',
      });
    } else {
      duration = v2Duration(args.duration_seconds, isMax);
      if (args.duration_seconds !== duration) {
        warnings.push({
          code: 'clamped',
          field: 'duration_seconds',
          requested: args.duration_seconds,
          applied: duration,
          detail: `duration_seconds 已钳制为 ${duration}s`,
        });
      }
    }
  }

  strictCheck(strict, warnings);

  if (body.resolution === undefined || body.resolution === null || body.resolution === '')
    body.resolution = resInfo.resolved;
  if (body.duration === undefined || body.duration === null || body.duration === '')
    body.duration = duration;
  if (body.ratio === undefined || body.ratio === null || body.ratio === '') {
    if (ratio) body.ratio = ratio;
  } else body.ratio = String(body.ratio);

  const res = String(body.resolution).toUpperCase();
  if (!['480P', '768P', '2K'].includes(res))
    throw err(400, `v2 的 resolution 只有 480P / 768P / 2K（收到 ${body.resolution}）`);
  if (isBase && res === '480P') throw err(400, 'MiniMax-H3 不支持 480P；用 768P 或 2K');
  if (!isBase && res === '2K')
    throw err(400, '2K 只有 MiniMax-H3 支持；Highspeed / Lite / Max 用 480P 或 768P');
  body.resolution = res;
  const d = Number(body.duration);
  if (!Number.isFinite(d)) throw err(400, 'duration 要是数字');
  body.duration = clamp(Math.round(d), isMax ? 5 : 4, 15);
  if (body.ratio !== undefined) {
    const r = String(body.ratio);
    if (!V2_RATIOS.has(r)) throw err(400, `v2 的画幅只能是 ${[...V2_RATIOS].join(' / ')}：${r}`);
    if (mode === 'text' && r === 'adaptive')
      throw err(400, '文生视频的 ratio 不能是 adaptive，要给具体画幅');
    if (mode === 'frames') body.ratio = 'adaptive';
    else if (mode === 'reference' && isLite && r === 'adaptive')
      throw err(400, 'MiniMax-H3-Lite 的参考生视频不支持 adaptive，要给具体画幅');
  }

  const size = Buffer.byteLength(JSON.stringify(body));
  if (size > V2_BODY_MAX)
    throw err(
      400,
      `v2 请求体约 ${(size / 2 ** 20).toFixed(1)}MB，超过 64MB 上限；大图先压缩或改用公网 URL`,
    );

  const j = await io.http(`${baseOf(io)}/v2/video_generation`, {
    method: 'POST',
    headers: auth(io),
    timeout: VIDEO_TIMEOUT,
    json: body,
  });
  if (j?.error) throw v2BodyError(j, '视频任务提交');
  const id = j?.task_id;
  if (id === undefined || id === null || id === '')
    throw err(502, '「MiniMax」视频任务提交没有返回 task_id', {
      body: j,
      ambiguous: true,
      phase: 'response',
    });
  const sid = String(id);
  return {
    id: sid,
    handle: makeHandle('v2', sid),
    state: 'queued',
    ...(warnings.length ? { warnings } : {}),
    info: {
      task_id: sid,
      model: mdl,
      mode,
      ratio: body.ratio,
      resolution: body.resolution,
      duration: body.duration,
    },
  };
}

async function submitSpeech(
  io: ProviderIO,
  args: ProviderToolArgs,
  model?: string,
): Promise<ProviderSubmitResult> {
  const mdl = String(model || SPEECH_MODELS[0].id);
  const text = typeof args.text === 'string' ? args.text : '';
  if (!text) throw err(400, '缺少 text');
  const opts = resolveProviderOptions('minimax', args);
  const { async: asyncOpt, voice_setting: vsRaw, audio_setting: asRaw, ...rest } = opts;
  const vsOpt = asObject(vsRaw);
  const asOpt = asObject(asRaw);

  const schema = resolveMinimaxSchema('generate_speech', mdl);
  const policy = applyParameterPolicy({
    rules: schema.rules,
    coreArgs: args as Record<string, unknown>,
    strictParameters: false,
  });
  const warnings: ProviderWarning[] = [...policy.warnings];
  const clampedSpeed = typeof policy.applied.speed === 'number' ? policy.applied.speed : undefined;
  const rawFormat = String(policy.applied.format || asOpt.format || 'mp3').toLowerCase();
  if (!AUDIO_FORMATS[rawFormat] && !warnings.some((w) => w.field === 'format')) {
    warnings.push({
      code: 'unsupported',
      field: 'format',
      requested: rawFormat,
      detail: `format「${rawFormat}」不在支持列表（${Object.keys(AUDIO_FORMATS).join(' / ')}）内`,
    });
  }
  const format = AUDIO_FORMATS[rawFormat] ? rawFormat : 'mp3';
  strictCheck(Boolean(args.strictParameters), warnings);

  let voiceId = 'male-qn-qingse';
  if (
    args.voice &&
    typeof args.voice === 'object' &&
    (args.voice as { kind?: string }).kind === 'managed-voice'
  ) {
    voiceId = await resolveMinimaxVoice(io, args.voice);
  } else if (typeof args.voice === 'string' && args.voice.trim()) {
    voiceId = args.voice.trim();
  }

  const voice_setting: Record<string, unknown> = { voice_id: voiceId };
  if (clampedSpeed !== undefined) voice_setting.speed = clampedSpeed;
  Object.assign(voice_setting, vsOpt);

  const useAsync = asyncOpt === true || (asyncOpt !== false && text.length >= 10000);
  if (useAsync) {
    if (text.length > 100000) throw err(400, '异步语音的 text 最多 10 万计费字符');
    return submitSpeechAsync(io, { mdl, text, voice_setting, asOpt, rest, format, warnings });
  }

  const audio_setting: Record<string, unknown> = { format, ...asOpt };
  audio_setting.format = String(audio_setting.format || format || 'mp3').toLowerCase();
  const body: Record<string, unknown> = {
    ...rest,
    model: mdl,
    text,
    voice_setting,
    audio_setting,
    stream: false,
  };
  body.model = mdl;
  body.text = text;
  body.stream = false;

  const j = await io.http(`${baseOf(io)}/v1/t2a_v2`, {
    method: 'POST',
    headers: auth(io),
    timeout: SPEECH_TIMEOUT,
    json: body,
  });
  checkV1(j, '语音合成');
  if (!j?.data || typeof j.data !== 'object')
    throw err(502, '「MiniMax」语音合成没有返回 data', {
      body: { base_resp: j?.base_resp, trace_id: j?.trace_id },
      ambiguous: true,
      phase: 'response',
    });
  const data = asObject(j.data);
  const st = Number(data.status);
  if (Number.isFinite(st) && st !== 2)
    throw err(502, `「MiniMax」语音合成没有完成（data.status=${st}）`, {
      ambiguous: true,
      phase: 'response',
    });

  const fmt = String(audio_setting.format || format || 'mp3').toLowerCase();
  const url = pickHttpUrl(data.audio) || pickHttpUrl(data.url) || pickHttpUrl(data.audio_url);
  if (url)
    return {
      state: 'succeeded',
      artifacts: [audioFromUrl(url, fmt)],
      ...(warnings.length ? { warnings } : {}),
      info: speechInfo(mdl, j, fmt),
    };
  if (typeof data.audio === 'string' && data.audio) {
    const buf = decodeHexArtifact(data.audio);
    if (!buf)
      throw err(502, '「MiniMax」语音合成返回的 audio 既不是 hex 也不是 URL', {
        body: { base_resp: j?.base_resp, trace_id: j?.trace_id },
        ambiguous: true,
        phase: 'response',
      });
    const f = AUDIO_FORMATS[fmt] || AUDIO_FORMATS.mp3;
    return {
      state: 'succeeded',
      artifacts: [{ kind: 'audio', mime: f.mime, ext: f.ext, data: buf }],
      ...(warnings.length ? { warnings } : {}),
      info: speechInfo(mdl, j, fmt),
    };
  }
  throw err(502, '「MiniMax」语音合成没有返回音频', {
    body: { base_resp: j?.base_resp, trace_id: j?.trace_id },
    ambiguous: true,
    phase: 'response',
  });
}

async function submitSpeechAsync(
  io: ProviderIO,
  {
    mdl,
    text,
    voice_setting,
    asOpt,
    rest,
    format,
    warnings,
  }: {
    mdl: string;
    text: string;
    voice_setting: Record<string, unknown>;
    asOpt: Record<string, unknown>;
    rest: Record<string, unknown>;
    format: string;
    warnings: ProviderWarning[];
  },
): Promise<ProviderSubmitResult> {
  const audio_setting: Record<string, unknown> = { format, ...asOpt };
  audio_setting.format = String(audio_setting.format || format || 'mp3').toLowerCase();
  if (audio_setting.sample_rate !== undefined) {
    if (audio_setting.audio_sample_rate === undefined)
      audio_setting.audio_sample_rate = audio_setting.sample_rate;
    delete audio_setting.sample_rate;
  }
  const { stream: _stream, output_format: _outputFormat, ...rest2 } = rest;
  const body = { ...rest2, model: mdl, text, voice_setting, audio_setting };
  body.model = mdl;
  body.text = text;

  const j = await io.http(`${baseOf(io)}/v1/t2a_async_v2`, {
    method: 'POST',
    headers: auth(io),
    timeout: SPEECH_TIMEOUT,
    json: body,
  });
  checkV1(j, '异步语音任务提交');
  const id = j?.task_id;
  if (id === undefined || id === null || id === '')
    throw err(502, '「MiniMax」异步语音没有返回 task_id', {
      body: { base_resp: j?.base_resp },
      ambiguous: true,
      phase: 'response',
    });
  const sid = String(id);
  const fmt = String(audio_setting.format || format || 'mp3').toLowerCase();
  return {
    id: sid,
    handle: makeHandle('t2a', sid, fmt),
    state: 'queued',
    ...(warnings.length ? { warnings } : {}),
    info: {
      task_id: sid,
      file_id: j?.file_id,
      task_token: j?.task_token,
      usage_characters: j?.usage_characters,
      format: fmt,
    },
  };
}

async function pollVideoV1(io: ProviderIO, id: string, wait: number): Promise<ProviderPollResult> {
  const deadline = Date.now() + wait * 1000;
  for (;;) {
    const j = await io.http(`${baseOf(io)}/v1/query/video_generation?task_id=${enc(id)}`, {
      headers: auth(io),
      timeout: POLL_TIMEOUT,
    });
    checkV1(j, '视频任务查询');
    const raw = String(j?.status || '');
    const state: ProviderState = V1_VIDEO_STATES[raw.trim().toLowerCase()] || 'unknown';
    const info = {
      task_id: j?.task_id || id,
      status: raw,
      file_id: j?.file_id,
      video_width: j?.video_width,
      video_height: j?.video_height,
    };
    let result: ProviderPollResult;
    if (state === 'succeeded') {
      const fileId = j?.file_id;
      if (fileId === undefined || fileId === null || fileId === '')
        result = { state: 'failed', error: '视频任务成功但没有返回 file_id', info };
      else {
        const f = await retrieveFile(io, fileId, '视频');
        result = {
          state: 'succeeded',
          artifacts: [{ kind: 'video', mime: 'video/mp4', ext: '.mp4', url: f.url }],
          info,
        };
      }
    } else if (state === 'failed') {
      result = { state: 'failed', error: '视频生成失败（MiniMax 没有给出原因）', info };
    } else if (state === 'canceled') {
      result = { state: 'canceled', error: '任务已取消', info };
    } else result = { state, info };
    if (result.state !== 'queued' && result.state !== 'running') return result;
    if (Date.now() >= deadline) return result;
    await sleep(Math.min(4000, Math.max(250, deadline - Date.now())));
  }
}

async function pollVideoV2(io: ProviderIO, id: string, wait: number): Promise<ProviderPollResult> {
  const deadline = Date.now() + wait * 1000;
  for (;;) {
    let j: Record<string, unknown>;
    try {
      j = await io.http(`${baseOf(io)}/v2/query/video_generation/${enc(id)}`, {
        headers: auth(io),
        timeout: POLL_TIMEOUT,
      });
    } catch (e: unknown) {
      const msg = errorMessage(e);
      const st = errorStatus(e);
      if (st === 404 || (st === 400 && /invalid task_id/i.test(msg))) {
        return { state: 'failed', error: '任务不存在或已超过 7 天可查询期' };
      }
      throw e;
    }
    if (j?.error) {
      const e = asObject(j.error);
      return {
        state: 'failed',
        error: `${e.code ? `${e.code}：` : ''}${e.message || '查询任务失败'}`,
      };
    }
    const t = asObject(j?.task);
    const raw = String(t.status || '');
    const state: ProviderState = V2_VIDEO_STATES[raw.trim().toLowerCase()] || 'unknown';
    const info = {
      task_id: t.id || id,
      status: raw,
      model: t.model,
      duration: t.duration,
      ratio: t.ratio,
      resolution: t.resolution,
      created_at: t.created_at,
      updated_at: t.updated_at,
    };
    let result: ProviderPollResult;
    if (state === 'succeeded') {
      const url = contentUrl(t.content);
      if (url)
        result = {
          state: 'succeeded',
          artifacts: [{ kind: 'video', mime: 'video/mp4', ext: '.mp4', url }],
          info,
        };
      else result = { state: 'failed', error: '视频任务成功但没有返回下载地址', info };
    } else if (state === 'failed') {
      const e = asObject(t.error);
      result = {
        state: 'failed',
        error: `${e.code ? `${e.code}：` : ''}${e.message || '视频生成失败'}`,
        info,
      };
    } else if (state === 'canceled') {
      result = { state: 'canceled', error: '任务已取消', info };
    } else result = { state, info };
    if (result.state !== 'queued' && result.state !== 'running') return result;
    if (Date.now() >= deadline) return result;
    await sleep(Math.min(10000, Math.max(1000, deadline - Date.now())));
  }
}

async function pollSpeechAsync(
  io: ProviderIO,
  id: string,
  tag: string,
  wait: number,
): Promise<ProviderPollResult> {
  const deadline = Date.now() + wait * 1000;
  for (;;) {
    const j = await io.http(`${baseOf(io)}/v1/query/t2a_async_query_v2?task_id=${enc(id)}`, {
      headers: auth(io),
      timeout: POLL_TIMEOUT,
    });
    checkV1(j, '异步语音查询');
    const raw = String(j?.status || '');
    const status = raw.trim().toLowerCase();
    const info = {
      task_id: j?.task_id || id,
      status: raw,
      file_id: j?.file_id,
      usage_characters: j?.usage_characters,
    };
    let result: ProviderPollResult;
    if (status === 'processing' || status === 'queued' || status === 'running')
      result = { state: 'running', info };
    else if (status === 'success' || status === 'succeeded') {
      const fileId = j?.file_id;
      if (fileId === undefined || fileId === null || fileId === '')
        result = { state: 'failed', error: '异步语音完成但没有返回 file_id', info };
      else {
        const f = await retrieveFile(io, fileId, '异步语音');
        result = {
          state: 'succeeded',
          artifacts: [audioFromUrl(f.url, tag, f.file?.filename)],
          info,
        };
      }
    } else if (status === 'failed') {
      const bp =
        j?.base_resp && typeof j.base_resp === 'object'
          ? (j.base_resp as { status_msg?: unknown })
          : undefined;
      result = {
        state: 'failed',
        error: String(j?.message || bp?.status_msg || '语音任务失败'),
        info,
      };
    } else if (status === 'expired') {
      result = { state: 'failed', error: '语音任务已过期', info };
    } else result = { state: 'unknown', info };
    if (result.state !== 'queued' && result.state !== 'running') return result;
    if (Date.now() >= deadline) return result;
    await sleep(Math.min(2000, Math.max(250, deadline - Date.now())));
  }
}

async function cancelV2(io: ProviderIO, id: string) {
  try {
    const j = await io.http(`${baseOf(io)}/v2/video_generation/${enc(id)}`, {
      method: 'DELETE',
      headers: auth(io),
      timeout: VIDEO_TIMEOUT,
    });
    if (j?.error) throw v2BodyError(j, '取消任务');
    return j || {};
  } catch (e: unknown) {
    const msg = errorMessage(e);
    const st = errorStatus(e);
    if (st === 404 || (st === 400 && /invalid task_id/i.test(msg)))
      throw err(400, '这个任务不是 v2（H3）任务，或已超过 7 天可操作期');
    if (st !== undefined && [400, 409, 422].includes(st))
      throw err(
        400,
        `这个任务当前不可取消（只有排队中 queued 能取消；running / cancelled 不可操作）：${msg}`,
      );
    throw e;
  }
}

export const minimaxKind: ProtocolDriver = {
  id: 'minimax',
  label: 'MiniMax（海螺）',
  description:
    '支持海螺图像、视频与语音合成。中国站（api.minimax.cn）与国际站（api.minimax.io）需分开配置，密钥不保证通用。',
  supportsManagedVoice: true,
  ownsParameterPolicy: true,
  fields: [
    {
      key: 'base',
      label: '地址',
      default: DEFAULT_BASE,
      placeholder: `默认 ${DEFAULT_BASE}（中国站）；国际站 https://api.minimax.io`,
    },
  ],
  normalize(p) {
    const base = checkHttpBase(p.base || DEFAULT_BASE).replace(/\/(v1|v2)$/i, '');
    return { ...p, base };
  },
  modes: {
    generate_image: ['t2i', 'i2i'],
    generate_video: ['t2v', 'i2v', 'kf2v', 'r2v'],
    generate_speech: ['tts', 'voice_clone'],
  },
  models: BUILTIN_MODELS,
  supports: {
    generate_image: ['prompt', 'reference_asset_ids', 'aspect_ratio', 'size', 'n', 'seed'],
    generate_video: [
      'prompt',
      'first_frame_asset_id',
      'last_frame_asset_id',
      'reference_asset_ids',
      'duration_seconds',
      'aspect_ratio',
      'resolution',
    ],
    generate_speech: ['text', 'voice', 'speed', 'format'],
  },
  inlineAssets: true,
  assetTransport: {
    mode: 'inline-only',
    maxInlineBytes: V2_IMAGE_MAX,
    acceptedFormats: ['data-uri', 'url'],
  },
  resolveSchema(_io, query) {
    return resolveMinimaxSchema(query.operation, query.model, query.mode);
  },
  resolveVoice: (io, voice) => resolveMinimaxVoice(io, voice),

  async listModels(io) {
    const models: ProviderModels = {};
    const seen = new Set<string>();
    const put = (c: ProviderCategory, id: string, m: { owned_by?: string }) => {
      if (!id || seen.has(`${c}:${id}`)) return;
      seen.add(`${c}:${id}`);
      (models[c] ||= []).push({ id, ...(m?.owned_by ? { note: `owned_by ${m.owned_by}` } : {}) });
    };
    try {
      const j = await io.http<{ data?: Array<{ id?: string; owned_by?: string }> }>(
        `${baseOf(io)}/v1/models`,
        { headers: auth(io), timeout: 15000 },
      );
      for (const m of Array.isArray(j?.data) ? j.data : []) {
        const id = String(m?.id || '');
        if (!/^(image-01(\b|-)|minimax-h3|minimax-hailuo|t2v-|i2v-|s2v-|speech-)/i.test(id))
          continue;
        put(/^image-01/i.test(id) ? 'image' : /^speech-/i.test(id) ? 'speech' : 'video', id, m);
      }
      if (Object.keys(models).length)
        return {
          models,
          source: 'api',
          note: '官方 /v1/models 只列出部分媒体模型，其余来自内置清单',
        };
      return {
        models: {},
        source: 'builtin',
        note: '官方 /v1/models 不声明媒体模型，使用内置清单（文档里的 id）',
      };
    } catch (e: unknown) {
      return {
        models: {},
        source: 'builtin',
        note: `读取 /v1/models 失败，使用内置清单：${errorMessage(e)}`,
      };
    }
  },

  optionsDoc: {
    image:
      'style（image-01-live 必填）/ prompt_optimizer / aigc_watermark / response_format / width / height。',
    video:
      'v1（Hailuo）：prompt_optimizer / fast_pretreatment / callback_url；v2（H3）：extra.prompt_expansion_mode / options.content。',
    speech:
      'voice_setting.emotion / pitch / vol、audio_setting.sample_rate / bitrate、async=true。',
  },

  async probe(io) {
    const t = Date.now();
    try {
      const j = await listVoices(io);
      const list = Array.isArray(j?.system_voice) ? j.system_voice : null;
      return {
        ms: Date.now() - t,
        note: `连接正常；音色库可读${list ? `（${list.length} 个系统音色）` : ''}`,
      };
    } catch (e: unknown) {
      if (errorRecord(e)?.network) throw e;
      const st = errorStatus(e);
      if (st === 429 || (st !== undefined && st >= 500) || st === 403) throw e;
      if (st === 401)
        throw err(
          401,
          '密钥无效，或与当前站点不匹配（中国站 api.minimax.cn 与国际站 api.minimax.io 密钥不保证通用）',
          { upstreamStatus: errorRecord(e)?.upstreamStatus ?? st, ambiguous: false },
        );
      if (st === 404 || st === 405)
        throw err(
          404,
          `地址不像 MiniMax 的 OpenAPI（读取音色列表返回 ${st}）；base 只填域名，不要带 /v1`,
          { upstreamStatus: errorRecord(e)?.upstreamStatus ?? st, ambiguous: false },
        );
      return {
        ms: Date.now() - t,
        note: `接口可达；音色库返回 ${st ?? 'unknown'}：${errorMessage(e).slice(0, 200)}`,
      };
    }
  },

  async submit(io, { tool, args, model }) {
    const a = args || {};
    if (tool === 'generate_image') return submitImage(io, a, model);
    if (tool === 'generate_video') {
      const mdl = String(model || VIDEO_MODELS[0].id);
      return /^minimax-h3/i.test(mdl) ? submitVideoV2(io, a, mdl) : submitVideoV1(io, a, mdl);
    }
    if (tool === 'generate_speech') return submitSpeech(io, a, model);
    throw err(400, `「MiniMax」没有这个生成工具：${tool}`);
  },

  async poll(io, { handle, wait = 0 }) {
    const { proto, id, tag } = parseHandle(handle);
    if (!id) throw err(400, '缺少任务号');
    const w = clamp(Number(wait) || 0, 0, 20);
    if (proto === 'v1') return pollVideoV1(io, id, w);
    if (proto === 'v2') return pollVideoV2(io, id, w);
    if (proto === 't2a') return pollSpeechAsync(io, id, tag, w);
    throw err(400, `不认识的 MiniMax 任务句柄：${handle}`);
  },

  async cancel(io, { handle }) {
    const { proto, id } = parseHandle(handle);
    if (proto === 'v1')
      throw err(400, 'MiniMax 的 Hailuo（v1）视频任务没有取消接口；只有 H3（v2）任务能取消');
    if (proto === 't2a') throw err(400, 'MiniMax 的语音任务没有取消接口');
    if (proto !== 'v2') throw err(400, '只有 H3（v2）视频任务能取消；这个任务没有可识别的协议');
    if (!id) throw err(400, '缺少任务号');
    return cancelV2(io, id);
  },
};

export const minimaxDriver = minimaxKind;
