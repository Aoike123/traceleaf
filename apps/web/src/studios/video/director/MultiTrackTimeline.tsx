import { TimelineShortClips } from './TimelineShortClips.tsx';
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
import { AudioWaveform } from '../components/AudioWaveform.tsx';
import { TimelineTrackHeader } from './TimelineTrackHeader.tsx';
import { useTimelineGestures } from './useTimelineGestures.ts';
import { handleMenuKeyboardNav } from '../../../shell/shellTelemetryHelpers.ts';
import { formatTimecode } from '../components/OpticalCueStrip.tsx';
import {
  clampTimelineHeight,
  computeClipDragPreview,
  computeClipTrimPreview,
  computeDynamicMaxTimelineHeight,
  computePlayheadTransform,
  formatClipPreviewTransform,
  normalizeLayerTimePatch,
  RULER_LEAD_IN,
  TIMELINE_MAX_HEIGHT_PX,
  TIMELINE_MIN_HEIGHT_COMPACT_PX,
  TIMELINE_MIN_HEIGHT_PX,
  type ClipTimeValues,
  type ClipTransformPreview,
} from './timelinePreview.ts';

export {
  clampTimelineHeight,
  computeClipDragPreview,
  computeClipTrimPreview,
  computeDynamicMaxTimelineHeight,
  computePlayheadTransform,
  formatClipPreviewTransform,
  normalizeLayerTimePatch,
  TIMELINE_MAX_HEIGHT_PX,
  TIMELINE_MIN_HEIGHT_COMPACT_PX,
  TIMELINE_MIN_HEIGHT_PX,
  type ClipTimeValues,
  type ClipTransformPreview,
};

export interface MultiTrackTimelineProps {
  doc: CompositionDocument;
  resolvedMedia?: Record<string, string>;
  t: number;
  selectedLayerId: string | null;
  heightPx: number;
  minHeightPx?: number;
  maxHeightPx?: number;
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
  onToggleTrackFlag: (trackId: string, flag: 'muted' | 'hidden' | 'locked' | 'solo') => void;
  onOpenSubComposition: (compPath: string, label: string) => void;
  onDropAssetToTrack: (
    trackId: string,
    atSec: number,
    payload: { asset: string; label: string; kind?: VideoNodeKind },
  ) => void;
}

export function MultiTrackTimeline({
  doc,
  resolvedMedia,
  t,
  selectedLayerId,
  heightPx,
  minHeightPx = TIMELINE_MIN_HEIGHT_PX,
  maxHeightPx = TIMELINE_MAX_HEIGHT_PX,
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
  const [tlMenu, setTlMenu] = useState<{
    x: number;
    y: number;
    layer?: CompositionLayer;
    track?: CompositionTrack;
  } | null>(null);
  const hasShellNav = Boolean(useOptionalShellNavigation());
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

  const effectiveHeightPx = clampTimelineHeight(heightPx, maxHeightPx, minHeightPx);
  const shortClips = useMemo(
    () =>
      doc.layers.filter((l) => Math.max(22, l.time.duration * pxPerSec) < 56),
    [doc.layers, pxPerSec],
  );

  const { snapSec, timelineContainerRef, splitHandleRef, playheadRef, tracksScrollRef,
    suppressTrackClickRef, clipRefs, handleSplitDown, handleRulerDown, handleClipPointerDown, handleTrimDown
  } = useTimelineGestures({ doc, t, onSelectLayer, onUpdateLayerTime, onSeek, onResizeHeight,
    pxPerSec, effectiveHeightPx, minHeightPx, maxHeightPx });
  const menuTrigger = useRef<HTMLElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const closeMenu = () => {
    setTlMenu(null);
    menuTrigger.current?.focus({ preventScroll: true });
    menuTrigger.current = null;
  };
  useEscapeLayer(
    2,
    Boolean(tlMenu),
    () => {
      closeMenu();
      return true;
    },
    'timeline-menu',
    timelineContainerRef,
  );

  useEffect(() => {
    if (!tlMenu) return;
    menuRef.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    const close = () => setTlMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (!hasShellNav && e.key === 'Escape') closeMenu();
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [hasShellNav, tlMenu]);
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
          ref={splitHandleRef}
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
              disabled={effectiveHeightPx <= minHeightPx}
              onClick={() =>
                onResizeHeight(clampTimelineHeight(effectiveHeightPx - 32, maxHeightPx, minHeightPx))
              }
            >
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
                <path d="M2.5 6h7" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
              </svg>
            </button>
            <button
              type="button"
              className="vw-btn vw-btn-ghost"
              style={{ minWidth: 24, minHeight: 24, padding: '0 6px' }}
              aria-label="增大时间线高度"
              title="增大时间线高度"
              disabled={effectiveHeightPx >= maxHeightPx}
              onClick={() =>
                onResizeHeight(clampTimelineHeight(effectiveHeightPx + 32, maxHeightPx, minHeightPx))
              }
            >
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
                <path d="M6 2.5v7M2.5 6h7" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
              </svg>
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

      <TimelineShortClips shortClips={shortClips} selectedLayer={selectedLayer} pxPerSec={pxPerSec}
        onSelectLayer={onSelectLayer} onUpdateLayerTime={onUpdateLayerTime} clipRefs={clipRefs} />

      <div ref={timelineContainerRef} className="vw-dir-tl" style={{ height: effectiveHeightPx }}>
        {/* Left Track Headers */}
        <div className="vw-dir-heads">
          <div className="vw-dir-corner">
            <span>轨道（{sortedTracks.length}）</span>
            <span className="vw-mono">{doc.layers.length} 片段</span>
          </div>
          {sortedTracks.map((track) => (
            <TimelineTrackHeader key={track.id} track={track} onToggleTrackFlag={onToggleTrackFlag}
              menuOpen={tlMenu?.track?.id === track.id}
              onMenu={(x, y, trigger) => {
                menuTrigger.current = trigger;
                setTlMenu({ x, y, track });
              }} />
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
                          menuTrigger.current = e.currentTarget;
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
                            <AudioWaveform url={resolvedMedia?.[src.path]} time={layer.time} compact />
                          )}
                          {(src?.kind === 'video' || src?.kind === 'image' || src?.kind === 'composition') && (
                            <div
                              aria-hidden="true"
                              style={{
                                position: 'absolute',
                                left: 0,
                                right: 0,
                                bottom: 0,
                                height: 2,
                                background: 'var(--vw-line)',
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
                              paddingBottom: src?.kind === 'voice' || src?.kind === 'audio' ? 5 : 0,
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
                        {(isSel || width >= 56) && (
                          <>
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
                                  rate: layer.time.rate,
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
                                  rate: layer.time.rate,
                                  deltaX: deltaSec * pxPerSec,
                                  pxPerSec,
                                });
                                onUpdateLayerTime(layer.id, preview.committedTime);
                              }}
                            />
                          </>
                        )}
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
              ref={playheadRef}
              className="vw-dir-ph"
              style={{ transform: computePlayheadTransform(t, pxPerSec, RULER_LEAD_IN) }}
            />
          </div>
        </div>
      </div>
      {tlMenu && (
        <div
          ref={menuRef}
          className="vw-context-menu"
          role="menu"
          style={{
            left: Math.min(tlMenu.x, window.innerWidth - 180),
            top: Math.min(tlMenu.y, window.innerHeight - (tlMenu.layer ? 212 : 148)),
          }}
          onClick={(e) => e.stopPropagation()}
          onKeyDown={(e) => handleMenuKeyboardNav(e, closeMenu)}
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
          {tlMenu.track && ([
            ['muted', '取消轨道静音', '静音此轨道'],
            ['hidden', '显示轨道画面', '隐藏轨道画面'],
            ['solo', '取消独奏', '独奏此轨道'],
            ['locked', '解锁轨道', '锁定轨道'],
          ] as const).map(([flag, off, on]) => (
            <button key={flag} type="button" role="menuitem" className="vw-context-menu-item"
              onClick={() => {
                onToggleTrackFlag(tlMenu.track!.id, flag);
                closeMenu();
              }}>{tlMenu.track![flag] ? off : on}</button>
          ))}
        </div>
      )}
    </>
  );
}
