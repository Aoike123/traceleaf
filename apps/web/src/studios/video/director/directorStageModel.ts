import { type ReactNode } from 'react';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type {
  CanvasComment,
  CompositionDocument,
  CompositionLayer,
  VideoStudioPort,
} from '../../../contracts/video-studio.ts';
import { type SubtitleCuePreview } from './MonitorViewport.tsx';
import type { CompositionLoadState } from '../state/useDirectorBridgeSync.ts';
export interface DirectorStageProps {
  leftDrawer?: ReactNode;
  rootCompositionPath: string;
  openedCompositionPath?: string | null;
  compositions: Record<string, CompositionDocument>;
  compositionStates?: Record<string, CompositionLoadState>;
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  comments: CanvasComment[];
  selectedLayerId: string | null;
  playheadSec: number;
  onPlayheadChange: (sec: number) => void;
  onSelectLayer: (layer: CompositionLayer | null, doc?: CompositionDocument, path?: string) => void;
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

export function parseSrtCues(raw: string): SubtitleCuePreview[] {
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
