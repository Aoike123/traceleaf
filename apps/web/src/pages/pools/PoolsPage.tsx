import { Network, Plus, ShieldCheck } from 'lucide-react';
import { useState } from 'react';
import type {
  PoolEndpoint,
  QuotaCycleSnapshot,
  RoleRoute,
  RoutingStrategy,
} from '../../contracts/os.ts';
import { allocateQuotaDots } from '../../lib/telemetry-math.ts';

interface PoolsPageProps {
  endpoints: PoolEndpoint[];
  roleRoutes: RoleRoute[];
  poolStrategies: Record<string, RoutingStrategy>;
  quotaCycles: QuotaCycleSnapshot[];
  autoWakeEnabled: boolean;
  onToggleEndpoint: (id: string) => void;
  onSimulateCooldown: (id: string) => void;
  onChangeStrategy: (poolId: string, strategy: RoutingStrategy) => void;
  onToggleAutoWake: () => void;
  onAddApiEndpoint: (baseUrl: string, model: string) => void;
}

const STRATEGIES: Array<{ id: RoutingStrategy; label: string }> = [
  { id: 'sticky_priority', label: 'StickyPriority（同线程粘性保缓存）' },
  { id: 'most_remaining', label: 'MostRemaining（剩余额度最多）' },
  { id: 'expiring_soon', label: 'ExpiringSoon（临近重置优先）' },
  { id: 'weighted_round_robin', label: 'WeightedRoundRobin（加权轮询）' },
  { id: 'lowest_latency', label: 'LowestLatency（最低延迟）' },
];

function QuotaDots({ remainingFraction }: { remainingFraction: number }) {
  const filled = allocateQuotaDots(remainingFraction, 20);
  return (
    <div style={{ display: 'inline-flex', gap: 2, alignItems: 'center' }}>
      {Array.from({ length: 20 }, (_, i) => (
        <span
          key={i}
          style={{
            width: 5,
            height: 10,
            borderRadius: 1,
            background: i < filled ? 'var(--vw-ok)' : 'var(--vw-hover-2)',
          }}
        />
      ))}
    </div>
  );
}

export function PoolsPage({
  endpoints,
  roleRoutes,
  poolStrategies,
  quotaCycles,
  autoWakeEnabled,
  onToggleEndpoint,
  onSimulateCooldown,
  onChangeStrategy,
  onToggleAutoWake,
  onAddApiEndpoint,
}: PoolsPageProps) {
  const [newBaseUrl, setNewBaseUrl] = useState('https://api.openai.com/v1');
  const [newModel, setNewModel] = useState('gpt-5.4-mini');

  const apiEndpoints = endpoints.filter((e) => e.endpoint_kind.kind === 'llm_api');
  const codexEndpoints = endpoints.filter((e) => e.endpoint_kind.kind === 'cli_oauth');
  const mediaEndpoints = endpoints.filter((e) => e.endpoint_kind.kind === 'media_driver');

  return (
    <div className="stage-scroll">
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 12,
          flexWrap: 'wrap',
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          <Network size={16} strokeWidth={1.6} style={{ color: 'var(--vw-sel-2)' }} />
          <div>
            <div style={{ fontSize: 15, fontWeight: 600 }}>通道与组织中心（os-pool · RoleRoute）</div>
            <div style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
              分端点 Semaphore 并发放大 · 429 冷却状态机 · 多账号隔离 HOME
            </div>
          </div>
        </div>

        <span className="chip chip-ok">
          <ShieldCheck size={12} />
          <span>100% 官方直连 · 零本地反代</span>
        </span>
      </div>

      {/* Track A Sticky API Pool */}
      <div className="card-specimen">
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 10,
            marginBottom: 10,
            flexWrap: 'wrap',
          }}
        >
          <span className="panel-title">API 粘性池（Track A · pool_api_sticky）</span>
          <select
            className="select-field"
            value={poolStrategies.pool_api_sticky ?? 'sticky_priority'}
            onChange={(e) =>
              onChangeStrategy('pool_api_sticky', e.target.value as RoutingStrategy)
            }
          >
            {STRATEGIES.map((s) => (
              <option key={s.id} value={s.id}>
                {s.label}
              </option>
            ))}
          </select>
        </div>

        <table className="data-table">
          <thead>
            <tr>
              <th>端点</th>
              <th>协议</th>
              <th>模型列表</th>
              <th>并发信号量</th>
              <th>状态</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            {apiEndpoints.map((ep) => {
              const cooling = Boolean(ep.cooldown_until_ms && ep.cooldown_until_ms > Date.now());
              return (
                <tr key={ep.id}>
                  <td>
                    <div className="mono" style={{ fontWeight: 500 }}>
                      {ep.id}
                    </div>
                    <div className="mono" style={{ fontSize: 10, color: 'var(--vw-text-3)' }}>
                      {ep.endpoint_kind.kind === 'llm_api' ? ep.endpoint_kind.base_url : ''}
                    </div>
                  </td>
                  <td className="mono">
                    {ep.endpoint_kind.kind === 'llm_api' ? ep.endpoint_kind.protocol : ''}
                  </td>
                  <td className="mono">{ep.models.join(', ')}</td>
                  <td className="mono">
                    {ep.active_permits ?? 0}/{ep.max_concurrency}
                  </td>
                  <td>
                    {!ep.enabled ? (
                      <span className="chip">已停用</span>
                    ) : cooling ? (
                      <span className="chip chip-err">429 冷却中</span>
                    ) : (
                      <span className="chip chip-ok">健康 · {ep.avg_latency_ms ?? 0}ms</span>
                    )}
                  </td>
                  <td>
                    <div style={{ display: 'flex', gap: 6 }}>
                      <button
                        type="button"
                        className="btn btn-secondary"
                        style={{ height: 24 }}
                        onClick={() => onToggleEndpoint(ep.id)}
                      >
                        {ep.enabled ? '停用' : '启用'}
                      </button>
                      <button
                        type="button"
                        className="btn btn-secondary"
                        style={{ height: 24 }}
                        onClick={() => onSimulateCooldown(ep.id)}
                      >
                        {cooling ? '解除冷却' : '模拟 429'}
                      </button>
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>

        <div style={{ display: 'flex', gap: 8, marginTop: 10, flexWrap: 'wrap' }}>
          <input
            className="input-field mono"
            style={{ flex: 1, minWidth: 220 }}
            value={newBaseUrl}
            onChange={(e) => setNewBaseUrl(e.target.value)}
            placeholder="https://..."
          />
          <input
            className="input-field mono"
            style={{ width: 160 }}
            value={newModel}
            onChange={(e) => setNewModel(e.target.value)}
            placeholder="model id"
          />
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => {
              if (newBaseUrl.trim() && newModel.trim()) {
                onAddApiEndpoint(newBaseUrl.trim(), newModel.trim());
              }
            }}
          >
            <Plus size={12} />
            <span>新增 API 端点</span>
          </button>
        </div>
      </div>

      {/* Track B Codex Multi-Account OAuth Pool */}
      <div className="card-specimen">
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 10,
            marginBottom: 10,
            flexWrap: 'wrap',
          }}
        >
          <span className="panel-title">Codex 多号 OAuth 池（Track B · 隔离 HOME）</span>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <button
              type="button"
              className={`btn ${autoWakeEnabled ? 'btn-danger' : 'btn-secondary'}`}
              style={{ height: 24 }}
              onClick={onToggleAutoWake}
            >
              AutoWake：{autoWakeEnabled ? '已开启（单周期保护）' : '默认严格关闭'}
            </button>
          </div>
        </div>

        <table className="data-table">
          <thead>
            <tr>
              <th>账号端点</th>
              <th>隔离 HOME</th>
              <th>5h 窗口（20 点）</th>
              <th>周窗口（20 点）</th>
              <th>信号量</th>
            </tr>
          </thead>
          <tbody>
            {codexEndpoints.map((ep) => {
              const c5h = quotaCycles.find(
                (q) => q.endpoint_id === ep.id && q.window_kind === 'five_hour',
              );
              const cWk = quotaCycles.find(
                (q) => q.endpoint_id === ep.id && q.window_kind === 'weekly',
              );
              const rem5h = c5h ? Math.max(0, 1 - c5h.peak_used_fraction) : 1;
              const remWk = cWk ? Math.max(0, 1 - cWk.peak_used_fraction) : 1;
              return (
                <tr key={ep.id}>
                  <td className="mono">
                    {ep.id} (
                    {ep.endpoint_kind.kind === 'cli_oauth' ? ep.endpoint_kind.account_id : ''})
                  </td>
                  <td className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                    {ep.endpoint_kind.kind === 'cli_oauth' ? ep.endpoint_kind.isolated_home : ''}
                  </td>
                  <td>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                      <QuotaDots remainingFraction={rem5h} />
                      <span className="mono" style={{ fontSize: 11 }}>
                        {(rem5h * 100).toFixed(0)}%
                      </span>
                    </div>
                  </td>
                  <td>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                      <QuotaDots remainingFraction={remWk} />
                      <span className="mono" style={{ fontSize: 11 }}>
                        {(remWk * 100).toFixed(0)}%
                      </span>
                    </div>
                  </td>
                  <td className="mono">
                    {ep.active_permits ?? 0}/{ep.max_concurrency}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      {/* Media Driver Pool & RoleRoute Matrix */}
      <div className="grid-2">
        <div className="card-specimen">
          <div className="panel-title" style={{ marginBottom: 8 }}>
            媒体渠道池（Ambiguous 绝对 fail-closed）
          </div>
          <table className="data-table">
            <thead>
              <tr>
                <th>驱动</th>
                <th>模型</th>
                <th>状态</th>
              </tr>
            </thead>
            <tbody>
              {mediaEndpoints.map((ep) => (
                <tr key={ep.id}>
                  <td className="mono">
                    {ep.endpoint_kind.kind === 'media_driver' ? ep.endpoint_kind.driver_id : ep.id}
                  </td>
                  <td className="mono">{ep.models.join(', ')}</td>
                  <td>
                    <span className="chip chip-amber">防重扣费保护</span>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>

        <div className="card-specimen">
          <div className="panel-title" style={{ marginBottom: 8 }}>
            岗位路由与降级链（RoleRoute）
          </div>
          <table className="data-table">
            <thead>
              <tr>
                <th>部门</th>
                <th>岗位</th>
                <th>主池 → 降级链</th>
              </tr>
            </thead>
            <tbody>
              {roleRoutes.map((rr) => (
                <tr key={`${rr.studio_id}:${rr.role_id}`}>
                  <td>{rr.studio_id === 'video' ? '视频部' : '代码部'}</td>
                  <td className="mono">{rr.role_id}</td>
                  <td className="mono">
                    {rr.primary_pool_id}
                    {rr.fallback_pool_ids.length > 0
                      ? ` -> ${rr.fallback_pool_ids.join(' -> ')}`
                      : ' (无降级)'}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
