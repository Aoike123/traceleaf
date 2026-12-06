import { useMemo, useState } from 'react';
import type { McnAccount, PoolEndpoint, RoleProfile, RoleRoute, RoutingStrategy, UnifiedMethod } from '../contracts/os.ts';
import type { CleanupItemFixture, RoleFixture } from '../lib/workspace-fixtures.ts';
import { LegacyAssetsPanel, MethodLibrary, RoleProfilesPanel } from './PlaybookPanels.tsx';

const STRATEGY_LABEL: Record<RoutingStrategy, string> = {
  sticky_priority: '粘性优先',
  most_remaining: '剩余最多',
  expiring_soon: '即将重置',
  weighted_round_robin: '加权轮询',
  lowest_latency: '最低延迟',
};

export interface RolesStageProps {
  methods: UnifiedMethod[];
  profiles: RoleProfile[];
  accounts: McnAccount[];
  error?: string;
  onChange: () => void;
  roles: RoleFixture[];
  routes: RoleRoute[];
  onChangeRoute: (roleId: string, poolId: string) => void;
  poolOptions: string[];
}

export function RolesStage({ roles, routes, onChangeRoute, poolOptions, profiles, accounts, methods, error, onChange }: RolesStageProps) {
  const [selected, setSelected] = useState<string | null>(null);
  const [tab, setTab] = useState('职责与档位');
  const routeByRoleId = useMemo(
    () => new Map(routes.map((r) => [r.role_id, r])),
    [routes],
  );

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <span className="detail-bar-title">组织与做法</span>
          <span className="detail-bar-status num">{profiles.length} 套方案 · {methods.length} 项做法</span>
        </div>
      </div>
      <div className="stage-tabs" role="tablist" aria-label="组织与做法">
        {['职责与档位', '做法库与版本', '旧资产导入'].map((t) => <button key={t} role="tab" className="tab"
          aria-selected={t === tab} onClick={() => setTab(t)}>{t}</button>)}
      </div>
      <div className="detail-scroll">
        <div className="detail-stream-col" role="tabpanel" aria-label={tab}>
          {tab !== '旧资产导入' && error && <p role="alert">{error}</p>}
          {tab === '做法库与版本' && <MethodLibrary methods={methods} onChange={onChange} />}
          {tab === '旧资产导入' && <LegacyAssetsPanel />}
          {tab === '职责与档位' && <>
          <RoleProfilesPanel methods={methods} profiles={profiles} accounts={accounts} />
          <details><summary className="section-title">常驻角色路由 · {roles.length}</summary>
          <ul className="session-list">
            {roles.map((role) => {
              const route = routeByRoleId.get(role.roleId);
              const open = selected === role.id;
              return (
                <li className="session-item" key={role.id}>
                  <button
                    type="button"
                    className="session-row"
                    aria-expanded={open}
                    onClick={() => setSelected(open ? null : role.id)}
                  >
                    <div className="session-content">
                      <div className="session-main">
                        <span className={`sdot is-${role.dot}`} aria-hidden="true" />
                        <span className="row-title ellipsis">{role.title}</span>
                      </div>
                      <div className="session-sub ellipsis">{role.subtitle}</div>
                    </div>
                    <div className="session-actions num">
                      <span>{route ? route.primary_pool_id : '未绑定'}</span>
                    </div>
                  </button>
                  {open && (
                    <div style={{ padding: '2px 6px 10px 22px' }}>
                      {route ? (
                        <div className="inline-form">
                          <span className="lbl">主池</span>
                          <select
                            value={route.primary_pool_id}
                            onChange={(e) => onChangeRoute(role.roleId, e.target.value)}
                          >
                            {poolOptions.map((p) => (
                              <option key={p} value={p}>
                                {p}
                              </option>
                            ))}
                          </select>
                          <span className="lbl">回退</span>
                          <span className="dim num" style={{ fontSize: 11.5 }}>
                            {route.fallback_pool_ids.length > 0
                              ? route.fallback_pool_ids.join(' → ')
                              : '无'}
                          </span>
                        </div>
                      ) : (
                        <div className="inline-form">
                          <span className="lbl">主池</span>
                          <select
                            value=""
                            onChange={(e) => onChangeRoute(role.roleId, e.target.value)}
                          >
                            <option value="">选择算力池…</option>
                            {poolOptions.map((p) => (
                              <option key={p} value={p}>
                                {p}
                              </option>
                            ))}
                          </select>
                          <span className="dim" style={{ fontSize: 11.5 }}>
                            该角色尚未绑定路由契约
                          </span>
                        </div>
                      )}
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
          </details></>}
        </div>
      </div>
    </section>
  );
}

export interface EnginesStageProps {
  endpoints: PoolEndpoint[];
  strategies: Record<string, RoutingStrategy>;
  onToggleEndpoint: (id: string) => void;
  onSimulateCooldown: (id: string) => void;
  onChangeStrategy: (poolId: string, strategy: RoutingStrategy) => void;
  onAddEndpoint: (baseUrl: string, model: string) => void;
}

function endpointSummary(ep: PoolEndpoint): string {
  const kind = ep.endpoint_kind;
  if (kind.kind === 'llm_api') return `${kind.protocol} · ${kind.base_url}`;
  if (kind.kind === 'cli_oauth') return `${kind.backend} · ${kind.account_id}`;
  return `${kind.driver_id} · ${kind.base_url ?? '本地'}`;
}

export function EnginesStage({
  endpoints,
  strategies,
  onToggleEndpoint,
  onSimulateCooldown,
  onChangeStrategy,
  onAddEndpoint,
}: EnginesStageProps) {
  const [baseUrl, setBaseUrl] = useState('');
  const [model, setModel] = useState('');

  // Single-pass pool grouping & enabled count to avoid O(pools * endpoints) scans.
  const { endpointsByPool, enabledCount } = useMemo(() => {
    const grouped = new Map<string, PoolEndpoint[]>();
    let enabled = 0;
    for (const ep of endpoints) {
      if (ep.enabled) enabled += 1;
      const list = grouped.get(ep.pool_id);
      if (list) list.push(ep);
      else grouped.set(ep.pool_id, [ep]);
    }
    return { endpointsByPool: grouped, enabledCount: enabled };
  }, [endpoints]);

  const submit = () => {
    if (!baseUrl.trim() || !model.trim()) return;
    onAddEndpoint(baseUrl.trim(), model.trim());
    setBaseUrl('');
    setModel('');
  };

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <span className="detail-bar-title">模型池</span>
          <span className="detail-bar-status num">
            {enabledCount}/{endpoints.length} 端点启用
          </span>
        </div>
      </div>
      <div className="detail-scroll">
        <div className="detail-stream-col">
          <div className="inline-form" style={{ marginBottom: 4 }}>
            <input
              placeholder="base_url，例如 https://api.example.com/v1"
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
              style={{ flex: '1 1 220px' }}
            />
            <input
              placeholder="模型名"
              value={model}
              onChange={(e) => setModel(e.target.value)}
              style={{ flex: '0 1 140px' }}
            />
            <button type="button" className="btn-xs" onClick={submit}>
              新增端点
            </button>
          </div>

          {Array.from(endpointsByPool.entries()).map(([poolId, poolEndpoints]) => (
            <div key={poolId}>
              <div className="sec-row-head" style={{ marginBottom: 6 }}>
                <span>{poolId}</span>
                <span className="inline-form">
                  <span className="lbl">选路</span>
                  <select
                    value={strategies[poolId] ?? 'sticky_priority'}
                    onChange={(e) => onChangeStrategy(poolId, e.target.value as RoutingStrategy)}
                  >
                    {(Object.keys(STRATEGY_LABEL) as RoutingStrategy[]).map((s) => (
                      <option key={s} value={s}>
                        {STRATEGY_LABEL[s]}
                      </option>
                    ))}
                  </select>
                </span>
              </div>
              <div className="matrix-grid">
                {poolEndpoints.map((ep) => {
                    const cooling = !!ep.cooldown_until_ms && ep.cooldown_until_ms > Date.now();
                    return (
                      <div className="endpoint-card" key={ep.id}>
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
                            {ep.id}
                          </span>
                          <span className="dim num" style={{ fontSize: 11 }}>
                            权重 {ep.weight} · 并发 {ep.active_permits ?? 0}/{ep.max_concurrency}
                          </span>
                        </div>
                        <div className="dim ellipsis" style={{ fontSize: 11.5 }}>
                          {endpointSummary(ep)}
                        </div>
                        <div className="dim num ellipsis" style={{ fontSize: 11 }}>
                          {ep.models.join(' · ')} · {ep.avg_latency_ms ?? '—'} ms
                        </div>
                        <div style={{ display: 'flex', gap: 6 }}>
                          <button
                            type="button"
                            className="btn-xs"
                            style={{ height: 22 }}
                            onClick={() => onToggleEndpoint(ep.id)}
                          >
                            {ep.enabled ? '停用' : '启用'}
                          </button>
                          <button
                            type="button"
                            className="quiet-btn"
                            onClick={() => onSimulateCooldown(ep.id)}
                          >
                            {cooling ? '解除冷却' : '模拟 429 冷却'}
                          </button>
                        </div>
                      </div>
                    );
                  })}
              </div>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}

export interface CleanupStageProps {
  items: CleanupItemFixture[];
  cleanedIds: string[];
  onClean: (id: string) => void;
}

export function CleanupStage({ items, cleanedIds, onClean }: CleanupStageProps) {
  const cleanedSet = useMemo(() => new Set(cleanedIds), [cleanedIds]);
  const { remainingMb, freedMb } = useMemo(() => {
    let remaining = 0;
    let freed = 0;
    for (const item of items) {
      if (cleanedSet.has(item.id)) freed += item.bytesMb;
      else remaining += item.bytesMb;
    }
    return { remainingMb: remaining, freedMb: freed };
  }, [items, cleanedSet]);

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <span className="detail-bar-title">清理与缓存</span>
          <span className="detail-bar-status num">
            可释放 {remainingMb} MB
            {freedMb > 0 ? ` · 已释放 ${freedMb} MB` : ''}
          </span>
        </div>
      </div>
      <div className="detail-scroll">
        <div className="detail-stream-col">
          <ul className="session-list">
            {items.map((item) => {
              const done = cleanedSet.has(item.id);
              return (
                <li className="session-item" key={item.id}>
                  <div className="session-row" style={{ cursor: 'default' }}>
                    <div className="session-content">
                      <div className="session-main">
                        <span className={`sdot ${done ? 'is-ok' : 'is-idle'}`} aria-hidden="true" />
                        <span
                          className="row-title ellipsis"
                          style={done ? { color: 'var(--dim)' } : undefined}
                        >
                          {item.title}
                        </span>
                      </div>
                      <div className="session-sub ellipsis num">
                        {done ? '已清理' : item.detail}
                      </div>
                    </div>
                    <button
                      type="button"
                      className="btn-xs"
                      disabled={done}
                      onClick={() => onClean(item.id)}
                    >
                      {done ? '已清理' : '清理'}
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        </div>
      </div>
    </section>
  );
}
