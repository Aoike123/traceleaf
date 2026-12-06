import { createHash } from 'node:crypto';
import { asObject, err } from './http.ts';
import type { ManagedVoice, ProtocolDriver, ProviderIO, ProviderToolArgs } from './types.ts';

export const VOICE_AUDIO_FIELDS = [
  'ref_audio_url',
  'reference_audio',
  'prompt_audio',
  'speaker_wav',
  'audio_prompt_path',
  'reference_audio_url',
  'audio_url',
  'voice_sample',
];

const FORBIDDEN_VOICE_FIELDS = new Set([
  'references',
  'reference_asset_ids',
  'voice_id',
  'speaker_id',
  'voice_artifact_id',
  'audio_asset_id',
  'reference_asset_id',
  ...VOICE_AUDIO_FIELDS,
  'audio_prompt',
  'audio_base64',
  'sample',
  'sample_path',
]);

export function validateNoRawVoiceBypass(args: unknown, presetVoiceDriver?: string): void {
  const { options, providerOptions } = asObject(args);
  const scopedOptions = presetVoiceDriver && asObject(providerOptions)[presetVoiceDriver];
  const walk = (value: unknown, insideOptions = false) => {
    if (!value || typeof value !== 'object') return;
    for (const [key, item] of Object.entries(value as Record<string, unknown>)) {
      const preset =
        presetVoiceDriver &&
        typeof item === 'string' &&
        (value === options || value === scopedOptions);
      if (FORBIDDEN_VOICE_FIELDS.has(key) || (insideOptions && key === 'voice' && !preset)) {
        throw err(400, '样本只能由 voice 引用音色库，先把样音登记进音色库');
      }
      walk(item, insideOptions || key === 'options' || key === 'providerOptions');
    }
  };
  walk(args);
}

export function assertManagedVoice(voice: unknown): ManagedVoice {
  const sample = voice as Partial<ManagedVoice> | null;
  if (
    sample?.kind !== 'managed-voice' ||
    typeof sample.base64 !== 'function' ||
    typeof sample.transcript !== 'string' ||
    !sample.transcript.trim()
  ) {
    throw err(400, '先把样音登记进音色库，再用 voice.timbre 的 ID');
  }
  return voice as ManagedVoice;
}

export async function applySchemaVoice(
  input: Record<string, unknown>,
  schemaKeys: Set<string>,
  args: ProviderToolArgs,
  driver: ProtocolDriver,
  io: ProviderIO,
  model: string,
): Promise<void> {
  if (args.voice === undefined) return;
  const sample = assertManagedVoice(args.voice);
  const audioField = VOICE_AUDIO_FIELDS.find((key) => schemaKeys.has(key));
  if (!audioField) throw err(400, `模型「${model}」未声明零样本克隆的参考音频字段`);
  delete input.voice;
  input[audioField] = await driver.resolveVoice!(io, sample, { model });
  for (const field of ['ref_text', 'reference_text', 'prompt_text']) {
    if (schemaKeys.has(field) && !Object.hasOwn(input, field)) {
      input[field] = Object.hasOwn(args, field) ? args[field] : sample.transcript;
    }
  }
}

export function providerCacheIdentity(io: ProviderIO, model?: string): Record<string, string> {
  return {
    id: io.p.id,
    kind: io.p.kind,
    base: String(io.p.base || io.p.queueBase || ''),
    ...(model ? { model } : {}),
    speechBase: String(io.p.speechBase || ''),
    credential: createHash('sha256')
      .update(io.key || '')
      .digest('hex'),
  };
}

const pendingVoices = new Map<string, Promise<unknown>>();

export async function resolveVoiceWithStrategy<T>(
  io: ProviderIO,
  voice: unknown,
  strategy: (sample: ManagedVoice, identity: Record<string, string>) => Promise<T>,
  model?: string,
): Promise<T> {
  const sample = assertManagedVoice(voice);
  const identity = providerCacheIdentity(io, model);
  const lockKey = JSON.stringify([sample.id, sample.sha256, sample.transcript, identity]);
  const existing = pendingVoices.get(lockKey);
  if (existing) return existing as Promise<T>;
  const work = strategy(sample, identity);
  pendingVoices.set(lockKey, work);
  try {
    return await work;
  } finally {
    pendingVoices.delete(lockKey);
  }
}
