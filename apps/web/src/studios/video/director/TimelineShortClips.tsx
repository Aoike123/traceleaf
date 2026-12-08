import type { RefObject } from 'react';
import type { CompositionLayer } from '../../../contracts/video-studio.ts';
import type { MultiTrackTimelineProps } from './MultiTrackTimeline.tsx';
import { computeClipTrimPreview } from './timelinePreview.ts';

export function TimelineShortClips({ shortClips, selectedLayer, pxPerSec, onSelectLayer,
  onUpdateLayerTime, clipRefs }: Pick<MultiTrackTimelineProps, 'onSelectLayer' | 'onUpdateLayerTime'> & {
    shortClips: CompositionLayer[]; selectedLayer: CompositionLayer | null; pxPerSec: number;
    clipRefs: RefObject<Map<string, HTMLDivElement>>;
}) {
  if (!shortClips.length) return null;
  return (
    <div className="vw-dir-short-strip" role="group" aria-label="短片段快速选择与修剪">
      <span className="dim" style={{ fontSize: 11, flex: 'none' }}>
        短片段入口：
      </span>
      {shortClips.map((clip) => {
        const isSel = clip.id === selectedLayer?.id;
        return (
          <button
            key={clip.id}
            type="button"
            className={`vw-btn vw-btn-ghost vw-dir-short-chip${isSel ? ' is-active' : ''}`}
            aria-pressed={isSel}
            aria-label={`编辑短片段：${clip.name} · ${clip.time.duration.toFixed(1)}s`}
            onClick={() => {
              onSelectLayer(clip);
              clipRefs.current?.get(clip.id)?.focus({ preventScroll: true });
            }}
          >
            {clip.name} · {clip.time.duration.toFixed(1)}s
          </button>
        );
      })}
      {selectedLayer && Math.max(22, selectedLayer.time.duration * pxPerSec) < 56 && (
        <div className="vw-dir-short-steppers" role="group" aria-label={`${selectedLayer.name} 修剪步进`}>
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            aria-label={`入点+0.2s（左修剪缩短 ${selectedLayer.name}）`}
            onClick={() => {
              const preview = computeClipTrimPreview({
                side: 'left',
                origStart: selectedLayer.time.start,
                origDuration: selectedLayer.time.duration,
                origIn: selectedLayer.time.in ?? 0,
                rate: selectedLayer.time.rate,
                deltaX: 0.2 * pxPerSec,
                pxPerSec,
              });
              onUpdateLayerTime(selectedLayer.id, preview.committedTime);
            }}
          >
            入点+0.2s
          </button>
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            aria-label={`时长+0.2s（右修剪延长 ${selectedLayer.name}）`}
            onClick={() => {
              const preview = computeClipTrimPreview({
                side: 'right',
                origStart: selectedLayer.time.start,
                origDuration: selectedLayer.time.duration,
                origIn: selectedLayer.time.in ?? 0,
                rate: selectedLayer.time.rate,
                deltaX: 0.2 * pxPerSec,
                pxPerSec,
              });
              onUpdateLayerTime(selectedLayer.id, preview.committedTime);
            }}
          >
            时长+0.2s
          </button>
        </div>
      )}
    </div>
  );
}
