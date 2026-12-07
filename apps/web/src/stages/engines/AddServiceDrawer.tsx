import { useEffect, useMemo, useState } from 'react';
import type {
  CliAuthMode,
  CliDriverPreset,
  CliProtocol,
  LlmProtocol,
  PoolEndpoint,
} from '../../contracts/os.ts';
import { formatBridgeError, type UpsertPoolEndpointRequest } from '../../lib/bridge.ts';
import { humanizeEndpointName, humanizePoolId } from '../../lib/humanize.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import {
  AUTH_MODE_LABEL,
  CLI_AUTH_MODE_OPTIONS,
  CLI_PILL_SPECS,
  CLI_PROTOCOL_OPTIONS,
  PROTOCOL_LABEL,
} from './cliPresets.ts';

const LLM_PROTOCOL_OPTIONS: readonly { value: LlmProtocol; label: string }[] = [
  { value: 'openai_completions', label: 'OpenAI Chat Completions' },
  { value: 'openai_responses', label: 'OpenAI Responses' },
  { value: 'anthropic_messages', label: 'Anthropic Messages' },
  { value: 'google_generative_ai', label: 'Google Gemini API' },
];

export interface AddServiceDrawerProps {
  endpoints: PoolEndpoint[];
  cliPresets?: CliDriverPreset[];
  editingEndpoint: PoolEndpoint | null;
  onCancel: () => void;
  onUpsertEndpoint: (request: UpsertPoolEndpointRequest) => Promise<void>;
}

function isValidHttpUrl(raw: string): boolean {
  try {
    const url = new URL(raw);
    return url.protocol === 'http:' || url.protocol === 'https:';
  } catch {
    return false;
  }
}

export function AddServiceDrawer({
  endpoints,
  cliPresets,
  editingEndpoint,
  onCancel,
  onUpsertEndpoint,
}: AddServiceDrawerProps) {
  const [addMode, setAddMode] = useState<'api' | 'cli'>('api');
  const [baseUrl, setBaseUrl] = useState('');
  const [model, setModel] = useState('');
  const [apiProtocol, setApiProtocol] = useState<LlmProtocol>('openai_completions');
  const [apiPoolId, setApiPoolId] = useState('pool_api_sticky');
  const [apiSecret, setApiSecret] = useState('');
  const [weight, setWeight] = useState('80');
  const [maxConcurrency, setMaxConcurrency] = useState('4');

  const [selectedPreset, setSelectedPreset] = useState<string>('agy');
  const [cliPoolId, setCliPoolId] = useState('pool_cli_agy');
  const [cliDriverId, setCliDriverId] = useState('agy');
  const [cliCommand, setCliCommand] = useState('agy');
  const [cliArgs, setCliArgs] = useState('acp');
  const [cliProtocol, setCliProtocol] = useState<CliProtocol>('acp');
  const [cliAuthMode, setCliAuthMode] = useState<CliAuthMode>('isolated_home');
  const [cliBaseUrl, setCliBaseUrl] = useState('');
  const [cliApiKeyEnv, setCliApiKeyEnv] = useState('');
  const [cliSecret, setCliSecret] = useState('');

  const [busy, setBusy] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);

  const presetById = useMemo(
    () => new Map((cliPresets ?? []).map((p) => [p.driver_id, p])),
    [cliPresets],
  );

  const apiPoolOptions = useMemo(() => {
    const ids = new Set<string>(['pool_api_sticky']);
    for (const ep of endpoints) {
      if (ep.pool_id) ids.add(ep.pool_id);
    }
    return [...ids].map((value) => ({ value, label: humanizePoolId(value) }));
  }, [endpoints]);

  useEffect(() => {
    setFormError(null);
    if (!editingEndpoint) return;
    setWeight(String(editingEndpoint.weight));
    setMaxConcurrency(String(editingEndpoint.max_concurrency));
    const kind = editingEndpoint.endpoint_kind;
    if (kind.kind === 'llm_api') {
      setAddMode('api');
      setApiPoolId(editingEndpoint.pool_id);
      setApiProtocol(kind.protocol);
      setBaseUrl(kind.base_url);
      setModel(editingEndpoint.models[0] ?? '');
      setApiSecret('');
    } else if (kind.kind === 'cli_driver') {
      setAddMode('cli');
      setSelectedPreset(kind.driver_id);
      setCliPoolId(editingEndpoint.pool_id);
      setCliDriverId(kind.driver_id);
      setCliCommand(kind.command);
      setCliArgs(kind.args.join(' '));
      setCliProtocol(kind.protocol);
      setCliAuthMode(kind.auth_mode);
      setCliBaseUrl(kind.base_url ?? '');
      setCliApiKeyEnv(kind.api_key_env ?? '');
      setCliSecret('');
    }
  }, [editingEndpoint]);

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
    setFormError(null);
  };

  const parsedWeight = Math.max(1, Math.min(1000, Number.parseInt(weight, 10) || 80));
  const parsedConc = Math.max(1, Math.min(64, Number.parseInt(maxConcurrency, 10) || 4));

  const submitApi = async () => {
    if (busy) return;
    const cleanUrl = baseUrl.trim();
    const cleanModel = model.trim();
    if (!cleanUrl) {
      setFormError('请输入接口服务地址，例如 https://api.example.com/v1');
      return;
    }
    if (!isValidHttpUrl(cleanUrl)) {
      setFormError('接口地址需以 http:// 或 https:// 开头');
      return;
    }
    if (!cleanModel) {
      setFormError('请输入至少一个模型名称');
      return;
    }
    const poolId = apiPoolId.trim() || 'pool_api_sticky';
    const request: UpsertPoolEndpointRequest = {
      id: editingEndpoint?.id ?? `ep_custom_${Date.now().toString().slice(-4)}`,
      pool_id: poolId,
      endpoint_kind: {
        kind: 'llm_api',
        protocol: apiProtocol,
        base_url: cleanUrl,
      },
      credential_ref: editingEndpoint?.credential_ref ?? `keychain:meridian/${poolId}`,
      models: [cleanModel, ...(editingEndpoint?.models.slice(1) ?? [])],
      weight: parsedWeight,
      max_concurrency: parsedConc,
      enabled: editingEndpoint ? editingEndpoint.enabled : true,
      ...(apiSecret.trim() ? { secret: apiSecret.trim() } : {}),
    };
    setBusy(true);
    setFormError(null);
    try {
      await onUpsertEndpoint(request);
      onCancel();
    } catch (err) {
      setFormError(`保存线路失败: ${formatBridgeError(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const submitCli = async () => {
    if (busy) return;
    const poolId = cliPoolId.trim();
    const driverId = cliDriverId.trim();
    const command = cliCommand.trim();
    if (!poolId || !driverId || !command) {
      setFormError('请填写所属账号池、工具代号与启动命令');
      return;
    }
    const baseUrlTrimmed = cliBaseUrl.trim();
    if (baseUrlTrimmed && !isValidHttpUrl(baseUrlTrimmed)) {
      setFormError('自定义服务地址需以 http:// 或 https:// 开头');
      return;
    }
    const args = cliArgs.trim() ? cliArgs.trim().split(/\s+/) : [];
    const apiKeyEnvTrimmed = cliApiKeyEnv.trim();
    const livePreset = presetById.get(selectedPreset);
    const request: UpsertPoolEndpointRequest = {
      id: editingEndpoint?.id ?? `ep_cli_${driverId}_${Date.now().toString().slice(-4)}`,
      pool_id: poolId,
      endpoint_kind: {
        kind: 'cli_driver',
        driver_id: driverId,
        protocol: cliProtocol,
        command,
        args,
        auth_mode: cliAuthMode,
        ...(apiKeyEnvTrimmed ? { api_key_env: apiKeyEnvTrimmed } : {}),
        ...(baseUrlTrimmed ? { base_url: baseUrlTrimmed } : {}),
        ...(livePreset?.api_protocol ? { api_protocol: livePreset.api_protocol } : {}),
        ...(livePreset?.extra_env ? { extra_env: livePreset.extra_env } : {}),
        ...(livePreset?.sandbox_args ? { sandbox_args: livePreset.sandbox_args } : {}),
      },
      credential_ref:
        editingEndpoint?.credential_ref ??
        (cliAuthMode === 'api_key_isolated' && apiKeyEnvTrimmed
          ? `env:${apiKeyEnvTrimmed}`
          : cliAuthMode === 'isolated_home'
            ? `home:${driverId}`
            : `host:${driverId}`),
      models: editingEndpoint?.models.length ? editingEndpoint.models : [driverId],
      weight: parsedWeight,
      max_concurrency: parsedConc,
      enabled: editingEndpoint ? editingEndpoint.enabled : true,
      ...(cliSecret.trim() ? { secret: cliSecret.trim() } : {}),
    };
    setBusy(true);
    setFormError(null);
    try {
      await onUpsertEndpoint(request);
      onCancel();
    } catch (err) {
      setFormError(`保存工具配置失败: ${formatBridgeError(err)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="engine-drawer" role="region" aria-label={editingEndpoint ? '编辑服务配置' : '添加 AI 服务'}>
      <div className="sec-row-head" style={{ marginBottom: 8 }}>
        <span className="section-title">
          {editingEndpoint ? `编辑服务 · ${humanizeEndpointName(editingEndpoint.id)}` : '新增 AI 服务线路'}
        </span>
        <button type="button" className="quiet-btn" onClick={onCancel}>
          关闭
        </button>
      </div>

      {formError && (
        <div className="error-banner" role="alert" style={{ marginBottom: 8 }}>
          <span>{formError}</span>
        </div>
      )}

      <div className="inline-form">
        {!editingEndpoint && (
          <div className="seg is-2col" role="tablist" aria-label="接入方式">
            <button
              type="button"
              role="tab"
              className="seg-btn"
              aria-selected={addMode === 'api'}
              onClick={() => { setAddMode('api'); setFormError(null); }}
            >
              接口密钥 (API)
            </button>
            <button
              type="button"
              role="tab"
              className="seg-btn"
              aria-selected={addMode === 'cli'}
              onClick={() => { setAddMode('cli'); setFormError(null); }}
            >
              本地命令行工具
            </button>
          </div>
        )}

        {addMode === 'api' ? (
          <>
            <input
              className="dk-input"
              aria-label="接口地址"
              placeholder="接口地址，例如 https://api.example.com/v1"
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
              style={{ flex: '1 1 220px' }}
            />
            <input
              className="dk-input"
              aria-label="模型名称"
              placeholder="模型名称"
              value={model}
              onChange={(e) => setModel(e.target.value)}
              style={{ flex: '0 1 140px' }}
            />
            <input
              type="password"
              className="dk-input"
              aria-label="API 密钥 (写入系统凭据库)"
              placeholder={editingEndpoint ? '新密钥（留空保留原密钥）' : 'API 密钥（安全写入凭据库）'}
              value={apiSecret}
              onChange={(e) => setApiSecret(e.target.value)}
              style={{ flex: '1 1 180px' }}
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
            <input
              type="number"
              className="dk-input"
              aria-label="优先级权重"
              title="优先级权重 (1-1000)"
              min={1}
              max={1000}
              value={weight}
              onChange={(e) => setWeight(e.target.value)}
              style={{ width: 76 }}
            />
            <input
              type="number"
              className="dk-input"
              aria-label="最大并发数"
              title="最大并发数 (1-64)"
              min={1}
              max={64}
              value={maxConcurrency}
              onChange={(e) => setMaxConcurrency(e.target.value)}
              style={{ width: 68 }}
            />
            <button
              type="button"
              className="btn-accent-xs"
              disabled={busy}
              onClick={() => void submitApi()}
            >
              {busy ? '保存中…' : editingEndpoint ? '保存修改' : '保存线路'}
            </button>
          </>
        ) : (
          <>
            {!editingEndpoint && (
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
            )}
            <input
              className="dk-input"
              aria-label="所属账号池"
              placeholder="所属账号池标识"
              value={cliPoolId}
              onChange={(e) => setCliPoolId(e.target.value)}
              style={{ flex: '1 1 130px' }}
            />
            <input
              className="dk-input"
              aria-label="工具代号"
              placeholder="工具代号"
              value={cliDriverId}
              onChange={(e) => setCliDriverId(e.target.value)}
              style={{ flex: '0 1 100px' }}
            />
            <input
              className="dk-input"
              aria-label="启动命令"
              placeholder="启动命令"
              value={cliCommand}
              onChange={(e) => setCliCommand(e.target.value)}
              style={{ flex: '1 1 120px' }}
            />
            <input
              className="dk-input"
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
              className="dk-input"
              aria-label="接口地址"
              placeholder="自定义服务地址（可选）"
              value={cliBaseUrl}
              onChange={(e) => setCliBaseUrl(e.target.value)}
              style={{ flex: '1 1 160px' }}
            />
            <input
              className="dk-input"
              aria-label="密钥变量名"
              placeholder="环境变量名（可选）"
              value={cliApiKeyEnv}
              onChange={(e) => setCliApiKeyEnv(e.target.value)}
              style={{ flex: '0 1 130px' }}
            />
            {cliAuthMode === 'api_key_isolated' && (
              <input
                type="password"
                className="dk-input"
                aria-label="命令行密钥 (写入凭据库)"
                placeholder={editingEndpoint ? '新密钥（留空保留原密钥）' : '写入凭据库密钥（可选）'}
                value={cliSecret}
                onChange={(e) => setCliSecret(e.target.value)}
                style={{ flex: '1 1 160px' }}
              />
            )}
            <button
              type="button"
              className="btn-accent-xs"
              disabled={busy}
              onClick={() => void submitCli()}
            >
              {busy ? '保存中…' : editingEndpoint ? '保存修改' : '添加工具'}
            </button>
          </>
        )}
      </div>
    </div>
  );
}
