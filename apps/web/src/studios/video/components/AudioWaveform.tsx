import { useEffect, useMemo, useState } from 'react';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type { CompositionLayer, VideoStudioPort, VoiceSentence } from '../../../contracts/video-studio.ts';

import { extractAudioPeaks, type Envelope } from './audioPeaks.ts';

async function decodeEnvelope(url: string, signal: AbortSignal) {
  const response = await fetch(url, { signal });
  if (!response.ok) throw new Error('无法读取音频');
  const bytes = await response.arrayBuffer();
  signal.throwIfAborted();
  const context = new AudioContext();
  try {
    const decoded = await context.decodeAudioData(bytes);
    signal.throwIfAborted();
    return extractAudioPeaks(decoded);
  } finally {
    await context.close();
  }
}

const envelopes = new Map<string, {
  promise: Promise<Envelope>; controller: AbortController; users: number;
}>();

function useEnvelope(url?: string, revision = '') {
  const key = JSON.stringify([url, revision]);
  const [result, setResult] = useState<{ key: string; data: Envelope | null } | null>(null);
  useEffect(() => {
    if (!url) return;
    let current = true;
    let entry = envelopes.get(key);
    if (!entry) {
      const controller = new AbortController();
      entry = { controller, promise: decodeEnvelope(url, controller.signal), users: 0 };
      envelopes.set(key, entry);
    }
    entry.users++;
    entry.promise.then(data => { if (current) setResult({ key, data }); },
      () => { if (current) setResult({ key, data: null }); });
    return () => {
      current = false;
      if (--entry.users === 0) {
        entry.controller.abort();
        envelopes.delete(key);
      }
    };
  }, [url, key]);
  return result?.key === key ? result.data : undefined;
}

export function AudioWaveform({ url, revision, time, compact = false }: {
  url?: string; revision?: string; time?: CompositionLayer['time']; compact?: boolean;
}) {
  const envelope = useEnvelope(url, revision);
  const bars = useMemo(() => {
    if (!envelope?.peaks.length || !envelope.duration) return [];
    const { peaks, duration } = envelope;
    const count = compact ? 40 : 96;
    const offset = time?.in ?? 0;
    const endTime = offset + (time?.duration ?? duration) * (time?.rate ?? 1);
    if (Math.min(offset, endTime) >= duration || Math.max(offset, endTime) <= 0) return [];
    const step = (endTime - offset) / count;
    return Array.from({ length: count }, (_, i) => {
      const a = (offset + step * i) * peaks.length / duration;
      const b = (offset + step * (i + 1)) * peaks.length / duration;
      const end = Math.min(peaks.length, Math.ceil(Math.max(a, b)));
      let peak = 0;
      for (let j = Math.max(0, Math.floor(Math.min(a, b))); j < end; j++) peak = Math.max(peak, peaks[j]!);
      return Math.min(1, peak);
    });
  }, [envelope, compact, time?.in, time?.duration, time?.rate]);
  const empty = url && envelope === undefined ? '读取波形…' : '波形未加载';
  return <div className={`vw-waveform${compact ? ' is-clip' : ''}`}>
    {bars.length ? <svg viewBox={`0 0 ${bars.length} 2`} preserveAspectRatio="none"
      role="img" aria-label="音频采样波形">
      <path stroke="currentColor" strokeWidth=".8" d={bars.map((peak, i) =>
        `M${i + 0.5} ${1 - peak}v${2 * peak}`).join(' ')} />
    </svg> : <span title={empty}>{empty}</span>}
  </div>;
}

export function SentenceWaveform({ port, ctx, audio }: {
  port: VideoStudioPort; ctx: StudioSessionCtx; audio?: VoiceSentence['audio'];
}) {
  const key = JSON.stringify([ctx.workspace_id, ctx.root_path, audio?.file, audio?.sha256]);
  const [source, setSource] = useState<{ key: string; url: string }>();
  useEffect(() => {
    if (!audio?.file) return;
    let current = true;
    void port.resolveMediaUrl(ctx, audio.file).then(res => {
      if (current && res.ok) setSource({ key, url: res.url });
    }).catch(() => {});
    return () => { current = false; };
  }, [port, key]);
  return <AudioWaveform url={source?.key === key ? source.url : undefined} revision={audio?.sha256} />;
}
