export interface EmptyTrashSnapshot {
  ids: string[];
  count: number;
  titlesById: Record<string, string>;
  failedIds: string[];
  isFiltered?: boolean;
  errorSummary?: string;
}

export interface BatchTrashFailure {
  id: string;
  title: string;
  error: string;
}

export interface BatchTrashExecutionResult {
  succeededIds: string[];
  failed: BatchTrashFailure[];
  remainingSnapshot: EmptyTrashSnapshot | null;
  summaryMessage: string;
}

export function createEmptyTrashSnapshot(
  items: ReadonlyArray<{ id: string; title: string }>,
  options?: { isFiltered?: boolean },
): EmptyTrashSnapshot {
  const uniqueIds: string[] = [];
  const titlesById: Record<string, string> = {};
  for (const item of items) {
    if (!item.id || titlesById[item.id] !== undefined) continue;
    uniqueIds.push(item.id);
    titlesById[item.id] = item.title || item.id;
  }
  return {
    ids: uniqueIds,
    count: uniqueIds.length,
    titlesById,
    failedIds: [],
    isFiltered: Boolean(options?.isFiltered),
  };
}

export async function executeLockedBatchTrashDelete(
  snapshot: EmptyTrashSnapshot,
  deleteItem: (id: string) => Promise<unknown>,
): Promise<BatchTrashExecutionResult> {
  const targetIds = [...snapshot.ids];
  const settled = await Promise.allSettled(targetIds.map((id) => deleteItem(id)));
  const succeededIds: string[] = [];
  const failed: BatchTrashFailure[] = [];

  for (let i = 0; i < targetIds.length; i += 1) {
    const id = targetIds[i]!;
    const outcome = settled[i]!;
    if (outcome.status === 'fulfilled') {
      succeededIds.push(id);
    } else {
      const reason =
        outcome.reason instanceof Error ? outcome.reason.message : String(outcome.reason);
      failed.push({
        id,
        title: snapshot.titlesById[id] ?? id,
        error: reason,
      });
    }
  }

  if (failed.length === 0) {
    return {
      succeededIds,
      failed,
      remainingSnapshot: null,
      summaryMessage: `已永久清空回收站（${succeededIds.length} 项）`,
    };
  }

  const nextTitles: Record<string, string> = {};
  for (const f of failed) {
    nextTitles[f.id] = f.title;
  }
  const summaryMessage = `已完成 ${succeededIds.length} 项，${failed.length} 项删除失败（${failed.map((f) => `${f.title}: ${f.error}`).join('；')}）`;

  return {
    succeededIds,
    failed,
    remainingSnapshot: {
      ids: failed.map((f) => f.id),
      count: failed.length,
      titlesById: nextTitles,
      failedIds: failed.map((f) => f.id),
      isFiltered: snapshot.isFiltered,
      errorSummary: summaryMessage,
    },
    summaryMessage,
  };
}
