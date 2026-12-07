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

export interface PoolEndpointsListProps {
  endpointsByPool: Map<string, PoolEndpoint[]>;
  strategies: Record<string, RoutingStrategy>;
  probeById: Record<string, ProbeState>;
  onChangeStrategy: (poolId: string, strategy: RoutingStrategy) => void;
  onToggleEndpoint: (id: string) => void;
  onEditEndpoint: (ep: PoolEndpoint) => void;
  onProbeEndpoint: (ep: PoolEndpoint) => void;
  onDeleteEndpoint?: (id: string) => Promise<void> | void;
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
  onChangeStrategy,
  onToggleEndpoint,
  onEditEndpoint,
  onProbeEndpoint,
  onDeleteEndpoint,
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
                    <span
                      style={{
                        display: 'inline-flex',
                        alignItems: 'center',
                        gap: 6,
                        fontSize: 12.5,
                        fontWeight: 500,
                      }}
                    >
                      <span
                        className={`sdot ${
                          cooling ? 'is-crit' : ep.enabled ? 'is-ok' : 'is-idle'
                        }`}
                        aria-hidden="true"
                      />
                      {humanizeEndpointName(ep.id)}
                    </span>
                    <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                      {ep.credential_bound !== undefined && (
                        <span
                          className={`status-chip ${ep.credential_bound ? '' : 'is-draft'}`}
                          style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }}
                        >
                          <KeyIcon size={10} />
                          {ep.credential_bound ? '凭据已绑定' : '未绑密钥'}
                        </span>
                      )}
                      <span className="dim num" style={{ fontSize: 11 }}>
                        权重 {ep.weight} · 并发 {ep.active_permits ?? 0}/{ep.max_concurrency}
                      </span>
                    </div>
                  </div>
                  <div className="dim ellipsis" style={{ fontSize: 11.5 }}>
                    {endpointSummary(ep)}
                  </div>
                  <div className="dim num ellipsis" style={{ fontSize: 11 }}>
                    支持模型：{modelsList.join(' · ')} · 延迟 {ep.avg_latency_ms ?? '—'} ms
                  </div>
                  {probe && (
                    <div
                      role="status"
                      className={`dim num ${probe.status === 'error' ? 'is-crit' : ''}`}
                      style={{ fontSize: 11 }}
                    >
                      {probe.message}
                    </div>
                  )}
                  <div className="action-row">
                    <button
                      type="button"
                      className="btn-inst is-compact"
                      onClick={() => onToggleEndpoint(ep.id)}
                    >
                      {ep.enabled ? '停用' : '启用'}
                    </button>
                    {canEdit && (
                      <button
                        type="button"
                        className="btn-ghost is-compact"
                        onClick={() => onEditEndpoint(ep)}
                      >
                        编辑
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn-ghost is-compact"
                      disabled={probe?.status === 'testing'}
                      onClick={() => onProbeEndpoint(ep)}
                    >
                      {probe?.status === 'testing' ? '测速中…' : '测速'}
                    </button>
                    {onDeleteEndpoint && (
                      confirmDeleteId === ep.id ? (
                        <div className="inline-confirm">
                          <button
                            type="button"
                            className="btn-danger is-compact"
                            onClick={() => {
                              setConfirmDeleteId(null);
                              void onDeleteEndpoint(ep.id);
                            }}
                          >
                            确认删除
                          </button>
                          <button
                            type="button"
                            className="btn-ghost is-compact"
                            onClick={() => setConfirmDeleteId(null)}
                          >
                            取消
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          className="btn-danger is-compact"
                          onClick={() => setConfirmDeleteId(ep.id)}
                        >
                          删除
                        </button>
                      )
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      ))}
    </>
  );
}
