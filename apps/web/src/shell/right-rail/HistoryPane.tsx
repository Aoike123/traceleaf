/**
 * History telemetry pane: period breakdowns, 30-day activity heatmap,
 * session list, per-model token attribution with output/reasoning separated,
 * and the 4th cleanup subview (billing-ledger-preserving session cleanup).
 * Owns its local view/period/priceSynced/cleanup UI state.
 */
import { useEffect, useMemo, useState } from 'react';
import type { CleanupItemViewData } from '../../contracts/os.ts';
import {
  executeSessionCleanup,
  listCleanupCandidates,
  type CleanupCandidateView,
  type TauriHistoryFixture,
} from '../../lib/bridge.ts';
import { humanizeThreadStatus } from '../../lib/humanize.ts';
import type {
  HistoryPeriodId,
  HistoryTelemetryModel,
  HistoryViewId,
} from '../../lib/telemetry-models.ts';
import { DarkroomSelect } from '../DarkroomSelect.tsx';
import { CheckIcon } from '../Icons.tsx';
import { formatBytes, formatCompact } from './formatters.ts';

export interface HistoryPaneProps {
  data: HistoryTelemetryModel | TauriHistoryFixture;
  isTauriMode?: boolean;
  cleanupItems?: CleanupItemViewData[];
  cleanedIds?: string[];
  onClean?: (threadIds: string[]) => void;
  onCleanAll?: () => void;
}

type HistorySubview = HistoryViewId | 'cleanup';
type CleanupAgeFilter = 'all' | '7d' | '30d';
type CleanupSortId = 'recent' | 'size';

const HEAT_SWATCH_COLORS = [
  'var(--cell-empty)',
  'color-mix(in srgb, var(--accent) 32%, transparent)',
  'color-mix(in srgb, var(--accent) 55%, transparent)',
  'color-mix(in srgb, var(--accent) 78%, transparent)',
  'var(--accent)',
] as const;

const CLEANUP_PAGE_SIZE = 16;
const CLEANUP_PAGE_STEP = 32;
const CLEANUP_KEEP_RECENT = 10;
/** Transcript bytes per billed token, used only when no physical size is supplied. */
const BYTES_PER_TOKEN_ESTIMATE = 4;

const CLEANUP_AGE_FILTERS: ReadonlyArray<{ id: CleanupAgeFilter; label: string }> = [
  { id: 'all', label: '全部' },
  { id: '7d', label: '>7 天' },
  { id: '30d', label: '>30 天' },
];

const CLEANUP_SORT_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: 'recent', label: '最近更新' },
  { value: 'size', label: '占用最大' },
];

function toCleanupCandidate(item: CleanupItemViewData): CleanupCandidateView {
  return {
    thread_id: item.id,
    workspace_id: '',
    studio_id: '',
    title: item.title,
    status: 'idle',
    updated_at_ms: 0,
    total_tokens: 0,
    cost_usd: 0,
    is_active: false,
  };
}

function mergeCleanupCandidates(
  fetched: CleanupCandidateView[],
  extras: CleanupItemViewData[],
): CleanupCandidateView[] {
  const byId = new Map<string, CleanupCandidateView>();
  for (const candidate of fetched) byId.set(candidate.thread_id, candidate);
  for (const item of extras) {
    if (byId.has(item.id)) continue;
    byId.set(item.id, toCleanupCandidate(item));
  }
  return Array.from(byId.values()).sort((a, b) => b.updated_at_ms - a.updated_at_ms);
}

function cleanupBytesFor(
  candidate: CleanupCandidateView,
  items: CleanupItemViewData[],
): number {
  const physical = items.find((item) => item.id === candidate.thread_id);
  if (physical) return Math.max(0, physical.bytesMb) * 1024 * 1024;
  return Math.max(0, candidate.total_tokens) * BYTES_PER_TOKEN_ESTIMATE;
}

function cleanupAgeCutoff(age: CleanupAgeFilter): number {
  if (age === 'all') return 0;
  const days = age === '7d' ? 7 : 30;
  return Date.now() - days * 24 * 60 * 60 * 1000;
}

function cleanupStatusLabel(status: string): string {
  const label = humanizeThreadStatus(status);
  return label || '待清理';
}

function cleanupUpdatedLabel(updatedAtMs: number): string {
  if (!Number.isFinite(updatedAtMs) || updatedAtMs <= 0) return '更新时间未记录';
  return new Date(updatedAtMs).toLocaleDateString('zh-CN', {
    month: 'numeric',
    day: 'numeric',
  });
}

export function HistoryPane({
  data,
  isTauriMode,
  cleanupItems,
  cleanedIds,
  onClean,
  onCleanAll,
}: HistoryPaneProps) {
  const [view, setView] = useState<HistorySubview>('totals');
  const [period, setPeriod] = useState<HistoryPeriodId>('30d');
  const [priceSynced, setPriceSynced] = useState(false);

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

  const stats = data.periods[period];

  const cleanupItemsKey = useMemo(
    () => (cleanupItems ?? []).map((item) => `${item.id}:${item.bytesMb}`).join('|'),
    [cleanupItems],
  );

  useEffect(() => {
    if (view !== 'cleanup') return;
    let cancelled = false;
    setCleanupLoading(true);
    setCleanupError(null);
    listCleanupCandidates(() => (cleanupItems ?? []).map(toCleanupCandidate))
      .then((fetched) => {
        if (cancelled) return;
        setCleanupCandidates(mergeCleanupCandidates(fetched, cleanupItems ?? []));
      })
      .catch(() => {
        if (cancelled) return;
        setCleanupError('清理候选读取失败，请稍后重试');
      })
      .finally(() => {
        if (!cancelled) setCleanupLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [view, cleanupItemsKey]);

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
    <>
      <section className="lens-sec is-first">
        <div className="seg is-4col history-seg">
          {(
            [
              ['totals', '按总量'],
              ['sessions', '按会话'],
              ['list', '会话列表'],
              ['cleanup', '清理'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              className="seg-btn"
              aria-selected={view === id}
              onClick={() => setView(id)}
            >
              {label}
            </button>
          ))}
        </div>
      </section>

      {view === 'cleanup' ? (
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
            <div className="period-bar">
              {CLEANUP_AGE_FILTERS.map((filter) => (
                <button
                  key={filter.id}
                  type="button"
                  className="pill"
                  aria-selected={ageFilter === filter.id}
                  onClick={() => setAgeFilter(filter.id)}
                >
                  {filter.label}
                </button>
              ))}
            </div>
            <button
              type="button"
              className="pill"
              aria-selected={keepRecent}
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
            <div className="lbl" role="alert" style={{ color: 'var(--crit)' }}>
              {cleanupError}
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
      ) : (
        <>
          <section className="lens-sec history-body">
            <div
              style={{
                display: 'flex',
                justifyContent: 'space-between',
                alignItems: 'center',
              }}
            >
              <div className="period-bar">
                {(
                  [
                    ['today', '今天'],
                    ['7d', '7 天'],
                    ['30d', '30 天'],
                    ['all', '全部'],
                  ] as const
                ).map(([id, label]) => (
                  <button
                    key={id}
                    type="button"
                    className="pill"
                    aria-selected={period === id}
                    onClick={() => setPeriod(id)}
                  >
                    {label}
                  </button>
                ))}
              </div>
              <button
                type="button"
                className="quiet-btn"
                style={{ fontSize: 11 }}
                onClick={() => setPriceSynced(true)}
              >
                {priceSynced ? '官网价已同步' : '同步官网价'}
              </button>
            </div>

            <div style={{ marginTop: 12 }}>
              <div className="fig num" style={{ fontSize: 30, lineHeight: '34px' }}>
                {formatCompact(stats.tokens)}
                <span className="unit">tokens</span>
              </div>
              <div className="lbl" style={{ marginTop: 3 }}>
                不含缓存读取 · {stats.conversations} 个对话
              </div>
            </div>
            <div className="stats-3" style={{ marginTop: 12 }}>
              <div>
                <div className="lbl">输入</div>
                <div className="v num">{formatCompact(stats.inputTokens)}</div>
              </div>
              <div>
                <div className="lbl">输出正文</div>
                <div className="v num">{formatCompact(stats.outputTokens)}</div>
              </div>
              <div>
                <div className="lbl">思考</div>
                <div className="v num">{formatCompact(stats.reasoningTokens)}</div>
              </div>
              <div>
                <div className="lbl">缓存读取</div>
                <div className="v num">{formatCompact(stats.cacheReadTokens)}</div>
              </div>
              <div>
                <div className="lbl">调用</div>
                <div className="v num">{stats.calls.toLocaleString()}</div>
              </div>
              <div>
                <div className="lbl">{isTauriMode ? '累计费用' : '估算费用'}</div>
                <div className="v num">${stats.costUsd.toFixed(2)}</div>
              </div>
            </div>
            <div
              className="num"
              style={{
                marginTop: 10,
                paddingTop: 8,
                borderTop: '1px solid var(--line)',
                display: 'flex',
                justifyContent: 'space-between',
                fontSize: 11.5,
                color: 'var(--dim)',
              }}
            >
              <span>各池周额度</span>
              <span>
                {stats.poolQuota.length === 0 ? (
                  <span>暂无周期数据</span>
                ) : (
                  stats.poolQuota.map((p, i) => (
                    <span key={p.label}>
                      {i > 0 && ' · '}
                      <strong style={{ color: 'var(--fg)' }}>
                        {p.label} ≈ {p.pct}%
                      </strong>
                    </span>
                  ))
                )}
              </span>
            </div>
          </section>

          {view === 'list' ? (
            <section className="lens-sec">
              <div className="lens-h2">
                <span>会话列表</span>
                <span className="num">{data.sessionList.length} 项</span>
              </div>
              <ul className="session-list">
                {data.sessionList.length === 0 && (
                  <li className="session-item">
                    <div className="session-row" style={{ cursor: 'default' }}>
                      <span className="dim">暂无会话记录</span>
                    </div>
                  </li>
                )}
                {data.sessionList.map((s) => (
                  <li className="session-item" key={s.id}>
                    <div className="session-row" style={{ cursor: 'default' }}>
                      <div className="session-content">
                        <div className="session-main">
                          <span className="row-title ellipsis">{s.title}</span>
                        </div>
                        <div className="session-sub ellipsis">{s.meta}</div>
                      </div>
                      <div className="session-actions num">
                        <span>{formatCompact(s.tokens)}</span>
                        <span>${s.costUsd.toFixed(2)}</span>
                      </div>
                    </div>
                  </li>
                ))}
              </ul>
            </section>
          ) : (
            <>
              <section className="lens-sec">
                <div className="lens-h2">
                  <span>活跃度</span>
                </div>
                <div className="heat-d30" role="img" aria-label="近 30 天活跃度热力图">
                  <span />
                  {data.heat.weekdays.map((w) => (
                    <span className="ax" key={w}>
                      {w}
                    </span>
                  ))}
                  {data.heat.weeks.map((wk, wi) => (
                    <span key={wk} style={{ display: 'contents' }}>
                      <span className="ax">{wk}</span>
                      {(data.heat.levels[wi] ?? []).map((lv, di) => (
                        <span
                          key={`${wk}-${di}`}
                          className={`cell ${lv < 0 ? 'is-void' : `l${lv}`}`}
                        />
                      ))}
                    </span>
                  ))}
                </div>
                <div
                  style={{
                    display: 'flex',
                    justifyContent: 'space-between',
                    alignItems: 'center',
                    marginTop: 8,
                    fontSize: 11,
                    color: 'var(--dim)',
                  }}
                >
                  <span>
                    近 30 天活跃 {stats.activeDays} 天
                    {view === 'sessions' ? ' · 按会话归并' : ''}
                  </span>
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: 3 }}>
                    少
                    {HEAT_SWATCH_COLORS.map((bg) => (
                      <i
                        key={bg}
                        style={{
                          width: 9,
                          height: 9,
                          borderRadius: 2,
                          background: bg,
                          display: 'inline-block',
                        }}
                      />
                    ))}
                    多
                  </span>
                </div>
              </section>

              <section className="lens-sec">
                <div className="lens-h2">
                  <span>按模型</span>
                  <span>Tokens · 周额度</span>
                </div>
                <div className="legend-row">
                  <span>
                    <i
                      className="legend-swatch"
                      style={{ background: 'color-mix(in srgb, var(--t-system) 70%, transparent)' }}
                    />
                    输入
                  </span>
                  <span>
                    <i
                      className="legend-swatch"
                      style={{ background: 'color-mix(in srgb, var(--t-system) 28%, transparent)' }}
                    />
                    缓存读取
                  </span>
                  <span style={{ color: 'var(--accent)' }}>
                    <i className="legend-swatch" style={{ background: 'var(--t-tool)' }} />
                    输出正文
                  </span>
                  <span>
                    <i className="legend-swatch" style={{ background: 'var(--t-custom)' }} />
                    思考
                  </span>
                </div>
                {data.models.length === 0 && (
                  <div className="dim" style={{ fontSize: 11.5, padding: '6px 0' }}>
                    暂无模型用量记录
                  </div>
                )}
                {data.models.map((m) => (
                  <div className="model-row" key={m.id}>
                    <div className="model-row-head">
                      <span>{m.model}</span>
                      <span className="num">{formatCompact(m.tokens)}</span>
                    </div>
                    <div className="model-row-sub num">
                      <span>≈ 周额度 {m.weeklyQuotaPct}%</span>
                      <span>${m.costUsd.toFixed(2)}</span>
                    </div>
                    <div
                      className="hbar"
                      role="img"
                      aria-label={`输入 ${m.inputPct.toFixed(1)}%，缓存 ${m.cachePct.toFixed(1)}%，输出正文 ${m.outputPct.toFixed(1)}%，思考 ${m.reasoningPct.toFixed(1)}%`}
                    >
                      <span
                        style={{
                          width: `${m.inputPct}%`,
                          background: 'color-mix(in srgb, var(--t-system) 70%, transparent)',
                        }}
                      />
                      <span
                        style={{
                          width: `${m.cachePct}%`,
                          background: 'color-mix(in srgb, var(--t-system) 28%, transparent)',
                        }}
                      />
                      <span style={{ width: `${m.outputPct}%`, background: 'var(--t-tool)' }} />
                      <span
                        style={{ width: `${m.reasoningPct}%`, background: 'var(--t-custom)' }}
                      />
                    </div>
                  </div>
                ))}
              </section>
            </>
          )}
        </>
      )}
    </>
  );
}
