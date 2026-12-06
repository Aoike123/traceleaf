import { providerRouteIds } from '../../../src/shared/provider-runtime.ts';
import { randomUUID } from 'node:crypto';
import { setTimeout as delay } from 'node:timers/promises';
import type {
  ProviderCategory,
  ProviderJobState,
  ProviderRuntime,
  ProviderRuntimeArtifact,
  ProviderRuntimeAssetInput,
  ProviderRuntimeCapability,
  ProviderRuntimeInvocation,
  ProviderRuntimeJobResult,
  ProviderRuntimeProviderSummary,
  ProviderRuntimeVoiceInput,
  ProviderWarning,
} from '../../../src/shared/provider-runtime.ts';
import type { VoiceWord } from '../shared/voice.ts';
import type { createVoiceLibrary } from './voice-assets.ts';

export type {
  ProviderCategory,
  ProviderJobState,
  ProviderRuntime,
  ProviderRuntimeArtifact,
  ProviderRuntimeAssetInput,
  ProviderRuntimeCapability,
  ProviderRuntimeInvocation,
  ProviderRuntimeJobResult,
  ProviderRuntimeProviderSummary,
  ProviderRuntimeVoiceInput,
};

const err = (status: number, message: string) => Object.assign(new Error(message), { status });
const MAX_AUDIO_BYTES = 128 * 1024 * 1024;
const FORMAT_MIME: Record<string, string> = {
  wav: 'audio/wav',
  mp3: 'audio/mpeg',
  opus: 'audio/opus',
  ogg_opus: 'audio/ogg',
  ogg: 'audio/ogg',
  flac: 'audio/flac',
  aac: 'audio/aac',
  pcm: 'audio/pcm',
};
const MIME_EXT: Record<string, string> = {
  'audio/wav': 'wav',
  'audio/x-wav': 'wav',
  'audio/mpeg': 'mp3',
  'audio/mp3': 'mp3',
  'audio/opus': 'opus',
  'audio/ogg': 'ogg',
  'audio/flac': 'flac',
  'audio/aac': 'aac',
  'audio/pcm': 'pcm',
};

export function createVoiceService(
  runtime: ProviderRuntime,
  library: ReturnType<typeof createVoiceLibrary>,
) {
  async function readArtifactBytes(
    providerId: string,
    artifact: ProviderRuntimeArtifact,
    signal: AbortSignal,
    maxBytes = MAX_AUDIO_BYTES,
  ): Promise<Buffer> {
    signal.throwIfAborted();
    if (artifact.data) {
      const buf = Buffer.from(artifact.data);
      if (buf.length > maxBytes) throw err(413, '生成结果超过大小限制');
      return buf;
    }
    const request = {
      providerId,
      signal,
      artifact: {
        remoteId: artifact.remoteId,
        url: artifact.url,
        mime: artifact.mime,
        ext: artifact.ext,
        kind: artifact.kind,
      },
    };
    // Older runtimes only expose a Response. Cancel its body even when headers arrive
    // after the caller has already stopped waiting.
    const download = runtime.fetchArtifact(request).then((fetched) => {
      if (signal.aborted) {
        void fetched.response?.body?.cancel(signal.reason).catch(() => {});
        signal.throwIfAborted();
      }
      return fetched;
    });
    let abort!: () => void;
    const stopped = new Promise<never>((_, reject) => {
      abort = () => reject(signal.reason);
      signal.addEventListener('abort', abort, { once: true });
      if (signal.aborted) abort();
    });
    const fetched = await Promise.race([download, stopped]).finally(() =>
      signal.removeEventListener('abort', abort),
    );
    if (fetched.data) {
      const buf = Buffer.from(fetched.data);
      if (buf.length > maxBytes) throw err(413, '生成结果超过大小限制');
      return buf;
    }
    const body = fetched.response?.body;
    if (!body) throw err(502, '服务没有返回可读取的作品');
    let bytes = 0;
    const chunks: Buffer[] = [];
    const reader = body.getReader();
    const cancel = () => {
      void reader.cancel(signal.reason).catch(() => {});
    };
    signal.addEventListener('abort', cancel, { once: true });
    try {
      signal.throwIfAborted();
      while (true) {
        const { done, value } = await reader.read();
        signal.throwIfAborted();
        if (done) break;
        if (!value?.byteLength) continue;
        const buf = Buffer.from(value);
        bytes += buf.length;
        if (bytes > maxBytes) {
          await reader.cancel().catch(() => {});
          throw err(413, '生成音频超过大小限制');
        }
        chunks.push(buf);
      }
    } finally {
      if (signal.aborted) cancel();
      signal.removeEventListener('abort', cancel);
      reader.releaseLock();
    }
    return Buffer.concat(chunks);
  }

  async function awaitJob(
    dir: string,
    initial: ProviderRuntimeJobResult,
    signal: AbortSignal,
  ): Promise<ProviderRuntimeJobResult> {
    let result = initial;
    const terminalStates = new Set(['succeeded', 'completed', 'failed', 'canceled', 'cancelled']);
    let cancelTriggered = false;
    const cancelRemote = () => {
      if (cancelTriggered || terminalStates.has(String(result.state))) return;
      cancelTriggered = true;
      if (result.handle) {
        void runtime
          .cancel({
            dir,
            providerId: result.providerId,
            handle: result.handle,
            operation: result.operation,
            category: result.category,
          })
          .catch(() => {});
      }
    };
    signal.addEventListener('abort', cancelRemote, { once: true });
    try {
      if (signal.aborted) {
        cancelRemote();
        signal.throwIfAborted();
      }
      if (result.ambiguous && result.state !== 'succeeded') {
        throw err(502, result.error || '任务响应未明，已中止以避免重复计费');
      }
      const until = Date.now() + 180_000;
      while (
        result.state === 'queued' ||
        result.state === 'running' ||
        result.state === 'canceling'
      ) {
        signal.throwIfAborted();
        if (!result.handle || Date.now() > until) {
          throw err(504, '生成仍未完成，任务已尝试取消');
        }
        await delay(120, undefined, { signal });
        signal.throwIfAborted();
        result = await runtime.poll(
          {
            dir,
            providerId: result.providerId,
            handle: result.handle,
            operation: result.operation,
            category: result.category,
            waitSeconds: 5,
          },
          { signal },
        );
      }
      signal.throwIfAborted();
      if (result.state === 'succeeded') return result;
      if (result.state === 'canceled') throw err(499, result.error || '生成已取消');
      if (result.state === 'unknown') throw err(502, result.error || '服务返回未知任务状态');
      throw err(502, result.error || '生成失败');
    } catch (e) {
      cancelRemote();
      throw e;
    } finally {
      signal.removeEventListener('abort', cancelRemote);
    }
  }

  async function synthesize({
    dir,
    text,
    voice,
    speed,
    format,
    seed,
    model: requestedModel,
    providerOptions,
    options,
    strictParameters,
    signal,
    requestId,
  }: {
    dir: string;
    text: string;
    voice: string | null;
    speed?: number;
    format?: string;
    seed?: number;
    model?: string;
    providerOptions?: Record<string, Record<string, unknown>>;
    options?: Record<string, unknown>;
    strictParameters?: boolean;
    signal: AbortSignal;
    requestId?: string;
  }) {
    signal.throwIfAborted();
    const sample = voice
      ? await library.resolve(voice, { mode: 'creation', role: 'main', dir })
      : undefined;
    const view = runtime.providers(dir);
    const pref = view.preferredModels?.speech;
    const effectiveIds = providerRouteIds(view, 'speech');
    if (!effectiveIds.length) throw err(400, '声音包没有可用的语音合成服务');

    const summaryMap = new Map(view.providers.map((p) => [p.id, p]));
    const caps = await runtime.capabilities(dir);
    const capMap = new Map(caps.providers.map((p) => [p.id, p]));

    const reqFormat =
      typeof format === 'string' && format.trim() ? format.trim().toLowerCase() : undefined;
    const reqMime = reqFormat ? FORMAT_MIME[reqFormat] || `audio/${reqFormat}` : undefined;
    const reqModel =
      typeof requestedModel === 'string' && requestedModel.trim()
        ? requestedModel.trim()
        : undefined;

    for (const providerId of effectiveIds) {
      const summary = summaryMap.get(providerId);
      if (summary?.unavailable) continue;
      const capEntry = capMap.get(providerId);
      if (!capEntry) continue;
      const cap = capEntry.capabilities.find(
        (c) => c.operation === 'generate_speech' || c.category === 'speech',
      );
      if (!cap) continue;

      const preferredModel = pref?.providerId === providerId ? pref.model : undefined;
      const chosen = preferredModel || view.effectiveModels?.[providerId]?.speech;
      const allowAgentModel = chosen === runtime.agentModelToken;
      const model = allowAgentModel
        ? reqModel || capEntry.models?.speech?.[0]?.id
        : chosen || capEntry.models?.speech?.[0]?.id;
      if (sample && cap.supportsManagedVoice !== true) {
        const target = model ? `${providerId} / ${model}` : providerId;
        throw err(400, `所选语音服务「${target}」不支持使用本地 voice.timbre 样音进行零样本克隆`);
      }
      const localWarnings: ProviderWarning[] = [];
      if (!allowAgentModel && reqModel && model && reqModel !== model) {
        localWarnings.push({
          code: 'unsupported',
          field: 'model',
          requested: reqModel,
          applied: model,
          detail: `模型由项目设置选定为「${model}」，指定的「${reqModel}」已忽略`,
        });
      }
      signal.throwIfAborted();

      const submitted = await runtime.invoke(
        {
          dir,
          operation: cap.operation || 'generate_speech',
          requestId: requestId || randomUUID(),
          inputs: {
            text,
            ...(sample ? { voice: sample } : {}),
          },
          parameters: {
            ...(typeof speed === 'number' && Number.isFinite(speed) ? { speed } : {}),
            ...(reqFormat ? { format: reqFormat } : {}),
            ...(typeof seed === 'number' && Number.isInteger(seed) ? { seed } : {}),
            ...(providerOptions ? { providerOptions } : {}),
            ...(options ? { options } : {}),
            ...(typeof strictParameters === 'boolean' ? { strictParameters } : {}),
          },
          output: {
            kind: 'audio',
            ...(reqFormat ? { format: reqFormat } : {}),
            mimeTypes: reqMime
              ? [reqMime]
              : ['audio/wav', 'audio/mpeg', 'audio/opus', 'audio/flac', 'audio/aac', 'audio/ogg'],
          },
          providerSelection: {
            providerId,
            ...(model ? { model } : {}),
            allowFallback: !sample,
          },
        },
        { signal },
      );

      const completed = await awaitJob(dir, submitted, signal);
      const artifact = completed.artifacts?.find(
        (a) => a.kind === 'audio' || a.mime?.startsWith('audio/'),
      );
      if (!artifact) throw err(502, '服务没有返回音频作品');
      const data = await readArtifactBytes(completed.providerId, artifact, signal);
      const rawWords = completed.info?.words;
      const mime = artifact.mime || reqMime || 'audio/wav';
      const ext = artifact.ext || MIME_EXT[mime] || reqFormat || 'wav';
      const warnings = [...localWarnings, ...(completed.warnings || [])];
      return {
        data,
        mime,
        ext,
        words: Array.isArray(rawWords) ? (rawWords as VoiceWord[]) : undefined,
        ...(warnings.length ? { warnings } : {}),
      };
    }

    throw err(400, '声音包没有可用的语音合成服务');
  }

  async function findRecognition(dir: string) {
    const view = runtime.providers(dir);
    const pref = view.preferredModels?.audio;
    const effectiveIds = providerRouteIds(view, 'audio');
    if (!effectiveIds.length) {
      return { available: false as const, reason: '没有配置可用的识别适配（transcribe_audio）' };
    }
    const summaryMap = new Map(view.providers.map((p) => [p.id, p]));
    try {
      const caps = await runtime.capabilities(dir);
      const capMap = new Map(caps.providers.map((p) => [p.id, p]));
      let alias:
        | { available: true; providerId: string; cap: ProviderRuntimeCapability; model?: string }
        | undefined;
      for (const providerId of effectiveIds) {
        const summary = summaryMap.get(providerId);
        if (summary?.unavailable) continue;
        const capEntry = capMap.get(providerId);
        if (!capEntry) continue;
        const cap =
          capEntry.capabilities.find((c) => c.operation === 'transcribe_audio') ??
          capEntry.capabilities.find(
            (c) =>
              c.category === 'audio' &&
              /transcri|recogni|speech[-_]to[-_]text|(?:^|[_-])(?:asr|stt)(?:$|[_-])/i.test(
                c.operation,
              ),
          );
        if (!cap) continue;
        const chosen =
          (pref?.providerId === providerId ? pref.model : undefined) ||
          view.effectiveModels?.[providerId]?.audio;
        const model =
          chosen && chosen !== runtime.agentModelToken ? chosen : capEntry.models?.audio?.[0]?.id;
        const hit = { available: true as const, providerId, cap, model };
        if (cap.operation === 'transcribe_audio') return hit;
        alias ??= hit;
      }
      if (alias) return alias;
    } catch {
      /* 读取失败不能冒充识别可用，界面仍可使用已有音频。 */
    }
    return { available: false as const, reason: '没有配置可用的识别适配（transcribe_audio）' };
  }

  async function recognize({
    dir,
    data,
    file,
    signal,
    requestId,
  }: {
    dir: string;
    data: Buffer;
    file?: string;
    signal: AbortSignal;
    requestId?: string;
  }) {
    const r = await findRecognition(dir);
    if (!r.available) return undefined;
    const submitted = await runtime.invoke(
      {
        dir,
        operation: r.cap.operation || 'transcribe_audio',
        requestId: requestId || randomUUID(),
        inputs: {
          assets: [
            {
              id: 'speech_audio',
              role: 'audio',
              kind: 'audio',
              ...(file ? { abs: file } : {}),
              mime: 'audio/wav',
              size: data.length,
              data,
            },
          ],
        },
        parameters: {},
        output: { kind: 'text' },
        providerSelection: {
          providerId: r.providerId,
          ...(r.model ? { model: r.model } : {}),
          allowFallback: false,
        },
      },
      { signal },
    );

    const completed = await awaitJob(dir, submitted, signal);
    let value: Record<string, unknown> =
      (completed.info as Record<string, unknown> | undefined) ||
      (completed as unknown as Record<string, unknown>);
    const artifact = completed.artifacts?.find(
      (a) => a.kind === 'text' || a.mime === 'application/json',
    );
    if (artifact) {
      const bytes = await readArtifactBytes(completed.providerId, artifact, signal, 1024 * 1024);
      try {
        const parsed: unknown = JSON.parse(bytes.toString('utf8'));
        value =
          parsed && typeof parsed === 'object' && !Array.isArray(parsed)
            ? (parsed as Record<string, unknown>)
            : { text: String(parsed ?? '') };
      } catch {
        value = { text: bytes.toString('utf8') };
      }
    }
    if (typeof value?.text !== 'string') throw err(502, '识别服务没有返回 text');
    return {
      text: value.text,
      words: Array.isArray(value.words) ? (value.words as VoiceWord[]) : undefined,
    };
  }

  return {
    synthesize,
    recognize,
    recognition: async (dir: string) => {
      const r = await findRecognition(dir);
      return r.available ? { available: true } : { available: false, reason: r.reason };
    },
  };
}
