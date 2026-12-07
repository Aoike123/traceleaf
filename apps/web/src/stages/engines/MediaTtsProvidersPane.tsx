/**
 * Media & TTS Providers Pane:
 * Uses real backend `studio_video_drivers` driver IDs (`openai-compatible`, `fal`,
 * `replicate`, `dashscope`, `ark`, `minimax`, `openrouter`, `custom`) and media pools
 * (`pool_media_image`, `pool_media_video`, `pool_media_tts`), with `credential_bound`
 * status and 2-step delete confirmation.
 */
import { useMemo, useState } from 'react';
import { useOptionalOperationsCatalog } from '../../app/contexts/OperationsCatalogContext.tsx';
import type { DriverDescriptor, PoolEndpoint } from '../../contracts/os.ts';
import { formatBridgeError, type UpsertPoolEndpointRequest } from '../../lib/bridge.ts';
import { humanizeEndpointName } from '../../lib/humanize.ts';
import { DRIVER_IDS } from '../../lib/studio-options.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { KeyIcon } from '../../shell/Icons.tsx';
import type { ProbeState } from './PoolEndpointsList.tsx';

interface MediaPreset {
  id: string;
  defaultDriverId: string;
  poolId: string;
  title: string;
  category: '图像生成' | '视频生成' | '语音合成 (TTS)';
  defaultUrl: string;
  defaultModel: string;
}

const MEDIA_PRESETS: readonly MediaPreset[] = [
  {
    id: 'ep_media_image_default',
    defaultDriverId: 'openai-compatible',
    poolId: 'pool_media_image',
    title: '分镜与概念图生成 (Image)',
    category: '图像生成',
    defaultUrl: 'https://api.openai.com/v1',
    defaultModel: 'gpt-image-1',
  },
  {
    id: 'ep_media_video_default',
    defaultDriverId: 'ark',
    poolId: 'pool_media_video',
    title: '视频片段合成引擎 (Video Gen)',
    category: '视频生成',
    defaultUrl: 'https://ark.cn-beijing.volces.com/api/v3',
    defaultModel: 'seedance-1.0-pro',
  },
  {
    id: 'ep_media_tts_default',
    defaultDriverId: 'minimax',
    poolId: 'pool_media_tts',
    title: '对白与旁白配音 (TTS)',
    category: '语音合成 (TTS)',
    defaultUrl: 'https://api.minimax.chat/v1',
    defaultModel: 'speech-02-hd',
  },
];

export interface MediaTtsProvidersPaneProps {
  mediaEndpoints: PoolEndpoint[];
  mediaDriverDescriptors?: readonly DriverDescriptor[];
  probeById: Record<string, ProbeState>;
  onToggleEndpoint: (id: string) => void;
  onProbeEndpoint: (ep: PoolEndpoint) => void;
  onDeleteEndpoint?: (id: string) => Promise<void> | void;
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

export function MediaTtsProvidersPane({
  mediaEndpoints,
  mediaDriverDescriptors,
  probeById,
  onToggleEndpoint,
  onProbeEndpoint,
  onDeleteEndpoint,
  onUpsertEndpoint,
}: MediaTtsProvidersPaneProps) {
  const ops = useOptionalOperationsCatalog();
  const [editingId, setEditingId] = useState<string | null>(null);
  const [driverDraft, setDriverDraft] = useState<string>('openai-compatible');
  const [urlDraft, setUrlDraft] = useState('');
  const [modelDraft, setModelDraft] = useState('');
  const [secretDraft, setSecretDraft] = useState('');
  const [busyId, setBusyId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const effectiveDescriptors = mediaDriverDescriptors ?? ops?.mediaDriverDescriptors;
  const driverOptions = useMemo(() => {
    const base =
      effectiveDescriptors && effectiveDescriptors.length > 0
        ? effectiveDescriptors.map((d) => ({ value: d.id, label: d.label || d.id }))
        : DRIVER_IDS.map((d) => ({ value: d, label: d }));
    if (driverDraft && !base.some((o) => o.value === driverDraft)) {
      return [...base, { value: driverDraft, label: driverDraft }];
    }
    return base;
  }, [driverDraft, effectiveDescriptors]);

  const byPoolOrDriver = new Map<string, PoolEndpoint>();
  for (const ep of mediaEndpoints) {
    byPoolOrDriver.set(ep.pool_id, ep);
    if (ep.endpoint_kind.kind === 'media_driver') {
      byPoolOrDriver.set(ep.endpoint_kind.driver_id, ep);
    }
  }

  const startConfigure = (preset: MediaPreset, existing?: PoolEndpoint) => {
    setEditingId(existing?.id ?? preset.id);
    const kindDriver =
      existing?.endpoint_kind.kind === 'media_driver'
        ? existing.endpoint_kind.driver_id
        : preset.defaultDriverId;
    const kindUrl =
      existing?.endpoint_kind.kind === 'media_driver' ? (existing.endpoint_kind.base_url ?? '') : '';
    setDriverDraft(kindDriver);
    setUrlDraft(kindUrl || preset.defaultUrl);
    setModelDraft(existing?.models[0] ?? preset.defaultModel);
    setSecretDraft('');
    setErrorMsg(null);
  };

  const savePreset = async (preset: MediaPreset, existing?: PoolEndpoint) => {
    const cleanUrl = urlDraft.trim();
    const cleanModel = modelDraft.trim();
    if (!cleanUrl || !isValidHttpUrl(cleanUrl)) {
      setErrorMsg('请输入合法的媒体服务地址 (http:// 或 https://)');
      return;
    }
    if (!cleanModel) {
      setErrorMsg('请填写默认模型或音色标识');
      return;
    }
    const targetId = existing?.id ?? preset.id;
    const req: UpsertPoolEndpointRequest = {
      id: targetId,
      pool_id: existing?.pool_id ?? preset.poolId,
      endpoint_kind: {
        kind: 'media_driver',
        driver_id: driverDraft || preset.defaultDriverId,
        base_url: cleanUrl,
      },
      credential_ref: existing?.credential_ref ?? `keychain:meridian/${preset.poolId}`,
      models: [cleanModel],
      weight: existing?.weight ?? 90,
      max_concurrency: existing?.max_concurrency ?? 2,
      enabled: existing ? existing.enabled : true,
      ...(secretDraft.trim() ? { secret: secretDraft.trim() } : {}),
    };
    setBusyId(targetId);
    setErrorMsg(null);
    try {
      await onUpsertEndpoint(req);
      setEditingId(null);
      setSecretDraft('');
    } catch (err) {
      setErrorMsg(`保存媒体服务失败: ${formatBridgeError(err)}`);
    } finally {
      setBusyId(null);
    }
  };

  const presetPools = new Set(MEDIA_PRESETS.map((p) => p.poolId));
  const extraMedia = mediaEndpoints.filter((ep) => !presetPools.has(ep.pool_id));

  return (
    <div style={{ display: 'grid', gap: 12 }}>
      <div className="stage-toolbar">
        <span className="gate-caption">
          配置图像、视频生成与配音 (TTS) 媒体驱动；密钥加密写入系统凭据库，未配置不可播报假预览。
        </span>
      </div>

      {errorMsg && (
        <div className="error-banner" role="alert">
          <span>{errorMsg}</span>
        </div>
      )}

      <div className="matrix-grid">
        {MEDIA_PRESETS.map((preset) => {
          const existing =
            byPoolOrDriver.get(preset.poolId) ?? byPoolOrDriver.get(preset.defaultDriverId);
          const isEditing = editingId === (existing?.id ?? preset.id);
          const probe = existing ? probeById[existing.id] : undefined;
          const configuredUrl =
            existing?.endpoint_kind.kind === 'media_driver'
              ? existing.endpoint_kind.base_url
              : null;

          return (
            <div className="endpoint-card" key={preset.id}>
              <div className="endpoint-head">
                <span className="endpoint-head-title">
                  <span
                    className={`sdot ${
                      existing ? (existing.enabled ? 'is-ok' : 'is-idle') : 'is-idle'
                    }`}
                    aria-hidden="true"
                  />
                  {preset.title}
                </span>
                <div className="endpoint-head-meta">
                  {existing?.credential_bound !== undefined && (
                    <span
                      className={`status-chip ${existing.credential_bound ? '' : 'is-draft'}`}
                    >
                      <KeyIcon size={10} />
                      {existing.credential_bound ? '凭据已绑定' : '未绑密钥'}
                    </span>
                  )}
                  <span className="status-chip">{preset.category}</span>
                </div>
              </div>

              <div className="endpoint-subline ellipsis">
                {configuredUrl
                  ? `服务地址 · ${configuredUrl}`
                  : `未配置（建议 ${preset.defaultUrl}）`}
              </div>
              <div className="endpoint-meta-line num ellipsis">
                默认模型：{existing?.models.join(' · ') || preset.defaultModel}
              </div>

              {probe && (
                <div role="status" className="dim num" style={{ fontSize: 11 }}>
                  {probe.message}
                </div>
              )}

              {isEditing ? (
                <div style={{ display: 'grid', gap: 8, marginTop: 6 }}>
                  <label className="form-field">
                    <span className="form-label">媒体驱动适配器</span>
                    <DarkroomSelect
                      ariaLabel={`${preset.title}驱动`}
                      value={driverDraft}
                      options={driverOptions}
                      onChange={setDriverDraft}
                    />
                  </label>
                  <label className="form-field">
                    <span className="form-label">服务地址 (Base URL)</span>
                    <input
                      className="dk-input"
                      placeholder="https://..."
                      value={urlDraft}
                      onChange={(e) => setUrlDraft(e.target.value)}
                    />
                  </label>
                  <label className="form-field">
                    <span className="form-label">默认模型 / 音色代号</span>
                    <input
                      className="dk-input"
                      value={modelDraft}
                      onChange={(e) => setModelDraft(e.target.value)}
                    />
                  </label>
                  <label className="form-field">
                    <span className="form-label">API 密钥</span>
                    <input
                      type="password"
                      className="dk-input"
                      placeholder={existing ? '留空保留原密钥' : '写入系统凭据库'}
                      value={secretDraft}
                      onChange={(e) => setSecretDraft(e.target.value)}
                    />
                  </label>
                  <div className="action-row">
                    <button
                      type="button"
                      className="btn-ink is-compact"
                      disabled={busyId === (existing?.id ?? preset.id)}
                      onClick={() => void savePreset(preset, existing)}
                    >
                      {busyId ? '保存中…' : '保存配置'}
                    </button>
                    <button
                      type="button"
                      className="btn-ghost is-compact"
                      onClick={() => {
                        setEditingId(null);
                        setErrorMsg(null);
                      }}
                    >
                      取消
                    </button>
                  </div>
                </div>
              ) : (
                <div className="action-row">
                  <button
                    type="button"
                    className="btn-inst is-compact"
                    onClick={() => startConfigure(preset, existing)}
                  >
                    {existing ? '修改接入' : '配置服务'}
                  </button>
                  {existing && (
                    <>
                      <button
                        type="button"
                        className="btn-ghost is-compact"
                        onClick={() => onToggleEndpoint(existing.id)}
                      >
                        {existing.enabled ? '停用' : '启用'}
                      </button>
                      <button
                        type="button"
                        className="btn-ghost is-compact"
                        disabled={probe?.status === 'testing'}
                        onClick={() => onProbeEndpoint(existing)}
                      >
                        {probe?.status === 'testing' ? '测速中…' : '测速'}
                      </button>
                      {onDeleteEndpoint && (
                        confirmDeleteId === existing.id ? (
                          <div className="inline-confirm">
                            <button
                              type="button"
                              className="btn-danger is-compact"
                              onClick={() => {
                                setConfirmDeleteId(null);
                                void onDeleteEndpoint(existing.id);
                              }}
                            >
                              确认移除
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
                            onClick={() => setConfirmDeleteId(existing.id)}
                          >
                            删除
                          </button>
                        )
                      )}
                    </>
                  )}
                </div>
              )}
            </div>
          );
        })}

        {extraMedia.map((ep) => {
          const probe = probeById[ep.id];
          return (
            <div className="endpoint-card" key={ep.id}>
              <div className="endpoint-head">
                <span className="endpoint-head-title">
                  <span
                    className={`sdot ${ep.enabled ? 'is-ok' : 'is-idle'}`}
                    aria-hidden="true"
                  />
                  {humanizeEndpointName(ep.id)}
                </span>
                <span className="status-chip">自定义媒体引擎</span>
              </div>
              <div className="endpoint-subline ellipsis">
                {ep.endpoint_kind.kind === 'media_driver'
                  ? ep.endpoint_kind.base_url ?? '本地服务'
                  : ''}
              </div>
              {probe && (
                <div role="status" className="dim num" style={{ fontSize: 11 }}>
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
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  onClick={() => onProbeEndpoint(ep)}
                >
                  测速
                </button>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
