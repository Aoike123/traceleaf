import { useState, type MouseEvent } from 'react';
import type { PoolEndpoint, RoutingStrategy } from '../../contracts/os.ts';
import { humanizeEndpointName, humanizePoolId } from '../../lib/humanize.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { KeyIcon } from '../../shell/Icons.tsx';
import { AUTH_MODE_LABEL, PROTOCOL_LABEL, STRATEGY_LABEL } from './cliPresets.ts';

export interface ProbeState {
  status: 'testing' | 'ok' | 'info' | 'error';
  message: string;
}

export interface RowActionState {
  pending: 'toggle' | 'delete' | null;
  error?: string;
  failedAction?: 'toggle' | 'delete';
}

export interface PoolEndpointsListProps {
  endpointsByPool: Map<string, PoolEndpoint[]>;
  strategies: Record<string, RoutingStrategy>;
  probeById: Record<string, ProbeState>;
  rowActionById?: Record<string, RowActionState>;
  onChangeStrategy: (poolId: string, strategy: RoutingStrategy) => void;
  onToggleEndpoint: (id: string) => void;
  onEditEndpoint: (ep: PoolEndpoint) => void;
  onProbeEndpoint: (ep: PoolEndpoint) => void;
  onDeleteEndpoint?: (id: string) => Promise<void> | void;
  onDismissRowError?: (id: string) => void;
  onContextMenuEndpoint: (ep: PoolEndpoint, event: MouseEvent<HTMLDivElement>) => void;
  onResetFilters: () => void;
}

function endpointSummary(ep: PoolEndpoint): string {
  const kind = ep.endpoint_kind;
  if (kind.kind === 'llm_api') return `接口直连 · ${kind.base_url}`;
  if (kind.kind === 'cli_oauth') return `官方账号登录 · ${kind.account_id}`;
  if (kind.kind === 'cli_driver') {
    const cmd = [kind.command, ...kind.args].filter(Boolean).join(' ');
    return `${PROTOCOL_LABEL[kind.protocol] ?? kind.protocol} · ${cmd} · ${AUTH_MODE_LABEL[kind.auth_mode] ?? kind.auth_mode}`;
  }
  return `媒体引擎 · ${kind.base_url ?? '本地服务'}`;
}

export function PoolEndpointsList({
  endpointsByPool,
  strategies,
  probeById,
  rowActionById = {},
  onChangeStrategy,
  onToggleEndpoint,
  onEditEndpoint,
  onProbeEndpoint,
  onDeleteEndpoint,
  onDismissRowError,
  onContextMenuEndpoint,
  onResetFilters,
}: PoolEndpointsListProps) {
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  if (endpointsByPool.size === 0) {
    return (
      <div className="all-clear-line">
        <span>当前筛选条件下暂无匹配的 AI 服务</span>
        <button type="button" className="btn-ghost is-compact" onClick={onResetFilters}>
          查看全部
        </button>
      </div>
    );
  }

  return (
    <>
      {Array.from(endpointsByPool.entries()).map(([poolId, poolEndpoints]) => (
        <div key={poolId}>
          <div className="sec-row-head" style={{ marginBottom: 6 }}>
            <span>{humanizePoolId(poolId)}</span>
            <span className="inline-form">
              <span className="lbl">分配方式</span>
              <DarkroomSelect
                ariaLabel={`${humanizePoolId(poolId)}分配方式`}
                value={strategies[poolId] ?? 'sticky_priority'}
                options={Object.entries(STRATEGY_LABEL).map(([value, label]) => ({ value, label }))}
                onChange={(value) => onChangeStrategy(poolId, value as RoutingStrategy)}
              />
            </span>
          </div>
          <div className="matrix-grid">
            {poolEndpoints.map((ep) => {
              const cooling = !!ep.cooldown_until_ms && ep.cooldown_until_ms > Date.now();
              const probe = probeById[ep.id];
              const rowAction = rowActionById[ep.id];
              const rowBusy = Boolean(rowAction?.pending);
              const canEdit =
                ep.endpoint_kind.kind === 'llm_api' || ep.endpoint_kind.kind === 'cli_driver';
              const modelsList =
                ep.supported_models && ep.supported_models.length > 0
                  ? ep.supported_models
                  : ep.models;
              return (
                <div
                  className="endpoint-card"
                  key={ep.id}
                  onContextMenu={(event) => onContextMenuEndpoint(ep, event)}
                >
                  <div className="endpoint-head">
                    <span className="endpoint-head-title">
                      <span
                        className={`sdot ${
                          cooling ? 'is-crit' : ep.enabled ? 'is-ok' : 'is-idle'
                        }`}
                        aria-hidden="true"
                      />
                      {humanizeEndpointName(ep.id)}
                    </span>
                    <div className="endpoint-head-meta">
                      {ep.credential_bound !== undefined && (
                        <span
                          className={`status-chip ${ep.credential_bound ? '' : 'is-draft'}`}
                        >
                          <KeyIcon size={10} />
                          {ep.credential_bound ? '凭据已绑定' : '未绑密钥'}
                        </span>
                      )}
                      <span className="endpoint-meta-line num">
                        权重 {ep.weight} · 并发 {ep.active_permits ?? 0}/{ep.max_concurrency}
                      </span>
                    </div>
                  </div>
                  <div className="endpoint-subline ellipsis">
                    {endpointSummary(ep)}
                  </div>
                  <div className="endpoint-meta-line num ellipsis">
                    支持模型：{modelsList.join(' · ')} · 延迟{' '}
                    <span style={{ display: 'inline-block', minWidth: '4ch', textAlign: 'right' }}>
                      {ep.avg_latency_ms ?? '—'}
                    </span>{' '}
                    ms
                  </div>
                  <div className="action-row">
                    <button
                      type="button"
                      className="btn-inst is-compact"
                      disabled={rowBusy}
                      onClick={() => onToggleEndpoint(ep.id)}
                    >
                      <span style={{ display: 'inline-grid' }}>
                        <span style={{ gridArea: '1 / 1' }}>
                          {rowAction?.pending === 'toggle'
                            ? '切换中…'
                            : ep.enabled
                              ? '停用'
                              : '启用'}
                        </span>
                        <span aria-hidden="true" style={{ gridArea: '1 / 1', visibility: 'hidden' }}>
                          切换中…
                        </span>
                      </span>
                    </button>
                    {canEdit && (
                      <button
                        type="button"
                        className="btn-ghost is-compact"
                        disabled={rowBusy}
                        onClick={() => onEditEndpoint(ep)}
                      >
                        编辑
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn-ghost is-compact"
                      disabled={rowBusy || probe?.status === 'testing'}
                      onClick={() => onProbeEndpoint(ep)}
                    >
                      <span style={{ display: 'inline-grid' }}>
                        <span style={{ gridArea: '1 / 1' }}>
                          {probe?.status === 'testing' ? '测速中…' : '测速'}
                        </span>
                        <span aria-hidden="true" style={{ gridArea: '1 / 1', visibility: 'hidden' }}>
                          测速中…
                        </span>
                      </span>
                    </button>
                    {onDeleteEndpoint && (
                      confirmDeleteId === ep.id ? (
                        <div className="inline-confirm">
                          <button
                            type="button"
                            className="btn-danger is-compact"
                            disabled={rowBusy}
                            onClick={() => {
                              setConfirmDeleteId(null);
                              void onDeleteEndpoint(ep.id);
                            }}
                          >
                            {rowAction?.pending === 'delete' ? '删除中…' : '确认删除'}
                          </button>
                          <button
                            type="button"
                            className="btn-ghost is-compact"
                            disabled={rowBusy}
                            onClick={() => setConfirmDeleteId(null)}
                          >
                            取消
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          className="btn-danger is-compact"
                          disabled={rowBusy}
                          onClick={() => setConfirmDeleteId(ep.id)}
                        >
                          删除
                        </button>
                      )
                    )}
                  </div>
                  <div
                    className="endpoint-probe-slot"
                    style={{
                      minHeight: 20,
                      height: 20,
                      display: 'flex',
                      alignItems: 'center',
                      overflow: 'hidden',
                    }}
                  >
                    {probe && (
                      <div
                        role="status"
                        title={probe.message}
                        className={`dim num ellipsis ${probe.status === 'error' ? 'is-crit' : ''}`}
                        style={{ fontSize: 11, width: '100%' }}
                      >
                        {probe.message}
                      </div>
                    )}
                  </div>
                  {rowAction?.error && (
                    <div className="error-banner" role="alert" style={{ marginTop: 6, fontSize: 11.5 }}>
                      <span className="ellipsis">{rowAction.error}</span>
                      <div className="action-row" style={{ flex: 'none' }}>
                        {rowAction.failedAction === 'toggle' && (
                          <button
                            type="button"
                            className="btn-inst is-compact"
                            disabled={rowBusy}
                            onClick={() => onToggleEndpoint(ep.id)}
                          >
                            重试
                          </button>
                        )}
                        {rowAction.failedAction === 'delete' && onDeleteEndpoint && (
                          <button
                            type="button"
                            className="btn-inst is-compact"
                            disabled={rowBusy}
                            onClick={() => void onDeleteEndpoint(ep.id)}
                          >
                            重试删除
                          </button>
                        )}
                        {onDismissRowError && (
                          <button
                            type="button"
                            className="btn-ghost is-compact"
                            onClick={() => onDismissRowError(ep.id)}
                          >
                            忽略
                          </button>
                        )}
                      </div>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      ))}
    </>
  );
}
