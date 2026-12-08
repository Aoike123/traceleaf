import type { CompositionDocument } from '../../../contracts/video-studio.ts';

export interface CompositionHistoryEntry {
  undo: CompositionDocument[];
  redo: CompositionDocument[];
}

export type CompositionHistoryMap = Record<string, CompositionHistoryEntry>;

const EMPTY_HISTORY: CompositionHistoryEntry = { undo: [], redo: [] };

export function buildWorkspaceCompHistoryKey(
  workspaceId: string | null | undefined,
  compPath: string,
): string {
  return `${workspaceId?.trim() || 'default'}::${compPath}`;
}

export function getCompositionHistoryCounts(
  map: CompositionHistoryMap,
  compPath: string,
): { undoCount: number; redoCount: number } {
  const entry = map[compPath];
  return {
    undoCount: entry?.undo.length ?? 0,
    redoCount: entry?.redo.length ?? 0,
  };
}

export function pushCompositionHistory(
  map: CompositionHistoryMap,
  compPath: string,
  prevDoc: CompositionDocument,
  nextDoc: CompositionDocument,
  maxDepth = 50,
): CompositionHistoryMap {
  if (prevDoc === nextDoc) return map;
  const current = map[compPath] ?? EMPTY_HISTORY;
  const snapshot = structuredClone(prevDoc);
  const nextUndo = [...current.undo, snapshot];
  if (nextUndo.length > maxDepth) {
    nextUndo.splice(0, nextUndo.length - maxDepth);
  }
  return {
    ...map,
    [compPath]: {
      undo: nextUndo,
      redo: [],
    },
  };
}

export function undoCompositionHistory(
  map: CompositionHistoryMap,
  compPath: string,
  currentDoc: CompositionDocument | null,
): { nextDoc: CompositionDocument | null; map: CompositionHistoryMap } {
  if (!currentDoc) return { nextDoc: null, map };
  const current = map[compPath];
  if (!current || current.undo.length === 0) {
    return { nextDoc: null, map };
  }
  const previous = current.undo[current.undo.length - 1]!;
  return {
    nextDoc: structuredClone(previous),
    map: {
      ...map,
      [compPath]: {
        undo: current.undo.slice(0, -1),
        redo: [...current.redo, structuredClone(currentDoc)],
      },
    },
  };
}

export function redoCompositionHistory(
  map: CompositionHistoryMap,
  compPath: string,
  currentDoc: CompositionDocument | null,
): { nextDoc: CompositionDocument | null; map: CompositionHistoryMap } {
  if (!currentDoc) return { nextDoc: null, map };
  const current = map[compPath];
  if (!current || current.redo.length === 0) {
    return { nextDoc: null, map };
  }
  const next = current.redo[current.redo.length - 1]!;
  return {
    nextDoc: structuredClone(next),
    map: {
      ...map,
      [compPath]: {
        undo: [...current.undo, structuredClone(currentDoc)],
        redo: current.redo.slice(0, -1),
      },
    },
  };
}
