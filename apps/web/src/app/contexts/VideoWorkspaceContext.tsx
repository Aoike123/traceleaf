/**
 * Video Workspace Context: Video Studio editor mode, active project tracking,
 * node focus selection, inspector parameters and pending patches, workflow state,
 * assistant queue, and browser handoff status.
 */
import {
  createContext,
  useCallback,
  useContext,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type MutableRefObject,
  type ReactNode,
  type SetStateAction,
} from 'react';
import type { WorkflowRecord } from '../../contracts/os.ts';
import type { VideoFocusSelection, VideoModeTab } from '../../contracts/video-studio.ts';
import type { BrowserMode } from '../../lib/bridge.ts';
import { DEFAULT_VIDEO_MODE } from '../../lib/studio-options.ts';
import type { ComposerQueueItem } from '../../shell/Composer.tsx';
import { readVideoCreationDefaults } from '../../studios/video/ports/videoPortShared.ts';

export const DEFAULT_VIDEO_WORKFLOW: WorkflowRecord = {
  workspace_id: 'ws_vid_mv',
  studio_id: 'video',
  method_id: 'method_video_launch',
  active_phase: 'rough_cut',
  high_water_phase: 'rough_cut',
  ready_turn_seq: 1,
  current_turn_seq: 2,
  steps: [
    { id: 'st_script', title: '脚本定稿', phase: 'script', status: 'done' },
    { id: 'st_voice', title: '旁白配音', phase: 'voice', status: 'done' },
    { id: 'st_rough', title: '粗剪合片', phase: 'rough_cut', status: 'in_progress' },
    { id: 'st_export', title: '最终导出', phase: 'final_export', status: 'pending' },
  ],
  gates: [
    { phase: 'rough_cut', required_packs: ['voice', 'composition'], human_confirm: true },
  ],
};

export type VideoRightSheetKind = 'method' | 'model' | 'export' | null;

export interface VideoWorkspaceContextValue {
  activeVideoProjectId: string;
  setActiveVideoProjectId: Dispatch<SetStateAction<string>>;
  activeVideoProjectIdRef: MutableRefObject<string>;
  videoMode: VideoModeTab;
  setVideoMode: Dispatch<SetStateAction<VideoModeTab>>;
  rightSheet: VideoRightSheetKind;
  setRightSheet: Dispatch<SetStateAction<VideoRightSheetKind>>;
  toggleRightSheet: (sheet: Exclude<VideoRightSheetKind, null>) => void;
  videoFocusSelection: VideoFocusSelection | null;
  setVideoFocusSelection: Dispatch<SetStateAction<VideoFocusSelection | null>>;
  pendingInspectorPatch: Record<string, string> | null;
  clearPendingInspectorPatch: () => void;
  patchVideoInspector: (patch: Record<string, string>) => void;
  videoWorkflow: WorkflowRecord | null;
  setVideoWorkflow: Dispatch<SetStateAction<WorkflowRecord | null>>;
  inspectorParams: Record<string, string>;
  setInspectorParams: Dispatch<SetStateAction<Record<string, string>>>;
  setInspectorParam: (key: string, value: string) => void;
  assistantQueue: ComposerQueueItem[];
  setAssistantQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  browserState: BrowserMode;
  setBrowserState: Dispatch<SetStateAction<BrowserMode>>;
  captureCount: number;
  setCaptureCount: Dispatch<SetStateAction<number>>;
  videoStaleCount: number;
  setVideoStaleCount: Dispatch<SetStateAction<number>>;
}

export interface VideoProjectContextValue {
  activeVideoProjectId: string;
  setActiveVideoProjectId: Dispatch<SetStateAction<string>>;
  activeVideoProjectIdRef: MutableRefObject<string>;
}

export interface VideoWorkspaceStableActions {
  setActiveVideoProjectId: Dispatch<SetStateAction<string>>;
  setVideoFocusSelection: Dispatch<SetStateAction<VideoFocusSelection | null>>;
  clearPendingInspectorPatch: () => void;
  setVideoWorkflow: Dispatch<SetStateAction<WorkflowRecord | null>>;
  setInspectorParams: Dispatch<SetStateAction<Record<string, string>>>;
  getLatest: () => VideoWorkspaceContextValue;
}

const VideoWorkspaceContext = createContext<VideoWorkspaceContextValue | null>(null);
const VideoProjectContext = createContext<VideoProjectContextValue | null>(null);
const VideoWorkspaceActionsContext = createContext<VideoWorkspaceStableActions | null>(null);

export function VideoWorkspaceProvider({ children }: { children: ReactNode }) {
  const [activeVideoProjectId, setActiveVideoProjectId] = useState<string>('');
  const activeVideoProjectIdRef = useRef(activeVideoProjectId);
  activeVideoProjectIdRef.current = activeVideoProjectId;

  const [videoMode, setVideoMode] = useState<VideoModeTab>(DEFAULT_VIDEO_MODE);
  const [rightSheet, setRightSheet] = useState<VideoRightSheetKind>(null);
  const toggleRightSheet = useCallback((sheet: Exclude<VideoRightSheetKind, null>) => {
    setRightSheet((prev) => (prev === sheet ? null : sheet));
  }, []);
  const [videoFocusSelection, setVideoFocusSelection] = useState<VideoFocusSelection | null>(null);
  const [pendingInspectorPatch, setPendingInspectorPatch] = useState<Record<string, string> | null>(
    null,
  );
  const [videoWorkflow, setVideoWorkflow] = useState<WorkflowRecord | null>(null);
  const [inspectorParams, setInspectorParams] = useState<Record<string, string>>(() => {
    const defaults = readVideoCreationDefaults();
    return {
      resolution: defaults.resolutionLabel,
      fps: defaults.fpsLabel,
      duration: '00:00.0',
      audio: '48 kHz 双声道',
    };
  });
  const [assistantQueue, setAssistantQueue] = useState<ComposerQueueItem[]>([]);
  const [browserState, setBrowserState] = useState<BrowserMode>('paused_handoff');
  const [captureCount, setCaptureCount] = useState(0);
  const [videoStaleCount, setVideoStaleCount] = useState(0);

  const patchVideoInspector = useCallback((patch: Record<string, string>) => {
    setPendingInspectorPatch((prev) => ({ ...(prev ?? {}), ...patch }));
    setVideoFocusSelection((prev) => {
      if (!prev) return prev;
      const nextParams = { ...prev.params };
      let nextLabel = prev.label;
      let nextSummary = prev.summary;
      let nextX = prev.x;
      let nextY = prev.y;
      let nextW = prev.w;
      let nextH = prev.h;
      for (const [k, v] of Object.entries(patch)) {
        if (k === 'label') nextLabel = v;
        else if (k === 'summary') nextSummary = v;
        else if (k === 'x' && Number.isFinite(Number(v))) nextX = Number(v);
        else if (k === 'y' && Number.isFinite(Number(v))) nextY = Number(v);
        else if (k === 'w' && Number.isFinite(Number(v))) nextW = Number(v);
        else if (k === 'h' && Number.isFinite(Number(v))) nextH = Number(v);
        else nextParams[k] = v;
      }
      return {
        ...prev,
        label: nextLabel,
        summary: nextSummary,
        x: nextX,
        y: nextY,
        w: nextW,
        h: nextH,
        params: nextParams,
      };
    });
  }, []);

  const clearPendingInspectorPatch = useCallback(() => {
    setPendingInspectorPatch(null);
  }, []);

  const setInspectorParam = useCallback((key: string, value: string) => {
    setInspectorParams((prev) => ({ ...prev, [key]: value }));
  }, []);

  const value = useMemo<VideoWorkspaceContextValue>(
    () => ({
      activeVideoProjectId,
      setActiveVideoProjectId,
      activeVideoProjectIdRef,
      videoMode,
      setVideoMode,
      rightSheet,
      setRightSheet,
      toggleRightSheet,
      videoFocusSelection,
      setVideoFocusSelection,
      pendingInspectorPatch,
      clearPendingInspectorPatch,
      patchVideoInspector,
      videoWorkflow,
      setVideoWorkflow,
      inspectorParams,
      setInspectorParams,
      setInspectorParam,
      assistantQueue,
      setAssistantQueue,
      browserState,
      setBrowserState,
      captureCount,
      setCaptureCount,
      videoStaleCount,
      setVideoStaleCount,
    }),
    [
      activeVideoProjectId,
      videoMode,
      rightSheet,
      toggleRightSheet,
      videoFocusSelection,
      pendingInspectorPatch,
      clearPendingInspectorPatch,
      patchVideoInspector,
      videoWorkflow,
      inspectorParams,
      setInspectorParam,
      assistantQueue,
      browserState,
      captureCount,
      videoStaleCount,
    ],
  );

  const projectValue = useMemo<VideoProjectContextValue>(
    () => ({
      activeVideoProjectId,
      setActiveVideoProjectId,
      activeVideoProjectIdRef,
    }),
    [activeVideoProjectId],
  );

  const latestValueRef = useRef(value);
  latestValueRef.current = value;

  const stableActions = useMemo<VideoWorkspaceStableActions>(
    () => ({
      setActiveVideoProjectId,
      setVideoFocusSelection,
      clearPendingInspectorPatch,
      setVideoWorkflow,
      setInspectorParams,
      getLatest: () => latestValueRef.current,
    }),
    [clearPendingInspectorPatch],
  );

  return (
    <VideoProjectContext.Provider value={projectValue}>
      <VideoWorkspaceActionsContext.Provider value={stableActions}>
        <VideoWorkspaceContext.Provider value={value}>
          {children}
        </VideoWorkspaceContext.Provider>
      </VideoWorkspaceActionsContext.Provider>
    </VideoProjectContext.Provider>
  );
}

export function useVideoProjectContext(): VideoProjectContextValue {
  const ctx = useContext(VideoProjectContext);
  if (!ctx) throw new Error('useVideoProjectContext must be used inside VideoWorkspaceProvider');
  return ctx;
}

export function useVideoWorkspaceActions(): VideoWorkspaceStableActions {
  const ctx = useContext(VideoWorkspaceActionsContext);
  if (!ctx) throw new Error('useVideoWorkspaceActions must be used inside VideoWorkspaceProvider');
  return ctx;
}

export function useVideoWorkspace(): VideoWorkspaceContextValue {
  const ctx = useContext(VideoWorkspaceContext);
  if (!ctx) throw new Error('useVideoWorkspace must be used inside VideoWorkspaceProvider');
  return ctx;
}

export function useOptionalVideoWorkspace(): VideoWorkspaceContextValue | null {
  return useContext(VideoWorkspaceContext);
}
