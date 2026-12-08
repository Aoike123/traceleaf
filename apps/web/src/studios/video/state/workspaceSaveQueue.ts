import type {
  CompositionDocument,
  VideoCanvasDocument,
} from '../../../contracts/video-studio.ts';

export type SaveResult = { hash: string; persisted?: boolean; message?: string };

export interface SaveConflictMeta {
  docPath?: string;
  expectedHash?: string;
  draftVersion: number;
}

export class TaggedSaveError extends Error {
  readonly conflictMeta: SaveConflictMeta;

  constructor(message: string, conflictMeta: SaveConflictMeta) {
    super(message);
    this.name = 'TaggedSaveError';
    this.conflictMeta = conflictMeta;
  }
}

export function extractSaveConflictMeta(err: unknown): SaveConflictMeta | null {
  if (err && typeof err === 'object' && 'conflictMeta' in err) {
    const meta = (err as { conflictMeta?: SaveConflictMeta }).conflictMeta;
    if (meta && typeof meta === 'object') return meta;
  }
  return null;
}

export interface DocumentSaveSlot<Document> {
  docPath?: string;
  hash?: string;
  draftVersion?: number;
  pending?: {
    doc: Document;
    docPath?: string;
    expectedHash?: string;
    version?: number;
    write: (expectedHash?: string) => Promise<SaveResult>;
  };
  conflict?: TaggedSaveError;
  baseDoc?: Document;
  inFlight?: Promise<string | undefined>;
  timer?: number;
}

export function queueSlotPendingWrite<Document>(
  slot: DocumentSaveSlot<Document>,
  doc: Document,
  write: (expectedHash?: string) => Promise<SaveResult>,
  docPath?: string,
): number {
  const nextVersion = (slot.draftVersion ?? 0) + 1;
  slot.draftVersion = nextVersion;
  if (docPath !== undefined) {
    slot.docPath = docPath;
  }
  slot.pending = {
    doc,
    docPath: docPath ?? slot.docPath,
    expectedHash: slot.hash,
    version: nextVersion,
    write,
  };
  return nextVersion;
}

export interface WorkspaceSaves {
  canvas: DocumentSaveSlot<VideoCanvasDocument>;
  compositions: Map<string, DocumentSaveSlot<CompositionDocument>>;
}

const workspaceSaves = new Map<string, WorkspaceSaves>();

export function getWorkspaceSaves(key: string): WorkspaceSaves {
  const existing = workspaceSaves.get(key);
  if (existing) return existing;
  const saves: WorkspaceSaves = { canvas: { docPath: 'canvas.json' }, compositions: new Map() };
  workspaceSaves.set(key, saves);
  return saves;
}

export function compositionSaveSlot(
  saves: WorkspaceSaves,
  path: string,
): DocumentSaveSlot<CompositionDocument> {
  const existing = saves.compositions.get(path);
  if (existing) {
    if (!existing.docPath) existing.docPath = path;
    return existing;
  }
  const slot: DocumentSaveSlot<CompositionDocument> = { docPath: path };
  saves.compositions.set(path, slot);
  return slot;
}

export function stopSaveTimer<Document>(slot: DocumentSaveSlot<Document>) {
  if (slot.timer === undefined) return;
  window.clearTimeout(slot.timer);
  slot.timer = undefined;
}

export function isCasConflictError(err: unknown): boolean {
  const text = err instanceof Error ? err.message : String(err);
  return /cas|hash|conflict|冲突|stale|version/i.test(text);
}

export function flushSave<Document>(slot: DocumentSaveSlot<Document>): Promise<string | undefined> {
  stopSaveTimer(slot);
  if (slot.conflict) return Promise.reject(slot.conflict);
  if (slot.inFlight) return slot.inFlight;

  slot.inFlight = Promise.resolve().then(async () => {
    let message: string | undefined;
    try {
      while (slot.pending) {
        const pending = slot.pending;
        const expectedHash = pending.expectedHash ?? slot.hash;
        const docPath = pending.docPath ?? slot.docPath;
        try {
          const result = await pending.write(expectedHash);
          if (result.persisted === false) {
            throw new Error(result.message || '修改尚未保存');
          }
          if (!result.hash) throw new Error('Save receipt has no revision');
          slot.hash = result.hash;
          slot.baseDoc = pending.doc;
          if (slot.pending && slot.pending !== pending) slot.pending.expectedHash = result.hash;
          if (slot.pending === pending) slot.pending = undefined;
          message = result.message;
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          const failure = new TaggedSaveError(msg, {
            docPath,
            expectedHash,
            draftVersion: pending.version ?? 0,
          });
          if (isCasConflictError(err)) slot.conflict = failure;
          throw failure;
        }
      }
      stopSaveTimer(slot);
      return message;
    } finally {
      slot.inFlight = undefined;
    }
  });
  return slot.inFlight;
}

export async function flushWorkspaceSaves(saves: WorkspaceSaves) {
  const results = await Promise.allSettled([
    flushSave(saves.canvas),
    ...Array.from(saves.compositions.values(), (slot) => flushSave(slot)),
  ]);
  const failure = results.find((result) => result.status === 'rejected');
  if (failure) throw failure.reason;
}
