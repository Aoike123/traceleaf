import { useState } from 'react';
import type { PoolEndpoint } from '../../contracts/os.ts';
import { formatBridgeError, type UpsertPoolEndpointRequest } from '../../lib/bridge.ts';
import { humanizeEndpointName } from '../../lib/humanize.ts';
import type { ProbeState } from './PoolEndpointsList.tsx';

interface MediaPreset {
  id: string;
  driverId: string;
  poolId: string;
  title: string;
  category: '图像生成' | '视频生成' | '语音合成 (TTS)';
  defaultUrl: string;
  defaultModel: string;
}

const MEDIA_PRESETS: readonly MediaPreset[] = [
  {
    id: 'ep_media_image_default',
    driverId: 'image_api',
    poolId: 'pool_media_image',
    title: '分镜与概念图生成 (Image)',
    category: '图像生成',
    defaultUrl: 'https://api.openai.com/v1',
    defaultModel: 'gpt-image-1',
  },
  {
    id: 'ep_media_video_default',
    driverId: 'video_gen_api',
    poolId: 'pool_media_video',
    title: '视频片段合成引擎 (Video Gen)',
    category: '视频生成',
    defaultUrl: 'https://api.runwayml.com/v1',
    defaultModel: 'gen4_turbo',
  },
  {
    id: 'ep_media_tts_default',
    driverId: 'voice_tts_api',
    poolId: 'pool_media_tts',
    title: '对白与旁白配音 (TTS)',
    category: '语音合成 (TTS)',
    defaultUrl: 'https://api.elevenlabs.io/v1',
    defaultModel: 'eleven_multilingual_v2',
  },
];

export interface MediaTtsProvidersPaneProps {
  mediaEndpoints: PoolEndpoint[];
  probeById: Record<string, ProbeState>;
  onToggleEndpoint: (id: string) => void;
  onProbeEndpoint: (ep: PoolEndpoint) => void;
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
  probeById,
  onToggleEndpoint,
  onProbeEndpoint,
  onUpsertEndpoint,
}: MediaTtsProvidersPaneProps) {
  const [editingId, setEditingId] = useState<string | null>(null);
  const [urlDraft, setUrlDraft] = useState('');
  const [modelDraft, setModelDraft] = useState('');
  const [secretDraft, setSecretDraft] = useState('');
  const [busyId, setBusyId] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const byDriver = new Map<string, PoolEndpoint>();
  for (const ep of mediaEndpoints) {
    if (ep.endpoint_kind.kind === 'media_driver') {
      byDriver.set(ep.endpoint_kind.driver_id, ep);
    }
  }

  const startConfigure = (preset: MediaPreset, existing?: PoolEndpoint) => {
    setEditingId(existing?.id ?? preset.id);
    const kindUrl =
      existing?.endpoint_kind.kind === 'media_driver' ? (existing.endpoint_kind.base_url ?? '') : '';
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
        driver_id: preset.driverId,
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

  const extraMedia = mediaEndpoints.filter((ep) => {
    const kind = ep.endpoint_kind;
    return (
      kind.kind === 'media_driver' &&
      !MEDIA_PRESETS.some((p) => p.driverId === kind.driver_id)
    );
  });

  return (
    <div style={{ display: 'grid', gap: 12 }}>
      <div className="stage-toolbar">
        <span className="gate-caption">
          配置图像、视频生成与配音 (TTS) 服务商；密钥直接写入系统凭据库。
        </span>
      </div>

      {errorMsg && (
        <div className="error-banner" role="alert">
          <span>{errorMsg}</span>
        </div>
      )}

      <div className="matrix-grid">
        {MEDIA_PRESETS.map((preset) => {
          const existing = byDriver.get(preset.driverId);
          const isEditing = editingId === (existing?.id ?? preset.id);
          const probe = existing ? probeById[existing.id] : undefined;
          const configuredUrl =
            existing?.endpoint_kind.kind === 'media_driver' ? existing.endpoint_kind.base_url : null;

          return (
            <div className="endpoint-card" key={preset.id}>
              <div className="endpoint-head">
                <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, fontSize: 12.5, fontWeight: 500 }}>
                  <span
                    className={`sdot ${existing ? (existing.enabled ? 'is-ok' : 'is-idle') : 'is-idle'}`}
                    aria-hidden="true"
                  />
                  {preset.title}
                </span>
                <span className="status-chip">{preset.category}</span>
              </div>

              <div className="dim ellipsis" style={{ fontSize: 11.5 }}>
                {configuredUrl ? `服务地址 · ${configuredUrl}` : `未配置（默认建议 ${preset.defaultUrl}）`}
              </div>
              <div className="dim num ellipsis" style={{ fontSize: 11 }}>
                默认模型：{existing?.models.join(' · ') || preset.defaultModel}
              </div>

              {probe && (
                <div role="status" className="dim num" style={{ fontSize: 11 }}>
                  {probe.message}
                </div>
              )}

              {isEditing ? (
                <div style={{ display: 'grid', gap: 6, marginTop: 4 }}>
                  <input
                    className="dk-input"
                    aria-label={`${preset.title}服务地址`}
                    placeholder="https://..."
                    value={urlDraft}
                    onChange={(e) => setUrlDraft(e.target.value)}
                  />
                  <input
                    className="dk-input"
                    aria-label={`${preset.title}模型`}
                    placeholder="模型 / 音色代号"
                    value={modelDraft}
                    onChange={(e) => setModelDraft(e.target.value)}
                  />
                  <input
                    type="password"
                    className="dk-input"
                    aria-label={`${preset.title} API 密钥`}
                    placeholder={existing ? '新密钥（留空保留原密钥）' : '写入凭据库密钥'}
                    value={secretDraft}
                    onChange={(e) => setSecretDraft(e.target.value)}
                  />
                  <div className="action-row">
                    <button
                      type="button"
                      className="btn-accent-xs"
                      disabled={busyId === (existing?.id ?? preset.id)}
                      onClick={() => void savePreset(preset, existing)}
                    >
                      {busyId ? '保存中…' : '保存配置'}
                    </button>
                    <button
                      type="button"
                      className="quiet-btn"
                      onClick={() => { setEditingId(null); setErrorMsg(null); }}
                    >
                      取消
                    </button>
                  </div>
                </div>
              ) : (
                <div className="action-row">
                  <button
                    type="button"
                    className="btn-xs"
                    onClick={() => startConfigure(preset, existing)}
                  >
                    {existing ? '修改接入' : '配置服务'}
                  </button>
                  {existing && (
                    <>
                      <button
                        type="button"
                        className="quiet-btn"
                        onClick={() => onToggleEndpoint(existing.id)}
                      >
                        {existing.enabled ? '停用' : '启用'}
                      </button>
                      <button
                        type="button"
                        className="quiet-btn"
                        disabled={probe?.status === 'testing'}
                        onClick={() => onProbeEndpoint(existing)}
                      >
                        {probe?.status === 'testing' ? '测速中…' : '测速'}
                      </button>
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
                <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, fontSize: 12.5, fontWeight: 500 }}>
                  <span className={`sdot ${ep.enabled ? 'is-ok' : 'is-idle'}`} aria-hidden="true" />
                  {humanizeEndpointName(ep.id)}
                </span>
                <span className="status-chip">自定义媒体引擎</span>
              </div>
              <div className="dim ellipsis" style={{ fontSize: 11.5 }}>
                {ep.endpoint_kind.kind === 'media_driver' ? ep.endpoint_kind.base_url ?? '本地服务' : ''}
              </div>
              {probe && (
                <div role="status" className="dim num" style={{ fontSize: 11 }}>
                  {probe.message}
                </div>
              )}
              <div className="action-row">
                <button type="button" className="btn-xs" onClick={() => onToggleEndpoint(ep.id)}>
                  {ep.enabled ? '停用' : '启用'}
                </button>
                <button type="button" className="quiet-btn" onClick={() => onProbeEndpoint(ep)}>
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
