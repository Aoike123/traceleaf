import { useMemo, useState } from 'react';
import type {
  CliAuthMode,
  CliDriverPreset,
  CliProtocol,
  McnAccount,
  PoolEndpoint,
  RoleProfile,
  RoleRoute,
  RoutingStrategy,
  UnifiedMethod,
} from '../contracts/os.ts';
import type { UpsertPoolEndpointRequest } from '../lib/bridge.ts';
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

const CLI_PROTOCOL_OPTIONS: readonly CliProtocol[] = [
  'acp',
  'codex_app_server',
  'dsh_headless_json',
  'dsh_rpc',
];

const CLI_AUTH_MODE_OPTIONS: readonly CliAuthMode[] = [
  'isolated_home',
  'api_key_isolated',
  'host_auth',
];

const CLI_PILL_SPECS: readonly {
  id: string;
  label: string;
  defaults: {
    pool_id: string;
    driver_id: string;
    protocol: CliProtocol;
    command: string;
    args: string[];
    auth_mode: CliAuthMode;
  };
}[] = [
  {
    id: 'agy',
    label: 'Antigravity (agy)',
    defaults: {
      pool_id: 'pool_cli_agy',
      driver_id: 'agy',
      protocol: 'acp',
      command: 'agy',
      args: ['acp'],
      auth_mode: 'isolated_home',
    },
  },
  {
    id: 'codex',
    label: 'Codex',
    defaults: {
      pool_id: 'pool_cli_codex',
      driver_id: 'codex',
      protocol: 'codex_app_server',
      command: 'codex',
      args: ['app-server'],
      auth_mode: 'isolated_home',
    },
  },
  {
    id: 'gemini',
    label: 'Gemini',
    defaults: {
      pool_id: 'pool_cli_gemini',
      driver_id: 'gemini',
      protocol: 'acp',
      command: 'gemini',
      args: ['--experimental-acp'],
      auth_mode: 'isolated_home',
    },
  },
  {
    id: 'dsh',
    label: 'DSH',
    defaults: {
      pool_id: 'pool_cli_dsh',
      driver_id: 'dsh',
      protocol: 'dsh_headless_json',
      command: 'dsh',
      args: ['--headless', '--json'],
      auth_mode: 'api_key_isolated',
    },
  },
  {
    id: 'custom_acp',
    label: '自定义 ACP',
    defaults: {
      pool_id: 'pool_cli_custom',
      driver_id: 'custom_acp',
      protocol: 'acp',
      command: '',
      args: [],
      auth_mode: 'host_auth',
    },
  },
];

export interface EnginesStageProps {
  endpoints: PoolEndpoint[];
  strategies: Record<string, RoutingStrategy>;
  cliPresets?: CliDriverPreset[];
  onToggleEndpoint: (id: string) => void;
  onSimulateCooldown: (id: string) => void;
  onChangeStrategy: (poolId: string, strategy: RoutingStrategy) => void;
  onAddEndpoint: (baseUrl: string, model: string) => void;
  onAddCliEndpoint?: (request: UpsertPoolEndpointRequest) => Promise<void> | void;
}

function endpointSummary(ep: PoolEndpoint): string {
  const kind = ep.endpoint_kind;
  if (kind.kind === 'llm_api') return `${kind.protocol} · ${kind.base_url}`;
  if (kind.kind === 'cli_oauth') return `${kind.backend} · ${kind.account_id}`;
  if (kind.kind === 'cli_driver') {
    const cmd = [kind.command, ...kind.args].filter(Boolean).join(' ');
    return `${kind.protocol} · ${cmd} · ${kind.auth_mode}`;
  }
  return `${kind.driver_id} · ${kind.base_url ?? '本地'}`;
}

export function EnginesStage({
  endpoints,
  strategies,
  cliPresets,
  onToggleEndpoint,
  onSimulateCooldown,
  onChangeStrategy,
  onAddEndpoint,
  onAddCliEndpoint,
}: EnginesStageProps) {
  const [addMode, setAddMode] = useState<'api' | 'cli'>('api');
  const [baseUrl, setBaseUrl] = useState('');
  const [model, setModel] = useState('');

  const [selectedPreset, setSelectedPreset] = useState<string>('agy');
  const [cliPoolId, setCliPoolId] = useState('pool_cli_agy');
  const [cliDriverId, setCliDriverId] = useState('agy');
  const [cliCommand, setCliCommand] = useState('agy');
  const [cliArgs, setCliArgs] = useState('acp');
  const [cliProtocol, setCliProtocol] = useState<CliProtocol>('acp');
  const [cliAuthMode, setCliAuthMode] = useState<CliAuthMode>('isolated_home');
  const [cliBaseUrl, setCliBaseUrl] = useState('');
  const [cliApiKeyEnv, setCliApiKeyEnv] = useState('');
  const [cliBusy, setCliBusy] = useState(false);

  const presetById = useMemo(
    () => new Map((cliPresets ?? []).map((p) => [p.driver_id, p])),
    [cliPresets],
  );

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

  const selectPreset = (pillId: string) => {
    const pill = CLI_PILL_SPECS.find((p) => p.id === pillId);
    if (!pill) return;
    const live = presetById.get(pill.id);
    const driver = live?.driver_id ?? pill.defaults.driver_id;
    setSelectedPreset(pill.id);
    setCliPoolId(pill.id === 'custom_acp' ? 'pool_cli_custom' : `pool_cli_${driver}`);
    setCliDriverId(driver);
    setCliCommand(live?.command ?? pill.defaults.command);
    setCliArgs((live?.args ?? pill.defaults.args).join(' '));
    setCliProtocol(live?.protocol ?? pill.defaults.protocol);
    setCliAuthMode(live?.auth_mode ?? pill.defaults.auth_mode);
    setCliBaseUrl(live?.base_url ?? '');
    setCliApiKeyEnv(live?.api_key_env ?? '');
  };

  const submit = () => {
    if (!baseUrl.trim() || !model.trim()) return;
    onAddEndpoint(baseUrl.trim(), model.trim());
    setBaseUrl('');
    setModel('');
  };

  const submitCli = async () => {
    const poolId = cliPoolId.trim();
    const driverId = cliDriverId.trim();
    const command = cliCommand.trim();
    if (!poolId || !driverId || !command || !onAddCliEndpoint || cliBusy) return;
    const args = cliArgs.trim() ? cliArgs.trim().split(/\s+/) : [];
    const baseUrlTrimmed = cliBaseUrl.trim();
    const apiKeyEnvTrimmed = cliApiKeyEnv.trim();
    const livePreset = presetById.get(selectedPreset);
    const request: UpsertPoolEndpointRequest = {
      id: `ep_cli_${driverId}_${Date.now().toString().slice(-4)}`,
      pool_id: poolId,
      endpoint_kind: {
        kind: 'cli_driver',
        driver_id: driverId,
        protocol: cliProtocol,
        command,
        args,
        auth_mode: cliAuthMode,
        ...(cliAuthMode === 'isolated_home' ? { isolated_home: `~/.meridian/homes/${driverId}` } : {}),
        ...(apiKeyEnvTrimmed ? { api_key_env: apiKeyEnvTrimmed } : {}),
        ...(baseUrlTrimmed ? { base_url: baseUrlTrimmed } : {}),
        ...(livePreset?.api_protocol ? { api_protocol: livePreset.api_protocol } : {}),
        ...(livePreset?.extra_env ? { extra_env: livePreset.extra_env } : {}),
        ...(livePreset?.sandbox_args ? { sandbox_args: livePreset.sandbox_args } : {}),
      },
      credential_ref:
        cliAuthMode === 'api_key_isolated' && apiKeyEnvTrimmed
          ? `env:${apiKeyEnvTrimmed}`
          : cliAuthMode === 'isolated_home'
            ? `home:${driverId}`
            : `host:${driverId}`,
      models: [driverId],
      weight: 100,
      max_concurrency: 2,
      enabled: true,
    };
    setCliBusy(true);
    try {
      await onAddCliEndpoint(request);
    } finally {
      setCliBusy(false);
    }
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
            <div
              className="seg"
              role="tablist"
              aria-label="端点类型"
              style={{ gridTemplateColumns: 'repeat(2, minmax(0, 1fr))', flex: 'none' }}
            >
              <button
                type="button"
                role="tab"
                className="seg-btn"
                aria-selected={addMode === 'api'}
                onClick={() => setAddMode('api')}
              >
                API 端点
              </button>
              <button
                type="button"
                role="tab"
                className="seg-btn"
                aria-selected={addMode === 'cli'}
                onClick={() => setAddMode('cli')}
              >
                CLI 驱动
              </button>
            </div>

            {addMode === 'api' ? (
              <>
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
              </>
            ) : (
              <>
                <div
                  className="period-bar"
                  role="tablist"
                  aria-label="CLI 驱动预设"
                  style={{ flex: '1 1 100%', flexWrap: 'wrap' }}
                >
                  {CLI_PILL_SPECS.map((pill) => {
                    const detectedPath = presetById.get(pill.id)?.detected_path;
                    return (
                      <button
                        key={pill.id}
                        type="button"
                        role="tab"
                        className="pill"
                        aria-selected={selectedPreset === pill.id}
                        title={detectedPath ?? pill.label}
                        onClick={() => selectPreset(pill.id)}
                        style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}
                      >
                        <span>{pill.label}</span>
                        {detectedPath && (
                          <>
                            <span className="sdot is-ok" aria-hidden="true" />
                            <span style={{ fontSize: 10, color: 'var(--dim)' }}>已检出</span>
                          </>
                        )}
                      </button>
                    );
                  })}
                </div>
                <input
                  aria-label="pool_id"
                  placeholder="pool_id（如 pool_cli_agy）"
                  value={cliPoolId}
                  onChange={(e) => setCliPoolId(e.target.value)}
                  style={{ flex: '1 1 130px' }}
                />
                <input
                  aria-label="driver_id"
                  placeholder="driver_id（如 agy）"
                  value={cliDriverId}
                  onChange={(e) => setCliDriverId(e.target.value)}
                  style={{ flex: '0 1 100px' }}
                />
                <input
                  aria-label="command"
                  placeholder="command"
                  value={cliCommand}
                  onChange={(e) => setCliCommand(e.target.value)}
                  style={{ flex: '1 1 120px' }}
                />
                <input
                  aria-label="args"
                  placeholder="args（空格分隔）"
                  value={cliArgs}
                  onChange={(e) => setCliArgs(e.target.value)}
                  style={{ flex: '1 1 140px' }}
                />
                <select
                  aria-label="protocol"
                  value={cliProtocol}
                  onChange={(e) => setCliProtocol(e.target.value as CliProtocol)}
                >
                  {CLI_PROTOCOL_OPTIONS.map((p) => (
                    <option key={p} value={p}>
                      {p}
                    </option>
                  ))}
                </select>
                <select
                  aria-label="auth_mode"
                  value={cliAuthMode}
                  onChange={(e) => setCliAuthMode(e.target.value as CliAuthMode)}
                >
                  {CLI_AUTH_MODE_OPTIONS.map((m) => (
                    <option key={m} value={m}>
                      {m}
                    </option>
                  ))}
                </select>
                <input
                  aria-label="base_url"
                  placeholder="base_url（可选）"
                  value={cliBaseUrl}
                  onChange={(e) => setCliBaseUrl(e.target.value)}
                  style={{ flex: '1 1 160px' }}
                />
                <input
                  aria-label="api_key_env"
                  placeholder="api_key_env（可选）"
                  value={cliApiKeyEnv}
                  onChange={(e) => setCliApiKeyEnv(e.target.value)}
                  style={{ flex: '0 1 130px' }}
                />
                <button
                  type="button"
                  className="btn-xs"
                  disabled={cliBusy || !cliPoolId.trim() || !cliDriverId.trim() || !cliCommand.trim()}
                  onClick={() => void submitCli()}
                >
                  注册 CLI 驱动
                </button>
              </>
            )}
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
