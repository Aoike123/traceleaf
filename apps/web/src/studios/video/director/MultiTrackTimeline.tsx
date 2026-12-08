/**
 * Multi-Track Timeline (`164px–640px` resizable split):
 * - Zoomable `MM:SS` ruler & Signal Vermilion playhead needle + snap guides
 * - Track mute/hide/lock
 * - Clip drag-move, left/right trim handles, split (`S`), delete (`Delete`)
 * - Sub-composition drill-down (`单独打开这一组`) & drag-drop asset placement
 */
import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type DragEvent,
  type PointerEvent,
} from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../../app/contexts/ShellNavigationContext.tsx';
import type {
  CompositionDocument,
  CompositionLayer,
  CompositionTrack,
  VideoNodeKind,
} from '../../../contracts/video-studio.ts';
import { formatTimecode } from '../components/OpticalCueStrip.tsx';
import {
  clampTimelineHeight,
  computeClipDragPreview,
  computeClipTrimPreview,
  computePlayheadTransform,
  formatClipPreviewTransform,
  RULER_LEAD_IN,
  TIMELINE_MAX_HEIGHT_PX,
  TIMELINE_MIN_HEIGHT_PX,
  type ClipTimeValues,
  type ClipTransformPreview,
} from './timelinePreview.ts';

export {
  clampTimelineHeight,
  computeClipDragPreview,
  computeClipTrimPreview,
  computePlayheadTransform,
  formatClipPreviewTransform,
  TIMELINE_MAX_HEIGHT_PX,
  TIMELINE_MIN_HEIGHT_PX,
  type ClipTimeValues,
  type ClipTransformPreview,
};

export interface MultiTrackTimelineProps {
  doc: CompositionDocument;
  t: number;
  selectedLayerId: string | null;
  heightPx: number;
  undoCount?: number;
  redoCount?: number;
  onUndo?: () => void;
  onRedo?: () => void;
  onResizeHeight: (nextPx: number) => void;
  onSeek: (sec: number) => void;
  onSelectLayer: (layer: CompositionLayer | null) => void;
  onUpdateLayerTime: (layerId: string, time: { start: number; duration: number; in?: number }) => void;
  onSplitLayer: (layerId: string, atSec: number) => void;
  onDeleteLayer: (layerId: string) => void;
  onToggleTrackFlag: (trackId: string, flag: 'muted' | 'hidden' | 'locked') => void;
  onOpenSubComposition: (compPath: string, label: string) => void;
  onDropAssetToTrack: (
    trackId: string,
    atSec: number,
    payload: { asset: string; label: string; kind?: VideoNodeKind },
  ) => void;
}

export function MultiTrackTimeline({
  doc,
  t,
  selectedLayerId,
  heightPx,
  undoCount = 0,
  redoCount = 0,
  onUndo,
  onRedo,
  onResizeHeight,
  onSeek,
  onSelectLayer,
  onUpdateLayerTime,
  onSplitLayer,
  onDeleteLayer,
  onToggleTrackFlag,
  onOpenSubComposition,
  onDropAssetToTrack,
}: MultiTrackTimelineProps) {
  const [pxPerSec, setPxPerSec] = useState(26);
  const [snapSec, setSnapSec] = useState<number | null>(null);
  const [tlMenu, setTlMenu] = useState<{
    x: number;
    y: number;
    layer?: CompositionLayer;
    track?: CompositionTrack;
  } | null>(null);
  const hasShellNav = Boolean(useOptionalShellNavigation());
  const scrubRafRef = useRef<number | null>(null);
  const pendingSeekRef = useRef<number | null>(null);
  const dragRafRef = useRef<number | null>(null);
  const pendingDragRef = useRef<(() => void) | null>(null);
  const clipRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const activeGestureCleanupRef = useRef<(() => void) | null>(null);
  const timelineContainerRef = useRef<HTMLDivElement | null>(null);
  const suppressTrackClickRef = useRef(false);
  const [gestureActive, setGestureActive] = useState(false);

  useEscapeLayer(
    2,
    Boolean(tlMenu),
    () => {
      setTlMenu(null);
      return true;
    },
    'timeline-menu',
    timelineContainerRef,
  );

  useEscapeLayer(
    3,
    gestureActive,
    () => {
      activeGestureCleanupRef.current?.();
      return true;
    },
    'timeline-gesture',
    timelineContainerRef,
  );

  useEffect(() => {
    if (!gestureActive || hasShellNav) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        activeGestureCleanupRef.current?.();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [gestureActive, hasShellNav]);

  useEffect(() => {
    return () => {
      activeGestureCleanupRef.current?.();
      if (scrubRafRef.current !== null) cancelAnimationFrame(scrubRafRef.current);
      if (dragRafRef.current !== null) cancelAnimationFrame(dragRafRef.current);
    };
  }, []);

  useEffect(() => {
    if (!tlMenu) return;
    const close = () => setTlMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (!hasShellNav && e.key === 'Escape') setTlMenu(null);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [hasShellNav, tlMenu]);
  const tracksScrollRef = useRef<HTMLDivElement | null>(null);

  const sortedTracks = useMemo(
    () => [...doc.tracks].sort((a, b) => a.order - b.order),
    [doc.tracks],
  );

  const totalSec = Math.max(doc.duration, 10);
  const timelineWidth = Math.max(760, Math.ceil((totalSec + 4) * pxPerSec));

  const majorStep = pxPerSec >= 40 ? 2 : pxPerSec >= 20 ? 5 : 10;
  const ticks = useMemo(() => {
    const out: Array<{ sec: number; major: boolean }> = [];
    for (let s = 0; s <= totalSec + 2; s += 1) {
      out.push({ sec: s, major: s % majorStep === 0 });
    }
    return out;
  }, [totalSec, majorStep]);

  const selectedLayer = useMemo(
    () => doc.layers.find((l) => l.id === selectedLayerId) ?? null,
    [doc.layers, selectedLayerId],
  );
  const selectedSource = selectedLayer?.source ? doc.sources[selectedLayer.source] : undefined;

  /* Split divider resize (150px - 640px) */
  const handleSplitDown = (e: PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    activeGestureCleanupRef.current?.();
    const pointerId = e.pointerId;
    const startY = e.clientY;
    const origH = heightPx;
    let cancelled = false;
    setGestureActive(true);
    const onMove = (ev: globalThis.PointerEvent) => {
      if (cancelled || ev.pointerId !== pointerId) return;
      const next = clampTimelineHeight(origH - (ev.clientY - startY));
      pendingDragRef.current = () => onResizeHeight(next);
      if (dragRafRef.current === null) {
        dragRafRef.current = requestAnimationFrame(() => {
          dragRafRef.current = null;
          if (!cancelled) {
            pendingDragRef.current?.();
          }
          pendingDragRef.current = null;
        });
      }
    };
    const teardown = (flushPending: boolean) => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      if (dragRafRef.current !== null) {
        cancelAnimationFrame(dragRafRef.current);
        dragRafRef.current = null;
      }
      if (flushPending && !cancelled) {
        pendingDragRef.current?.();
      }
      pendingDragRef.current = null;
      setGestureActive(false);
      if (activeGestureCleanupRef.current === onCancel) {
        activeGestureCleanupRef.current = null;
      }
    };
    const onUp = (ev: globalThis.PointerEvent) => {
      if (cancelled || ev.pointerId !== pointerId) return;
      teardown(true);
    };
    const onCancel = () => {
      if (cancelled) return;
      cancelled = true;
      teardown(false);
      onResizeHeight(origH);
    };
    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  /* Ruler click/drag scrub (rAF-batched) */
  const handleRulerDown = (e: PointerEvent<HTMLDivElement>) => {
    activeGestureCleanupRef.current?.();
    const pointerId = e.pointerId;
    const computeSec = (clientX: number) => {
      const el = tracksScrollRef.current;
      if (!el) return null;
      const rect = el.getBoundingClientRect();
      const x = clientX - rect.left + el.scrollLeft - RULER_LEAD_IN;
      return Math.max(0, Math.min(doc.duration, x / pxPerSec));
    };
    const initialSec = computeSec(e.clientX);
    if (initialSec !== null) onSeek(initialSec);

    const onMove = (ev: globalThis.PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      const nextSec = computeSec(ev.clientX);
      if (nextSec === null) return;
      pendingSeekRef.current = nextSec;
      if (scrubRafRef.current === null) {
        scrubRafRef.current = requestAnimationFrame(() => {
          scrubRafRef.current = null;
          const queued = pendingSeekRef.current;
          pendingSeekRef.current = null;
          if (queued !== null) onSeek(queued);
        });
      }
    };
    const teardown = (flushPending: boolean) => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      if (scrubRafRef.current !== null) {
        cancelAnimationFrame(scrubRafRef.current);
        scrubRafRef.current = null;
      }
      if (flushPending && pendingSeekRef.current !== null) {
        const queued = pendingSeekRef.current;
        pendingSeekRef.current = null;
        onSeek(queued);
      } else {
        pendingSeekRef.current = null;
      }
      if (activeGestureCleanupRef.current === onCancel) {
        activeGestureCleanupRef.current = null;
      }
    };
    const onUp = (ev: globalThis.PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      teardown(true);
    };
    const onCancel = () => teardown(false);
    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  /* Clip drag move: GPU transform preview per frame, commit persistent state once on pointerup */
  const handleClipPointerDown = (
    e: PointerEvent<HTMLDivElement>,
    layer: CompositionLayer,
    track?: CompositionTrack,
  ) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    onSelectLayer(layer);
    if (track?.locked || layer.locked) return;

    activeGestureCleanupRef.current?.();
    suppressTrackClickRef.current = false;
    const pointerId = e.pointerId;
    const startX = e.clientX;
    const origStart = layer.time.start;
    const clipEl = e.currentTarget;
    const snapTargets = [0, t];
    for (const other of doc.layers) {
      if (other.id !== layer.id) {
        snapTargets.push(other.time.start, other.time.start + other.time.duration);
      }
    }

    let latestPreview: ClipTransformPreview | null = null;
    let lastSnap: number | null = null;
    let hasMoved = false;
    let cancelled = false;
    let lastClientX = e.clientX;
    setGestureActive(true);

    const applyMovePreview = (clientX: number) => {
      if (cancelled) return;
      if (!hasMoved && Math.abs(clientX - startX) < 1) return;
      hasMoved = true;
      const preview = computeClipDragPreview({
        origStart,
        duration: layer.time.duration,
        inTime: layer.time.in,
        deltaX: clientX - startX,
        pxPerSec,
        snapTargets,
      });
      latestPreview = preview;
      clipEl.style.transformOrigin = 'left center';
      clipEl.style.transform = formatClipPreviewTransform(preview.dxPx, preview.scaleX);
      clipEl.classList.add('is-dragging');
      if (preview.snapSec !== lastSnap) {
        lastSnap = preview.snapSec;
        setSnapSec(preview.snapSec);
      }
    };

    const onMove = (ev: globalThis.PointerEvent) => {
      if (cancelled || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      pendingDragRef.current = () => applyMovePreview(lastClientX);
      if (dragRafRef.current === null) {
        dragRafRef.current = requestAnimationFrame(() => {
          dragRafRef.current = null;
          if (!cancelled) {
            pendingDragRef.current?.();
          }
          pendingDragRef.current = null;
        });
      }
    };

    const teardown = (commit: boolean) => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      if (dragRafRef.current !== null) {
        cancelAnimationFrame(dragRafRef.current);
        dragRafRef.current = null;
      }
      pendingDragRef.current = null;
      const shouldCommit = commit && !cancelled;
      if (shouldCommit) {
        applyMovePreview(lastClientX);
      }
      clipEl.style.transform = '';
      clipEl.style.transformOrigin = '';
      clipEl.classList.remove('is-dragging');
      setSnapSec(null);
      setGestureActive(false);
      if (hasMoved || cancelled) {
        suppressTrackClickRef.current = true;
        window.setTimeout(() => {
          suppressTrackClickRef.current = false;
        }, 0);
      }
      if (shouldCommit && hasMoved && latestPreview) {
        onUpdateLayerTime(layer.id, latestPreview.committedTime);
      }
      latestPreview = null;
      if (activeGestureCleanupRef.current === onCancel) {
        activeGestureCleanupRef.current = null;
      }
    };

    const onUp = (ev: globalThis.PointerEvent) => {
      if (cancelled || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      teardown(true);
    };
    const onCancel = () => {
      if (cancelled) return;
      cancelled = true;
      suppressTrackClickRef.current = true;
      teardown(false);
    };

    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  /* Trim left or right edge: GPU transform preview per frame, commit persistent state once on pointerup */
  const handleTrimDown = (
    e: PointerEvent<HTMLDivElement>,
    layer: CompositionLayer,
    side: 'left' | 'right',
    track?: CompositionTrack,
  ) => {
    e.stopPropagation();
    e.preventDefault();
    if (track?.locked || layer.locked) return;

    activeGestureCleanupRef.current?.();
    suppressTrackClickRef.current = false;
    const pointerId = e.pointerId;
    const startX = e.clientX;
    const origStart = layer.time.start;
    const origDur = layer.time.duration;
    const origIn = layer.time.in ?? 0;
    const clipEl = clipRefs.current.get(layer.id) ?? (e.currentTarget.parentElement as HTMLDivElement | null);

    let latestPreview: ClipTransformPreview | null = null;
    let hasMoved = false;
    let cancelled = false;
    let lastClientX = e.clientX;
    setGestureActive(true);

    const applyTrimPreview = (clientX: number) => {
      if (cancelled) return;
      if (!hasMoved && Math.abs(clientX - startX) < 1) return;
      hasMoved = true;
      const preview = computeClipTrimPreview({
        side,
        origStart,
        origDuration: origDur,
        origIn,
        deltaX: clientX - startX,
        pxPerSec,
      });
      latestPreview = preview;
      if (clipEl) {
        clipEl.style.transformOrigin = 'left center';
        clipEl.style.transform = formatClipPreviewTransform(preview.dxPx, preview.scaleX);
        clipEl.classList.add('is-dragging');
      }
    };

    const onMove = (ev: globalThis.PointerEvent) => {
      if (cancelled || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      pendingDragRef.current = () => applyTrimPreview(lastClientX);
      if (dragRafRef.current === null) {
        dragRafRef.current = requestAnimationFrame(() => {
          dragRafRef.current = null;
          if (!cancelled) {
            pendingDragRef.current?.();
          }
          pendingDragRef.current = null;
        });
      }
    };

    const teardown = (commit: boolean) => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      if (dragRafRef.current !== null) {
        cancelAnimationFrame(dragRafRef.current);
        dragRafRef.current = null;
      }
      pendingDragRef.current = null;
      const shouldCommit = commit && !cancelled;
      if (shouldCommit) {
        applyTrimPreview(lastClientX);
      }
      if (clipEl) {
        clipEl.style.transform = '';
        clipEl.style.transformOrigin = '';
        clipEl.classList.remove('is-dragging');
      }
      setGestureActive(false);
      if (hasMoved || cancelled) {
        suppressTrackClickRef.current = true;
        window.setTimeout(() => {
          suppressTrackClickRef.current = false;
        }, 0);
      }
      if (shouldCommit && hasMoved && latestPreview) {
        onUpdateLayerTime(layer.id, latestPreview.committedTime);
      }
      latestPreview = null;
      if (activeGestureCleanupRef.current === onCancel) {
        activeGestureCleanupRef.current = null;
      }
    };

    const onUp = (ev: globalThis.PointerEvent) => {
      if (cancelled || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      teardown(true);
    };
    const onCancel = () => {
      if (cancelled) return;
      cancelled = true;
      suppressTrackClickRef.current = true;
      teardown(false);
    };

    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  const handleTrackDrop = (e: DragEvent<HTMLDivElement>, trackId: string) => {
    e.preventDefault();
    const raw = e.dataTransfer.getData('application/x-meridian-asset');
    if (!raw || !tracksScrollRef.current) return;
    try {
      const parsed = JSON.parse(raw) as { asset: string; label: string; kind?: VideoNodeKind };
      const rect = tracksScrollRef.current.getBoundingClientRect();
      const x = e.clientX - rect.left + tracksScrollRef.current.scrollLeft - RULER_LEAD_IN;
      const atSec = Math.max(0, Number((x / pxPerSec).toFixed(2)));
      onDropAssetToTrack(trackId, atSec, parsed);
    } catch {
      // ignore invalid drag payload
    }
  };

  return (
    <>
      <div className="vw-dir-tlbar">
        <div
          className="vw-dir-tlresize"
          title="拖拽调整时间线区域高度"
          onPointerDown={handleSplitDown}
        />
        <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
          {onUndo && (
            <button
              type="button"
              className="vw-btn vw-btn-ghost"
              disabled={undoCount === 0}
              title="撤销上一步剪辑操作（Ctrl+Z）"
              onClick={onUndo}
            >
              撤销
            </button>
          )}
          {onRedo && (
            <button
              type="button"
              className="vw-btn vw-btn-ghost"
              disabled={redoCount === 0}
              title="重做剪辑操作（Ctrl+Shift+Z）"
              onClick={onRedo}
            >
              重做
            </button>
          )}
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            disabled={!selectedLayer}
            title="在当前红线位置分割选中片段"
            onClick={() => selectedLayer && onSplitLayer(selectedLayer.id, t)}
          >
            分割片段
          </button>
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            disabled={!selectedLayer}
            title="删除选中片段"
            onClick={() => selectedLayer && onDeleteLayer(selectedLayer.id)}
          >
            删除片段
          </button>
          {selectedLayer && selectedSource?.kind === 'composition' && (
            <button
              type="button"
              className="vw-btn vw-btn-primary"
              style={{ height: 24, fontSize: 11 }}
              onClick={() => onOpenSubComposition(selectedSource.path, selectedLayer.name)}
            >
              单独打开这一组
            </button>
          )}
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }} role="group" aria-label="时间线高度调节">
            <button
              type="button"
              className="vw-btn vw-btn-ghost"
              style={{ minWidth: 24, minHeight: 24, padding: '0 6px' }}
              aria-label="减小时间线高度"
              title="减小时间线高度"
              disabled={heightPx <= TIMELINE_MIN_HEIGHT_PX}
              onClick={() => onResizeHeight(clampTimelineHeight(heightPx - 32))}
            >
              -
            </button>
            <button
              type="button"
              className="vw-btn vw-btn-ghost"
              style={{ minWidth: 24, minHeight: 24, padding: '0 6px' }}
              aria-label="增大时间线高度"
              title="增大时间线高度"
              disabled={heightPx >= TIMELINE_MAX_HEIGHT_PX}
              onClick={() => onResizeHeight(clampTimelineHeight(heightPx + 32))}
            >
              +
            </button>
          </div>
          <span style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>时间轴缩放</span>
          <input
            type="range"
            min={10}
            max={80}
            step={2}
            value={pxPerSec}
            aria-label="时间轴缩放比例"
            style={{ width: 92 }}
            onChange={(e) => setPxPerSec(Number(e.target.value))}
          />
          <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-2)', width: 38 }}>
            {pxPerSec}px
          </span>
        </div>
      </div>

      <div ref={timelineContainerRef} className="vw-dir-tl" style={{ height: heightPx }}>
        {/* Left Track Headers */}
        <div className="vw-dir-heads">
          <div className="vw-dir-corner">
            <span>轨道（{sortedTracks.length}）</span>
            <span className="vw-mono">{doc.layers.length} 片段</span>
          </div>
          {sortedTracks.map((track) => (
            <div
              key={track.id}
              className="vw-dir-th"
              onContextMenu={(e) => {
                e.preventDefault();
                setTlMenu({ x: e.clientX, y: e.clientY, track });
              }}
            >
              <span
                className="vw-dir-th-bar"
                style={{ background: track.color ?? 'var(--vw-text-3)' }}
              />
              <span
                style={{
                  flex: 1,
                  minWidth: 0,
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                  whiteSpace: 'nowrap',
                  fontSize: 12,
                  color: track.hidden ? 'var(--vw-text-3)' : 'var(--vw-text)',
                }}
              >
                {track.label}
              </span>
              <button
                type="button"
                className={`vw-btn vw-btn-ghost${track.muted ? ' is-active' : ''}`}
                style={{
                  minWidth: 24,
                  height: 24,
                  padding: '0 4px',
                  fontSize: 11,
                  color: track.muted ? 'var(--vw-err)' : undefined,
                }}
                title="轨道静音"
                onClick={() => onToggleTrackFlag(track.id, 'muted')}
              >
                静
              </button>
              <button
                type="button"
                className={`vw-btn vw-btn-ghost${track.hidden ? ' is-active' : ''}`}
                style={{
                  minWidth: 24,
                  height: 24,
                  padding: '0 4px',
                  fontSize: 11,
                  color: track.hidden ? 'var(--vw-warn)' : undefined,
                }}
                title="隐藏轨道画面"
                onClick={() => onToggleTrackFlag(track.id, 'hidden')}
              >
                隐
              </button>
              <button
                type="button"
                className={`vw-btn vw-btn-ghost${track.locked ? ' is-active' : ''}`}
                style={{
                  minWidth: 24,
                  height: 24,
                  padding: '0 4px',
                  fontSize: 11,
                  color: track.locked ? 'var(--vw-sel-2)' : undefined,
                }}
                title="锁定轨道防止误拖"
                onClick={() => onToggleTrackFlag(track.id, 'locked')}
              >
                锁
              </button>
            </div>
          ))}
        </div>

        {/* Right Scrollable Lanes */}
        <div
          ref={tracksScrollRef}
          className="vw-dir-tracks"
          onPointerDown={(e) => {
            if (e.target === e.currentTarget) {
              suppressTrackClickRef.current = false;
            }
          }}
          onClick={() => {
            if (suppressTrackClickRef.current) {
              suppressTrackClickRef.current = false;
              return;
            }
            onSelectLayer(null);
          }}
        >
          <div style={{ position: 'relative', width: timelineWidth + RULER_LEAD_IN, minHeight: '100%' }}>
            {/* Timecode Ruler */}
            <div
              className="vw-dir-ruler"
              tabIndex={0}
              role="slider"
              aria-label="时间轴标尺"
              aria-valuemin={0}
              aria-valuemax={doc.duration}
              aria-valuenow={Number(t.toFixed(2))}
              onPointerDown={handleRulerDown}
              onKeyDown={(e) => {
                const frameStep = 1 / Math.max(1, doc.fps);
                const step = e.shiftKey ? 1 : frameStep;
                if (e.key === 'ArrowLeft') {
                  e.preventDefault();
                  e.stopPropagation();
                  onSeek(Math.max(0, t - step));
                } else if (e.key === 'ArrowRight') {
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
              {ticks.map((tick) => (
                <div
                  key={tick.sec}
                  className={`vw-dir-tick${tick.major ? ' is-major' : ''}`}
                  style={{ left: tick.sec * pxPerSec + RULER_LEAD_IN }}
                >
                  {tick.major && <b>{formatTimecode(tick.sec, doc.fps, 'ruler')}</b>}
                </div>
              ))}
            </div>

            {/* Track Lanes & Clips */}
            {sortedTracks.map((track) => {
              const laneLayers = doc.layers.filter((l) => l.trackId === track.id);
              return (
                <div
                  key={track.id}
                  className={`vw-dir-track${track.locked ? ' is-locked' : ''}${track.hidden || track.muted ? ' is-off' : ''}`}
                  onDragOver={(e) => {
                    if (e.dataTransfer.types.includes('application/x-meridian-asset')) {
                      e.preventDefault();
                    }
                  }}
                  onDrop={(e) => handleTrackDrop(e, track.id)}
                >
                  {(track.muted || track.hidden) && (
                    <span className="vw-dir-track-status-badge">
                      {track.muted && track.hidden ? '静音 · 隐藏' : track.muted ? '已静音' : '已隐藏'}
                    </span>
                  )}
                  {laneLayers.map((layer) => {
                    const src = layer.source ? doc.sources[layer.source] : undefined;
                    const kindClass =
                      src?.kind === 'voice'
                        ? ' is-voice'
                        : src?.kind === 'audio'
                          ? ' is-audio'
                          : src?.kind === 'composition'
                            ? ' is-subcomp'
                            : '';
                    const isSel = layer.id === selectedLayerId;
                    const left = layer.time.start * pxPerSec + RULER_LEAD_IN;
                    const width = Math.max(22, layer.time.duration * pxPerSec);
                    const isMuted = Boolean(track.muted);
                    const isShort = width <= 40;
                    const locked = Boolean(track.locked || layer.locked);

                    return (
                      <div
                        key={layer.id}
                        ref={(el) => {
                          if (el) clipRefs.current.set(layer.id, el);
                          else clipRefs.current.delete(layer.id);
                        }}
                        tabIndex={0}
                        role="group"
                        aria-label={`${layer.name} 片段（${layer.time.start.toFixed(1)}s - ${(layer.time.start + layer.time.duration).toFixed(1)}s）`}
                        className={`vw-dir-clip${kindClass}${isMuted ? ' is-muted' : ''}${isShort ? ' is-short' : ''}${isSel ? ' is-sel' : ''}`}
                        style={{ left, width }}
                        title={`${layer.name} (${layer.time.start.toFixed(1)}s - ${(layer.time.start + layer.time.duration).toFixed(1)}s)`}
                        onClick={(e) => e.stopPropagation()}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter' || e.key === ' ') {
                            e.preventDefault();
                            e.stopPropagation();
                            onSelectLayer(layer);
                          } else if ((e.key === 'ArrowLeft' || e.key === 'ArrowRight') && !locked) {
                            e.preventDefault();
                            e.stopPropagation();
                            const step = e.shiftKey ? 0.5 : 0.1;
                            const delta = e.key === 'ArrowLeft' ? -step : step;
                            const nextStart = Math.max(0, Number((layer.time.start + delta).toFixed(2)));
                            onUpdateLayerTime(layer.id, {
                              start: nextStart,
                              duration: layer.time.duration,
                              in: layer.time.in,
                            });
                          }
                        }}
                        onContextMenu={(e) => {
                          e.preventDefault();
                          e.stopPropagation();
                          onSelectLayer(layer);
                          setTlMenu({ x: e.clientX, y: e.clientY, layer, track });
                        }}
                        onPointerDown={(e) => handleClipPointerDown(e, layer, track)}
                        onDoubleClick={(e) => {
                          e.stopPropagation();
                          if (src?.kind === 'composition') {
                            onOpenSubComposition(src.path, layer.name);
                          }
                        }}
                      >
                        <div className="vw-dir-clip-inner">
                          {(src?.kind === 'voice' || src?.kind === 'audio') && (
                            <div
                              aria-hidden="true"
                              style={{
                                position: 'absolute',
                                inset: '4px 6px',
                                display: 'flex',
                                alignItems: 'flex-end',
                                gap: 2,
                                opacity: 0.24,
                                pointerEvents: 'none',
                                overflow: 'hidden',
                              }}
                            >
                              {Array.from({ length: Math.min(36, Math.max(6, Math.floor(width / 6))) }).map(
                                (_, bi) => (
                                  <span
                                    key={bi}
                                    style={{
                                      flex: '0 0 3px',
                                      height: `${28 + ((bi * 19 + layer.id.charCodeAt(0)) % 68)}%`,
                                      borderRadius: 'var(--vw-r-hair)',
                                      background: 'var(--vw-ok)',
                                    }}
                                  />
                                ),
                              )}
                            </div>
                          )}
                          {(src?.kind === 'video' || src?.kind === 'image' || src?.kind === 'composition') && (
                            <div
                              aria-hidden="true"
                              style={{
                                position: 'absolute',
                                inset: 0,
                                backgroundImage:
                                  'repeating-linear-gradient(90deg, transparent 0 22px, rgba(255,255,255,0.06) 22px 23px)',
                                pointerEvents: 'none',
                              }}
                            />
                          )}
                          <div
                            style={{
                              position: 'relative',
                              zIndex: 1,
                              flex: 1,
                              minWidth: 0,
                              display: 'flex',
                              alignItems: 'center',
                              justifyContent: 'space-between',
                              gap: 6,
                            }}
                          >
                            <span
                              style={{
                                fontSize: 11.5,
                                fontWeight: 500,
                                color: 'var(--vw-text)',
                                overflow: 'hidden',
                                textOverflow: 'ellipsis',
                                whiteSpace: 'nowrap',
                              }}
                            >
                              {layer.name}
                            </span>
                            {width > 76 && (
                              <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-2)' }}>
                                {layer.time.duration.toFixed(1)}s
                              </span>
                            )}
                          </div>
                        </div>
                        <div
                          className="vw-dir-clip-trim is-l"
                          tabIndex={0}
                          role="slider"
                          aria-label={`${layer.name} 左修剪入点`}
                          aria-valuemin={0}
                          aria-valuemax={Number((layer.time.start + layer.time.duration - 0.3).toFixed(2))}
                          aria-valuenow={Number(layer.time.start.toFixed(2))}
                          aria-valuetext={`${layer.time.start.toFixed(2)}s`}
                          onPointerDown={(e) => handleTrimDown(e, layer, 'left', track)}
                          onKeyDown={(e) => {
                            if ((e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') || locked) return;
                            e.preventDefault();
                            e.stopPropagation();
                            const stepSec = e.shiftKey ? 0.5 : 0.1;
                            const deltaSec = e.key === 'ArrowLeft' ? -stepSec : stepSec;
                            const preview = computeClipTrimPreview({
                              side: 'left',
                              origStart: layer.time.start,
                              origDuration: layer.time.duration,
                              origIn: layer.time.in ?? 0,
                              deltaX: deltaSec * pxPerSec,
                              pxPerSec,
                            });
                            onUpdateLayerTime(layer.id, preview.committedTime);
                          }}
                        />
                        <div
                          className="vw-dir-clip-trim is-r"
                          tabIndex={0}
                          role="slider"
                          aria-label={`${layer.name} 右修剪出点`}
                          aria-valuemin={0.3}
                          aria-valuemax={Math.max(doc.duration, layer.time.duration + 30)}
                          aria-valuenow={Number(layer.time.duration.toFixed(2))}
                          aria-valuetext={`${layer.time.duration.toFixed(2)}s`}
                          onPointerDown={(e) => handleTrimDown(e, layer, 'right', track)}
                          onKeyDown={(e) => {
                            if ((e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') || locked) return;
                            e.preventDefault();
                            e.stopPropagation();
                            const stepSec = e.shiftKey ? 0.5 : 0.1;
                            const deltaSec = e.key === 'ArrowLeft' ? -stepSec : stepSec;
                            const preview = computeClipTrimPreview({
                              side: 'right',
                              origStart: layer.time.start,
                              origDuration: layer.time.duration,
                              origIn: layer.time.in ?? 0,
                              deltaX: deltaSec * pxPerSec,
                              pxPerSec,
                            });
                            onUpdateLayerTime(layer.id, preview.committedTime);
                          }}
                        />
                      </div>
                    );
                  })}
                </div>
              );
            })}

            {/* Snap Alignment Guide */}
            {snapSec !== null && (
              <div
                className="vw-dir-snap"
                style={{ transform: computePlayheadTransform(snapSec, pxPerSec, RULER_LEAD_IN) }}
              />
            )}

            {/* Signal Vermilion Playhead Needle */}
            <div
              className="vw-dir-ph"
              style={{ transform: computePlayheadTransform(t, pxPerSec, RULER_LEAD_IN) }}
            />
          </div>
        </div>
      </div>
      {tlMenu && (
        <div
          className="vw-context-menu"
          role="menu"
          style={{
            left: Math.min(tlMenu.x, window.innerWidth - 180),
            top: Math.min(tlMenu.y, window.innerHeight - 130),
          }}
          onClick={(e) => e.stopPropagation()}
        >
          {tlMenu.layer && (
            <>
              <button
                type="button"
                role="menuitem"
                className="vw-context-menu-item"
                onClick={() => {
                  const id = tlMenu.layer!.id;
                  setTlMenu(null);
                  onSplitLayer(id, t);
                }}
              >
                在红线处分割片段
              </button>
              <button
                type="button"
                role="menuitem"
                className="vw-context-menu-item is-danger"
                onClick={() => {
                  const id = tlMenu.layer!.id;
                  setTlMenu(null);
                  onDeleteLayer(id);
                }}
              >
                删除片段
              </button>
            </>
          )}
          {tlMenu.track && (
            <>
              <button
                type="button"
                role="menuitem"
                className="vw-context-menu-item"
                onClick={() => {
                  const id = tlMenu.track!.id;
                  setTlMenu(null);
                  onToggleTrackFlag(id, 'muted');
                }}
              >
                {tlMenu.track.muted ? '取消轨道静音' : '静音此轨道'}
              </button>
              <button
                type="button"
                role="menuitem"
                className="vw-context-menu-item"
                onClick={() => {
                  const id = tlMenu.track!.id;
                  setTlMenu(null);
                  onToggleTrackFlag(id, 'locked');
                }}
              >
                {tlMenu.track.locked ? '解锁轨道' : '锁定轨道'}
              </button>
            </>
          )}
        </div>
      )}
    </>
  );
}
