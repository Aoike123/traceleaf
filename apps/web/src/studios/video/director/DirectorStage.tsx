/**
 * Director Stage:
 * Unites Sub-Composition Breadcrumb Drill-down, Pure D65 Monitor `MonitorViewport`,
 * Synchronized `DirectorAudioMixer`, Resizable `MultiTrackTimeline`, and Keyboard Shortcuts.
 */
import { useCallback, useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react';
import { useOptionalShellNavigation } from '../../../app/contexts/ShellNavigationContext.tsx';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type {
  CanvasComment,
  CompositionDocument,
  CompositionLayer,
  VideoNodeKind,
  VideoStudioPort,
} from '../../../contracts/video-studio.ts';
import { DirectorAudioMixer } from './audioMixer.ts';
import { MonitorViewport, type SubtitleCuePreview } from './MonitorViewport.tsx';
import { MultiTrackTimeline } from './MultiTrackTimeline.tsx';
import {
  clampTimelineHeight,
  computeDynamicMaxTimelineHeight,
  MONITOR_MIN_STAGE_HEIGHT_PX,
  normalizeLayerTimePatch,
  normalizeLayerTransformPatch,
  TIMELINE_MAX_HEIGHT_PX,
  TIMELINE_MIN_HEIGHT_COMPACT_PX,
  TIMELINE_MIN_HEIGHT_PX,
} from './timelinePreview.ts';
import {
  getCompositionHistoryCounts,
  pushCompositionHistory,
  redoCompositionHistory,
  undoCompositionHistory,
  type CompositionHistoryMap,
} from './timelineHistory.ts';
import type { CompositionLoadState } from '../state/useDirectorBridgeSync.ts';

export interface DirectorStageProps {
  leftDrawer?: ReactNode;
  rootCompositionPath: string;
  compositions: Record<string, CompositionDocument>;
  compositionStates?: Record<string, CompositionLoadState>;
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  comments: CanvasComment[];
  selectedLayerId: string | null;
  playheadSec: number;
  onPlayheadChange: (sec: number) => void;
  onSelectLayer: (layer: CompositionLayer | null, doc?: CompositionDocument) => void;
  onLoadComposition: (path: string, force?: boolean) => Promise<CompositionDocument | null>;
  onSaveComposition: (path: string, doc: CompositionDocument) => Promise<unknown>;
  onMutateComposition?: (
    path: string,
    updater: (doc: CompositionDocument) => CompositionDocument,
  ) => void;
  getHistoryCounts?: (path: string) => { undoCount: number; redoCount: number };
  onUndoComposition?: (path: string) => void;
  onRedoComposition?: (path: string) => void;
  onAddFrameComment: (timeSec: number, text: string) => void;
  onReturnToCanvas: () => void;
}

function parseSrtCues(raw: string): SubtitleCuePreview[] {
  const blocks = raw.replace(/\r\n/g, '\n').trim().split(/\n{2,}/);
  const cues: SubtitleCuePreview[] = [];
  const parseTs = (ts: string) => {
    const m = ts.trim().match(/(\d+):(\d+):(\d+)[,.](\d+)/);
    if (!m) return 0;
    return Number(m[1]) * 3600 + Number(m[2]) * 60 + Number(m[3]) + Number(m[4]) / 1000;
  };
  for (const blk of blocks) {
    const lines = blk.split('\n').filter(Boolean);
    const arrowIdx = lines.findIndex((l) => l.includes('-->'));
    if (arrowIdx < 0) continue;
    const [a, b] = lines[arrowIdx].split('-->');
    const text = lines.slice(arrowIdx + 1).join('\n').trim();
    if (text) cues.push({ start: parseTs(a), end: parseTs(b), text });
  }
  return cues;
}

export function DirectorStage({
  leftDrawer,
  rootCompositionPath,
  compositions,
  compositionStates,
  port,
  ctx,
  comments,
  selectedLayerId,
  playheadSec,
  onPlayheadChange,
  onSelectLayer,
  onLoadComposition,
  onSaveComposition,
  onMutateComposition,
  getHistoryCounts: getExternalHistoryCounts,
  onUndoComposition,
  onRedoComposition,
  onAddFrameComment,
  onReturnToCanvas,
}: DirectorStageProps) {
  const [compStack, setCompStack] = useState<Array<{ path: string; label: string }>>([
    { path: rootCompositionPath, label: '主成片' },
  ]);
  const [playing, setPlaying] = useState(false);
  const [rate, setRate] = useState(1);
  const [loop, setLoop] = useState(false);
  const [muted, setMuted] = useState(false);
  const [volume, setVolume] = useState(0.85);
  const [safeGuide, setSafeGuide] = useState<'off' | '16:9' | '9:16'>('16:9');
  const [timelineHeight, setTimelineHeight] = useState(236);
  const [timelineHeightBounds, setTimelineHeightBounds] = useState<{ min: number; max: number }>({
    min: TIMELINE_MIN_HEIGHT_PX,
    max: TIMELINE_MAX_HEIGHT_PX,
  });

  const [resolvedMedia, setResolvedMedia] = useState<Record<string, string>>({});
  const [subtitleCues, setSubtitleCues] = useState<Record<string, SubtitleCuePreview[]>>({});
  const [historyByComp, setHistoryByComp] = useState<CompositionHistoryMap>({});
  const mixerRef = useRef<DirectorAudioMixer | null>(null);
  const directorRef = useRef<HTMLDivElement | null>(null);
  const shellNav = useOptionalShellNavigation();

  useEffect(() => {
    setCompStack([{ path: rootCompositionPath, label: '主成片' }]);
  }, [rootCompositionPath]);

  const activeEntry = compStack[compStack.length - 1] ?? {
    path: rootCompositionPath,
    label: '主成片',
  };
  const activeDoc = compositions[activeEntry.path] ?? null;
  const activeLoadState = compositionStates?.[activeEntry.path];

  useEffect(() => {
    if (!activeDoc) return;
    setSafeGuide(activeDoc.height > activeDoc.width ? '9:16' : '16:9');
  }, [activeDoc?.id, activeDoc?.width, activeDoc?.height]);

  /* Load active composition + referenced sub-compositions, media URLs, and subtitles */
  useEffect(() => {
    let alive = true;
    void onLoadComposition(activeEntry.path).then((doc) => {
      if (!alive || !doc) return;
      for (const src of Object.values(doc.sources)) {
        if (src.kind === 'composition') {
          void onLoadComposition(src.path);
        } else if (src.kind === 'image' || src.kind === 'video' || src.kind === 'audio') {
          if (!resolvedMedia[src.path]) {
            void port.resolveMediaUrl(ctx, src.path).then((res) => {
              if (alive && res.ok) {
                setResolvedMedia((prev) => ({ ...prev, [src.path]: res.url }));
              }
            });
          }
        } else if (src.kind === 'voice') {
          void port
            .readVoice(ctx, src.path)
            .then(({ doc: vdoc }) => {
              const firstFile = vdoc.sentences.find((s) => s.audio?.file)?.audio?.file;
              if (firstFile && !resolvedMedia[src.path]) {
                return port.resolveMediaUrl(ctx, firstFile).then((res) => {
                  if (alive && res.ok) {
                    setResolvedMedia((prev) => ({ ...prev, [src.path]: res.url }));
                  }
                });
              }
              return undefined;
            })
            .catch(() => {});
        } else if (src.kind === 'subtitle' && !subtitleCues[src.path]) {
          void port
            .readFile(ctx, src.path)
            .then((res) => {
              if (alive) {
                setSubtitleCues((prev) => ({ ...prev, [src.path]: parseSrtCues(res.text) }));
              }
            })
            .catch(() => {});
        }
      }
    });
    return () => {
      alive = false;
    };
  }, [activeEntry.path, onLoadComposition, port, ctx.workspace_id, ctx.root_path]);

  /* Playback RAF loop */
  const playheadRef = useRef(playheadSec);
  playheadRef.current = playheadSec;

  useEffect(() => {
    if (!playing || !activeDoc) return;
    let last = performance.now();
    let rafId = 0;

    const tick = (now: number) => {
      const dt = ((now - last) / 1000) * rate;
      last = now;
      let next = playheadRef.current + dt;
      if (next >= activeDoc.duration) {
        if (loop) {
          next = 0;
        } else {
          next = activeDoc.duration;
          setPlaying(false);
        }
      }
      onPlayheadChange(next);
      rafId = requestAnimationFrame(tick);
    };
    rafId = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(rafId);
  }, [playing, rate, loop, activeDoc?.duration, onPlayheadChange]);

  /* Audio mixer sync */
  useEffect(() => {
    if (!mixerRef.current) {
      mixerRef.current = new DirectorAudioMixer();
    }
    if (!activeDoc) return;
    mixerRef.current.sync(activeDoc, playheadSec, playing, rate, muted, volume, resolvedMedia);
  }, [activeDoc, playheadSec, playing, rate, muted, volume, resolvedMedia]);

  useEffect(() => {
    const host = directorRef.current;
    if (!host) return;
    const measureBounds = () => {
      const totalH = host.clientHeight;
      if (totalH <= 0) return;
      const vheadH = host.querySelector<HTMLElement>('.vw-dir-vhead')?.offsetHeight ?? 36;
      const jogH = host.querySelector<HTMLElement>('.vw-dir-jog')?.offsetHeight ?? 24;
      const vctlH = host.querySelector<HTMLElement>('.vw-dir-vctl')?.offsetHeight ?? 44;
      const tlbarH = host.querySelector<HTMLElement>('.vw-dir-tlbar')?.offsetHeight ?? 32;
      const shortStripH = host.querySelector<HTMLElement>('.vw-dir-short-strip')?.offsetHeight ?? 0;
      const compact = host.clientWidth <= 768 || totalH <= 620;
      const minTimeline = compact ? TIMELINE_MIN_HEIGHT_COMPACT_PX : TIMELINE_MIN_HEIGHT_PX;
      const minStage = compact ? 96 : MONITOR_MIN_STAGE_HEIGHT_PX;
      const reserved = vheadH + jogH + vctlH + tlbarH + shortStripH + minStage;
      const maxTimeline = computeDynamicMaxTimelineHeight(totalH, reserved, minTimeline);
      setTimelineHeightBounds((prev) =>
        prev.min === minTimeline && prev.max === maxTimeline
          ? prev
          : { min: minTimeline, max: maxTimeline },
      );
    };
    measureBounds();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(measureBounds);
    ro.observe(host);
    const tlbarEl = host.querySelector<HTMLElement>('.vw-dir-tlbar');
    const vctlEl = host.querySelector<HTMLElement>('.vw-dir-vctl');
    if (tlbarEl) ro.observe(tlbarEl);
    if (vctlEl) ro.observe(vctlEl);
    return () => ro.disconnect();
  }, [activeDoc?.id, activeDoc?.layers.length]);

  const effectiveTimelineHeight = clampTimelineHeight(
    timelineHeight,
    timelineHeightBounds.max,
    timelineHeightBounds.min,
  );

  useEffect(() => {
    return () => {
      mixerRef.current?.dispose();
    };
  }, []);

  const mutateActiveDoc = useCallback(
    (updater: (doc: CompositionDocument) => CompositionDocument) => {
      if (!activeDoc) return;
      if (onMutateComposition) {
        onMutateComposition(activeEntry.path, updater);
        return;
      }
      const next = updater(activeDoc);
      if (next === activeDoc) return;
      setHistoryByComp((prev) => pushCompositionHistory(prev, activeEntry.path, activeDoc, next));
      void onSaveComposition(activeEntry.path, next);
    },
    [activeDoc, activeEntry.path, onMutateComposition, onSaveComposition],
  );

  const historyCounts = getExternalHistoryCounts
    ? getExternalHistoryCounts(activeEntry.path)
    : getCompositionHistoryCounts(historyByComp, activeEntry.path);

  const handleUndo = useCallback(() => {
    if (onUndoComposition) {
      onUndoComposition(activeEntry.path);
      return;
    }
    if (!activeDoc) return;
    let targetDoc: CompositionDocument | null = null;
    setHistoryByComp((prev) => {
      const res = undoCompositionHistory(prev, activeEntry.path, activeDoc);
      targetDoc = res.nextDoc;
      return res.map;
    });
    if (!targetDoc) return;
    const resolvedDoc: CompositionDocument = targetDoc;
    if (selectedLayerId && !resolvedDoc.layers.some((l) => l.id === selectedLayerId)) {
      onSelectLayer(null, resolvedDoc);
    }
    void onSaveComposition(activeEntry.path, resolvedDoc);
  }, [activeDoc, activeEntry.path, onSaveComposition, onSelectLayer, onUndoComposition, selectedLayerId]);

  const handleRedo = useCallback(() => {
    if (onRedoComposition) {
      onRedoComposition(activeEntry.path);
      return;
    }
    if (!activeDoc) return;
    let targetDoc: CompositionDocument | null = null;
    setHistoryByComp((prev) => {
      const res = redoCompositionHistory(prev, activeEntry.path, activeDoc);
      targetDoc = res.nextDoc;
      return res.map;
    });
    if (!targetDoc) return;
    const resolvedDoc: CompositionDocument = targetDoc;
    if (selectedLayerId && !resolvedDoc.layers.some((l) => l.id === selectedLayerId)) {
      onSelectLayer(null, resolvedDoc);
    }
    void onSaveComposition(activeEntry.path, resolvedDoc);
  }, [activeDoc, activeEntry.path, onRedoComposition, onSaveComposition, onSelectLayer, selectedLayerId]);

  const handleSplitLayer = useCallback(
    (layerId: string, atSec: number) => {
      mutateActiveDoc((doc) => {
        const target = doc.layers.find((l) => l.id === layerId);
        if (!target) return doc;
        const localCut = atSec - target.time.start;
        if (localCut <= 0.25 || localCut >= target.time.duration - 0.25) return doc;

        const firstHalf: CompositionLayer = {
          ...target,
          time: { ...target.time, duration: Number(localCut.toFixed(2)) },
        };
        const secondHalf: CompositionLayer = {
          ...structuredClone(target),
          id: `${target.id}_split_${Date.now().toString(36)}`,
          name: `${target.name}（续）`,
          time: {
            ...target.time,
            start: Number(atSec.toFixed(2)),
            duration: Number((target.time.duration - localCut).toFixed(2)),
            in: Number(((target.time.in ?? 0) + localCut).toFixed(2)),
          },
        };
        return {
          ...doc,
          layers: doc.layers.flatMap((l) => (l.id === layerId ? [firstHalf, secondHalf] : [l])),
        };
      });
    },
    [mutateActiveDoc],
  );

  const handleDeleteLayer = useCallback(
    (layerId: string) => {
      mutateActiveDoc((doc) => ({
        ...doc,
        layers: doc.layers.filter((l) => l.id !== layerId),
      }));
      onSelectLayer(null);
    },
    [mutateActiveDoc, onSelectLayer],
  );

  const handleUpdateLayerTransform = useCallback(
    (
      layerId: string,
      patch: { x?: number; y?: number; w?: number; h?: number; scaleX?: number; scaleY?: number },
    ) => {
      mutateActiveDoc((doc) => ({
        ...doc,
        layers: doc.layers.map((l) =>
          l.id === layerId
            ? {
                ...l,
                transform: normalizeLayerTransformPatch(
                  l.transform,
                  { width: doc.width, height: doc.height },
                  patch,
                ),
              }
            : l,
        ),
      }));
    },
    [mutateActiveDoc],
  );

  /* Keyboard shortcuts strictly scoped to focused DirectorStage container (C-P0-05) */
  const handleDirectorKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
      const host = directorRef.current;
      if (!host || !host.contains(document.activeElement)) return;
      if (
        shellNav?.paletteOpen ||
        shellNav?.activeOverlay ||
        shellNav?.pendingDrawerOpen ||
        shellNav?.overviewPopoverOpen ||
        shellNav?.lensPopoverOpen ||
        document.querySelector(
          '.cmd-palette, .plugin-overlay-layer, .vw-modal-scrim, .vw-floating-editor, .vw-right-sheet',
        )
      ) {
        return;
      }
      const target = e.target as HTMLElement | null;
      if (
        target?.closest?.('.vw-context-menu, .vw-pop') ||
        (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.tagName === 'SELECT' || target.isContentEditable))
      ) {
        return;
      }
      if (!activeDoc) return;

      const mod = e.ctrlKey || e.metaKey;
      if (mod && e.key.toLowerCase() === 's') {
        e.preventDefault();
        void onSaveComposition(activeEntry.path, activeDoc);
        return;
      }
      if (mod && e.key.toLowerCase() === 'z') {
        e.preventDefault();
        if (e.shiftKey) handleRedo();
        else handleUndo();
        return;
      }
      if (mod && e.key.toLowerCase() === 'y' && !e.shiftKey) {
        e.preventDefault();
        handleRedo();
        return;
      }
      if (mod || e.altKey) return;

      if (e.code === 'Space') {
        if (target?.closest?.('button, [role="button"], a[href]')) return;
        e.preventDefault();
        setPlaying((p) => !p);
      } else if (e.key.toLowerCase() === 'k') {
        setPlaying(false);
      } else if (e.key.toLowerCase() === 'l') {
        setRate((r) => (playing ? Math.min(2, r + 0.5) : 1));
        setPlaying(true);
      } else if (e.key.toLowerCase() === 'j') {
        setPlaying(false);
        onPlayheadChange(Math.max(0, playheadRef.current - 1));
      } else if (e.key === 'ArrowLeft') {
        e.preventDefault();
        onPlayheadChange(Math.max(0, playheadRef.current - 1 / Math.max(1, activeDoc.fps)));
      } else if (e.key === 'ArrowRight') {
        e.preventDefault();
        onPlayheadChange(
          Math.min(activeDoc.duration, playheadRef.current + 1 / Math.max(1, activeDoc.fps)),
        );
      } else if (e.key.toLowerCase() === 's' && selectedLayerId) {
        e.preventDefault();
        handleSplitLayer(selectedLayerId, playheadRef.current);
      } else if ((e.key === 'Delete' || e.key === 'Backspace') && selectedLayerId) {
        e.preventDefault();
        handleDeleteLayer(selectedLayerId);
      }
    },
    [
      activeDoc,
      activeEntry.path,
      handleDeleteLayer,
      handleRedo,
      handleSplitLayer,
      handleUndo,
      onPlayheadChange,
      onSaveComposition,
      playing,
      selectedLayerId,
      shellNav?.activeOverlay,
      shellNav?.lensPopoverOpen,
      shellNav?.overviewPopoverOpen,
      shellNav?.paletteOpen,
      shellNav?.pendingDrawerOpen,
    ],
  );

  if (activeLoadState?.status === 'error' && !activeDoc) {
    return (
      <div className="vw-director" style={{ alignItems: 'center', justifyContent: 'center', padding: 24 }}>
        <div
          className="error-banner"
          role="alert"
          style={{ maxWidth: 520, flexDirection: 'column', alignItems: 'flex-start', gap: 10 }}
        >
          <strong>无法读取合成工程：{activeEntry.path}</strong>
          <span className="dim">{activeLoadState.error || '合成文件不存在或格式无效'}</span>
          <div className="action-row">
            <button
              type="button"
              className="btn-inst is-compact"
              onClick={() => void onLoadComposition(activeEntry.path, true)}
            >
              重试读取
            </button>
            <button type="button" className="btn-ghost is-compact" onClick={onReturnToCanvas}>
              返回画布
            </button>
          </div>
        </div>
      </div>
    );
  }

  if (!activeDoc) {
    return (
      <div className="vw-director" style={{ alignItems: 'center', justifyContent: 'center' }} aria-busy="true">
        <span style={{ color: 'var(--vw-text-3)' }}>正在读取合成工程时间线…</span>
      </div>
    );
  }

  if (activeDoc.layers.length === 0 && activeDoc.tracks.length === 0) {
    return (
      <div className="vw-director" style={{ alignItems: 'center', justifyContent: 'center', padding: 24 }}>
        <div className="all-clear-line" style={{ maxWidth: 460, flexDirection: 'column', alignItems: 'flex-start', gap: 10 }}>
          <strong>合成工程「{activeDoc.name}」为空</strong>
          <span className="dim">当前合成尚未包含任何时间轴轨道或图层（{activeEntry.path}）。</span>
          <div className="action-row">
            <button
              type="button"
              className="btn-ink is-compact"
              onClick={() =>
                mutateActiveDoc((doc) => ({
                  ...doc,
                  tracks: [
                    { id: 'trk_v1', label: '主画面 V1', kind: 'video', color: 'var(--muted)', order: 1 },
                    { id: 'trk_voice', label: '旁白配音 A1', kind: 'voice', color: 'var(--ok)', order: 2 },
                  ],
                }))
              }
            >
              初始化默认轨道
            </button>
            <button type="button" className="btn-ghost is-compact" onClick={onReturnToCanvas}>
              返回画布
            </button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div
      ref={directorRef}
      className="vw-director"
      tabIndex={-1}
      onKeyDown={handleDirectorKeyDown}
      onPointerDown={(e) => {
        if (!(e.target instanceof Element && e.target.closest('button, input, textarea, select, [tabindex]'))) {
          directorRef.current?.focus({ preventScroll: true });
        }
      }}
    >
      <div className="vw-dir-upper">
        {leftDrawer}
        <div className="vw-dir-monitor-col">
          {/* Director Sub-Composition Breadcrumb Header (canvas/director mode toggle lives in TitleBar) */}
          <div className="vw-dir-vhead">
            <div className="vw-dir-breadcrumb">
              {compStack.map((entry, idx) => (
                <span key={`${entry.path}-${idx}`} style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                  {idx > 0 && <span aria-hidden="true">/</span>}
                  <button
                    type="button"
                    className={`vw-btn vw-btn-ghost${idx === compStack.length - 1 ? ' is-active' : ''}`}
                    style={{
                      height: 24,
                      fontSize: 12,
                      color: idx === compStack.length - 1 ? 'var(--vw-sel-2)' : 'var(--vw-text-2)',
                      fontWeight: idx === compStack.length - 1 ? 600 : 400,
                    }}
                    onClick={() => {
                      setCompStack((prev) => prev.slice(0, idx + 1));
                      onPlayheadChange(0);
                    }}
                  >
                    {entry.label}
                  </button>
                </span>
              ))}
            </div>
            <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
              {compStack.length > 1 && (
                <button
                  type="button"
                  className="vw-btn"
                  style={{ height: 24, fontSize: 11 }}
                  onClick={() => {
                    setCompStack((prev) => prev.slice(0, -1));
                    onPlayheadChange(0);
                  }}
                >
                  返回上级合成
                </button>
              )}
              <span className="dim num" style={{ fontSize: 11 }}>
                {activeDoc.layers.length} 图层 · {activeDoc.tracks.length} 轨
              </span>
            </div>
          </div>

          {/* 16:9 Monitor + Transport */}
          <MonitorViewport
            doc={activeDoc}
            subCompositions={compositions}
            resolvedMedia={resolvedMedia}
            subtitleCues={subtitleCues}
            comments={comments}
            t={playheadSec}
            playing={playing}
            rate={rate}
            loop={loop}
            muted={muted}
            volume={volume}
            safeGuide={safeGuide}
            selectedLayerId={selectedLayerId}
            onSeek={onPlayheadChange}
            onTogglePlay={() => setPlaying((p) => !p)}
            onSetRate={setRate}
            onToggleLoop={() => setLoop((l) => !l)}
            onToggleMute={() => setMuted((m) => !m)}
            onChangeVolume={(v) => {
              setVolume(v);
              if (v > 0 && muted) setMuted(false);
            }}
            onToggleSafeGuide={() =>
              setSafeGuide((s) => (s === 'off' ? '16:9' : s === '16:9' ? '9:16' : 'off'))
            }
            onSelectLayer={(layer) => onSelectLayer(layer, activeDoc)}
            onUpdateLayerTransform={handleUpdateLayerTransform}
            onAddFrameComment={onAddFrameComment}
          />
        </div>
      </div>

      {/* Multi-Track Timeline */}
      <MultiTrackTimeline
        doc={activeDoc}
        t={playheadSec}
        selectedLayerId={selectedLayerId}
        heightPx={effectiveTimelineHeight}
        minHeightPx={timelineHeightBounds.min}
        maxHeightPx={timelineHeightBounds.max}
        undoCount={historyCounts.undoCount}
        redoCount={historyCounts.redoCount}
        onUndo={handleUndo}
        onRedo={handleRedo}
        onResizeHeight={(nextPx) =>
          setTimelineHeight(
            clampTimelineHeight(nextPx, timelineHeightBounds.max, timelineHeightBounds.min),
          )
        }
        onSeek={onPlayheadChange}
        onSelectLayer={(layer) => onSelectLayer(layer, activeDoc)}
        onUpdateLayerTime={(layerId, time) => {
          mutateActiveDoc((doc) => ({
            ...doc,
            layers: doc.layers.map((l) =>
              l.id === layerId
                ? { ...l, time: { ...l.time, ...normalizeLayerTimePatch(l.time, time) } }
                : l,
            ),
          }));
        }}
        onSplitLayer={handleSplitLayer}
        onDeleteLayer={handleDeleteLayer}
        onToggleTrackFlag={(trackId, flag) => {
          mutateActiveDoc((doc) => ({
            ...doc,
            tracks: doc.tracks.map((tr) =>
              tr.id === trackId ? { ...tr, [flag]: !tr[flag] } : tr,
            ),
          }));
        }}
        onOpenSubComposition={(path, label) => {
          setPlaying(false);
          onPlayheadChange(0);
          setCompStack((prev) => [...prev, { path, label }]);
        }}
        onDropAssetToTrack={(
          trackId,
          atSec,
          payload: { asset: string; label: string; kind?: VideoNodeKind },
        ) => {
          const srcKey = `src_${Date.now().toString(36)}`;
          const srcKind =
            payload.kind === 'video' || payload.kind === 'audio' || payload.kind === 'image'
              ? payload.kind
              : payload.kind === 'voice'
                ? 'voice'
                : payload.kind === 'subtitle'
                  ? 'subtitle'
                  : payload.kind === 'composition'
                    ? 'composition'
                    : 'image';
          mutateActiveDoc((doc) => ({
            ...doc,
            sources: {
              ...doc.sources,
              [srcKey]: { kind: srcKind, path: payload.asset } as CompositionDocument['sources'][string],
            },
            layers: [
              ...doc.layers,
              {
                id: `lyr_${Date.now().toString(36)}`,
                name: payload.label,
                trackId,
                time: { start: atSec, duration: 6, in: 0, rate: 1 },
                transform: { x: 0, y: 0, scaleX: 1, scaleY: 1, opacity: 1 },
                source: srcKey,
              },
            ],
          }));
        }}
      />
    </div>
  );
}
