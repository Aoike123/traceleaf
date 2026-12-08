import type { CanvasComment, CompositionDocument, CompositionLayer } from '../../../contracts/video-studio.ts';
import type { SubtitleCuePreview } from './MonitorLayers.tsx';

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
