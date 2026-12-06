import type { EdgeProvenance } from '../../shared/lineage.ts';
import type { WorkerStatus } from '../../shared/nodetypes.ts';

export type { EdgeProvenance, WorkerStatus };

/** 项目数据中允许出现的 JSON 值。域内对象会在此基础上声明稳定字段。 */
export type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

export interface CanvasNode {
  id: string;
  asset: string;
  label?: string;
  x: number;
  y: number;
  w?: number;
  h?: number;
  viewport?: number | null;
  role?: 'reference' | 'product' | string;
  productKind?: string;
  prompt?: string | null;
  broken?: boolean;
  [key: string]: unknown;
}

export interface CanvasNodeInput extends Partial<CanvasNode> {
  id?: string;
  asset?: string;
}

export interface CanvasAnchor {
  kind: string;
  [key: string]: unknown;
}

export interface CanvasTarget {
  id: string;
  anchor?: CanvasAnchor;
  [key: string]: unknown;
}

export interface CanvasReply {
  text: string;
  at: string;
  actor: 'human' | 'agent' | string;
  kind?: 'reopen' | string;
  [key: string]: unknown;
}

export interface CanvasComment {
  id: string;
  targets: CanvasTarget[];
  text: string;
  at: string;
  resolved?: boolean;
  resolvedBy?: 'human' | 'agent' | string;
  resolvedAt?: string;
  replies?: CanvasReply[];
  sessionId?: string;
  parentSessionId?: string;
  workerStatus?: WorkerStatus;
  lastSummary?: string;
  escalated?: boolean;
  lastError?: string;
  /** 旧数据升级前可能只有单目标 / 相对画布坐标，加载修复会读取。 */
  target?: string;
  x?: number;
  y?: number;
  [key: string]: unknown;
}

export interface CanvasEdge {
  id: string;
  from: string;
  to: string;
  kind: string;
  note?: string;
  provenance?: EdgeProvenance;
  exportId?: string;
  [key: string]: unknown;
}

export interface CanvasData {
  nodes: CanvasNode[];
  edges: CanvasEdge[];
  comments: CanvasComment[];
  refs?: CanvasReferenceProjection[];
  [key: string]: unknown;
}

export interface CanvasReferenceProjection {
  id?: string;
  node: string;
  start: number;
  dur: number;
  label?: string;
  placed?: boolean;
  in?: number;
  out?: number;
  [key: string]: unknown;
}

export interface CanvasReference {
  node: string;
  status?: 'candidate' | 'confirmed' | 'excluded' | string;
  category?: string;
  purpose?: string;
  evidence?: string[];
  categoryUncertain?: boolean;
  provenance?: 'ref-apply' | 'manual' | string;
  [key: string]: unknown;
}

export interface ReferencesData {
  refs: CanvasReference[];
  [key: string]: unknown;
}

export type GroupState =
  | 'idle'
  | 'queued'
  | 'running'
  | 'paused'
  | 'review'
  | 'passed'
  | 'returned'
  | string;

export interface GroupCriterion {
  id: string;
  text: string;
}

export interface GroupThreadEntry {
  at: number;
  actor: string;
  text: string;
  kind?: string;
}

export interface GroupReviewItem {
  criterion: string;
  ok: boolean;
  note: string;
}

export interface GroupReview {
  verdict: 'pass' | 'return';
  items: GroupReviewItem[];
  reason: string;
  actor: string;
  at: number;
}

export interface ProjectGroup {
  id: string;
  label: string;
  members: string[];
  state: GroupState;
  actor: string;
  reason?: string;
  criteria: GroupCriterion[];
  review?: GroupReview;
  thread: GroupThreadEntry[];
  round: number;
  createdAt: number;
  updatedAt: number;
  folder?: string;
  migratedFrom?: string[];
  lock?: GroupLockView | null;
  [key: string]: unknown;
}

export interface GroupLockView {
  owner: string;
  run: string;
  since: number;
  until: number;
}

export interface GroupsData {
  groups: ProjectGroup[];
  [key: string]: unknown;
}

export interface PlanSource {
  kind: string;
  name: string;
  path: string;
  note: string;
}

export interface PlanStep {
  id: string;
  title: string;
  status: string;
  children: PlanStep[];
  detail?: string;
  note?: string;
  node?: string;
  group?: string;
  checkpoint?: string;
  checkpointStale?: boolean;
  confirm?: 'waiting' | 'ok';
  round?: number;
  source?: string;
  originSkill?: string;
  evolved?: boolean;
  capabilityId?: string;
}

export interface ProjectPlan {
  createdAt?: number;
  updatedAt?: number;
  title?: string;
  source?: PlanSource;
  steps: PlanStep[];
}

export interface PlanData {
  plan: ProjectPlan;
  [key: string]: unknown;
}

export interface ExportRecord {
  id: string;
  file: string;
  name: string;
  composition?: string;
  sourceNodeId?: string;
  sourceDocHash?: string;
  sourceCodeHash?: string;
  sourceFileHashes?: Record<string, string>;
  supersedesExportId?: string;
  registerOnCanvas?: boolean;
  width: number;
  height: number;
  fps: number;
  duration: number;
  size: number;
  at: number;
  [key: string]: unknown;
}

export type ProductPack = 'composition' | 'generation' | 'voice' | 'custom';
export type ProductKind = 'video' | 'image' | 'audio' | 'voice' | 'subtitle' | 'other';

export interface ProductRecord {
  id: string;
  pack: ProductPack;
  kind: ProductKind;
  file: string;
  name: string;
  productFileHash: string;
  productFileSize?: number;
  productMtimeMs?: number;
  sourceNodeId?: string;
  sourceAsset?: string;
  sourceDocHash?: string;
  sourceCodeHash?: string;
  sourceFileHashes?: Record<string, string>;
  specKey: string;
  specLabel?: string;
  supersedesProductId?: string;
  supersedesExportId?: string;
  nodeId?: string;
  exportId?: string;
  jobId?: string;
  registerOnCanvas?: boolean;
  width?: number;
  height?: number;
  fps?: number;
  duration?: number;
  size?: number;
  createdAt: number;
  meta?: Record<string, unknown>;
}

export interface ProductsData {
  products: ProductRecord[];
  [key: string]: unknown;
}

export interface DismissedIssue {
  id: string;
  at: number;
}

export interface PackProviderSettings {
  fallbackRoutes?: Record<string, unknown>;
  preferredModels?: Record<string, { providerId?: string; model?: string }>;
  routes?: Record<string, unknown>;
  models?: unknown;
  [key: string]: unknown;
}

export interface SettingsData {
  dismissedIssues?: DismissedIssue[];
  rootComposition?: {
    path: string;
    [key: string]: unknown;
  };
  packProviders?: Record<string, PackProviderSettings>;
  generation?: {
    routes?: Record<string, unknown>;
    models?: unknown;
    [key: string]: unknown;
  };
  [key: string]: unknown;
}

export interface GenerationJobRecord {
  id: string;
  state?: string;
  status?: string;
  tool?: string;
  category?: string;
  prompt?: string;
  error?: string;
  at?: number;
  [key: string]: unknown;
}

export interface GenerationAssetRecord {
  id: string;
  path: string;
  [key: string]: unknown;
}

export interface GenerationData {
  jobs: GenerationJobRecord[];
  assets: GenerationAssetRecord[];
  [key: string]: unknown;
}

export interface StoreDataMap {
  canvas: CanvasData;
  refs: ReferencesData;
  groups: GroupsData;
  plan: PlanData;
  products: ProductsData;
  settings: SettingsData;
  gen: GenerationData;
}

export type StoreFileName = keyof StoreDataMap;

export interface StoreReadOptions {
  actor?: string;
  op?: string;
  journal?: boolean;
  baseRev?: number;
}

export interface StoreWriteOptions extends StoreReadOptions {}

export interface StoreUpdateOptions extends Omit<StoreWriteOptions, 'baseRev'> {
  baseRev?: number;
}

export interface JournalEntry {
  actor?: string;
  op?: string;
  target?: string | string[];
  before?: unknown;
  after?: unknown;
  rev?: number;
  [key: string]: unknown;
}

export interface JournalRecord extends JournalEntry {
  at: number;
}

export interface JournalReadOptions {
  since?: number;
  actor?: string;
  limit?: number;
}

export interface RepairOptions {
  actor?: string;
  types?: unknown;
}

export interface RenderableNodeType {
  id: string;
  pack?: string;
  origin?: string;
  script?: string;
  [key: string]: unknown;
}

/** 节点类型 → 渲染脚本的绝对路径；没有脚本时返回 null。 */
export type ScriptPathOf = (nodeType: RenderableNodeType) => string | null;

export interface CanvasMoveSpec {
  op: 'move';
  from: string;
  to: string;
}

export type FileUndo =
  | import('./voice-revision.ts').VoiceRevisionUndo
  | (CanvasMoveSpec & { identity: string })
  | { op: 'remove'; path: string; purge?: boolean; identity: string; treeHash?: string }
  | { op: 'restore'; trash: string; assetPaths?: string[] }
  | { op: 'write'; path: string; text: string; base: { hash: string }; identity: string };

export interface CanvasFileOperation {
  op: 'mkdir' | 'create' | 'rename' | 'move' | 'copy' | 'remove' | 'restore';
  path?: string;
  name?: string;
  from?: string;
  to?: string;
  trash?: string;
  text?: string;
  purge?: boolean;
  [key: string]: unknown;
}

export type CanvasNodePatch = Partial<CanvasNode> & { id: string };

export interface CanvasCommentPatch {
  id: string;
  text?: string;
  resolved?: boolean;
  [key: string]: unknown;
}

export interface CanvasReferencePatch extends Partial<CanvasReference> {
  node: string;
  remove?: boolean;
}

export interface CanvasCommentReplyPatch {
  id: string;
  text: string;
  kind?: 'reopen' | string;
}

export interface CanvasCommentAddPatch {
  targets: Array<CanvasTarget | string>;
  text: string;
}

export interface CanvasPutPayload {
  nodes?: Array<Partial<CanvasNode>>;
  comments?: CanvasComment[];
  edges?: Array<Partial<CanvasEdge>>;
}

export interface CanvasPatch {
  fs?: FileUndo[];
  files?: CanvasFileOperation[];
  addNodes?: CanvasNodeInput[];
  addFolderNodes?: Array<{ asset: string; x?: number; y?: number }>;
  update?: Array<CanvasNodePatch | CanvasCommentPatch>;
  remove?: string[];
  link?: Array<{
    from: string;
    to: string;
    kind?: string;
    note?: string;
    replace?: boolean;
    provenance?: EdgeProvenance;
    exportId?: string;
  }>;
  unlink?: Array<{ from: string; to: string }>;
  addComments?: CanvasCommentAddPatch[];
  reply?: CanvasCommentReplyPatch[];
  references?: CanvasReferencePatch[];
  put?: CanvasPutPayload;
  _removed?: Set<string>;
  [key: string]: unknown;
}
