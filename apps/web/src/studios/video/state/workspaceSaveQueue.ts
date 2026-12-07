import type { CompositionDocument, VideoCanvasDocument } from '../../../contracts/video-studio.ts';

export type SaveResult = { hash: string; persisted?: boolean; message?: string };

export interface DocumentSaveSlot<Document> {
  hash?: string;
  pending?: { doc: Document; write: (expectedHash?: string) => Promise<SaveResult> };
  inFlight?: Promise<string | undefined>;
  timer?: number;
}

export interface WorkspaceSaves {
  canvas: DocumentSaveSlot<VideoCanvasDocument>;
  compositions: Map<string, DocumentSaveSlot<CompositionDocument>>;
}

const workspaceSaves = new Map<string, WorkspaceSaves>();

export function getWorkspaceSaves(key: string): WorkspaceSaves {
  const existing = workspaceSaves.get(key);
  if (existing) return existing;
  const saves: WorkspaceSaves = { canvas: {}, compositions: new Map() };
  workspaceSaves.set(key, saves);
  return saves;
}

export function compositionSaveSlot(
  saves: WorkspaceSaves,
  path: string,
): DocumentSaveSlot<CompositionDocument> {
  const existing = saves.compositions.get(path);
  if (existing) return existing;
  const slot: DocumentSaveSlot<CompositionDocument> = {};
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
  if (slot.inFlight) return slot.inFlight;

  slot.inFlight = Promise.resolve().then(async () => {
    let message: string | undefined;
    try {
      while (slot.pending) {
        const pending = slot.pending;
        const result = await pending.write(slot.hash);
        if (result.persisted === false) {
          throw new Error(result.message || '修改尚未保存');
        }
        if (result.hash) slot.hash = result.hash;
        if (slot.pending === pending) slot.pending = undefined;
        message = result.message;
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
