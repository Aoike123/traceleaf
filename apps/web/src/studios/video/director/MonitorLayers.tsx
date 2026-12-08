import { useEffect, useMemo, useRef, type CSSProperties, type MutableRefObject } from 'react';
import type { CompositionDocument, CompositionLayer, LayerTransition } from '../../../contracts/video-studio.ts';
import { mediaTimeAt } from './timelinePreview.ts';

export interface SubtitleCuePreview {
  start: number;
  end: number;
  text: string;
}

function evaluateTransition(layer: CompositionLayer, localElapsed: number): {
  opacity: number;
  translateX: number;
  translateY: number;
  scale: number;
  clipPath?: string;
} {
  let opacity = 1;
  let translateX = 0;
  let translateY = 0;
  let scale = 1;
  let clipPath: string | undefined;

  const applyOne = (tr: LayerTransition | undefined, p: number, incoming: boolean) => {
    if (!tr || tr.kind === 'none' || p >= 1) return;
    const progress = incoming ? p : 1 - p;
    if (tr.kind === 'fade' || tr.kind === 'dissolve') {
      opacity *= progress;
    } else if (tr.kind === 'slide_up') {
      translateY += (1 - progress) * 48;
      opacity *= progress;
    } else if (tr.kind === 'zoom_in') {
      scale *= 0.88 + 0.12 * progress;
      opacity *= progress;
    } else if (tr.kind === 'wipe_left') {
      const pct = Math.round((1 - progress) * 100);
      clipPath = `inset(0 ${pct}% 0 0)`;
    } else if (tr.kind === 'wipe_right') {
      const pct = Math.round((1 - progress) * 100);
      clipPath = `inset(0 0 0 ${pct}%)`;
    }
  };

  if (layer.transitionIn && layer.transitionIn.duration > 0) {
    const p = Math.max(0, Math.min(1, localElapsed / layer.transitionIn.duration));
    applyOne(layer.transitionIn, p, true);
  }
  if (layer.transitionOut && layer.transitionOut.duration > 0) {
    const remain = layer.time.duration - localElapsed;
    if (remain < layer.transitionOut.duration) {
      const p = Math.max(0, Math.min(1, 1 - remain / layer.transitionOut.duration));
      applyOne(layer.transitionOut, p, false);
    }
  }
  return { opacity, translateX, translateY, scale, clipPath };
}

function DirectVideoLayer({
  src,
  localTime,
  playing,
  rate,
}: {
  src: string;
  localTime: number;
  playing: boolean;
  rate: number;
}) {
  const ref = useRef<HTMLVideoElement | null>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const seek = () => {
      const clamped = Math.max(0, Number.isFinite(el.duration) ? Math.min(localTime, el.duration) : localTime);
      if (Math.abs(el.currentTime - clamped) > (playing && rate > 0 ? 0.18 : 0.001)) {
        el.currentTime = clamped;
      }
    };
    if (el.readyState >= 1) seek();
    else el.addEventListener('loadedmetadata', seek, { once: true });
    el.playbackRate = Math.max(0.25, Math.min(4, rate));
    if (playing && rate > 0) {
      if (el.paused) void el.play().catch(() => {});
    } else if (!el.paused) {
      el.pause();
    }
    return () => el.removeEventListener('loadedmetadata', seek);
  }, [src, localTime, playing, rate]);

  return (
    <video
      ref={ref}
      src={src}
      muted
      playsInline
      preload="auto"
      style={{ width: '100%', height: '100%', objectFit: 'contain', display: 'block' }}
    />
  );
}

export function CompositeLayerStack({
  doc,
  subCompositions,
  resolvedMedia,
  subtitleCues,
  t,
  playing,
  rate,
  narrowSubtitle = false,
  depth = 0,
  layerPass = 'all',
  selectedLayerId,
  selectedLayerElRef,
}: {
  doc: CompositionDocument;
  subCompositions: Record<string, CompositionDocument>;
  resolvedMedia: Record<string, string>;
  subtitleCues: Record<string, SubtitleCuePreview[]>;
  t: number;
  playing: boolean;
  rate: number;
  narrowSubtitle?: boolean;
  depth?: number;
  layerPass?: 'all' | 'media' | 'overlay';
  selectedLayerId?: string | null;
  selectedLayerElRef?: MutableRefObject<HTMLDivElement | null>;
}) {
  const trackMap = useMemo(() => new Map(doc.tracks.map((tr) => [tr.id, tr])), [doc.tracks]);
  const orderedLayers = useMemo(
    () =>
      [...doc.layers].sort(
        (a, b) => (trackMap.get(a.trackId)?.order ?? 0) - (trackMap.get(b.trackId)?.order ?? 0),
      ),
    [doc.layers, trackMap],
  );

  return (
    <>
      {orderedLayers.map((layer) => {
        if (layer.hidden) return null;
        const track = trackMap.get(layer.trackId);
        if (track?.hidden) return null;
        const start = layer.time.start;
        const end = start + layer.time.duration;
        if (t < start || t >= end) return null;

        const localElapsed = t - start;
        const localTime = mediaTimeAt(layer.time, localElapsed);
        const src = layer.source ? doc.sources[layer.source] : undefined;
        if (!src) return null;

        const tr = layer.transform ?? {};
        const fx = evaluateTransition(layer, localElapsed);

        if (src.kind === 'subtitle') {
          return null;
        }

        const tx = (tr.x ?? 0) + fx.translateX;
        const ty = (tr.y ?? 0) + fx.translateY;
        const rot = tr.rotation ?? 0;
        const sx = (tr.scaleX ?? 1) * fx.scale;
        const sy = (tr.scaleY ?? 1) * fx.scale;
        const op = (tr.opacity ?? 1) * fx.opacity;
        const hasTransform = tx !== 0 || ty !== 0 || rot !== 0 || sx !== 1 || sy !== 1;
        const style: CSSProperties = {
          position: 'absolute',
          inset: 0,
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center',
          ...(op !== 1 ? { opacity: op } : {}),
          ...(hasTransform
            ? { transform: `translate(${tx}px, ${ty}px) rotate(${rot}deg) scale(${sx}, ${sy})` }
            : {}),
          ...(fx.clipPath ? { clipPath: fx.clipPath } : {}),
          pointerEvents: 'none',
        };
        const layerRef =
          layerPass !== 'overlay' && depth === 0 && selectedLayerId && layer.id === selectedLayerId
            ? selectedLayerElRef
            : undefined;

        if (src.kind === 'text') {
          if (layerPass === 'media') return null;
          const textStyle: CSSProperties = {
            position: 'absolute',
            left: '50%',
            top: '50%',
            zIndex: 6,
            maxWidth: '94%',
            ...(fx.opacity < 0.99 ? { opacity: fx.opacity } : {}),
            transform: `translate(-50%, -50%) translate(${tx}px, ${ty}px) rotate(${rot}deg) scale(${sx}, ${sy})`,
            ...(fx.clipPath ? { clipPath: fx.clipPath } : {}),
            pointerEvents: 'none',
          };
          return (
            <div key={layer.id} ref={layerRef} style={textStyle}>
              <div
                style={{
                  padding: '6px 14px',
                  borderRadius: 'var(--r-ctrl)',
                  background: 'var(--vw-panel)',
                  border: '1px solid rgba(229, 154, 56, 0.45)',
                  color: op < 0.95 ? 'var(--vw-text-2)' : 'var(--fg)',
                  fontSize: 'clamp(11px, 2.4cqw, 24px)',
                  fontWeight: 600,
                  letterSpacing: '0.02em',
                  textAlign: 'center',
                  whiteSpace: 'nowrap',
                }}
              >
                {src.text}
              </div>
            </div>
          );
        }

        if (src.kind === 'composition' && depth < 6) {
          const subDoc = subCompositions[src.path];
          if (!subDoc) {
            if (layerPass === 'media') return null;
            return (
              <div key={layer.id} style={style}>
                <span className="vw-badge is-warn">子合成：{layer.name}</span>
              </div>
            );
          }
          const compStyle = layerPass === 'overlay' ? { ...style, zIndex: 6 } : style;
          return (
            <div key={layer.id} ref={layerRef} style={compStyle}>
              <CompositeLayerStack
                doc={subDoc}
                subCompositions={subCompositions}
                resolvedMedia={resolvedMedia}
                subtitleCues={subtitleCues}
                t={localTime}
                playing={playing}
                rate={rate * (layer.time.rate ?? 1)}
                depth={depth + 1}
                layerPass={layerPass}
              />
            </div>
          );
        }

        if (src.kind === 'image' || src.kind === 'video') {
          if (layerPass === 'overlay') return null;
          const url = resolvedMedia[src.path];
          return (
            <div key={layer.id} ref={layerRef} style={style}>
              {url ? (
                src.kind === 'video' && !url.startsWith('data:image/svg+xml') ? (
                  <DirectVideoLayer src={url} localTime={localTime} playing={playing} rate={rate * (layer.time.rate ?? 1)} />
                ) : (
                  <img
                    src={url}
                    alt={layer.name}
                    draggable={false}
                    style={{ width: '100%', height: '100%', objectFit: 'contain', display: 'block' }}
                  />
                )
              ) : (
                <div
                  style={{
                    width: '86%',
                    height: '78%',
                    borderRadius: 'var(--r-ctrl)',
                    border: '1px dashed rgba(255, 255, 255, 0.2)',
                    background: 'var(--vw-panel)',
                    display: 'flex',
                    flexDirection: 'column',
                    alignItems: 'center',
                    justifyContent: 'center',
                    gap: 6,
                    color: 'var(--vw-text-2)',
                  }}
                >
                  <strong>{layer.name}</strong>
                  <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                    {src.path}
                  </span>
                </div>
              )}
            </div>
          );
        }

        return null;
      })}
    </>
  );
}
