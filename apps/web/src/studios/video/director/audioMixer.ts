import { mediaTimeAt } from './timelinePreview.ts';
/**
 * Lightweight synchronized Web/HTML5 audio mixer for Director playback.
 * Handles voice & audio layer sync, fade-in/fade-out gain, mute/solo, and playback rate.
 */
import type { CompositionDocument, CompositionLayer } from '../../../contracts/video-studio.ts';

interface MixerChannel {
  audio: HTMLAudioElement;
  url: string;
}

export class DirectorAudioMixer {
  private channels = new Map<string, MixerChannel>();

  sync(
    doc: CompositionDocument,
    t: number,
    playing: boolean,
    rate: number,
    masterMuted: boolean,
    masterVolume: number,
    resolvedUrls: Record<string, string>,
  ) {
    const trackById = new Map(doc.tracks.map((tr) => [tr.id, tr]));
    const hasSolo = doc.tracks.some((tr) => tr.solo);
    const activeIds = new Set<string>();

    for (const layer of doc.layers) {
      if (layer.hidden || layer.audio?.muted) continue;
      const track = trackById.get(layer.trackId);
      if (track?.muted || track?.hidden) continue;
      if (hasSolo && track && !track.solo) continue;

      const src = layer.source ? doc.sources[layer.source] : undefined;
      if (!src || (src.kind !== 'audio' && src.kind !== 'voice')) continue;
      const url = resolvedUrls[src.path];
      if (!url) continue;

      const start = layer.time.start;
      const end = start + layer.time.duration;
      if (t < start || t >= end) continue;

      activeIds.add(layer.id);
      const localTime = mediaTimeAt(layer.time, t - start);
      const gain = computeLayerGain(layer, t - start, masterMuted ? 0 : masterVolume);

      let ch = this.channels.get(layer.id);
      if (!ch || ch.url !== url) {
        if (ch) ch.audio.pause();
        const audio = new Audio(url);
        audio.preload = 'auto';
        ch = { audio, url };
        this.channels.set(layer.id, ch);
      }
      const el = ch.audio;
      el.volume = Math.max(0, Math.min(1, gain));
      const sourceRate = rate * (layer.time.rate ?? 1);
      const targetRate = Math.max(0.25, Math.min(4, sourceRate));
      if (Math.abs(el.playbackRate - targetRate) > 0.02) {
        el.playbackRate = targetRate;
      }
      if (Number.isFinite(el.duration) && localTime < el.duration) {
        if (Math.abs(el.currentTime - localTime) > (playing ? 0.22 : 0.05)) {
          el.currentTime = localTime;
        }
      }
      if (playing && sourceRate > 0) {
        if (el.paused) void el.play().catch(() => {});
      } else if (!el.paused) {
        el.pause();
      }
    }

    for (const [id, ch] of this.channels.entries()) {
      if (!activeIds.has(id) && !ch.audio.paused) {
        ch.audio.pause();
      }
    }
  }

  pauseAll() {
    for (const ch of this.channels.values()) {
      if (!ch.audio.paused) ch.audio.pause();
    }
  }

  dispose() {
    for (const ch of this.channels.values()) {
      ch.audio.pause();
      ch.audio.src = '';
    }
    this.channels.clear();
  }
}

function computeLayerGain(layer: CompositionLayer, elapsed: number, masterVolume: number): number {
  const base = layer.audio?.volume ?? 1;
  const dur = Math.max(0.01, layer.time.duration);
  const fadeIn = layer.audio?.fadeIn ?? 0;
  const fadeOut = layer.audio?.fadeOut ?? 0;
  let env = 1;
  if (fadeIn > 0 && elapsed < fadeIn) {
    env *= Math.max(0, elapsed / fadeIn);
  }
  const remain = dur - elapsed;
  if (fadeOut > 0 && remain < fadeOut) {
    env *= Math.max(0, remain / fadeOut);
  }
  return Math.max(0, Math.min(1, base * masterVolume * env));
}
