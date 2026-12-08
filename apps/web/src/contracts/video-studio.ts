/**
 * Canonical Video Studio Domain & Cross-Milestone (`M1`/`M2`/`M3`) Contracts.
 * Strictly aligned with `SPEC.md` §4.2, `crates/studio-video/src/tools/voice.rs`,
 * and `crates/studio-video/src/tools/node_io.rs`.
 */
import type {
  LegacyInventory,
  MediaJobTelemetry,
  MethodVersion,
  PlaybookRun,
  QaGateReport,
  RenderJob,
  ResolvedRoleBinding,
  StudioSessionCtx,
  UnifiedMethod,
  VideoProjectEntry,
} from './os.ts';

/* ---------- Studio Modes & Cross-Milestone Props (Locked M2 <-> M3) ---------- */

export type VideoModeTab = 'canvas' | 'director';

export type VideoFocusNodeKind = 'composition' | 'voice' | 'ref' | 'script' | 'media';

export interface VideoFocusSelection {
  kind: 'node' | 'layer' | 'voice_sentence';
  id: string;
  label: string;
  nodeKind: VideoFocusNodeKind;
  summary: string;
  x?: number;
  y?: number;
  w?: number;
  h?: number;
  params: Record<string, string>;
}

export interface VideoStudioStageProps {
  project: VideoProjectEntry;
  projects: VideoProjectEntry[];
  mode: VideoModeTab;
  frozen: boolean;
  kernelConnected: boolean;
  workspaceContext?: StudioSessionCtx | null;
  activeThreadId?: string | null;
  run?: PlaybookRun;
  method?: UnifiedMethod;
  version?: MethodVersion;
  bindings?: Record<string, ResolvedRoleBinding>;
  playbookError?: string;
  focusedSelection: VideoFocusSelection | null;
  pendingInspectorPatch: Record<string, string> | null;
  onChangeMode: (mode: VideoModeTab) => void;
  onFocusSelection: (selection: VideoFocusSelection | null) => void;
  onClearPendingInspectorPatch: () => void;
  onSendDirectorTurn?: (
    text: string,
    focus: VideoFocusSelection | null,
    focusMode?: 'inherit' | 'explicitNone',
  ) => Promise<boolean>;
  onForkDirectorThread?: (fromNodeId: string, title?: string) => Promise<void>;
}

/* ---------- Infinite Spatial Canvas & Lineage Contracts ---------- */

export type VideoNodeKind =
  | 'composition'
  | 'voice'
  | 'image'
  | 'video'
  | 'audio'
  | 'md'
  | 'subtitle'
  | 'text'
  | 'file';

export type EdgeKind = 'derive' | 'reference' | 'depend';

export type ReferenceStatus = 'confirmed' | 'candidate' | 'excluded';

export type ProductFreshnessStatus =
  | 'fresh'
  | 'stale'
  | 'source_missing'
  | 'product_missing'
  | 'product_modified_externally';

export interface CanvasNode {
  id: string;
  kind: VideoNodeKind;
  asset: string;
  label: string;
  x: number;
  y: number;
  w: number;
  h: number;
  summary?: string;
  prompt?: string | null;
  role?: 'reference' | 'source' | 'product' | string;
  referenceStatus?: ReferenceStatus;
  freshness?: ProductFreshnessStatus;
  staleReason?: string;
  durationSec?: number;
  wordCount?: number;
  mediaPreview?: string;
  leaseHolder?: string | null;
  groupId?: string | null;
  editable?: boolean;
  meta?: Record<string, string>;
}

export interface CanvasEdge {
  id: string;
  from: string;
  to: string;
  kind: EdgeKind;
  note?: string;
  provenance?: 'manual' | 'ai' | 'export';
}

export interface CanvasCommentTarget {
  id: string;
  anchor?: {
    kind: 'node' | 'region' | 'frame' | 'text';
    x?: number;
    y?: number;
    w?: number;
    h?: number;
    timeSec?: number;
    excerpt?: string;
  };
}

export interface CanvasCommentReply {
  id: string;
  text: string;
  author: string;
  at: string;
}

export interface CanvasComment {
  id: string;
  targets: CanvasCommentTarget[];
  text: string;
  author?: string;
  at: string;
  resolved: boolean;
  resolvedAt?: string;
  replies: CanvasCommentReply[];
}

export interface CanvasGroup {
  id: string;
  label: string;
  members: string[];
  color?: string;
  collapsed?: boolean;
  locked?: boolean;
  criteria?: string[];
  state?: 'idle' | 'running' | 'passed';
}

export interface CanvasReferenceItem {
  node: string;
  status: ReferenceStatus;
  category: string;
  purpose?: string;
  evidence?: string[];
}

export interface ProductSourceLink {
  productNodeId: string;
  compositionPath: string;
  sourceNodeIds: string[];
  freshness: ProductFreshnessStatus;
  staleReasons: string[];
  lastExportAt?: string;
}

export interface VideoCanvasViewport {
  x: number;
  y: number;
  k: number;
}

export interface VideoCanvasDocument {
  version: 1;
  projectId: string;
  title: string;
  rootComposition: string;
  viewport: VideoCanvasViewport;
  nodes: CanvasNode[];
  edges: CanvasEdge[];
  groups: CanvasGroup[];
  comments: CanvasComment[];
  references: CanvasReferenceItem[];
  productSources: Record<string, ProductSourceLink>;
  updatedAt: string;
}

/* ---------- Multi-Track Composition & Timeline Contracts ---------- */

export type CompositionSource =
  | { kind: 'image' | 'video' | 'audio'; path: string; duration?: number; width?: number; height?: number }
  | { kind: 'composition'; path: string }
  | { kind: 'text'; text: string; style?: Record<string, string | number> }
  | { kind: 'subtitle'; path: string }
  | { kind: 'voice'; path: string };

export interface LayerTransform {
  x?: number;
  y?: number;
  scaleX?: number;
  scaleY?: number;
  rotation?: number;
  opacity?: number;
}

export interface LayerAudio {
  volume?: number;
  muted?: boolean;
  fadeIn?: number;
  fadeOut?: number;
}

export interface LayerTransition {
  kind: 'none' | 'fade' | 'dissolve' | 'wipe_left' | 'wipe_right' | 'slide_up' | 'zoom_in';
  duration: number;
}

export interface CompositionLayer {
  id: string;
  name: string;
  trackId: string;
  time: {
    start: number;
    duration: number;
    in?: number;
    rate?: number;
  };
  hidden?: boolean;
  locked?: boolean;
  transform?: LayerTransform;
  audio?: LayerAudio;
  transitionIn?: LayerTransition;
  transitionOut?: LayerTransition;
  source?: string;
  props?: Record<string, unknown>;
  children?: CompositionLayer[];
}

export interface CompositionTrack {
  id: string;
  label: string;
  kind: 'video' | 'audio' | 'voice' | 'subtitle' | 'overlay' | 'composition';
  color?: string;
  muted?: boolean;
  solo?: boolean;
  hidden?: boolean;
  locked?: boolean;
  order: number;
}

export interface CompositionDocument {
  version: 1;
  id: string;
  name: string;
  width: number;
  height: number;
  fps: number;
  duration: number;
  sources: Record<string, CompositionSource>;
  tracks: CompositionTrack[];
  layers: CompositionLayer[];
}

/* ---------- Voice / Narration Document Contracts (Aligned with voice.rs) ---------- */

/** Strictly `m_<32 lower-hex chars>` per `crates/studio-video/src/tools/voice.rs` */
export type VoiceTimbreId = `m_${string}`;

export interface VoiceAudioMeta {
  file: string;
  duration: number;
  sha256: string;
  sampleRate?: number;
}

export interface VoiceWordTiming {
  text: string;
  start: number;
  end: number;
}

export interface VoiceDiffOp {
  op: 'equal' | 'insert' | 'delete' | 'replace';
  text: string;
  spoken?: string;
}

export interface VoiceSentence {
  id: string;
  text: string;
  voice?: VoiceTimbreId;
  gapAfter?: number;
  state: 'empty' | 'ready' | 'stale' | 'failed';
  error?: string;
  audio?: VoiceAudioMeta | null;
  recognized?: string;
  diff?: VoiceDiffOp[];
  words?: VoiceWordTiming[];
}

/**
 * Top-level keys MUST ONLY be `["version", "title", "voice", "sentences", "audio", "updatedAt"]`
 * because `voice.rs` rejects any unknown top-level key.
 */
export interface VoiceDocument {
  version: 1;
  title: string;
  voice: VoiceTimbreId | null;
  sentences: VoiceSentence[];
  audio?: VoiceAudioMeta | null;
  updatedAt: string;
}

export interface VoiceTimedSentence extends VoiceSentence {
  start: number;
  end: number;
}

export interface VoiceUpdateArgs {
  path: string;
  revision?: string;
  patch: {
    title?: string;
    voice?: VoiceTimbreId | null;
    sentences?: Array<{
      id: string;
      text: string;
      voice?: VoiceTimbreId;
      gapAfter?: number;
    }>;
  };
}

export interface VoiceTimbrePreset {
  id: VoiceTimbreId;
  label: string;
  toneTag: string;
  description: string;
  sampleRate: number;
  previewDurationSec: number;
  previewText: string;
}

/* ---------- Workspace Files, Media Resolution, Drivers & Export ---------- */

export interface WorkspaceFileEntry {
  path: string;
  name: string;
  dir: boolean;
  kind?: VideoNodeKind;
  sizeBytes?: number;
  mtimeMs?: number;
  trashed?: boolean;
}

export interface WorkspaceScanResult {
  root_path: string;
  has_canvas: boolean;
  total_files: number;
  truncated: boolean;
  by_extension: Record<string, number>;
  sample_files: string[];
  state_hash: string;
  entries?: WorkspaceFileEntry[];
}

export interface VideoFileReadResult {
  path: string;
  text: string;
  total_lines: number;
  start: number;
  end: number;
  hash: string;
  mtime: number;
  node_type: VideoNodeKind | 'csv' | 'html';
  editable: boolean;
}

export interface VideoFileWriteArgs {
  path: string;
  text?: string;
  patch?: Array<{ oldText: string; newText: string }>;
  expected_hash?: string;
  base_mtime?: number;
  create_if_missing?: boolean;
}

export type WorkspaceFsOp =
  | { op: 'mkdir'; path: string }
  | { op: 'create'; path: string; text?: string }
  | { op: 'rename'; path: string; name: string }
  | { op: 'move'; from: string; to: string }
  | { op: 'remove'; path: string }
  | { op: 'restore'; path: string };

export type MediaUrlResolution =
  | {
      ok: true;
      url: string;
      mimeType?: string;
    }
  | {
      ok: false;
      reason: 'protocol_unavailable' | 'not_found' | 'invalid_path';
      message: string;
    };

export interface MediaDriverDescriptor {
  id: string;
  label: string;
  kind: 'video_gen' | 'image_gen' | 'tts' | 'render';
  models: string[];
  configured: boolean;
}

export interface RenderQueueStats {
  limit: number;
  active: number;
  queued: number;
  completed: number;
}

export interface VideoExportRequest {
  compositionPath: string;
  deliverableId: string;
  outputRelPath: string;
  width: number;
  height: number;
  fps: number;
  format: 'mp4' | 'mov' | 'webm';
  waivedStaleNodeIds?: string[];
}

export interface MediaImageGenerateRequest {
  outputRelPath: string;
  prompt: string;
  poolId?: string;
  model?: string;
  aspectRatio?: string;
  width?: number;
  height?: number;
  referencePaths?: string[];
  extraArgs?: Record<string, unknown>;
}

export interface MediaVideoGenerateRequest {
  outputRelPath: string;
  prompt: string;
  poolId?: string;
  model?: string;
  durationSec?: number;
  fps?: number;
  aspectRatio?: string;
  referencePaths?: string[];
  extraArgs?: Record<string, unknown>;
}

export interface MediaToolGenerationResult {
  jobId?: string;
  outputRelPath: string;
  status: MediaJobTelemetry['status'] | (string & {});
  message?: string;
  raw?: Record<string, unknown>;
}

export interface VideoPortCapabilities {
  fsCrud: boolean;
  compositionWrite: boolean;
  ttsSynthesis: boolean;
}

export interface VideoStudioPort {
  readonly mode: 'tauri' | 'standalone-seed' | 'unconnected';
  readonly capabilities: VideoPortCapabilities;

  scanWorkspace(ctx: StudioSessionCtx): Promise<WorkspaceScanResult>;
  readCanvas(ctx: StudioSessionCtx): Promise<VideoCanvasDocument>;
  readCanvasWithHash?(ctx: StudioSessionCtx): Promise<{ doc: VideoCanvasDocument; hash?: string }>;
  saveCanvas(
    ctx: StudioSessionCtx,
    next: VideoCanvasDocument,
    expectedHash?: string,
  ): Promise<{ hash: string; mtime: number }>;

  readFile(
    ctx: StudioSessionCtx,
    path: string,
    range?: { start?: number; end?: number },
  ): Promise<VideoFileReadResult>;
  writeFile(
    ctx: StudioSessionCtx,
    args: VideoFileWriteArgs,
  ): Promise<{ path: string; hash: string; mtime: number }>;
  resolveMediaUrl(ctx: StudioSessionCtx, relPath: string): Promise<MediaUrlResolution>;

  readComposition(
    ctx: StudioSessionCtx,
    path: string,
  ): Promise<{ doc: CompositionDocument; hash: string; persistedWritable: boolean }>;
  saveComposition(
    ctx: StudioSessionCtx,
    path: string,
    doc: CompositionDocument,
    expectedHash?: string,
  ): Promise<{ persisted: boolean; hash: string; message?: string }>;

  readVoice(ctx: StudioSessionCtx, path: string): Promise<{ doc: VoiceDocument; revision: string }>;
  updateVoice(
    ctx: StudioSessionCtx,
    args: VoiceUpdateArgs,
  ): Promise<{ doc: VoiceDocument; revision: string; duration: number }>;
  synthesizeVoice(
    ctx: StudioSessionCtx,
    path: string,
    sentenceIds?: string[],
  ): Promise<{ supported: boolean; message: string; doc?: VoiceDocument }>;
  generateImage?(
    ctx: StudioSessionCtx,
    req: MediaImageGenerateRequest,
  ): Promise<MediaToolGenerationResult>;
  generateVideo?(
    ctx: StudioSessionCtx,
    req: MediaVideoGenerateRequest,
  ): Promise<MediaToolGenerationResult>;
  listRecentMediaJobs?(
    workspaceId?: string | null,
    limit?: number,
  ): Promise<MediaJobTelemetry[]>;

  mutateTree?(ctx: StudioSessionCtx, op: WorkspaceFsOp): Promise<void>;

  listDrivers(ctx: StudioSessionCtx): Promise<MediaDriverDescriptor[]>;
  getExportStatus(
    ctx: StudioSessionCtx,
    jobId?: string,
  ): Promise<{ jobs: RenderJob[]; stats: RenderQueueStats }>;
  enqueueExport(ctx: StudioSessionCtx, req: VideoExportRequest): Promise<{ job: RenderJob }>;
  cancelExport(
    ctx: StudioSessionCtx,
    jobId: string,
    state: RenderJob['state'],
  ): Promise<RenderJob[]>;
  evaluateQa(projectId: string, methodId: string, version: number): Promise<QaGateReport>;
  scanLegacyLibrary(ctx: StudioSessionCtx): Promise<LegacyInventory>;
  importLegacyAssets(ids: string[]): Promise<LegacyInventory>;
}

/* ---------- Library Contact Sheet & External Project Seed Schemas ---------- */

export interface VideoLibraryAsset {
  id: string;
  category: 'template' | 'timbre';
  title: string;
  subtitle: string;
  description: string;
  durationSec?: number;
  aspect?: string;
  timbreId?: VoiceTimbreId;
  tags: string[];
  previewColors?: [string, string];
  compositionTemplate?: CompositionDocument;
}

export interface VideoProjectSeed {
  project: VideoProjectEntry;
  workspace: {
    id: string;
    rootPath: string;
    displayName: string;
  };
  files: WorkspaceFileEntry[];
  canvas: VideoCanvasDocument;
  compositions: Record<string, CompositionDocument>;
  voiceDocs: Record<string, VoiceDocument>;
  textFiles: Record<string, string>;
  mediaPreviews: Record<
    string,
    {
      kind: 'image' | 'video' | 'audio';
      title: string;
      subtitle: string;
      accent?: string;
      durationSec?: number;
      svgMarkup?: string;
    }
  >;
}
