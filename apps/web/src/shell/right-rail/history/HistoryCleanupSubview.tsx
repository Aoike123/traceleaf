import { useCallback, useEffect, useMemo, useState } from 'react';
import type { CleanupItemViewData } from '../../../contracts/os.ts';
import {
  executeSessionCleanup,
  listCleanupCandidates,
  type CleanupCandidateView,
} from '../../../lib/bridge.ts';
import { humanizeThreadStatus } from '../../../lib/humanize.ts';
import { DarkroomSelect } from '../../DarkroomSelect.tsx';
import { CheckIcon } from '../../Icons.tsx';
import { formatBytes, formatCompact } from '../formatters.ts';

export interface HistoryCleanupSubviewProps {
  cleanupItems?: CleanupItemViewData[];
  cleanedIds?: string[];
  onClean?: (threadIds: string[]) => void;
  onCleanAll?: () => void;
}

type CleanupAgeFilter = 'all' | '7d' | '30d';
type CleanupSortId = 'recent' | 'size';

const CLEANUP_PAGE_SIZE = 8;
const CLEANUP_PAGE_STEP = 16;
const CLEANUP_KEEP_RECENT = 10;
const BYTES_PER_TOKEN_ESTIMATE = 4;

const CLEANUP_AGE_FILTERS: ReadonlyArray<{ id: CleanupAgeFilter; label: string }> = [
  { id: 'all', label: '全部时段' },
  { id: '7d', label: '7 天前' },
  { id: '30d', label: '30 天前' },
];

const CLEANUP_SORT_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: 'recent', label: '按最近活动' },
  { value: 'size', label: '按占用体积' },
];

function toCleanupCandidate(item: CleanupItemViewData): CleanupCandidateView {
  return {
    thread_id: item.id,
    workspace_id: 'ws_code_meridian',
    studio_id: 'code',
    title: item.title,
    status: 'completed',
    updated_at_ms: 0,
    total_tokens: Math.round((item.bytesMb * 1024 * 1024) / BYTES_PER_TOKEN_ESTIMATE),
    cost_usd: 0,
    is_active: false,
  };
}

function mergeCleanupCandidates(
  fetched: CleanupCandidateView[],
  fallbackItems: CleanupItemViewData[],
): CleanupCandidateView[] {
  if (fallbackItems.length === 0) return fetched;
  const seen = new Set(fetched.map((candidate) => candidate.thread_id));
  const merged = [...fetched];
  for (const item of fallbackItems) {
    if (!seen.has(item.id)) {
      merged.push(toCleanupCandidate(item));
    }
  }
  return merged;
}

function cleanupBytesFor(
  candidate: CleanupCandidateView,
  fallbackItems: CleanupItemViewData[],
): number {
  const matched = fallbackItems.find((item) => item.id === candidate.thread_id);
  if (matched) return Math.round(matched.bytesMb * 1024 * 1024);
  return Math.max(4 * 1024, Math.round(candidate.total_tokens * BYTES_PER_TOKEN_ESTIMATE));
}

function cleanupAgeCutoff(age: CleanupAgeFilter): number {
  const dayMs = 24 * 60 * 60 * 1000;
  if (age === '7d') return Date.now() - 7 * dayMs;
  if (age === '30d') return Date.now() - 30 * dayMs;
  return 0;
}

function cleanupStatusLabel(status: string): string {
  if (status === 'completed') return '已完成';
  return humanizeThreadStatus(status);
}

function cleanupUpdatedLabel(updatedAtMs: number): string {
  if (!Number.isFinite(updatedAtMs) || updatedAtMs <= 0) return '本地记录';
  const d = new Date(updatedAtMs);
  return `${d.getMonth() + 1}/${d.getDate()}`;
}

export function HistoryCleanupSubview({
  cleanupItems,
  cleanedIds,
  onClean,
  onCleanAll,
}: HistoryCleanupSubviewProps) {
  const [cleanupCandidates, setCleanupCandidates] = useState<CleanupCandidateView[]>([]);
  const [cleanupLoading, setCleanupLoading] = useState(false);
  const [cleanupError, setCleanupError] = useState<string | null>(null);
  const [cleanedLocally, setCleanedLocally] = useState<string[]>([]);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [preserveLedger, setPreserveLedger] = useState(true);
  const [cleanupSearch, setCleanupSearch] = useState('');
  const [ageFilter, setAgeFilter] = useState<CleanupAgeFilter>('all');
  const [keepRecent, setKeepRecent] = useState(false);
  const [sortMode, setSortMode] = useState<CleanupSortId>('recent');
  const [visibleCount, setVisibleCount] = useState(CLEANUP_PAGE_SIZE);
  const [confirming, setConfirming] = useState(false);
  const [cleanupBusy, setCleanupBusy] = useState(false);
  const [cleanupResult, setCleanupResult] = useState<{
    deleted: number;
    bytes: number;
    skipped: number;
    preserved: boolean;
  } | null>(null);

  const cleanupItemsKey = useMemo(
    () => (cleanupItems ?? []).map((item) => `${item.id}:${item.bytesMb}`).join('|'),
    [cleanupItems],
  );

  const loadCandidates = useCallback(() => {
    let cancelled = false;
    setCleanupLoading(true);
    setCleanupError(null);
    listCleanupCandidates(() => (cleanupItems ?? []).map(toCleanupCandidate))
      .then((fetched) => {
        if (!cancelled) {
          setCleanupCandidates(mergeCleanupCandidates(fetched, cleanupItems ?? []));
        }
      })
      .catch(() => {
        if (!cancelled) {
          setCleanupError('清理候选读取失败，请稍后重试');
        }
      })
      .finally(() => {
        if (!cancelled) setCleanupLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [cleanupItems]);

  useEffect(() => loadCandidates(), [loadCandidates, cleanupItemsKey]);

  useEffect(() => {
    setVisibleCount(CLEANUP_PAGE_SIZE);
    setConfirming(false);
    setSelectedIds([]);
  }, [cleanupSearch, ageFilter, keepRecent, sortMode]);

  const cleanedSet = useMemo(
    () => new Set<string>([...(cleanedIds ?? []), ...cleanedLocally]),
    [cleanedIds, cleanedLocally],
  );

  const availableCandidates = useMemo(
    () => cleanupCandidates.filter((candidate) => !cleanedSet.has(candidate.thread_id)),
    [cleanupCandidates, cleanedSet],
  );

  const protectedIds = useMemo(() => {
    if (!keepRecent) return new Set<string>();
    const newest = [...availableCandidates]
      .sort((a, b) => b.updated_at_ms - a.updated_at_ms)
      .slice(0, CLEANUP_KEEP_RECENT);
    return new Set(newest.map((candidate) => candidate.thread_id));
  }, [availableCandidates, keepRecent]);

  const filteredCandidates = useMemo(() => {
    const needle = cleanupSearch.trim().toLowerCase();
    const cutoff = cleanupAgeCutoff(ageFilter);
    const list = availableCandidates.filter((candidate) => {
      if (protectedIds.has(candidate.thread_id)) return false;
      if (cutoff > 0 && candidate.updated_at_ms > 0 && candidate.updated_at_ms >= cutoff) {
        return false;
      }
      if (!needle) return true;
      const haystack = `${candidate.title} ${cleanupStatusLabel(candidate.status)}`.toLowerCase();
      return haystack.includes(needle);
    });
    if (sortMode === 'size') {
      return list.sort((a, b) => {
        const diff = cleanupBytesFor(b, cleanupItems ?? []) - cleanupBytesFor(a, cleanupItems ?? []);
        return diff !== 0 ? diff : b.updated_at_ms - a.updated_at_ms;
      });
    }
    return list.sort((a, b) => b.updated_at_ms - a.updated_at_ms);
  }, [ageFilter, availableCandidates, cleanupItems, cleanupSearch, protectedIds, sortMode]);

  const visibleCandidates = filteredCandidates.slice(0, visibleCount);
  const remainingCount = Math.max(0, filteredCandidates.length - visibleCandidates.length);
  const selectableVisible = visibleCandidates.filter((candidate) => !candidate.is_active);
  const selectedCandidates = useMemo(
    () => cleanupCandidates.filter((candidate) => selectedIds.includes(candidate.thread_id)),
    [cleanupCandidates, selectedIds],
  );
  const selectedBytes = useMemo(
    () =>
      selectedCandidates.reduce(
        (sum, candidate) => sum + cleanupBytesFor(candidate, cleanupItems ?? []),
        0,
      ),
    [cleanupItems, selectedCandidates],
  );

  const toggleSelected = (threadId: string) => {
    setConfirming(false);
    setSelectedIds((prev) =>
      prev.includes(threadId) ? prev.filter((id) => id !== threadId) : [...prev, threadId],
    );
  };

  const selectAllVisible = () => {
    setConfirming(false);
    setSelectedIds((prev) => {
      const next = new Set(prev);
      for (const candidate of selectableVisible) next.add(candidate.thread_id);
      return Array.from(next);
    });
  };

  const runCleanup = async (threadIds: string[]) => {
    const targets = cleanupCandidates.filter(
      (candidate) => threadIds.includes(candidate.thread_id) && !candidate.is_active,
    );
    if (targets.length === 0 || cleanupBusy) return;
    setCleanupBusy(true);
    setCleanupError(null);
    try {
      const result = await executeSessionCleanup({
        thread_ids: targets.map((candidate) => candidate.thread_id),
        preserve_ledger: preserveLedger,
      });
      const skippedIds = new Set(result.skipped_active_ids);
      const cleanedTargets = targets.filter((candidate) => !skippedIds.has(candidate.thread_id));
      const cleanedTargetIds = cleanedTargets.map((candidate) => candidate.thread_id);
      const reclaimedBytes = cleanedTargets.reduce(
        (sum, candidate) => sum + cleanupBytesFor(candidate, cleanupItems ?? []),
        0,
      );
      const nextCleaned = new Set([...cleanedSet, ...cleanedTargetIds]);
      setCleanedLocally((prev) => Array.from(new Set([...prev, ...cleanedTargetIds])));
      setSelectedIds((prev) => prev.filter((id) => !cleanedTargetIds.includes(id)));
      setCleanupResult({
        deleted: result.deleted_threads,
        bytes: reclaimedBytes,
        skipped: result.skipped_active_ids.length,
        preserved: result.preserved_ledger,
      });
      setConfirming(false);
      onClean?.(cleanedTargetIds);
      if (cleanupCandidates.every((candidate) => nextCleaned.has(candidate.thread_id))) {
        onCleanAll?.();
      }
    } catch {
      setCleanupError('清理未完成，请稍后重试');
    } finally {
      setCleanupBusy(false);
    }
  };

  return (
    <section className="lens-sec cleanup-sec">
      <div className="ledger-notice" role="note">
        <div className="ledger-notice-title">账单账本受保护</div>
        <p className="ledger-notice-body">
          清理只移除会话对话节点与浏览器快照；开启底部「保留统计账本」时，计费流水原样保留，
          历史花费、Token 与额度统计不会回退。
        </p>
      </div>

      <input
        className="search-input"
        style={{ marginTop: 10 }}
        type="search"
        aria-label="搜索清理候选会话"
        value={cleanupSearch}
        placeholder="搜索会话标题或状态…"
        onChange={(event) => setCleanupSearch(event.target.value)}
      />

      <div className="filter-row" style={{ justifyContent: 'flex-start', flexWrap: 'wrap' }}>
        <div className="period-bar" role="group" aria-label="按时间筛选">
          {CLEANUP_AGE_FILTERS.map((filter) => (
            <button
              key={filter.id}
              type="button"
              className="pill"
              aria-pressed={ageFilter === filter.id}
              onClick={() => setAgeFilter(filter.id)}
            >
              {filter.label}
            </button>
          ))}
        </div>
        <button
          type="button"
          className="pill"
          aria-pressed={keepRecent}
          onClick={() => setKeepRecent((prev) => !prev)}
          title={`保留最近 ${CLEANUP_KEEP_RECENT} 条会话不参与清理`}
        >
          保留最近 {CLEANUP_KEEP_RECENT} 条
        </button>
        <DarkroomSelect
          className="cleanup-sort"
          value={sortMode}
          options={CLEANUP_SORT_OPTIONS}
          onChange={(value) => setSortMode(value === 'size' ? 'size' : 'recent')}
          ariaLabel="清理列表排序"
        />
      </div>

      <div className="cleanup-toolbar">
        <span className="lbl num">
          {visibleCandidates.length} / {filteredCandidates.length} 项 · 已选{' '}
          {selectedIds.length}
        </span>
        <button
          type="button"
          className="quiet-btn"
          onClick={selectAllVisible}
          disabled={selectableVisible.length === 0 || cleanupBusy}
        >
          全选可清理
        </button>
      </div>

      {cleanupLoading && (
        <div className="lbl" role="status" aria-live="polite">
          正在读取清理候选…
        </div>
      )}
      {cleanupError && (
        <div className="error-banner" role="alert" style={{ marginBottom: 8 }}>
          <span>{cleanupError}</span>
          <button type="button" className="btn-xs" onClick={() => loadCandidates()}>
            重试
          </button>
        </div>
      )}
      {cleanupResult && (
        <div className="cleanup-result" role="status" aria-live="polite">
          已清理 {cleanupResult.deleted} 个会话 · 估算回收{' '}
          <strong>{formatBytes(cleanupResult.bytes)}</strong>
          {cleanupResult.preserved ? ' · 计费账本已保留' : ' · 计费账本随会话删除'}
          {cleanupResult.skipped > 0
            ? ` · ${cleanupResult.skipped} 个进行中会话已跳过`
            : ''}
        </div>
      )}

      <ul className="cleanup-list">
        {!cleanupLoading && filteredCandidates.length === 0 && (
          <li className="dim cleanup-empty">没有符合条件的可清理会话</li>
        )}
        {visibleCandidates.map((candidate) => {
          const bytes = cleanupBytesFor(candidate, cleanupItems ?? []);
          const selected = selectedIds.includes(candidate.thread_id);
          return (
            <li
              className={`cleanup-item ${candidate.is_active ? 'is-active' : ''}`}
              key={candidate.thread_id}
            >
              <button
                type="button"
                className="chk-box"
                role="checkbox"
                aria-checked={selected}
                aria-label={`选择清理 ${candidate.title}`}
                disabled={candidate.is_active || cleanupBusy}
                onClick={() => toggleSelected(candidate.thread_id)}
              >
                <span className="chk-box-ind" aria-hidden="true">
                  {selected ? <CheckIcon size={10} /> : null}
                </span>
              </button>
              <div className="cleanup-main">
                <span className="cleanup-title ellipsis" title={candidate.title}>
                  {candidate.title || '未命名会话'}
                </span>
                <span className="cleanup-meta num">
                  {candidate.is_active ? '进行中 · 受保护' : cleanupStatusLabel(candidate.status)}
                  {' · '}
                  {cleanupUpdatedLabel(candidate.updated_at_ms)}
                  {' · '}
                  {formatCompact(candidate.total_tokens)} tok · ${candidate.cost_usd.toFixed(2)}
                  {' · ≈ '}
                  {formatBytes(bytes)}
                </span>
              </div>
              {candidate.is_active ? (
                <span className="cleanup-badge">进行中</span>
              ) : (
                <button
                  type="button"
                  className="quiet-btn"
                  disabled={cleanupBusy}
                  onClick={() => void runCleanup([candidate.thread_id])}
                >
                  清理
                </button>
              )}
            </li>
          );
        })}
      </ul>

      {remainingCount > 0 && (
        <button
          type="button"
          className="btn-xs cleanup-more"
          onClick={() => setVisibleCount((prev) => prev + CLEANUP_PAGE_STEP)}
        >
          再显示 {Math.min(CLEANUP_PAGE_STEP, remainingCount)} 条
        </button>
      )}

      <div className="cleanup-dock">
        <div className="cleanup-dock-head num">
          <span>批量清理</span>
          <span>
            {selectedIds.length} 项 · ≈ {formatBytes(selectedBytes)}
          </span>
        </div>
        <button
          type="button"
          className="chk-box cleanup-preserve"
          role="checkbox"
          aria-checked={preserveLedger}
          onClick={() => {
            setPreserveLedger((prev) => !prev);
            setConfirming(false);
          }}
        >
          <span className="chk-box-ind" aria-hidden="true">
            {preserveLedger ? <CheckIcon size={10} /> : null}
          </span>
          <span>保留统计账本（推荐）</span>
        </button>
        <div className="cleanup-dock-actions">
          <button
            type="button"
            className="quiet-btn"
            disabled={selectedIds.length === 0 || cleanupBusy}
            onClick={() => {
              setSelectedIds([]);
              setConfirming(false);
            }}
          >
            清空选择
          </button>
          {confirming ? (
            <>
              <button
                type="button"
                className="btn-danger"
                disabled={cleanupBusy}
                onClick={() => void runCleanup(selectedIds)}
              >
                {cleanupBusy
                  ? '清理中…'
                  : `再次确认清理 ${selectedIds.length} 项 · ${
                      preserveLedger ? '保留账本' : '删除账本'
                    }`}
              </button>
              <button
                type="button"
                className="quiet-btn"
                onClick={() => setConfirming(false)}
              >
                取消
              </button>
            </>
          ) : (
            <button
              type="button"
              className="btn-inst"
              disabled={selectedIds.length === 0 || cleanupBusy}
              onClick={() => setConfirming(true)}
            >
              批量清理所选
            </button>
          )}
        </div>
        <div className="cleanup-dock-note">
          进行中的会话会被自动跳过；回收空间按会话记录与快照估算。
        </div>
      </div>
    </section>
  );
}
