import fs from 'node:fs';
import path from 'node:path';
import { atomicWrite, err } from './store.ts';

export const DELETION_CURSOR_FILE = 'deletions.json';
const historyLimit = 64;

type Deletion = { deletionEpoch: number; deletedPaths: string[] };
export interface DeletionCursor extends Deletion {
  transaction?: string;
  historyIncomplete?: boolean;
}
interface StoredCursor extends DeletionCursor {
  history?: Deletion[];
}

function validPaths(paths: unknown): paths is string[] {
  return Array.isArray(paths) && paths.every((p) => typeof p === 'string' && !!p);
}

function readStored(state: string): StoredCursor {
  const file = path.join(state, DELETION_CURSOR_FILE);
  const stat = fs.lstatSync(file, { throwIfNoEntry: false });
  if (!stat) return { deletionEpoch: 0, deletedPaths: [] };
  if (!stat.isFile() || stat.nlink !== 1) throw err(409, '删除游标不是独立普通文件');
  const cursor: StoredCursor = JSON.parse(fs.readFileSync(file, 'utf8'));
  if (
    !Number.isSafeInteger(cursor?.deletionEpoch) ||
    cursor.deletionEpoch < 1 ||
    !validPaths(cursor.deletedPaths) ||
    typeof cursor.transaction !== 'string' ||
    !/^t_[0-9a-f]{32}$/.test(cursor.transaction)
  )
    throw err(409, '删除游标格式无效');
  const history = cursor.history;
  if (
    history !== undefined &&
    (!Array.isArray(history) ||
      !history.length ||
      history.length > historyLimit ||
      !history.every(
        (row, i) =>
          row?.deletionEpoch === cursor.deletionEpoch - history.length + i + 1 &&
          validPaths(row.deletedPaths),
      ))
  )
    throw err(409, '删除游标历史格式无效');
  return cursor;
}

export function readDeletionCursor(state: string): DeletionCursor {
  const { history: _, ...cursor } = readStored(state);
  return cursor;
}

export function readDeletionCursorSince(state: string, before: number): DeletionCursor {
  const { history, ...current } = readStored(state);
  if (before >= current.deletionEpoch) return { ...current, deletedPaths: [] };
  const rows = history ?? [current];
  const deletedPaths = [
    ...new Set(rows.filter((row) => row.deletionEpoch > before).flatMap((row) => row.deletedPaths)),
  ];
  return {
    ...current,
    deletedPaths,
    ...(before + 1 < rows[0].deletionEpoch ? { historyIncomplete: true } : {}),
  };
}

// Every subsequent writer reconciles leftover intents first, so the latest transaction
// token makes replay idempotent while the bounded change history covers coalesced notifications.
export function advanceDeletionCursor(
  state: string,
  transaction: string,
  deletedPaths: string[],
  verify: () => void,
) {
  if (!deletedPaths.length) return;
  const previous = readStored(state);
  if (previous.transaction === transaction) return;
  const next: Deletion = {
    deletionEpoch: previous.deletionEpoch + 1,
    deletedPaths: [...new Set(deletedPaths)],
  };
  const history =
    previous.history ??
    (previous.deletionEpoch
      ? [{ deletionEpoch: previous.deletionEpoch, deletedPaths: previous.deletedPaths }]
      : []);
  atomicWrite(
    path.join(state, DELETION_CURSOR_FILE),
    JSON.stringify({ ...next, transaction, history: [...history.slice(1 - historyLimit), next] }),
    verify,
  );
}
