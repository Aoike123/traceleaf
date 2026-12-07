/**
 * History telemetry pane: period breakdowns, adaptive activity heatmap,
 * session list, per-model token attribution with output/reasoning separated,
 * and billing-ledger-preserving session cleanup subview.
 */
import { useEffect, useState } from 'react';
import type { CleanupItemViewData } from '../../../contracts/os.ts';
import type { TauriHistoryFixture } from '../../../lib/bridge.ts';
import type {
  HistoryPeriodId,
  HistoryTelemetryModel,
  HistoryViewId,
} from '../../../lib/telemetry-models.ts';
import { HistoryActivitySection } from './HistoryActivitySection.tsx';
import { HistoryCleanupSubview } from './HistoryCleanupSubview.tsx';
import { HistoryStatsSummary } from './HistoryStatsSummary.tsx';

export interface HistoryPaneProps {
  data: HistoryTelemetryModel | TauriHistoryFixture;
  isTauriMode?: boolean;
  cleanupItems?: CleanupItemViewData[];
  cleanedIds?: string[];
  onClean?: (threadIds: string[]) => void;
  onCleanAll?: () => void;
}

type HistorySubview = HistoryViewId | 'cleanup';

const VIEW_STORAGE_KEY = 'meridian:history-view';
const PERIOD_STORAGE_KEY = 'meridian:history-period';

function readStoredView(): HistorySubview {
  try {
    const raw = localStorage.getItem(VIEW_STORAGE_KEY);
    if (raw === 'totals' || raw === 'sessions' || raw === 'list' || raw === 'cleanup') {
      return raw;
    }
  } catch {
    // ignore
  }
  return 'totals';
}

function readStoredPeriod(): HistoryPeriodId {
  try {
    const raw = localStorage.getItem(PERIOD_STORAGE_KEY);
    if (raw === 'today' || raw === '7d' || raw === '30d' || raw === 'all') {
      return raw;
    }
  } catch {
    // ignore
  }
  return '30d';
}

export function HistoryPane({
  data,
  isTauriMode,
  cleanupItems,
  cleanedIds,
  onClean,
  onCleanAll,
}: HistoryPaneProps) {
  const [view, setView] = useState<HistorySubview>(readStoredView);
  const [period, setPeriod] = useState<HistoryPeriodId>(readStoredPeriod);

  useEffect(() => {
    try {
      localStorage.setItem(VIEW_STORAGE_KEY, view);
    } catch {
      // ignore
    }
  }, [view]);

  useEffect(() => {
    try {
      localStorage.setItem(PERIOD_STORAGE_KEY, period);
    } catch {
      // ignore
    }
  }, [period]);

  const stats = data.periods[period];

  return (
    <>
      <section className="lens-sec is-first">
        <div className="seg is-4col history-seg" role="tablist" aria-label="历史视图">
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
              role="tab"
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
        <HistoryCleanupSubview
          cleanupItems={cleanupItems}
          cleanedIds={cleanedIds}
          onClean={onClean}
          onCleanAll={onCleanAll}
        />
      ) : (
        <>
          <HistoryStatsSummary
            period={period}
            onChangePeriod={setPeriod}
            stats={stats}
            isTauriMode={isTauriMode}
          />
          <HistoryActivitySection
            view={view}
            period={period}
            data={data}
            stats={stats}
          />
        </>
      )}
    </>
  );
}
