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

function defaultPoolForProtocol(protocol: LlmProtocol, endpoints: PoolEndpoint[]): string {
  const matched = endpoints.find(
    (ep) => ep.endpoint_kind.kind === 'llm_api' && ep.endpoint_kind.protocol === protocol,
  );
  if (matched) return matched.pool_id;
  return `pool_${protocol}`;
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
  const [modelsText, setModelsText] = useState('');
  const [apiProtocol, setApiProtocol] = useState<LlmProtocol>('openai_completions');
  const [apiPoolId, setApiPoolId] = useState(() =>
    defaultPoolForProtocol('openai_completions', endpoints),
  );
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
  const [cliModelsText, setCliModelsText] = useState('');
  const [cliSecret, setCliSecret] = useState('');

  const [busy, setBusy] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);

  const presetById = useMemo(
    () => new Map((cliPresets ?? []).map((p) => [p.driver_id, p])),
    [cliPresets],
  );

  const effectiveCliPills = useMemo(() => {
    const pills = new Map<
      string,
      {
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
      }
    >();
    for (const preset of cliPresets ?? []) {
      pills.set(preset.driver_id, {
        id: preset.driver_id,
        label: preset.display_name || preset.driver_id,
        defaults: {
          pool_id: `pool_cli_${preset.driver_id}`,
          driver_id: preset.driver_id,
          protocol: preset.protocol,
          command: preset.command,
          args: [...preset.args],
          auth_mode: preset.auth_mode,
        },
      });
    }
    for (const spec of CLI_PILL_SPECS) {
      if (!pills.has(spec.id)) {
        pills.set(spec.id, {
          ...spec,
          defaults: { ...spec.defaults, args: [...spec.defaults.args] },
        });
      }
    }
    return Array.from(pills.values());
  }, [cliPresets]);

  const effectiveProtocolOptions = useMemo(() => {
    const seen = new Set<string>(CLI_PROTOCOL_OPTIONS);
    const list: { value: string; label: string }[] = CLI_PROTOCOL_OPTIONS.map((value) => ({
      value,
      label: PROTOCOL_LABEL[value],
    }));
    for (const preset of cliPresets ?? []) {
      if (preset.protocol && !seen.has(preset.protocol)) {
        seen.add(preset.protocol);
        list.push({
          value: preset.protocol,
          label: PROTOCOL_LABEL[preset.protocol] ?? preset.protocol,
        });
      }
    }
    if (cliProtocol && !seen.has(cliProtocol)) {
      list.push({ value: cliProtocol, label: PROTOCOL_LABEL[cliProtocol] ?? cliProtocol });
    }
    return list;
  }, [cliPresets, cliProtocol]);

  const effectiveLlmProtocolOptions = useMemo(() => {
    const seen = new Set<string>(LLM_PROTOCOL_OPTIONS.map((o) => o.value));
    const list: { value: string; label: string }[] = [...LLM_PROTOCOL_OPTIONS];
    for (const ep of endpoints) {
      if (ep.endpoint_kind.kind === 'llm_api' && ep.endpoint_kind.protocol && !seen.has(ep.endpoint_kind.protocol)) {
        seen.add(ep.endpoint_kind.protocol);
        list.push({
          value: ep.endpoint_kind.protocol,
          label: `自定义 (${ep.endpoint_kind.protocol})`,
        });
      }
    }
    if (apiProtocol && !seen.has(apiProtocol)) {
      list.push({ value: apiProtocol, label: `自定义 (${apiProtocol})` });
    }
    return list;
  }, [apiProtocol, endpoints]);

  const apiPoolOptions = useMemo(() => {
    const ids = new Set<string>([defaultPoolForProtocol(apiProtocol, endpoints)]);
    for (const ep of endpoints) {
      if (ep.pool_id && ep.endpoint_kind.kind !== 'media_driver') ids.add(ep.pool_id);
    }
    return [...ids].map((value) => ({ value, label: humanizePoolId(value) }));
  }, [apiProtocol, endpoints]);

  useEffect(() => {
    setFormError(null);
    if (!editingEndpoint) return;
    setWeight(String(editingEndpoint.weight));
    setMaxConcurrency(String(editingEndpoint.max_concurrency));
    const modelsJoined = (
      editingEndpoint.supported_models?.length
        ? editingEndpoint.supported_models
        : editingEndpoint.models
    ).join(', ');
    const kind = editingEndpoint.endpoint_kind;
    if (kind.kind === 'llm_api') {
      setAddMode('api');
      setApiPoolId(editingEndpoint.pool_id);
      setApiProtocol(kind.protocol);
      setBaseUrl(kind.base_url);
      setModelsText(modelsJoined);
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
      setCliModelsText(modelsJoined);
      setCliSecret('');
    }
  }, [editingEndpoint]);

  const selectPreset = (pillId: string) => {
    const pill = effectiveCliPills.find((p) => p.id === pillId);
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

  const parseModelList = (raw: string): string[] =>
    Array.from(
      new Set(
        raw
          .split(/[\n,，]+/)
          .map((s) => s.trim())
          .filter(Boolean),
      ),
    );

  const parsedWeight = Math.max(1, Math.min(1000, Number.parseInt(weight, 10) || 80));
  const parsedConc = Math.max(1, Math.min(64, Number.parseInt(maxConcurrency, 10) || 4));

  const submitApi = async () => {
    if (busy) return;
    const cleanUrl = baseUrl.trim();
    const parsedModels = parseModelList(modelsText);
    if (!cleanUrl) {
      setFormError('请输入接口服务地址，例如 https://api.example.com/v1');
      return;
    }
    if (!isValidHttpUrl(cleanUrl)) {
      setFormError('接口地址需以 http:// 或 https:// 开头');
      return;
    }
    if (parsedModels.length === 0) {
      setFormError('请输入至少一个支持的模型名称');
      return;
    }
    const poolId = apiPoolId.trim() || defaultPoolForProtocol(apiProtocol, endpoints);
    const request: UpsertPoolEndpointRequest = {
      id: editingEndpoint?.id ?? `ep_custom_${Date.now().toString().slice(-4)}`,
      pool_id: poolId,
      endpoint_kind: {
        kind: 'llm_api',
        protocol: apiProtocol,
        base_url: cleanUrl,
      },
      credential_ref: editingEndpoint?.credential_ref ?? `keychain:meridian/${poolId}`,
      models: parsedModels,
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
    const parsedModels = parseModelList(cliModelsText);
    const finalModels =
      parsedModels.length > 0
        ? parsedModels
        : editingEndpoint?.models.length
          ? editingEndpoint.models
          : [driverId];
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
      models: finalModels,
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
    <div
      className="engine-drawer"
      role="region"
      aria-label={editingEndpoint ? '编辑服务配置' : '添加 AI 服务'}
    >
      <div className="sec-row-head" style={{ marginBottom: 10 }}>
        <span className="section-title">
          {editingEndpoint ? `编辑服务 · ${humanizeEndpointName(editingEndpoint.id)}` : '新增 AI 服务线路'}
        </span>
        <button type="button" className="btn-ghost is-compact" onClick={onCancel}>
          关闭
        </button>
      </div>

      {formError && (
        <div className="error-banner" role="alert" style={{ marginBottom: 10 }}>
          <span>{formError}</span>
        </div>
      )}

      {!editingEndpoint && (
        <div className="seg is-2col" role="tablist" aria-label="接入方式" style={{ maxWidth: 300, marginBottom: 12 }}>
          <button
            type="button"
            role="tab"
            className="seg-btn"
            aria-selected={addMode === 'api'}
            onClick={() => {
              setAddMode('api');
              setFormError(null);
            }}
          >
            接口密钥 (API)
          </button>
          <button
            type="button"
            role="tab"
            className="seg-btn"
            aria-selected={addMode === 'cli'}
            onClick={() => {
              setAddMode('cli');
              setFormError(null);
            }}
          >
            本地命令行工具
          </button>
        </div>
      )}

      {addMode === 'api' ? (
        <div className="drawer-form-grid">
          <label className="form-field">
            <span className="form-label">接口服务地址 (Base URL)</span>
            <input
              className="dk-input"
              placeholder="https://api.example.com/v1"
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
            />
          </label>
          <label className="form-field">
            <span className="form-label">支持模型列表（逗号分隔多个）</span>
            <input
              className="dk-input"
              placeholder="例如：claude-sonnet-4, gpt-5.4"
              value={modelsText}
              onChange={(e) => setModelsText(e.target.value)}
            />
          </label>
          <label className="form-field">
            <span className="form-label">接口协议</span>
            <DarkroomSelect
              ariaLabel="接口协议"
              value={apiProtocol}
              options={effectiveLlmProtocolOptions}
              onChange={(value) => {
                const nextProto = value as LlmProtocol;
                setApiProtocol(nextProto);
                if (!editingEndpoint) {
                  setApiPoolId(defaultPoolForProtocol(nextProto, endpoints));
                }
              }}
            />
          </label>
          <label className="form-field">
            <span className="form-label">归属引擎池</span>
            <DarkroomSelect
              ariaLabel="归属引擎池"
              value={apiPoolId}
              options={apiPoolOptions}
              onChange={setApiPoolId}
            />
          </label>
          <label className="form-field">
            <span className="form-label">API 密钥（加密写入系统凭据库）</span>
            <input
              type="password"
              className="dk-input"
              placeholder={editingEndpoint ? '留空保留原密钥' : '输入 API Key'}
              value={apiSecret}
              onChange={(e) => setApiSecret(e.target.value)}
            />
          </label>
          <div className="drawer-inline-nums">
            <label className="form-field">
              <span className="form-label">优先级权重 (1-1000)</span>
              <input
                type="number"
                className="dk-input"
                min={1}
                max={1000}
                value={weight}
                onChange={(e) => setWeight(e.target.value)}
              />
            </label>
            <label className="form-field">
              <span className="form-label">最大并发 (1-64)</span>
              <input
                type="number"
                className="dk-input"
                min={1}
                max={64}
                value={maxConcurrency}
                onChange={(e) => setMaxConcurrency(e.target.value)}
              />
            </label>
          </div>
          <div className="drawer-form-foot">
            <button
              type="button"
              className="btn-ink"
              disabled={busy}
              onClick={() => void submitApi()}
            >
              {busy ? '保存中…' : editingEndpoint ? '保存修改' : '保存线路'}
            </button>
          </div>
        </div>
      ) : (
        <div className="drawer-form-grid">
          {!editingEndpoint && (
            <div
              className="period-bar drawer-full-span"
              role="tablist"
              aria-label="常用命令行工具"
              style={{ flexWrap: 'wrap' }}
            >
              {effectiveCliPills.map((pill) => {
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
                    {detectedPath && <span className="sdot is-ok" aria-hidden="true" />}
                  </button>
                );
              })}
            </div>
          )}

          <label className="form-field">
            <span className="form-label">归属账号池</span>
            <input
              className="dk-input"
              value={cliPoolId}
              onChange={(e) => setCliPoolId(e.target.value)}
            />
          </label>
          <label className="form-field">
            <span className="form-label">工具代号</span>
            <input
              className="dk-input"
              value={cliDriverId}
              onChange={(e) => setCliDriverId(e.target.value)}
            />
          </label>
          <label className="form-field">
            <span className="form-label">启动命令</span>
            <input
              className="dk-input"
              value={cliCommand}
              onChange={(e) => setCliCommand(e.target.value)}
            />
          </label>
          <label className="form-field">
            <span className="form-label">启动参数（空格分隔）</span>
            <input
              className="dk-input"
              value={cliArgs}
              onChange={(e) => setCliArgs(e.target.value)}
            />
          </label>
          <label className="form-field">
            <span className="form-label">通信协议</span>
            <DarkroomSelect
              ariaLabel="通信协议"
              value={cliProtocol}
              options={effectiveProtocolOptions}
              onChange={(value) => setCliProtocol(value as CliProtocol)}
            />
          </label>
          <label className="form-field">
            <span className="form-label">认证方式</span>
            <DarkroomSelect
              ariaLabel="认证方式"
              value={cliAuthMode}
              options={CLI_AUTH_MODE_OPTIONS.map((value) => ({ value, label: AUTH_MODE_LABEL[value] }))}
              onChange={(value) => setCliAuthMode(value as CliAuthMode)}
            />
          </label>
          <label className="form-field">
            <span className="form-label">支持模型（逗号分隔，可选）</span>
            <input
              className="dk-input"
              placeholder="例如：gpt-6.2-astra, claude-opus-4-6"
              value={cliModelsText}
              onChange={(e) => setCliModelsText(e.target.value)}
            />
          </label>
          <label className="form-field">
            <span className="form-label">自定义接口地址（可选）</span>
            <input
              className="dk-input"
              placeholder="https://..."
              value={cliBaseUrl}
              onChange={(e) => setCliBaseUrl(e.target.value)}
            />
          </label>
          {cliAuthMode === 'api_key_isolated' && (
            <>
              <label className="form-field">
                <span className="form-label">密钥环境变量名</span>
                <input
                  className="dk-input"
                  value={cliApiKeyEnv}
                  onChange={(e) => setCliApiKeyEnv(e.target.value)}
                />
              </label>
              <label className="form-field">
                <span className="form-label">写入凭据库密钥</span>
                <input
                  type="password"
                  className="dk-input"
                  placeholder={editingEndpoint ? '留空保留原密钥' : '可选'}
                  value={cliSecret}
                  onChange={(e) => setCliSecret(e.target.value)}
                />
              </label>
            </>
          )}
          <div className="drawer-form-foot">
            <button
              type="button"
              className="btn-ink"
              disabled={busy}
              onClick={() => void submitCli()}
            >
              {busy ? '保存中…' : editingEndpoint ? '保存修改' : '添加工具'}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
