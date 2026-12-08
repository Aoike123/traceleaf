/**
 * D65 Optical Monitor Viewport:
 * Real-time layer compositor (image/video/text/subtitle/sub-composition) with transition
 * interpolation, interactive transform selection box + drag move, safe guides, frame pins,
 * and Space/J/K/L/Arrow playback transport (native DOM/WebAudio compositor).
 */
import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type MutableRefObject,
  type PointerEvent,
} from 'react';
import { isImeComposingEvent } from '../../../app/contexts/shellLayoutState.ts';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../../app/contexts/ShellNavigationContext.tsx';
import type {
  CanvasComment,
  CompositionDocument,
  CompositionLayer,
  LayerTransition,
} from '../../../contracts/video-studio.ts';
import {
  MuteIcon,
  PauseIcon,
  PlayIcon,
  SkipStartIcon,
  StepBackIcon,
  StepForwardIcon,
  VolumeIcon,
} from '../../../shell/Icons.tsx';
import { formatTimecode } from '../components/OpticalCueStrip.tsx';
import {
  createMonitorTransformSession,
  createScrubGestureSession,
} from '../canvas/useCanvasGestures.ts';
import { clampLayerScale, computeJogProgress } from './timelinePreview.ts';

export interface SubtitleCuePreview {
  start: number;
  end: number;
  text: string;
}

export interface MonitorViewportProps {
  doc: CompositionDocument;
  subCompositions: Record<string, CompositionDocument>;
  resolvedMedia: Record<string, string>;
  subtitleCues: Record<string, SubtitleCuePreview[]>;
  comments: CanvasComment[];
  t: number;
  playing: boolean;
  rate: number;
  loop: boolean;
  muted: boolean;
  volume: number;
  safeGuide: 'off' | '16:9' | '9:16';
  selectedLayerId: string | null;
  onSeek: (sec: number) => void;
  onTogglePlay: () => void;
  onSetRate: (rate: number) => void;
  onToggleLoop: () => void;
  onToggleMute: () => void;
  onChangeVolume: (vol: number) => void;
  onToggleSafeGuide: () => void;
  onSelectLayer: (layer: CompositionLayer | null) => void;
  onUpdateLayerTransform: (
    layerId: string,
    patch: { x?: number; y?: number; scaleX?: number; scaleY?: number },
  ) => void;
  onAddFrameComment: (timeSec: number, text: string) => void;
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
    const clamped = Math.max(0, Number.isFinite(el.duration) ? Math.min(localTime, el.duration) : localTime);
    if (el.readyState >= 1 && Math.abs(el.currentTime - clamped) > (playing ? 0.18 : 0.03)) {
      el.currentTime = clamped;
    }
    el.playbackRate = Math.max(0.25, Math.min(4, rate));
    if (playing && rate > 0) {
      if (el.paused) void el.play().catch(() => {});
    } else if (!el.paused) {
      el.pause();
    }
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

function CompositeLayerStack({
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
        const localTime = localElapsed * (layer.time.rate ?? 1) + (layer.time.in ?? 0);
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
                  <DirectVideoLayer src={url} localTime={localTime} playing={playing} rate={rate} />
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

export function MonitorViewport({
  doc,
  subCompositions,
  resolvedMedia,
  subtitleCues,
  comments,
  t,
  playing,
  rate,
  loop,
  muted,
  volume,
  safeGuide,
  selectedLayerId,
  onSeek,
  onTogglePlay,
  onSetRate,
  onToggleLoop,
  onToggleMute,
  onChangeVolume,
  onToggleSafeGuide,
  onSelectLayer,
  onUpdateLayerTransform,
  onAddFrameComment,
}: MonitorViewportProps) {
  const stageRef = useRef<HTMLDivElement | null>(null);
  const frameRef = useRef<HTMLDivElement | null>(null);
  const jogRef = useRef<HTMLDivElement | null>(null);
  const jogTrackRef = useRef<HTMLDivElement | null>(null);
  const jogFillRef = useRef<HTMLDivElement | null>(null);
  const jogHeadRailRef = useRef<HTMLDivElement | null>(null);
  const jogRectRef = useRef<{ left: number; width: number } | null>(null);
  const selBoxRef = useRef<HTMLDivElement | null>(null);
  const selectedLayerElRef = useRef<HTMLDivElement | null>(null);
  const activeDragCleanupRef = useRef<(() => void) | null>(null);
  const suppressStageClickRef = useRef(false);
  const [gestureActive, setGestureActive] = useState(false);
  const [pinDraft, setPinDraft] = useState('');
  const [showPinComposer, setShowPinComposer] = useState(false);
  const pinComposingRef = useRef(false);
  const hasShellNav = Boolean(useOptionalShellNavigation());

  useEscapeLayer(
    3,
    gestureActive,
    () => {
      activeDragCleanupRef.current?.();
      return true;
    },
    'monitor-gesture',
    stageRef,
  );

  useEffect(() => {
    if (!gestureActive || hasShellNav) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        activeDragCleanupRef.current?.();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [gestureActive, hasShellNav]);

  useEffect(() => {
    const trackEl = jogTrackRef.current;
    if (!trackEl) return;
    const measure = () => {
      const r = trackEl.getBoundingClientRect();
      if (r.width > 0) {
        jogRectRef.current = { left: r.left, width: r.width };
      }
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(measure);
    ro.observe(trackEl);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    return () => {
      activeDragCleanupRef.current?.();
    };
  }, []);

  const activeSubtitles = useMemo(() => {
    const trackMap = new Map(doc.tracks.map((tr) => [tr.id, tr]));
    const out: { key: string; text: string }[] = [];
    for (const layer of doc.layers) {
      if (layer.hidden) continue;
      const track = trackMap.get(layer.trackId);
      if (track?.hidden) continue;
      const start = layer.time.start;
      const end = start + layer.time.duration;
      if (t < start || t >= end) continue;
      const src = layer.source ? doc.sources[layer.source] : undefined;
      if (!src || src.kind !== 'subtitle') continue;
      const cues = subtitleCues[src.path] ?? [];
      const activeCue = cues.find((c) => t >= c.start && t <= c.end);
      if (activeCue) {
        out.push({ key: layer.id, text: activeCue.text });
      }
    }
    return out;
  }, [doc.layers, doc.sources, doc.tracks, subtitleCues, t]);

  const selectedLayer = useMemo(
    () => doc.layers.find((l) => l.id === selectedLayerId) ?? null,
    [doc.layers, selectedLayerId],
  );

  const frameComments = useMemo(
    () =>
      comments.filter((c) =>
        c.targets.some((tgt) => tgt.anchor?.kind === 'frame' && Math.abs((tgt.anchor.timeSec ?? -99) - t) <= 1.2),
      ),
    [comments, t],
  );

  const handleSelBoxDown = (e: PointerEvent<HTMLDivElement>) => {
    if (!selectedLayer || selectedLayer.locked) return;
    e.stopPropagation();
    activeDragCleanupRef.current?.();
    suppressStageClickRef.current = true;
    setGestureActive(true);
    const pointerId = e.pointerId;
    const startX = e.clientX;
    const startY = e.clientY;
    const origX = selectedLayer.transform?.x ?? 0;
    const origY = selectedLayer.transform?.y ?? 0;
    const origSX = selectedLayer.transform?.scaleX ?? 1;
    const origSY = selectedLayer.transform?.scaleY ?? 1;
    const origRot = selectedLayer.transform?.rotation ?? 0;
    const rect = frameRef.current?.getBoundingClientRect();
    const scaleFactor = rect && rect.width > 0 ? Math.max(1, doc.width) / rect.width : 1;
    const origSelTransform = `translate3d(${origX * 0.35}px, ${origY * 0.35}px, 0) scale(${origSX}, ${origSY})`;
    const origLayerTransform = selectedLayerElRef.current?.style.transform ?? '';
    const targetLayerId = selectedLayer.id;

    const cleanupListeners = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      setGestureActive(false);
      if (activeDragCleanupRef.current === onCancel) activeDragCleanupRef.current = null;
      window.setTimeout(() => {
        suppressStageClickRef.current = false;
      }, 0);
    };

    const session = createMonitorTransformSession<{ x: number; y: number }>({
      pointerId,
      startX,
      startY,
      origSelTransform,
      origLayerTransform,
      selBoxEl: selBoxRef.current,
      layerEl: selectedLayerElRef.current,
      computePreview: (clientX, clientY) => {
        const nextX = Math.round(origX + (clientX - startX) * scaleFactor * 0.5);
        const nextY = Math.round(origY + (clientY - startY) * scaleFactor * 0.5);
        return {
          selTransform: `translate3d(${nextX * 0.35}px, ${nextY * 0.35}px, 0) scale(${origSX}, ${origSY})`,
          layerTransform: `translate3d(${nextX}px, ${nextY}px, 0) rotate(${origRot}deg) scale(${origSX}, ${origSY})`,
          patch: { x: nextX, y: nextY },
        };
      },
      onCommit: (patch) => onUpdateLayerTransform(targetLayerId, patch),
      onCleanup: cleanupListeners,
    });

    const onMove = (ev: globalThis.PointerEvent) => session.onMove(ev);
    const onUp = (ev: globalThis.PointerEvent) => session.onUp(ev);
    const onCancel = () => session.onCancel();
    activeDragCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  const handleSelCornerDown = (
    e: PointerEvent<HTMLDivElement>,
    corner: 'nw' | 'ne' | 'sw' | 'se',
  ) => {
    if (!selectedLayer || selectedLayer.locked) return;
    e.stopPropagation();
    e.preventDefault();
    activeDragCleanupRef.current?.();
    suppressStageClickRef.current = true;
    setGestureActive(true);
    const pointerId = e.pointerId;
    const startX = e.clientX;
    const startY = e.clientY;
    const origX = selectedLayer.transform?.x ?? 0;
    const origY = selectedLayer.transform?.y ?? 0;
    const origSX = selectedLayer.transform?.scaleX ?? 1;
    const origSY = selectedLayer.transform?.scaleY ?? 1;
    const origRot = selectedLayer.transform?.rotation ?? 0;
    const rect = frameRef.current?.getBoundingClientRect();
    const baseW = rect && rect.width > 0 ? rect.width * 0.72 : 420;
    const baseH = rect && rect.height > 0 ? rect.height * 0.72 : 240;
    const signX = corner.includes('e') ? 1 : -1;
    const signY = corner.includes('s') ? 1 : -1;
    const origSelTransform = `translate3d(${origX * 0.35}px, ${origY * 0.35}px, 0) scale(${origSX}, ${origSY})`;
    const origLayerTransform = selectedLayerElRef.current?.style.transform ?? '';
    const targetLayerId = selectedLayer.id;

    const cleanupListeners = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      setGestureActive(false);
      if (activeDragCleanupRef.current === onCancel) activeDragCleanupRef.current = null;
      window.setTimeout(() => {
        suppressStageClickRef.current = false;
      }, 0);
    };

    const session = createMonitorTransformSession<{ scaleX: number; scaleY: number }>({
      pointerId,
      startX,
      startY,
      origSelTransform,
      origLayerTransform,
      selBoxEl: selBoxRef.current,
      layerEl: selectedLayerElRef.current,
      computePreview: (clientX, clientY) => {
        const dx = ((clientX - startX) * signX) / baseW;
        const dy = ((clientY - startY) * signY) / baseH;
        const nextSX = clampLayerScale(origSX + dx);
        const nextSY = clampLayerScale(origSY + dy);
        return {
          selTransform: `translate3d(${origX * 0.35}px, ${origY * 0.35}px, 0) scale(${nextSX}, ${nextSY})`,
          layerTransform: `translate3d(${origX}px, ${origY}px, 0) rotate(${origRot}deg) scale(${nextSX}, ${nextSY})`,
          patch: { scaleX: nextSX, scaleY: nextSY },
        };
      },
      onCommit: (patch) => onUpdateLayerTransform(targetLayerId, patch),
      onCleanup: cleanupListeners,
    });

    const onMove = (ev: globalThis.PointerEvent) => session.onMove(ev);
    const onUp = (ev: globalThis.PointerEvent) => session.onUp(ev);
    const onCancel = () => session.onCancel();
    activeDragCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  const handleJogPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    activeDragCleanupRef.current?.();
    const pointerId = e.pointerId;
    const freshRect = jogTrackRef.current?.getBoundingClientRect() ?? jogRef.current?.getBoundingClientRect();
    if (freshRect && freshRect.width > 0) {
      jogRectRef.current = { left: freshRect.left, width: freshRect.width };
    }
    const cachedRect = jogRectRef.current;
    if (!cachedRect || cachedRect.width <= 0) return;
    const totalDuration = Math.max(0.1, doc.duration);
    const origT = t;
    setGestureActive(true);

    const applyJogDom = (sec: number) => {
      const progress = computeJogProgress(sec, totalDuration);
      if (jogFillRef.current) {
        jogFillRef.current.style.transform = progress.fillTransform;
      }
      if (jogHeadRailRef.current) {
        jogHeadRailRef.current.style.transform = progress.headRailTransform;
      }
    };

    const cleanupListeners = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      setGestureActive(false);
      if (activeDragCleanupRef.current === onCancel) activeDragCleanupRef.current = null;
    };

    const session = createScrubGestureSession({
      pointerId,
      origSec: origT,
      initialClientX: e.clientX,
      computeSec: (clientX) => {
        const ratio = Math.max(0, Math.min(1, (clientX - cachedRect.left) / cachedRect.width));
        return ratio * totalDuration;
      },
      onPreviewSec: applyJogDom,
      onSeek,
      onCleanup: cleanupListeners,
    });

    const onMove = (ev: globalThis.PointerEvent) => session.onMove(ev);
    const onUp = (ev: globalThis.PointerEvent) => session.onUp(ev);
    const onCancel = () => session.onCancel();
    activeDragCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  const jog = computeJogProgress(t, doc.duration);

  return (
    <>
      {/* 16:9 Pure Monitor Stage */}
      <div
        ref={stageRef}
        className="vw-dir-stage"
        onClick={() => {
          if (suppressStageClickRef.current) {
            suppressStageClickRef.current = false;
            return;
          }
          onSelectLayer(null);
        }}
      >
        <div
          ref={frameRef}
          className="vw-dir-frame"
          style={{
            aspectRatio: `${Math.max(1, doc.width)} / ${Math.max(1, doc.height)}`,
            width: `min(100cqw, calc(100cqh * ${Math.max(1, doc.width)} / ${Math.max(1, doc.height)}))`,
          }}
        >
          <CompositeLayerStack
            doc={doc}
            subCompositions={subCompositions}
            resolvedMedia={resolvedMedia}
            subtitleCues={subtitleCues}
            t={t}
            playing={playing}
            rate={rate}
            narrowSubtitle={safeGuide === '9:16'}
            layerPass="media"
            selectedLayerId={selectedLayerId}
            selectedLayerElRef={selectedLayerElRef}
          />

          {safeGuide === '16:9' && (
            <>
              <div className="vw-dir-safe-box is-action" title="90% 画面安全区" />
              <div className="vw-dir-safe-box is-title" title="80% 字幕标题安全区" />
            </>
          )}
          {safeGuide === '9:16' && (
            <div className="vw-dir-safe-box is-9-16" title="9:16 竖屏裁切安全框" />
          )}

          {selectedLayer &&
            t >= selectedLayer.time.start &&
            t < selectedLayer.time.start + selectedLayer.time.duration && (
              <div
                ref={selBoxRef}
                className="vw-dir-selbox"
                style={{
                  inset: '14% 14%',
                  transform: `translate3d(${(selectedLayer.transform?.x ?? 0) * 0.35}px, ${(selectedLayer.transform?.y ?? 0) * 0.35}px, 0) scale(${selectedLayer.transform?.scaleX ?? 1}, ${selectedLayer.transform?.scaleY ?? 1})`,
                }}
                title={`拖拽微调图层「${selectedLayer.name}」位置或四角缩放`}
                onPointerDown={handleSelBoxDown}
                onClick={(e) => e.stopPropagation()}
              >
                {(['nw', 'ne', 'sw', 'se'] as const).map((corner) => (
                  <div
                    key={corner}
                    className={`vw-handle is-${corner}`}
                    style={{
                      left: corner.includes('w') ? 0 : '100%',
                      top: corner.includes('n') ? 0 : '100%',
                    }}
                    onPointerDown={(e) => handleSelCornerDown(e, corner)}
                  />
                ))}
              </div>
            )}

          <CompositeLayerStack
            doc={doc}
            subCompositions={subCompositions}
            resolvedMedia={resolvedMedia}
            subtitleCues={subtitleCues}
            t={t}
            playing={playing}
            rate={rate}
            narrowSubtitle={safeGuide === '9:16'}
            layerPass="overlay"
            selectedLayerId={selectedLayerId}
            selectedLayerElRef={selectedLayerElRef}
          />

          {frameComments.map((cm, idx) => (
            <div
              key={cm.id}
              className={`vw-pin${cm.resolved ? ' is-done' : ''}`}
              style={{ left: `${24 + idx * 14}%`, top: '16%' }}
              title={cm.text}
            >
              {idx + 1}
            </div>
          ))}
        </div>
      </div>

      <div className="vw-dir-caption-slot" aria-live="off">
        {activeSubtitles.map((cue) => (
          <div
            key={cue.key}
            className={`vw-dir-subtitle-bar${safeGuide === '9:16' ? ' is-narrow' : ''}`}
          >
            {cue.text}
          </div>
        ))}
      </div>

      {/* Scrub Jog Bar */}
      <div
        ref={jogRef}
        className="vw-dir-jog"
        tabIndex={0}
        role="slider"
        aria-label="播放进度条"
        aria-valuemin={0}
        aria-valuemax={doc.duration}
        aria-valuenow={Number(t.toFixed(2))}
        aria-valuetext={formatTimecode(t, doc.fps, 'auto')}
        onPointerDown={handleJogPointerDown}
        onKeyDown={(e) => {
          const frameStep = 1 / Math.max(1, doc.fps);
          const step = e.shiftKey ? frameStep : Math.max(0.5, frameStep);
          if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') {
            e.preventDefault();
            e.stopPropagation();
            onSeek(Math.max(0, t - step));
          } else if (e.key === 'ArrowRight' || e.key === 'ArrowUp') {
            e.preventDefault();
            e.stopPropagation();
            onSeek(Math.min(doc.duration, t + step));
          } else if (e.key === 'Home') {
            e.preventDefault();
            e.stopPropagation();
            onSeek(0);
          } else if (e.key === 'End') {
            e.preventDefault();
            e.stopPropagation();
            onSeek(doc.duration);
          }
        }}
      >
        <div className="vw-dir-jog-track" ref={jogTrackRef}>
          <div
            ref={jogFillRef}
            className="vw-dir-jog-fill"
            style={{ transform: jog.fillTransform }}
          />
          <div
            ref={jogHeadRailRef}
            className="vw-dir-jog-head-rail"
            style={{ transform: jog.headRailTransform }}
          >
            <div className="vw-dir-jog-head" />
          </div>
        </div>
      </div>

      {/* Transport Controls */}
      <div className="vw-dir-vctl">
        <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
          <span className="vw-tc" style={{ fontSize: 12, color: 'var(--vw-text)' }}>
            {formatTimecode(t, doc.fps, 'auto')}
          </span>
          <span style={{ color: 'var(--vw-text-3)', fontSize: 11 }}>/</span>
          <span className="vw-tc" style={{ fontSize: 12, color: 'var(--vw-text-3)' }}>
            {formatTimecode(doc.duration, doc.fps, 'auto')}
          </span>
          <span className="vw-badge vw-mono" style={{ height: 18 }}>
            {doc.width}×{doc.height} · {doc.fps}fps
          </span>
        </div>

        <div className="vw-dir-transport">
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            title="跳回片头"
            aria-label="跳回片头"
            onClick={() => onSeek(0)}
          >
            <SkipStartIcon size={13} />
          </button>
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            title="后退一帧"
            aria-label="后退一帧"
            onClick={() => onSeek(Math.max(0, t - 1 / Math.max(1, doc.fps)))}
          >
            <StepBackIcon size={13} />
          </button>
          <button
            type="button"
            className={`vw-dir-tp-primary${playing ? ' is-playing' : ''}`}
            title={playing ? '暂停播放' : '开始播放'}
            aria-label={playing ? '暂停' : '播放'}
            onClick={onTogglePlay}
          >
            {playing ? <PauseIcon size={13} /> : <PlayIcon size={13} />}
          </button>
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            title="前进一帧"
            aria-label="前进一帧"
            onClick={() => onSeek(Math.min(doc.duration, t + 1 / Math.max(1, doc.fps)))}
          >
            <StepForwardIcon size={13} />
          </button>
          <button
            type="button"
            className={`vw-btn vw-btn-ghost vw-mono${rate !== 1 ? ' is-active' : ''}`}
            style={{ color: rate !== 1 ? 'var(--vw-sel-2)' : undefined }}
            title="切换倍速"
            onClick={() => onSetRate(rate === 1 ? 1.5 : rate === 1.5 ? 2 : 1)}
          >
            {rate}×
          </button>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'flex-end', gap: 6 }}>
          <button
            type="button"
            className={`vw-btn vw-btn-ghost${loop ? ' is-active' : ''}`}
            style={{ color: loop ? 'var(--vw-sel-2)' : undefined }}
            onClick={onToggleLoop}
          >
            循环
          </button>
          <button
            type="button"
            className={`vw-btn vw-btn-ghost${safeGuide !== 'off' ? ' is-active' : ''}`}
            style={{ color: safeGuide !== 'off' ? 'var(--vw-sel-2)' : undefined }}
            onClick={onToggleSafeGuide}
            title="切换 16:9 / 9:16 安全参考框"
          >
            安全框{safeGuide === 'off' ? '' : ` · ${safeGuide}`}
          </button>
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            onClick={() => setShowPinComposer((v) => !v)}
          >
            帧批注
          </button>
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            onClick={onToggleMute}
            title={muted ? '取消静音' : '静音'}
          >
            {muted ? <MuteIcon size={13} /> : <VolumeIcon size={13} />}
            <span>{muted ? '静音' : `${Math.round(volume * 100)}%`}</span>
          </button>
          <input
            type="range"
            min={0}
            max={1}
            step={0.05}
            value={muted ? 0 : volume}
            aria-label="主音量"
            style={{ width: 64 }}
            onChange={(e) => onChangeVolume(Number(e.target.value))}
          />
        </div>
      </div>

      {showPinComposer && (
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: 8,
            padding: '6px 12px',
            background: 'var(--vw-strip)',
            borderBottom: '1px solid var(--vw-line-1)',
          }}
        >
          <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-sel-2)' }}>
            @{formatTimecode(t, doc.fps, 'auto')}
          </span>
          <input
            type="text"
            className="vw-input"
            style={{ flex: 1, height: 24, fontSize: 12 }}
            value={pinDraft}
            placeholder="针对当前画面帧写下批注意见…"
            onCompositionStart={() => {
              pinComposingRef.current = true;
            }}
            onCompositionEnd={() => {
              pinComposingRef.current = false;
            }}
            onChange={(e) => setPinDraft(e.target.value)}
            onKeyDown={(e) => {
              if (isImeComposingEvent(e, pinComposingRef.current)) return;
              if (e.key === 'Enter' && pinDraft.trim()) {
                onAddFrameComment(t, pinDraft);
                setPinDraft('');
                setShowPinComposer(false);
              }
            }}
          />
          <button
            type="button"
            className="vw-btn vw-btn-primary"
            style={{ height: 24, fontSize: 11 }}
            disabled={!pinDraft.trim()}
            onClick={() => {
              onAddFrameComment(t, pinDraft);
              setPinDraft('');
              setShowPinComposer(false);
            }}
          >
            钉在此帧
          </button>
        </div>
      )}
    </>
  );
}
