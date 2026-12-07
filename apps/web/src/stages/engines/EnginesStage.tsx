/**
 * AI Engines & Pools stage: clear Chinese pool titles, endpoint health cards,
 * quick status filters, and a collapsible form for adding API or CLI services.
 */
import { useMemo, useState } from 'react';
import type {
  CliAuthMode,
  CliDriverPreset,
  CliProtocol,
  LlmProtocol,
  PoolEndpoint,
  RoutingStrategy,
} from '../../contracts/os.ts';
import type { UpsertPoolEndpointRequest } from '../../lib/bridge.ts';
import { humanizeEndpointName, humanizePoolId } from '../../lib/humanize.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { PlusIcon } from '../../shell/Icons.tsx';
import {
  AUTH_MODE_LABEL,
  CLI_AUTH_MODE_OPTIONS,
  CLI_PILL_SPECS,
  CLI_PROTOCOL_OPTIONS,
  PROTOCOL_LABEL,
  STRATEGY_LABEL,
} from './cliPresets.ts';

export interface EnginesStageProps {
  endpoints: PoolEndpoint[];
  strategies: Record<string, RoutingStrategy>;
  cliPresets?: CliDriverPreset[];
  kernelConnected?: boolean;
  onToggleEndpoint: (id: string) => void;
  onSimulateCooldown: (id: string) => void;
  onChangeStrategy: (poolId: string, strategy: RoutingStrategy) => void;
  onAddEndpoint: (
    baseUrl: string,
    model: string,
    options?: { protocol?: LlmProtocol; poolId?: string },
  ) => void;
  onAddCliEndpoint?: (request: UpsertPoolEndpointRequest) => Promise<void> | void;
}

const LLM_PROTOCOL_OPTIONS: readonly { value: LlmProtocol; label: string }[] = [
  { value: 'openai_completions', label: 'OpenAI Chat Completions' },
  { value: 'openai_responses', label: 'OpenAI Responses' },
  { value: 'anthropic_messages', label: 'Anthropic Messages' },
  { value: 'google_generative_ai', label: 'Google Gemini API' },
];

type EndpointFilter = 'all' | 'enabled' | 'disabled' | 'cooling';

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

export function EnginesStage({
  endpoints,
  strategies,
  cliPresets,
  kernelConnected = false,
  onToggleEndpoint,
  onSimulateCooldown,
  onChangeStrategy,
  onAddEndpoint,
  onAddCliEndpoint,
}: EnginesStageProps) {
  const [addOpen, setAddOpen] = useState(false);
  const [addMode, setAddMode] = useState<'api' | 'cli'>('api');
  const [baseUrl, setBaseUrl] = useState('');
  const [model, setModel] = useState('');
  const [apiProtocol, setApiProtocol] = useState<LlmProtocol>('openai_completions');
  const [apiPoolId, setApiPoolId] = useState('pool_api_sticky');

  const [filter, setFilter] = useState<EndpointFilter>('all');
  const [query, setQuery] = useState('');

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

  const { endpointsByPool, enabledCount, coolingCount } = useMemo(() => {
    const grouped = new Map<string, PoolEndpoint[]>();
    let enabled = 0;
    let cooling = 0;
    const now = Date.now();
    const q = query.trim().toLowerCase();

    for (const ep of endpoints) {
      const isCooling = !!ep.cooldown_until_ms && ep.cooldown_until_ms > now;
      if (ep.enabled) enabled += 1;
      if (isCooling) cooling += 1;

      if (filter === 'enabled' && !ep.enabled) continue;
      if (filter === 'disabled' && ep.enabled) continue;
      if (filter === 'cooling' && !isCooling) continue;
      if (
        q &&
        !ep.id.toLowerCase().includes(q) &&
        !humanizeEndpointName(ep.id).toLowerCase().includes(q) &&
        !humanizePoolId(ep.pool_id).toLowerCase().includes(q) &&
        !ep.models.some((m) => m.toLowerCase().includes(q))
      ) {
        continue;
      }

      const list = grouped.get(ep.pool_id);
      if (list) list.push(ep);
      else grouped.set(ep.pool_id, [ep]);
    }
    return { endpointsByPool: grouped, enabledCount: enabled, coolingCount: cooling };
  }, [endpoints, filter, query]);

  const apiPoolOptions = useMemo(() => {
    const ids = new Set<string>(['pool_api_sticky']);
    for (const ep of endpoints) {
      if (ep.pool_id) ids.add(ep.pool_id);
    }
    return [...ids].map((value) => ({ value, label: humanizePoolId(value) }));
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
    onAddEndpoint(baseUrl.trim(), model.trim(), {
      protocol: apiProtocol,
      poolId: apiPoolId.trim() || 'pool_api_sticky',
    });
    setBaseUrl('');
    setModel('');
    setAddOpen(false);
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
      setAddOpen(false);
    } finally {
      setCliBusy(false);
    }
  };

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <span className="detail-bar-title">AI 引擎与账号池</span>
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
            <span className="detail-bar-status num">
              {enabledCount}/{endpoints.length} 启用中
              {coolingCount > 0 ? ` · ${coolingCount} 限流冷却` : ''}
            </span>
            <button
              type="button"
              className="btn-xs"
              aria-expanded={addOpen}
              onClick={() => setAddOpen((v) => !v)}
            >
              <PlusIcon />
              <span>{addOpen ? '收起表单' : '添加 AI 服务'}</span>
            </button>
          </div>
        </div>
      </div>

      <div className="detail-scroll">
        <div className="detail-stream-col">
          {addOpen && (
            <div className="engine-drawer">
              <div className="inline-form">
                <div className="seg is-2col" role="tablist" aria-label="接入方式">
                  <button
                    type="button"
                    role="tab"
                    className="seg-btn"
                    aria-selected={addMode === 'api'}
                    onClick={() => setAddMode('api')}
                  >
                    接口密钥 (API)
                  </button>
                  <button
                    type="button"
                    role="tab"
                    className="seg-btn"
                    aria-selected={addMode === 'cli'}
                    onClick={() => setAddMode('cli')}
                  >
                    本地命令行工具
                  </button>
                </div>

                {addMode === 'api' ? (
                  <>
                    <input
                      placeholder="接口地址，例如 https://api.example.com/v1"
                      value={baseUrl}
                      onChange={(e) => setBaseUrl(e.target.value)}
                      style={{ flex: '1 1 220px' }}
                    />
                    <input
                      placeholder="模型名称"
                      value={model}
                      onChange={(e) => setModel(e.target.value)}
                      style={{ flex: '0 1 140px' }}
                    />
                    <DarkroomSelect
                      ariaLabel="接口协议"
                      value={apiProtocol}
                      options={[...LLM_PROTOCOL_OPTIONS]}
                      onChange={(value) => setApiProtocol(value as LlmProtocol)}
                    />
                    <DarkroomSelect
                      ariaLabel="目标引擎池"
                      value={apiPoolId}
                      options={apiPoolOptions}
                      onChange={setApiPoolId}
                    />
                    <button
                      type="button"
                      className="btn-accent-xs"
                      disabled={!baseUrl.trim() || !model.trim()}
                      onClick={submit}
                    >
                      保存线路
                    </button>
                  </>
                ) : (
                  <>
                    <div
                      className="period-bar"
                      role="tablist"
                      aria-label="常用命令行工具"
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
                                <span style={{ fontSize: 10, color: 'var(--dim)' }}>已安装</span>
                              </>
                            )}
                          </button>
                        );
                      })}
                    </div>
                    <input
                      aria-label="所属账号池"
                      placeholder="所属账号池标识"
                      value={cliPoolId}
                      onChange={(e) => setCliPoolId(e.target.value)}
                      style={{ flex: '1 1 130px' }}
                    />
                    <input
                      aria-label="工具代号"
                      placeholder="工具代号"
                      value={cliDriverId}
                      onChange={(e) => setCliDriverId(e.target.value)}
                      style={{ flex: '0 1 100px' }}
                    />
                    <input
                      aria-label="启动命令"
                      placeholder="启动命令"
                      value={cliCommand}
                      onChange={(e) => setCliCommand(e.target.value)}
                      style={{ flex: '1 1 120px' }}
                    />
                    <input
                      aria-label="启动参数"
                      placeholder="启动参数（空格分隔）"
                      value={cliArgs}
                      onChange={(e) => setCliArgs(e.target.value)}
                      style={{ flex: '1 1 140px' }}
                    />
                    <DarkroomSelect
                      ariaLabel="通信方式"
                      value={cliProtocol}
                      options={CLI_PROTOCOL_OPTIONS.map((value) => ({ value, label: PROTOCOL_LABEL[value] }))}
                      onChange={(value) => setCliProtocol(value as CliProtocol)}
                    />
                    <DarkroomSelect
                      ariaLabel="登录方式"
                      value={cliAuthMode}
                      options={CLI_AUTH_MODE_OPTIONS.map((value) => ({ value, label: AUTH_MODE_LABEL[value] }))}
                      onChange={(value) => setCliAuthMode(value as CliAuthMode)}
                    />
                    <input
                      aria-label="接口地址"
                      placeholder="自定义服务地址（可选）"
                      value={cliBaseUrl}
                      onChange={(e) => setCliBaseUrl(e.target.value)}
                      style={{ flex: '1 1 160px' }}
                    />
                    <input
                      aria-label="密钥变量名"
                      placeholder="环境变量名（可选）"
                      value={cliApiKeyEnv}
                      onChange={(e) => setCliApiKeyEnv(e.target.value)}
                      style={{ flex: '0 1 130px' }}
                    />
                    <button
                      type="button"
                      className="btn-accent-xs"
                      disabled={
                        cliBusy || !cliPoolId.trim() || !cliDriverId.trim() || !cliCommand.trim()
                      }
                      onClick={() => void submitCli()}
                    >
                      添加工具
                    </button>
                  </>
                )}
              </div>
            </div>
          )}

          {/* Filter bar */}
          <div className="stage-toolbar">
            <div className="period-bar" role="group" aria-label="线路筛选">
              {(
                [
                  ['all', '全部'],
                  ['enabled', '已启用'],
                  ['disabled', '已停用'],
                  ['cooling', '限流冷却'],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  className="pill"
                  aria-selected={filter === id}
                  onClick={() => setFilter(id)}
                >
                  {label}
                </button>
              ))}
            </div>
            <div className="inline-form">
              <input
                type="search"
                value={query}
                placeholder="搜索服务名称或模型…"
                aria-label="搜索服务"
                onChange={(e) => setQuery(e.target.value)}
                style={{ width: 190 }}
              />
            </div>
          </div>

          {endpointsByPool.size === 0 && (
            <div className="all-clear-line">
              <span>当前筛选条件下暂无匹配的 AI 服务</span>
              <button
                type="button"
                className="quiet-btn"
                onClick={() => {
                  setFilter('all');
                  setQuery('');
                }}
              >
                查看全部
              </button>
            </div>
          )}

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
                          {humanizeEndpointName(ep.id)}
                        </span>
                        <span className="dim num" style={{ fontSize: 11 }}>
                          优先级 {ep.weight} · 并发 {ep.active_permits ?? 0}/{ep.max_concurrency}
                        </span>
                      </div>
                      <div className="dim ellipsis" style={{ fontSize: 11.5 }}>
                        {endpointSummary(ep)}
                      </div>
                      <div className="dim num ellipsis" style={{ fontSize: 11 }}>
                        支持模型：{ep.models.join(' · ')} · 延迟 {ep.avg_latency_ms ?? '—'} ms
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
                        {!kernelConnected && (
                          <button
                            type="button"
                            className="quiet-btn"
                            onClick={() => onSimulateCooldown(ep.id)}
                          >
                            {cooling ? '恢复线路' : '测试限流切换'}
                          </button>
                        )}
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
